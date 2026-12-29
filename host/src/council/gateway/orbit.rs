//! The orbit is a list of openable conversations, not a scheduler queue.
//! Do not change session status: control, delivery and approvals still need the
//! actual child/run identity even when the orbit links to its parent instead.
use super::{client, control, key_ok, store, Result, State};
use futures::{stream, StreamExt};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

fn live(state: &State, run: &str) -> bool {
    state.is_streaming
        && state.active_run.as_ref().is_some_and(|active| {
            active.run_id == run && matches!(active.state.as_str(), "starting" | "running")
        })
        && state.requested_run.is_none()
        && state.interrupted_run.is_none()
        && state.pending_approvals.is_empty()
        && state.event_journal_error.is_none()
}

// Only follow the authenticated Agent's parent relationship. Never guess by
// title or workspace. Missing, cyclic and ambiguous roots aren't shortcuts.
fn root<'a>(mut id: &'a str, parents: &'a HashMap<String, String>) -> Option<&'a str> {
    for _ in 0..=parents.len() {
        match parents.get(id) {
            Some(parent) => id = parent,
            None => return Some(id),
        }
    }
    None
}

async fn confirmed(id: &str, run: &str, parent: Option<&str>) -> Result<bool> {
    let mut agent = client().await?;
    let (_, current) = control::inspect(&mut agent, id, run).await?;
    Ok(live(&current, run) && current.parent_session_id.as_deref() == parent)
}

/// A failed probe cannot turn into a stale planet or an all-clear. Bound
/// the whole pass independently of the normal workspace snapshot.
pub(in crate::council) async fn collect(rows: &mut [Value], local: bool) -> (Vec<String>, bool) {
    let mut parents = HashMap::new();
    for row in rows.iter_mut() {
        if let Some(Value::String(parent)) =
            row.as_object_mut().and_then(|v| v.remove("_orbitParent"))
        {
            parents.insert(row["id"].as_str().unwrap_or_default().to_owned(), parent);
        }
    }
    let mut incomplete = false;
    let mut ids = HashSet::new();
    let mut duplicate = HashSet::new();
    for row in rows.iter() {
        if let Some(id) = row["id"].as_str().filter(|id| key_ok(id)) {
            if !ids.insert(id) {
                duplicate.insert(id);
            }
        }
    }
    let mut active = Vec::new();
    for row in rows.iter().filter(|s| s["status"] == "running") {
        let Some(id) = row["id"]
            .as_str()
            .filter(|id| ids.contains(id) && !duplicate.contains(id))
        else {
            incomplete = true;
            continue;
        };
        // Compaction on its own and a stale streaming bit are not runs.
        let Some(run) = row["runId"].as_str().filter(|run| key_ok(run)) else {
            continue;
        };
        let Some(owner) =
            root(id, &parents).filter(|id| ids.contains(id) && !duplicate.contains(id))
        else {
            incomplete = true;
            continue;
        };
        active.push((
            id.to_owned(),
            run.to_owned(),
            owner.to_owned(),
            parents.get(id).cloned(),
        ));
    }
    let mut visible = HashSet::new();
    let mut pending = stream::iter(active)
        .map(|(id, run, owner, parent)| async move {
            (owner, confirmed(&id, &run, parent.as_deref()).await)
        })
        .buffer_unordered(4);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        match tokio::time::timeout_at(deadline, pending.next()).await {
            Ok(Some((owner, Ok(true)))) => {
                visible.insert(owner);
            }
            Ok(Some((_, Ok(false)))) => (),
            Ok(Some((_, Err(_)))) => incomplete = true,
            Ok(None) => break,
            Err(_) => {
                incomplete = true;
                break;
            }
        }
    }
    let mut result = Vec::new();
    for row in rows.iter() {
        let Some(id) = row["id"].as_str().filter(|id| visible.remove(*id)) else {
            continue;
        };
        // Local navigation uses a stored thread; remote readers open by
        // Agent session ID and don't need a GUI mirror on a headless host.
        if local {
            match store::find_thread_by_agent_session(id) {
                Ok(Some(thread))
                    if thread.status == "active"
                        && !thread.readonly
                        && thread.archived_at.is_none()
                        && thread.deleted_at.is_none() => {}
                Ok(_) => continue,
                Err(_) => {
                    incomplete = true;
                    continue;
                }
            }
        }
        result.push(id.to_owned());
    }
    (result, incomplete)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::agent::{
        get_state_payload, mock_agent, seed_thread, seed_workspace, TestHome,
    };
    use serde_json::json;

    fn running() -> Value {
        let mut state = get_state_payload("s", true);
        state["activeRun"] = json!({"runId":"r", "state":"running"});
        state
    }

    #[test]
    fn only_the_current_streaming_run_is_live() {
        let matches = |v: Value| live(&serde_json::from_value(v).unwrap(), "r");
        assert!(matches(running()));
        for (k, v) in [
            ("isStreaming", json!(false)),
            ("activeRun", json!(null)),
            ("activeRun", json!({"runId":"r", "state":"finalizing"})),
            ("activeRun", json!({"runId":"other", "state":"running"})),
            ("pendingApprovals", json!([{}])),
            ("requestedRun", json!({"runId":"r", "status":"cancelled"})),
            ("requestedRun", json!({"runId":"r", "status":"completed"})),
        ] {
            let mut value = running();
            value[k] = v;
            assert!(!matches(value), "{k}");
        }
    }

    #[tokio::test]
    async fn children_use_one_openable_parent_and_no_placeholder_planets() {
        let home = TestHome::new("council-running-roots");
        let mock = mock_agent();
        mock.default_data(
            "get_session_presence",
            json!({"databaseId":"db", "restoreGeneration":"gen",
            "sessions":[{"sessionId":"s", "status":"present", "revision":7}]}),
        );
        let mut state = running();
        state["parentSessionId"] = json!("book");
        mock.default_data("get_state", state);
        let rows = || {
            [
                json!({"id":"book","status":"completed"}),
                json!({"id":"s","status":"running","runId":"r","_orbitParent":"book"}),
                json!({"id":"compaction","status":"running"}),
            ]
        };
        assert_eq!(collect(&mut rows(), true).await, (vec![], false));
        let workspace = seed_workspace(home.path(), "books");
        let thread = seed_thread(&workspace.id, Some("book"));
        let mut current = rows();
        assert_eq!(
            collect(&mut current, true).await,
            (vec![String::from("book")], false)
        );
        assert!(current.iter().all(|s| s.get("_orbitParent").is_none()));
        crate::store::archive_thread(&thread.id).unwrap();
        assert_eq!(collect(&mut rows(), true).await, (vec![], false));
        let mut cycle = rows();
        cycle[0]["_orbitParent"] = json!("s");
        assert_eq!(collect(&mut cycle, false).await, (vec![], true));
        assert!(mock.requests_of("prompt").is_empty());
    }
}
