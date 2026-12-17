use super::compaction_ops::*;
use super::*;
use serde_json::json;

fn fixture() -> (tempfile::TempDir, Manager) {
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::new(dir.path().to_owned());
    manager.storage().unwrap().replace("s",vec![
        json!({"id":"u","type":"user","role":"user","timestamp":"2026-01-01T00:00:00Z","content":"requirement"}),
        json!({"id":"a","type":"assistant","role":"assistant","timestamp":"2026-01-01T00:00:01Z","content":"answer"}),
    ]).unwrap();
    (dir, manager)
}
fn claim(manager: &Manager, policy: serde_json::Value) -> (String, String) {
    match manager.claim_compaction("s", policy, "op").unwrap() {
        CompactionClaim::New { key, input } => (key, input),
        _ => panic!("new operation expected"),
    }
}

/// Finish/fail can still meet a receipt written by an older Agent before the
/// session is admitted again (admission is what migrates it). Restore exactly
/// that on-disk state instead of calling the migration entry point first.
fn restore_legacy_layout(manager: &Manager) {
    let store = manager.storage().unwrap();
    store
        .db
        .call(|db| {
            db.execute("DELETE FROM session_formats WHERE session_id='s'", [])?;
            db.execute("DELETE FROM history_index_state WHERE session_id='s'", [])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(store.storage_format("s").unwrap(), 1);
}

fn seed_legacy_operation(manager: &Manager, key: &str, input: &str, state: &str) {
    let (key, input, state) = (key.to_owned(), input.to_owned(), state.to_owned());
    manager
        .storage()
        .unwrap()
        .db
        .call(move |db| {
            db.execute(
                "INSERT INTO compaction_operations(session_id,input_key,input_digest,operation_id,state) VALUES ('s',?1,?2,'legacy-op',?3)",
                rusqlite::params![key, input, state],
            )?;
            Ok(())
        })
        .unwrap();
}

fn legacy_operation_state(manager: &Manager, key: &str) -> (String, Option<String>) {
    let key = key.to_owned();
    manager
        .storage()
        .unwrap()
        .db
        .call(move |db| {
            Ok(db.query_row(
                "SELECT state,result_json FROM compaction_operations WHERE session_id='s' AND input_key=?1",
                [key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .unwrap()
}

fn checkpoint() -> crate::compaction::ContextCheckpoint {
    serde_json::from_value(json!({"entry_id":"cp-entry","checkpoint_id":"cp","covered_from_entry_id":"u","cutoff_entry_id":"a",
        "summary":[{"type":"text","text":"summary"}],"protected_entry_ids":["u"],"tokens_before":100,"tokens_after":10,
        "trigger":"manual","algorithm_version":"semantic-s2-v1","model":"m","context_window":128000,"created_at":"2026-01-01T00:00:02Z"})).unwrap()
}
#[test]
fn checkpoint_and_receipt_are_atomic_and_survive_manager_restart() {
    let (dir, manager) = fixture();
    let policy = json!({"model":"m","instructions":"x"});
    let (key, input) = claim(&manager, policy.clone());
    let cp = checkpoint();
    let receipt =
        json!({"checkpoint":cp,"result":{"checkpointId":"cp","tokensBefore":100,"tokensAfter":10}});
    manager
        .finish_compaction(
            "s",
            &key,
            &input,
            Some(checkpoint_to_entry(&cp)),
            receipt.clone(),
        )
        .unwrap();
    manager
        .finish_compaction("s", &key, &input, Some(checkpoint_to_entry(&cp)), receipt)
        .unwrap();
    drop(manager);
    let manager = Manager::new(dir.path().to_owned());
    match manager
        .claim_compaction("s", json!({"instructions":"x","model":"m"}), "retry")
        .unwrap()
    {
        CompactionClaim::Cached {
            value,
            operation_id,
        } => {
            assert_eq!(operation_id, "op");
            assert_eq!(value["result"]["checkpointId"], "cp");
        }
        _ => panic!("cached result expected"),
    }
    assert_eq!(
        manager
            .load("s")
            .unwrap()
            .entries
            .iter()
            .filter(|e| e.entry_type == ENTRY_TYPE_COMPACTION)
            .count(),
        1
    );
    // Session metadata and an additional checkpoint must not change input identity.
    manager
        .storage()
        .unwrap()
        .db
        .call(|db| {
            db.execute(
                "UPDATE sessions SET current_metadata_json=?1 WHERE id='s'",
                [r#"{"tokens_in":999}"#],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        manager.claim_compaction("s", policy, "again").unwrap(),
        CompactionClaim::Cached { .. }
    ));
}
#[test]
fn interrupted_claim_is_not_reexecuted_and_scope_is_exact() {
    let (dir, manager) = fixture();
    claim(&manager, json!({"policy":1}));
    drop(manager);
    let manager = Manager::new(dir.path().to_owned());
    assert!(manager
        .claim_compaction("s", json!({"policy":1}), "retry")
        .err()
        .unwrap()
        .to_string()
        .contains("compaction_indeterminate"));
    assert!(matches!(
        manager
            .claim_compaction("s", json!({"policy":2}), "changed")
            .unwrap(),
        CompactionClaim::New { .. }
    ));
}
#[test]
fn content_and_parameters_invalidate_but_failed_attempt_is_replayed() {
    let (_dir, manager) = fixture();
    let (key, _) = claim(&manager, json!({"model":"a"}));
    manager
        .fail_compaction("s", &key, "provider failed")
        .unwrap();
    assert!(manager
        .claim_compaction("s", json!({"model":"a"}), "retry")
        .err()
        .unwrap()
        .to_string()
        .contains("compaction_previous_failed"));
    manager
        .append_entries(
            "s",
            &[SessionEntry::new_user("user", json!("new directive"))],
        )
        .unwrap();
    assert!(matches!(
        manager
            .claim_compaction("s", json!({"model":"a"}), "new")
            .unwrap(),
        CompactionClaim::New { .. }
    ));
}
#[test]
fn input_change_prevents_checkpoint_commit_and_delete_cascades_receipts() {
    let (_dir, manager) = fixture();
    let (key, input) = claim(&manager, json!({}));
    manager
        .append_entries("s", &[SessionEntry::new_user("user", json!("new"))])
        .unwrap();
    assert!(manager
        .finish_compaction(
            "s",
            &key,
            &input,
            Some(checkpoint_to_entry(&checkpoint())),
            json!({})
        )
        .is_err());
    assert!(manager
        .load("s")
        .unwrap()
        .entries
        .iter()
        .all(|e| e.entry_type != ENTRY_TYPE_COMPACTION));
    manager.storage().unwrap().delete("s").unwrap();
    let count = manager
        .storage()
        .unwrap()
        .db
        .call(|db| {
            Ok(
                db.query_row("SELECT count(*) FROM compaction_operations", [], |r| {
                    r.get::<_, i64>(0)
                })?,
            )
        })
        .unwrap();
    assert_eq!(count, 0);
}

/// A receipt left by an older Agent still hashes every input entry before its
/// checkpoint may commit. A different digest is refused without changing the
/// started row; a non-started row is likewise not a pending commit.
#[test]
fn legacy_finish_refuses_changed_input_and_a_non_pending_receipt() {
    let (_dir, manager) = fixture();
    restore_legacy_layout(&manager);
    seed_legacy_operation(&manager, "legacy-changed", "original", "started");

    let error = manager
        .finish_compaction("s", "legacy-changed", "changed", None, json!({}))
        .unwrap_err();
    assert!(error.to_string().contains("compaction_input_changed"));
    assert_eq!(
        legacy_operation_state(&manager, "legacy-changed").0,
        "started"
    );

    manager
        .storage()
        .unwrap()
        .db
        .call(|db| {
            db.execute(
                "UPDATE compaction_operations SET state='failed' WHERE session_id='s' AND input_key='legacy-changed'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let error = manager
        .finish_compaction("s", "legacy-changed", "changed", None, json!({}))
        .unwrap_err();
    assert!(error.to_string().contains("not pending"));
}

/// Session-info does not feed the input digest, so an empty conversational
/// history has SHA-256's empty digest. The legacy commit inserts the checkpoint
/// and completes the receipt together; its replay is an idempotent no-op.
#[test]
fn legacy_finish_commits_entry_and_receipt_then_replays_without_duplicating() {
    const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::new(dir.path().to_owned());
    manager.storage().unwrap().replace(
        "s",
        vec![json!({"id":"info","type":"session_info","timestamp":"2026-01-01T00:00:00Z","content":{"model":"m"}})],
    ).unwrap();
    restore_legacy_layout(&manager);
    seed_legacy_operation(&manager, "legacy-empty", EMPTY_SHA256, "started");
    let entry = SessionEntry::new_user("user", json!("committed checkpoint"));

    manager
        .finish_compaction(
            "s",
            "legacy-empty",
            EMPTY_SHA256,
            Some(entry),
            json!({"checkpointId":"legacy-cp"}),
        )
        .unwrap();
    manager
        .finish_compaction(
            "s",
            "legacy-empty",
            EMPTY_SHA256,
            None,
            json!({"checkpointId":"ignored-replay"}),
        )
        .unwrap();

    let (state, receipt) = legacy_operation_state(&manager, "legacy-empty");
    assert_eq!(state, "completed");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&receipt.unwrap()).unwrap()["checkpointId"],
        "legacy-cp"
    );
    assert_eq!(
        manager
            .load("s")
            .unwrap()
            .entries
            .iter()
            .filter(|entry| entry.entry_type == ENTRY_TYPE_USER)
            .count(),
        1
    );
}

/// Failure completion uses the same legacy receipt table and records the
/// provider's reason without resurrecting or deleting the operation.
#[test]
fn legacy_fail_marks_the_started_receipt_failed() {
    let (_dir, manager) = fixture();
    restore_legacy_layout(&manager);
    seed_legacy_operation(&manager, "legacy-failed", "input", "started");

    manager
        .fail_compaction("s", "legacy-failed", "provider failed")
        .unwrap();

    let (state, receipt) = legacy_operation_state(&manager, "legacy-failed");
    assert_eq!(state, "failed");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&receipt.unwrap()).unwrap()["error"],
        "provider failed"
    );
}

/// A conversation imported before the segmented store (`format` 1) must never
/// receive a receipt in the pre-segmented tables: `claim_compaction` asks
/// `ensure_execution_allowed` first, and that call migrates the session, so the
/// receipt branch below it always sees `FORMAT_VERSION`. This asserts the
/// mechanism (the format flips across the claim) rather than the dead branch.
#[test]
fn claiming_a_legacy_session_converts_it_before_choosing_a_receipt_store() {
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::new(dir.path().to_owned());
    let store = manager.storage().unwrap();
    store.bind_legacy_events("legacy-compaction").unwrap();
    store
        .replace(
            "legacy-compaction",
            vec![
                json!({"id":"u","type":"user","role":"user","timestamp":"2026-01-01T00:00:00Z","content":[{"type":"text","text":"requirement"}]}),
                json!({"id":"a","type":"assistant","role":"assistant","timestamp":"2026-01-01T00:00:01Z","content":[{"type":"text","text":"answer"}]}),
            ],
        )
        .unwrap();
    store
        .db
        .call(|db| {
            db.execute(
                "DELETE FROM session_formats WHERE session_id=?1",
                ["legacy-compaction"],
            )?;
            db.execute(
                "DELETE FROM history_index_state WHERE session_id=?1",
                ["legacy-compaction"],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store.storage_format("legacy-compaction").unwrap(),
        1,
        "the fixture must start on the imported layout"
    );
    assert!(matches!(
        manager
            .claim_compaction("legacy-compaction", json!({"model":"m"}), "op")
            .unwrap(),
        CompactionClaim::New { .. }
    ));
    assert_eq!(
        manager
            .storage()
            .unwrap()
            .storage_format("legacy-compaction")
            .unwrap(),
        2,
        "claiming is also the migration point, so no receipt reached the old tables"
    );
}
