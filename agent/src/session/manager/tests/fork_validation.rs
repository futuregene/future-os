use super::*;
use crate::session::{ForkPoint, ForkRequest};

fn request(request_id: &str, parent: &str) -> ForkRequest {
    ForkRequest {
        request_id: request_id.to_string(),
        parent_session_id: parent.to_string(),
        point: ForkPoint::LatestSettled,
        created_by: "test".to_string(),
        creator_id: String::new(),
    }
}

#[test]
fn a_fork_request_needs_its_own_id_and_a_parent_session() {
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::new(dir.path().join("sessions"));
    let error = manager
        .create_fork(request("   ", "parent"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("fork request id is required"), "{error}");
    let error = manager
        .create_fork(request("request", " "))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("fork parent session id is required"),
        "{error}"
    );
}

/// Forking a session an older agent wrote copies its history intact, and the
/// copy itself is compact even when the parent was not.
///
/// The parent does get materialized — by the fork *entry*, not by the copy:
/// `create_fork` prepares its parent (`prepare_canonical`) before it decides
/// which source to read, so a legacy parent is already canonical here. That is
/// also why the legacy fork source in `fork.rs` cannot be reached through this
/// entry (see `docs/testing/coverage-waivers-2026-11/agent.md`, round 5).
#[test]
fn a_legacy_parent_is_copied_intact_and_materialized_by_the_fork_entry() {
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::new(dir.path().join("sessions"));
    // More than one 64-record page, so the legacy reader has to advance.
    super::legacy_state::legacy_session(&manager, "legacy-parent", 70);
    let store = manager.storage().unwrap();
    fn read_format(store: &crate::session::sqlite_store::SqliteStore, id: &str) -> i64 {
        let id = id.to_owned();
        store
            .db
            .read(move |db| crate::session::content::format(db, &id))
            .unwrap()
    }
    assert_eq!(
        read_format(store, "legacy-parent"),
        1,
        "the fixture must actually be a legacy session"
    );

    let mut cut = request("fork-legacy", "legacy-parent");
    cut.point = ForkPoint::ThroughEntry("m-69".into());
    let first = manager.create_fork(cut.clone()).unwrap();
    assert!(
        first.created,
        "a new fork reports that it created its child"
    );
    assert_ne!(first.session.id, "legacy-parent");

    let child_texts = first
        .session
        .entries
        .iter()
        .filter(|entry| entry.entry_type == "user")
        .map(|entry| {
            entry
                .content
                .as_ref()
                .and_then(|content| content.get(0))
                .and_then(|block| block["text"].as_str())
                .unwrap_or_default()
                .to_owned()
        })
        .collect::<Vec<_>>();
    let expected = (0..70)
        .map(|index| format!("message {index}"))
        .collect::<Vec<_>>();
    assert_eq!(
        child_texts, expected,
        "every copied message keeps its text, in order, across the whole parent"
    );
    assert_ne!(
        read_format(store, &first.session.id),
        1,
        "a new fork is written in the compact format, not the legacy one"
    );

    // The parent is untouched: still legacy, still its own entries.
    assert_eq!(
        read_format(store, "legacy-parent"),
        2,
        "the fork entry prepares its parent first, which materializes a legacy one"
    );
    assert_eq!(
        manager.load("legacy-parent").unwrap().entries.len(),
        71,
        "forking must not write into its parent (one info entry plus 70 messages)"
    );

    // Repeating the same request adopts the child it already created.
    let again = manager.create_fork(cut).unwrap();
    assert!(
        !again.created,
        "a repeated request must not fork the parent a second time"
    );
    assert_eq!(
        again.session.id, first.session.id,
        "a repeated request must answer the same child"
    );

    // The same request id with different parameters is refused rather than
    // silently pointed at the child of the other request.
    let error = manager
        .create_fork(request("fork-legacy", "some-other-parent"))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("already used with different parameters"),
        "{error}"
    );

    // And a parent that does not exist is named as such.
    let error = manager
        .create_fork(request("fork-missing", "no-such-session"))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Session not found on disk"),
        "a missing parent must be reported, got {error}"
    );
}
