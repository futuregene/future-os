//! The content-addressed compaction receipt machine.
//!
//! A claim is the only thing that may start a model call, so its three answers
//! are the contract: `New` (nothing was attempted before), `Cached` (a durable
//! receipt exists and is still valid), and an error that refuses to repeat work
//! whose outcome is unknown. The tests below walk that contract on a legacy
//! (non-segmented) session, which is the branch that keeps its own
//! `compaction_operations` rows.

use super::*;
use crate::session::compaction_ops::CompactionClaim;
use serde_json::json;

fn legacy_session(
    tag: &str,
    entries: Vec<crate::session::SessionEntry>,
) -> (std::path::PathBuf, Manager) {
    let (dir, manager) = temp_manager(tag);
    manager
        .storage()
        .unwrap()
        .bind_legacy_events("s")
        .expect("bind a legacy session");
    let snapshot = crate::session::Session::snapshot(
        "s".to_string(),
        dir.to_string_lossy().to_string(),
        "mock".to_string(),
        String::new(),
        String::new(),
        entries,
    );
    manager.save(&snapshot).expect("save the session");
    (dir, manager)
}

fn user_entry(text: &str) -> crate::session::SessionEntry {
    crate::session::SessionEntry::new_user("user", serde_json::json!(text))
}

/// The first claim starts an operation, a second claim while it is unfinished
/// refuses to repeat it, and once it finishes the same input is served from the
/// receipt with the *original* operation id — the id a client correlates with
/// the run that actually did the work.
#[test]
fn a_claim_is_new_then_indeterminate_then_cached() {
    let (_dir, manager) = legacy_session("compaction-claim", vec![user_entry("hello")]);
    let policy = json!({"budget": 1000});

    let (key, input) = match manager
        .claim_compaction("s", policy.clone(), "operation-1")
        .expect("a first claim")
    {
        CompactionClaim::New { key, input } => (key, input),
        CompactionClaim::Cached { .. } => panic!("nothing has been attempted yet"),
    };
    assert!(!key.is_empty() && !input.is_empty(), "{key} {input}");

    // Started but never finished: the caller must not guess, and must not
    // repeat a model call whose result may already be in flight.
    let error = match manager.claim_compaction("s", policy.clone(), "operation-2") {
        Ok(_) => panic!("an unfinished operation cannot be re-claimed"),
        Err(error) => error,
    };
    let message = format!("{error:#}");
    assert!(message.contains("compaction_indeterminate"), "{message}");
    assert!(message.contains("operation-1"), "{message}");

    manager
        .finish_compaction("s", &key, &input, None, json!({"receipt": "kept"}))
        .expect("a receipt");

    match manager
        .claim_compaction("s", policy, "operation-3")
        .expect("the receipt is durable")
    {
        CompactionClaim::Cached {
            value,
            operation_id,
        } => {
            assert_eq!(operation_id, "operation-1");
            assert_eq!(value["receipt"], "kept");
        }
        CompactionClaim::New { .. } => panic!("the receipt should have been reused"),
    }
}

/// A failed operation is reported with its own reason, and a receipt that was
/// claimed under a different history is refused rather than applied to the
/// history that exists now.
#[test]
fn a_failed_operation_is_reported_and_a_changed_history_invalidates_the_receipt() {
    let (_dir, manager) = legacy_session("compaction-fail", vec![user_entry("hello")]);

    // Only the key reaches `fail_compaction`; the input digest is what
    // `finish_compaction` verifies, and this operation never finishes.
    let (key, _input) = match manager
        .claim_compaction("s", json!({}), "operation-fail")
        .expect("a first claim")
    {
        CompactionClaim::New { key, input } => (key, input),
        CompactionClaim::Cached { .. } => panic!("nothing has been attempted yet"),
    };
    manager
        .fail_compaction("s", &key, "the provider rejected the request")
        .expect("a failed receipt");
    let error = match manager.claim_compaction("s", json!({}), "operation-again") {
        Ok(_) => panic!("a failed operation stays failed"),
        Err(error) => error,
    };
    let message = format!("{error:#}");
    assert!(message.contains("compaction_previous_failed"), "{message}");
    assert!(
        message.contains("the provider rejected the request"),
        "{message}"
    );

    // A second session shows the other refusal: the receipt was prepared from a
    // history that has since changed, so it cannot be committed against this one.
    let (_other_dir, other) = legacy_session("compaction-changed", vec![user_entry("before")]);
    let (key, input) = match other
        .claim_compaction("s", json!({}), "operation-changed")
        .expect("a first claim")
    {
        CompactionClaim::New { key, input } => (key, input),
        CompactionClaim::Cached { .. } => panic!("nothing has been attempted yet"),
    };
    other
        .append_entries("s", &[user_entry("after")])
        .expect("append to the history");
    let error = other
        .finish_compaction("s", &key, &input, None, json!({}))
        .expect_err("the history moved under the receipt");
    let message = format!("{error:#}");
    assert!(message.contains("compaction_input_changed"), "{message}");
}

