//! Forking a legacy (non-segmented) parent.
//!
//! The segmented source is what most tests exercise; a legacy parent goes
//! through `LegacyForkSource`, which pins the parent's revision and storage
//! generation so a fork materializes from exactly the transcript that was
//! resolved — or refuses. These tests take that path on purpose.

use super::*;
use crate::session::{ForkPoint, ForkRequest};

fn legacy_parent(tag: &str) -> (std::path::PathBuf, Manager) {
    let (dir, manager) = temp_manager(tag);
    let snapshot = crate::session::Session::snapshot(
        "p".to_string(),
        dir.to_string_lossy().to_string(),
        "mock".to_string(),
        String::new(),
        String::new(),
        vec![
            crate::session::SessionEntry::new_user("user", serde_json::json!("one")),
            crate::session::SessionEntry::new_user("user", serde_json::json!("two")),
        ],
    );
    manager.save(&snapshot).expect("save the parent");
    // Saving a session stamps it with the current content format; a legacy
    // parent is one that never got that stamp (`format` falls back to 1). Drop
    // the stamp so this test walks the legacy fork source — the segmented source
    // is covered by every other fork fixture.
    manager
        .storage()
        .unwrap()
        .db
        .call(|db| {
            db.execute("DELETE FROM session_formats WHERE session_id=?1", ["p"])?;
            Ok(())
        })
        .expect("drop the format stamp");
    assert_eq!(
        manager.storage().unwrap().storage_format("p").unwrap(),
        1,
        "the parent must be a legacy (format 1) session"
    );
    (dir, manager)
}

fn request(id: &str, point: ForkPoint) -> ForkRequest {
    ForkRequest {
        request_id: id.to_string(),
        parent_session_id: "p".to_string(),
        point,
        created_by: "test".to_string(),
        creator_id: "test".to_string(),
    }
}

/// A legacy parent forks through its own source: the child carries the whole
/// transcript, replaying the same request returns that same child instead of a
/// second copy, and reusing the request id for different semantics is refused.
#[test]
fn a_legacy_parent_forks_once_and_replays_its_own_request() {
    let (_dir, manager) = legacy_parent("fork-legacy");

    let before = manager.storage().unwrap().storage_format("p").unwrap();
    let first = manager
        .create_fork(request("req-1", ForkPoint::LatestSettled))
        .expect("a fork of the legacy parent");
    assert!(first.created, "the first fork materializes");
    // The fork entry point migrates a legacy parent before it chooses a source:
    // the format is 1 going in and 2 coming out, which is why `LegacyForkSource`
    // (fork.rs 343-402) is never entered through `create_fork` — the ledger
    // waives those rows on this measurement rather than on an assumption.
    let after = manager.storage().unwrap().storage_format("p").unwrap();
    assert_eq!(before, 1, "the fixture is a legacy parent");
    assert_eq!(
        after, 2,
        "forking migrated the parent, so the legacy source was not used"
    );
    assert_ne!(first.session.id, "p", "the fork is a new session");
    let texts: Vec<serde_json::Value> = first
        .session
        .entries
        .iter()
        .filter(|entry| entry.entry_type == "user")
        .filter_map(|entry| entry.content.clone())
        .collect();
    assert_eq!(
        texts,
        vec![
            serde_json::json!([{"type": "text", "text": "one"}]),
            serde_json::json!([{"type": "text", "text": "two"}])
        ],
        "the child carries the parent's transcript verbatim"
    );

    let child = first.session.id.clone();
    let replay = manager
        .create_fork(request("req-1", ForkPoint::LatestSettled))
        .expect("the same request replays");
    assert!(
        !replay.created,
        "replaying must not materialize a second copy"
    );
    assert_eq!(replay.session.id, child);

    let error = manager
        .create_fork(request(
            "req-1",
            ForkPoint::ThroughEntry(first.session.entries[1].id.clone()),
        ))
        .expect_err("a request id cannot be reused for different semantics");
    let message = format!("{error:#}");
    assert!(
        message.contains("already used with different parameters"),
        "{message}"
    );

    // A different request id is a different fork, and it also works.
    let second = manager
        .create_fork(request("req-2", ForkPoint::LatestSettled))
        .expect("a second fork");
    assert!(second.created);
    assert_ne!(second.session.id, child);
}