/// The two entry points that can be called with nothing to act on: a session
/// that does not exist and a receipt that is not pending.
#[test]
fn claiming_an_unknown_session_and_finishing_nothing_are_refused() {
    let (_dir, manager) = legacy_session("compaction-unknown", vec![user_entry("hello")]);

    let error = match manager.claim_compaction("no-such-session", json!({}), "operation-x") {
        Ok(_) => panic!("an unknown session cannot be claimed"),
        Err(error) => error,
    };
    let message = format!("{error:#}");
    assert!(
        message.contains("session does not exist") || message.contains("not found"),
        "{message}"
    );

    let error = manager
        .finish_compaction("s", "no-such-key", "no-such-input", None, json!({}))
        .expect_err("there is no receipt to finish");
    let message = format!("{error:#}");
    assert!(
        message.contains("not pending") || message.contains("Query returned no rows"),
        "{message}"
    );
}

/// The receipt key is content-addressed: the same value hashes the same whatever
/// order its keys arrived in, and any change to the value changes the key. That
/// is what makes a replayed claim recognisable without storing the input.
#[test]
fn compaction_hashes_are_canonical_and_change_with_the_value() {
    let ordered = serde_json::json!({"a": 1, "b": {"c": [1, 2]}});
    let shuffled = serde_json::json!({"b": {"c": [1, 2]}, "a": 1});
    let first = crate::session::compaction_ops::canonical_hash(&ordered).expect("a digest");
    let second = crate::session::compaction_ops::canonical_hash(&shuffled).expect("a digest");
    assert_eq!(first, second, "key order must not change the key");
    assert_eq!(first.len(), 64, "sha256 in hex: {first}");

    let changed = crate::session::compaction_ops::canonical_hash(
        &serde_json::json!({"a": 1, "b": {"c": [1, 3]}}),
    )
    .expect("a digest");
    assert_ne!(first, changed, "a changed value must change the key");
}

/// A compaction whose process died before it committed anything leaves a
/// `started` row. On a pre-canonical conversation that row also held the
/// history conversion forever (the conversion refuses while a compaction reads
/// as in flight), so the conversation could not be opened or read again on any
/// later start. The startup pass keeps the receipt and marks it failed: no
/// result was ever committed, and the next claim refuses honestly instead of
/// repeating a model call whose outcome is unknown.
#[test]
fn a_compaction_abandoned_by_a_dead_process_stops_blocking_the_conversation() {
    let (_dir, manager) = legacy_session("compaction-abandoned", vec![user_entry("hello")]);
    let store = manager.storage().unwrap().clone();
    assert_eq!(
        store.storage_format("s").unwrap(),
        1,
        "a legacy conversation"
    );
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT INTO compaction_operations(session_id,input_key,input_digest,operation_id,state) VALUES ('s','key','digest','operation-1','started')",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    let error = manager.load("s").unwrap_err().to_string();
    assert!(
        error.contains("busy or requires recovery"),
        "expected the reported wedge, got: {error}"
    );

    manager.settle_abandoned_work_on_start().unwrap();

    // Readable again, converted, and the prompt is still there.
    let loaded = manager.load("s").unwrap();
    assert_eq!(store.storage_format("s").unwrap(), 2);
    assert!(loaded
        .entries
        .iter()
        .any(|entry| serde_json::to_string(&entry.content)
            .unwrap_or_default()
            .contains("hello")));
    let receipt: (String, String) = store
        .db
        .read(|db| {
            Ok(db.query_row(
                "SELECT state,result_json FROM compaction_operations WHERE session_id='s' AND input_key='key'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .unwrap();
    assert_eq!(
        receipt.0, "failed",
        "an abandoned claim is never left pending"
    );
    assert!(
        receipt.1.contains("interrupted by a restart"),
        "the receipt says why: {}",
        receipt.1
    );
}
