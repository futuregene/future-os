use future_remote_protocol::IncomingCmd;
use future_remote_server::services::ReplySink;
use serde_json::{json, Value};

use super::reply;

pub(super) async fn execute(cmd: &IncomingCmd, sink: &dyn ReplySink) {
    match cmd.cmd_type.as_str() {
        // A pull, not a tick: a plain read is served from the snapshot the
        // publisher's last tick computed when it is under a second old (see
        // `sessions_catalog_cached`), while a pull that names a `limit` is one
        // page of the newest-first stream — what a reader behind a window asks
        // for when it wants the rest of the list.
        "list_sessions" => {
            let cursor = cmd.cursor.trim();
            // The pairing this command arrived on, stamped by the server at
            // dispatch. It is the catalogue snapshot's cache key, and the
            // publisher writes that cache under the same pairing — a key that is
            // always empty here can never match it, so this read would be a
            // whole store read every time the tick had just done one.
            let pair_id = cmd.pair_id.as_str();
            let read = if cmd.limit > 0 {
                crate::remote_host::catalog::sessions_catalog_window(
                    pair_id,
                    (!cursor.is_empty()).then_some(cursor),
                    cmd.limit,
                )
            } else {
                crate::remote_host::catalog::sessions_catalog_cached(pair_id)
            };
            match read.map(|catalog| (catalog.payload, catalog.signature)) {
                Some((payload, _)) => reply(sink, true, payload, None).await,
                None => reply(sink, false, Value::Null, Some("catalog_unavailable")).await,
            }
        }
        "list_workspaces" => match crate::remote_host::catalog::workspaces_cached() {
            Some((payload, _)) => reply(sink, true, payload, None).await,
            None => reply(sink, false, Value::Null, Some("catalog_unavailable")).await,
        },
        "generate_session_title" => {
            match crate::agent_bridge::generate_session_title(
                cmd.session_id.clone(),
                cmd.mode.clone(),
            )
            .await
            {
                Ok(data) => reply(sink, true, data, None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "set_session_name" => {
            match crate::agent_bridge::rename_session(cmd.session_id.clone(), cmd.name.clone())
                .await
            {
                Ok(()) => {
                    if let Ok(Some(thread)) =
                        crate::store::find_thread_by_agent_session(&cmd.session_id)
                    {
                        crate::emit_remote_activity(&thread.id);
                    }
                    reply(sink, true, json!({}), None).await
                }
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "set_session_pinned" => {
            match crate::store::pin_thread(crate::store::PinThreadInput {
                thread_id: cmd.thread_id.clone(),
                pinned: cmd.pinned,
            }) {
                Ok(_) => {
                    crate::emit_remote_activity(&cmd.thread_id);
                    reply(sink, true, json!({}), None).await
                }
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        // The reader declined a choice card: clear the conversation's "waiting on
        // your choice" mark and send the model nothing
        // (`docs/design/choice-cards.zh-CN.md` §5.9.4). Addressed by the thread id
        // where the caller has one — this machine's own list, and a paired
        // desktop's merged list — and by the session id from a phone, exactly like
        // the other session-scoped mutations above.
        //
        // `dismissed: false` is a success: a conversation whose reply offered no
        // card (or whose question is already answered) has nothing to clear, and
        // the reader's intent — stop asking — holds either way.
        "dismiss_choice" => {
            let thread_id = if !cmd.thread_id.trim().is_empty() {
                Some(cmd.thread_id.clone())
            } else {
                match crate::store::find_thread_by_agent_session(cmd.session_id.trim()) {
                    Ok(found) => found.map(|thread| thread.id),
                    Err(error) => {
                        reply(sink, false, Value::Null, Some(&error.to_string())).await;
                        return;
                    }
                }
            };
            let Some(thread_id) = thread_id else {
                reply(sink, false, Value::Null, Some("session_not_found")).await;
                return;
            };
            match crate::application::runs::dismiss_thread_choice(thread_id) {
                Ok(dismissed) => reply(sink, true, json!({ "dismissed": dismissed }), None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "fork_session" => {
            let parent_session_id = cmd.session_id.trim();
            let source_entry_id = cmd.source_entry_id.trim();
            let request_id = cmd.id.trim();
            if parent_session_id.is_empty() || source_entry_id.is_empty() {
                reply(
                    sink,
                    false,
                    Value::Null,
                    Some("missing session or source entry"),
                )
                .await;
                return;
            }
            if request_id.is_empty() {
                reply(sink, false, Value::Null, Some("missing request identity")).await;
                return;
            }
            // The phone addresses the parent by its Agent session id, exactly
            // like the other session-scoped mutations; the Desktop's fork path
            // is thread-scoped.
            let parent = match crate::store::find_thread_by_agent_session(parent_session_id) {
                Ok(Some(thread)) => thread,
                Ok(None) => {
                    reply(
                        sink,
                        false,
                        Value::Null,
                        Some("Fork source thread could not be loaded."),
                    )
                    .await;
                    return;
                }
                Err(error) => {
                    reply(sink, false, Value::Null, Some(&error.to_string())).await;
                    return;
                }
            };
            // `cmd.id` doubles as the fork request identity: the Desktop's
            // single-flight cache replays a retried command, and the Agent
            // dedupes a repeated `client_request_id`, so a lost reply can never
            // create a second child branch.
            match crate::agent_bridge::fork_agent_session(&parent.id, source_entry_id, request_id)
                .await
            {
                Ok(new_thread_id) => match crate::store::get_thread(&new_thread_id) {
                    Ok(Some(thread)) => {
                        let new_session_id = thread.agent_session_id.unwrap_or_default();
                        if new_session_id.trim().is_empty() {
                            reply(sink, false, Value::Null, Some("Fork produced no session."))
                                .await;
                            return;
                        }
                        // The child thread is a store write, so the phone's own
                        // catalogue pull converges; these two events tell the
                        // Desktop GUI to re-list and show the conversation.
                        crate::emit_threads_updated();
                        crate::emit_remote_activity(&new_thread_id);
                        reply(
                            sink,
                            true,
                            json!({ "threadId": new_thread_id, "sessionId": new_session_id }),
                            None,
                        )
                        .await;
                    }
                    Ok(None) => {
                        reply(
                            sink,
                            false,
                            Value::Null,
                            Some("Forked thread could not be loaded."),
                        )
                        .await
                    }
                    Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
                },
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        // Shelving a conversation from another machine, the same tree operation
        // the desktop's own Archive performs. Addressed by the host **thread**
        // id, like delete/pin: the session id is not what the store's archive
        // routes take.
        //
        // The streaming set is reconciled here rather than read from this
        // process's observers: a run another client started has no local `runs`
        // row, and an archived `waiting_approval` conversation would hide the
        // request nobody can see. An unreachable Agent answers empty, matching
        // the sidebar's own tolerance.
        "archive_session" => {
            if cmd.thread_id.is_empty() {
                reply(sink, false, Value::Null, Some("missing thread_id")).await;
            } else {
                match crate::application::threads::archive_thread_tree(cmd.thread_id.clone()).await
                {
                    Ok(_) => {
                        // The host's own list and every client's catalogue draw
                        // the row from the store; the first re-lists, the second
                        // is pushed the new snapshot.
                        crate::emit_threads_updated();
                        crate::emit_archive_changed();
                        crate::emit_remote_activity(&cmd.thread_id);
                        reply(sink, true, json!({}), None).await
                    }
                    Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
                }
            }
        }
        "restore_session" => {
            if cmd.thread_id.is_empty() {
                reply(sink, false, Value::Null, Some("missing thread_id")).await;
            } else {
                match crate::store::restore_thread_tree(&cmd.thread_id) {
                    Ok(_) => {
                        crate::emit_threads_updated();
                        crate::emit_archive_changed();
                        crate::emit_remote_activity(&cmd.thread_id);
                        reply(sink, true, json!({}), None).await
                    }
                    Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
                }
            }
        }
        "delete_session" => {
            if cmd.thread_id.is_empty() {
                reply(sink, false, Value::Null, Some("missing thread_id")).await;
            } else {
                // Idempotent: the phone deletes a selection one session at a
                // time, so a child of a parent it already deleted (or a row
                // another client removed in the meantime) is gone, not an
                // error to report back.
                match crate::store::get_thread(&cmd.thread_id) {
                    Ok(None) => reply(sink, true, json!({}), None).await,
                    Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
                    Ok(Some(_)) => {
                        // The desktop deletes a conversation's descendants with
                        // it, exactly like its own GUI delete.
                        match crate::store::delete_thread_tree(&cmd.thread_id, false) {
                            Ok(_) => {
                                // A row deleted from the shelf leaves a heading
                                // behind it, exactly as a restored one does;
                                // see `ArchiveChanged`.
                                crate::emit_archive_changed();
                                crate::emit_remote_activity(&cmd.thread_id);
                                reply(sink, true, json!({}), None).await
                            }
                            Err(error) => {
                                reply(sink, false, Value::Null, Some(&error.to_string())).await
                            }
                        }
                    }
                }
            }
        }
        "create_workspace" => {
            let path = cmd.path.trim();
            if path.is_empty() {
                reply(sink, false, Value::Null, Some("missing path")).await;
                return;
            }
            // The phone types the host path (it has no folder picker for the
            // desktop), so this is exactly the Desktop's own `create_workspace`:
            // the directory must already exist and a path that names an existing
            // workspace reopens that row instead of duplicating it.
            let name = cmd.name.trim();
            let input = crate::store::CreateWorkspaceInput {
                name: (!name.is_empty()).then(|| name.to_string()),
                path: path.to_string(),
                description: None,
                create_directory: Some(false),
            };
            match crate::workspaces::create_workspace(input) {
                Ok(workspace) => {
                    crate::emit_threads_updated();
                    // Answer from the fresh catalogue so the phone's own version
                    // gate applies, and carry the created row so it can select it
                    // without re-deriving the id from its path.
                    match crate::remote_host::catalog::workspaces() {
                        Some((mut payload, _)) => {
                            if let Ok(record) = serde_json::to_value(&workspace) {
                                payload["workspace"] = record;
                            }
                            reply(sink, true, payload, None).await
                        }
                        None => reply(sink, false, Value::Null, Some("catalog_unavailable")).await,
                    }
                }
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "set_workspace_pinned" => {
            if cmd.workspace_id.is_empty() {
                reply(sink, false, Value::Null, Some("missing workspace_id")).await;
            } else {
                match crate::store::pin_workspace(crate::store::PinWorkspaceInput {
                    workspace_id: cmd.workspace_id.clone(),
                    pinned: cmd.pinned,
                }) {
                    Ok(_) => {
                        // This machine's own list orders its workspace groups by
                        // this flag and draws the marker from it, and nothing in
                        // that window made this write — so it is told to re-list,
                        // as it is for a rename made from here. Without it the
                        // group keeps its old place, unmarked, on the machine that
                        // owns the workspace, while the write looks applied
                        // everywhere else (the pinning device's own list, and
                        // every client that reads this catalogue).
                        crate::emit_threads_updated();
                        match crate::remote_host::catalog::workspaces() {
                            Some((payload, _)) => reply(sink, true, payload, None).await,
                            None => {
                                reply(sink, false, Value::Null, Some("catalog_unavailable")).await
                            }
                        }
                    }
                    Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
                }
            }
        }
        "rename_workspace" => {
            // The host's own `rename_workspace`, which is why this is one arm
            // rather than a store call written here: the name rules (trimming,
            // the empty-name refusal, the uniqueness the user sees) belong to the
            // command and must not be restated by a second caller.
            if cmd.workspace_id.is_empty() {
                reply(sink, false, Value::Null, Some("missing workspace_id")).await;
                return;
            }
            let input = crate::store::RenameWorkspaceInput {
                workspace_id: cmd.workspace_id.clone(),
                name: cmd.name.clone(),
            };
            match crate::workspaces::rename_workspace(input) {
                Ok(_) => {
                    // The host's own list draws the same name, so it is told to
                    // re-list — this write came from another machine, and nothing
                    // in this window made it.
                    crate::emit_threads_updated();
                    // The client's merged list re-reads the catalogue either way;
                    // answering with the fresh one means it does not have to.
                    match crate::remote_host::catalog::workspaces() {
                        Some((payload, _)) => reply(sink, true, payload, None).await,
                        None => reply(sink, false, Value::Null, Some("catalog_unavailable")).await,
                    }
                }
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "delete_workspace" => {
            if cmd.workspace_id.is_empty() {
                reply(sink, false, Value::Null, Some("missing workspace_id")).await;
            } else {
                // The list the caller started from decides which half of the
                // workspace goes: a workspace can sit in both lists at once, and
                // the two asks are opposites. An older client sends no scope,
                // which reads as the workspace list — the one it could always
                // answer.
                let scope = crate::store::DeleteScope::parse(&cmd.delete_scope);
                match crate::workspaces::delete_workspace(cmd.workspace_id.clone(), scope).await {
                    Ok(_) => {
                        crate::emit_threads_updated();
                        crate::emit_archive_changed();
                        reply(sink, true, json!({}), None).await
                    }
                    Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
                }
            }
        }
        // Shelve a workspace from another machine: it and its conversations
        // leave the default lists (the host's JOIN filter, not a rewrite of
        // each conversation's status), which is what the catalogue reports as
        // `archived` on both halves. The host's own function is the authority
        // for the running-member refusal and the `kind='user'` rule.
        "archive_workspace" => {
            if cmd.workspace_id.is_empty() {
                reply(sink, false, Value::Null, Some("missing workspace_id")).await;
            } else {
                match crate::workspaces::archive_workspace(cmd.workspace_id.clone()).await {
                    Ok(_) => {
                        crate::emit_threads_updated();
                        crate::emit_archive_changed();
                        reply(sink, true, json!({}), None).await
                    }
                    Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
                }
            }
        }
        "restore_workspace" => {
            if cmd.workspace_id.is_empty() {
                reply(sink, false, Value::Null, Some("missing workspace_id")).await;
            } else {
                match crate::workspaces::restore_workspace(cmd.workspace_id.clone()) {
                    Ok(_) => {
                        // This is the case that made the signal necessary: a
                        // workspace restored from the phone leaves the desktop's
                        // shelf drawing its heading — with no conversations under
                        // it, because restoring moved them off the shelved
                        // streams — until the shelf is re-read.
                        crate::emit_threads_updated();
                        crate::emit_archive_changed();
                        reply(sink, true, json!({}), None).await
                    }
                    Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
                }
            }
        }
        _ => unreachable!("catalog handler received {}", cmd.cmd_type),
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    /// Forking a conversation is the phone's copy of the Desktop's own
    /// `fork_thread`. The parent is addressed by its Agent session id (like the
    /// other session-scoped mutations), the point by the persisted user entry,
    /// and the command's own `id` doubles as the idempotent request identity.
    /// A successful fork answers the new thread + session so the phone can open
    /// it, and the child carries the parent lineage the session list needs.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // mock_agent_lock serializes this family
    async fn fork_session_creates_and_reports_the_child_conversation() {
        let _lock = crate::remote::test_support::mock_agent_lock();
        let _home = crate::remote::test_support::HomeGuard::new("catalog-fork");
        crate::remote::test_support::init_store();
        let agent = crate::remote::test_support::ensure_mock_agent();
        agent.clear_scripts();
        crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "chat".to_string(),
            title: Some("Parent".to_string()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("sess-fork-parent".to_string()),
        })
        .expect("seed the parent conversation");
        agent.script_for(
            "fork",
            "sess-fork-parent",
            true,
            json!({ "sessionId": "sess-fork-child" }),
            "",
        );
        agent.set_session_entries(
            "sess-fork-child",
            json!({ "entries": [
                {
                    "id": "f1", "kind": "user", "role": "user", "createdAtMs": 1000,
                    "runId": "fork-run-1",
                    "blocks": [{ "kind": "text", "text": "question" }],
                },
                {
                    "id": "f2", "kind": "assistant", "role": "assistant", "createdAtMs": 1001,
                    "runId": "fork-run-1",
                    "blocks": [{ "kind": "text", "text": "answer" }],
                },
            ] }),
        );

        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "fork_session".into(),
            id: "fork-request-1".into(),
            session_id: "sess-fork-parent".into(),
            source_entry_id: "f1".into(),
            ..Default::default()
        };
        execute(&cmd, &sink).await;

        let (success, data, error) = sink.last();
        assert!(success, "fork must succeed: {error:?}");
        assert_eq!(data["sessionId"], json!("sess-fork-child"));
        let child_id = data["threadId"].as_str().expect("forked thread id");
        let child = crate::store::get_thread(child_id)
            .expect("get forked thread")
            .expect("forked thread exists");
        assert_eq!(child.agent_session_id.as_deref(), Some("sess-fork-child"));
        assert_eq!(
            child.parent_session_id.as_deref(),
            Some("sess-fork-parent"),
            "the session list needs the fork lineage"
        );
        // The Desktop forked the exact entry the phone pointed at, through the
        // parent session; the Agent (not the Desktop) resolves the turn.
        assert!(agent.served("fork", "sess-fork-parent"));
        let fork_request = agent
            .last_full_request("fork")
            .expect("fork request recorded");
        assert_eq!(fork_request.entry_id, "f1");
        assert_eq!(fork_request.client_request_id, "fork-request-1");
        assert_eq!(fork_request.mode, "through_turn");

        agent.clear_scripts();
    }

    /// Argument validation happens before anything is read or written. An empty
    /// source entry or missing request identity is the phone's own protocol
    /// error, not a store failure, and must not reach the Agent or the store.
    #[tokio::test]
    async fn fork_session_rejects_missing_arguments_before_any_work() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-fork-args");
        crate::remote::test_support::init_store();
        let sink = crate::remote::test_support::RecordingSink::default();

        let mut cmd = IncomingCmd {
            cmd_type: "fork_session".into(),
            id: "request".into(),
            session_id: "sess".into(),
            ..Default::default()
        };
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert!(
            error
                .as_deref()
                .unwrap_or_default()
                .contains("source entry"),
            "got: {error:?}"
        );

        cmd.source_entry_id = "entry".into();
        cmd.id = String::new();
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert!(
            error
                .as_deref()
                .unwrap_or_default()
                .contains("request identity"),
            "got: {error:?}"
        );
    }

    /// A session id the Desktop's store does not own is a real error, not an
    /// implicitly-created empty conversation: forking must target the parent
    /// conversation the phone is actually reading.
    #[tokio::test]
    async fn fork_session_refuses_an_unknown_parent_session() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-fork-ghost");
        crate::remote::test_support::init_store();
        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "fork_session".into(),
            id: "request".into(),
            session_id: "no-such-session".into(),
            source_entry_id: "entry".into(),
            ..Default::default()
        };
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert!(
            error
                .as_deref()
                .unwrap_or_default()
                .contains("could not be loaded"),
            "got: {error:?}"
        );
    }

    /// The catalogue is read *after* a write to answer with the new state. When
    /// that read fails, the write is not reported as applied with a stale list:
    /// the phone is told the catalogue is unavailable, exactly as the pin path
    /// does. The fixture is the same out-of-band row the pin test writes: the
    /// store's own write path cannot produce a row that fails to decode, but a
    /// database from another schema version can.
    #[tokio::test]
    async fn a_created_or_renamed_workspace_is_not_confirmed_from_a_catalogue_we_cannot_read() {
        use crate::remote::test_support::{init_store, raw_store_connection, HomeGuard};
        let _home = HomeGuard::new("catalog-unavailable-after-write");
        init_store();
        let dir = std::env::temp_dir().join(format!(
            "futureos-catalog-write-unreadable-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("make the host directory");
        // The directory the write targets already has a row, so the write's own
        // lookup resolves by path and never has to scan the list — while the
        // undecodable neighbour still makes the catalogue read fail.
        let path =
            crate::store::strip_verbatim_prefix(std::fs::canonicalize(&dir).expect("canonicalize"))
                .display()
                .to_string();
        {
            let conn = raw_store_connection();
            conn.execute_batch(&format!(
                "INSERT INTO workspaces (id, name, kind, path, created_at, updated_at) VALUES
                     ('ws_good', 'Good', 'user', '{path}', 1, 1),
                     ('ws_poison', X'00FF', 'user', '/tmp/poison', 1, 1);"
            ))
            .expect("write the undecodable row");
        }
        assert!(
            crate::store::list_workspaces().is_err(),
            "the fixture must make the workspace list unreadable"
        );

        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "create_workspace".into(),
                path: dir.display().to_string(),
                name: "Handpicked".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _data, error) = sink.last();
        assert!(
            !success,
            "a create must not be confirmed from an unreadable list"
        );
        assert_eq!(error.as_deref(), Some("catalog_unavailable"));

        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "rename_workspace".into(),
                workspace_id: "ws_good".into(),
                name: "Renamed".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _data, error) = sink.last();
        assert!(
            !success,
            "a rename must not be confirmed from an unreadable list"
        );
        assert_eq!(error.as_deref(), Some("catalog_unavailable"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A store that cannot be read at all is the same answer as a store that
    /// cannot be read *again*: the phone is told the catalogue is unavailable
    /// rather than that the fork source does not exist, which would make it
    /// re-map its local conversation to the wrong thread.
    #[tokio::test]
    async fn a_fork_whose_source_lookup_fails_is_not_reported_as_a_missing_source() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-fork-unreadable");
        // No store: every `crate::store::` read fails, which is the state the
        // phone can reach while the desktop is still starting.
        assert!(
            crate::store::find_thread_by_agent_session("sess-fork-parent").is_err(),
            "the fixture must put the parent lookup in a failing state"
        );

        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "fork_session".into(),
                id: "fork-request".into(),
                session_id: "sess-fork-parent".into(),
                source_entry_id: "entry-1".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _data, error) = sink.last();
        assert!(!success, "a fork cannot start from a store we cannot read");
        let error = error.expect("a failed reply carries the reason");
        assert!(
            !error.contains("could not be loaded"),
            "an unreadable store is not a missing conversation: {error}"
        );
        assert!(
            error.contains("no such table"),
            "the store's own fault is surfaced: {error}"
        );
    }

    /// Addressing a choice by session id requires the same store lookup as a
    /// fork. An unreadable store must reach the phone as that failure, not as
    /// `session_not_found`, which would make the client discard a valid row.
    #[tokio::test]
    async fn a_choice_whose_session_lookup_fails_is_not_reported_as_missing() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-choice-unreadable");
        // Deliberately no `init_store()`: the lookup returns SQLite's own error.
        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "dismiss_choice".into(),
                session_id: "sess-choice-unreadable".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;

        let (success, data, error) = sink.only();
        assert!(!success);
        assert_eq!(data, Value::Null);
        let error = error.expect("a failed lookup carries its reason");
        assert!(error.contains("no such table"), "{error}");
        assert_ne!(error, "session_not_found");
    }

    /// A fork the Agent refuses is reported to the phone as the failure it is,
    /// with the Agent's own reason — not as a fork that produced a conversation
    /// the phone cannot open.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // mock_agent_lock serializes this family
    async fn a_refused_fork_is_reported_with_the_agents_reason() {
        use crate::remote::test_support::{ensure_mock_agent, init_store, mock_agent_lock};
        let _lock = mock_agent_lock();
        let _home = crate::remote::test_support::HomeGuard::new("catalog-fork-refused");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();
        crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "chat".to_string(),
            title: Some("Parent".to_string()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("sess-fork-refused".to_string()),
        })
        .expect("seed the parent conversation");
        agent.script_for(
            "fork",
            "sess-fork-refused",
            false,
            json!({}),
            "the turn is not forkable",
        );

        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "fork_session".into(),
                id: "fork-request-refused".into(),
                session_id: "sess-fork-refused".into(),
                source_entry_id: "entry-1".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _data, error) = sink.last();
        assert!(!success, "a refused fork must not be reported as created");
        let error = error.expect("a failed reply carries the reason");
        assert!(
            error.contains("not forkable"),
            "the Agent's own refusal is surfaced, got {error:?}"
        );
        assert!(
            crate::store::list_threads()
                .expect("list")
                .iter()
                .all(|thread| !thread
                    .agent_session_id
                    .as_deref()
                    .unwrap_or_default()
                    .is_empty()),
            "a refused fork leaves the parent as the only conversation"
        );
        agent.clear_scripts();
    }

    /// A rename writes the host's own store, and answers with the fresh catalogue.
    ///
    /// The same write as the Desktop's own rename (it goes through the command, so
    /// the name rules are not restated here), and the reply is the catalogue the
    /// client's merged list draws its heading from — one round trip instead of two.
    #[tokio::test]
    async fn rename_workspace_writes_the_name_and_answers_the_catalogue() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-rename-workspace");
        crate::remote::test_support::init_store();
        let dir =
            std::env::temp_dir().join(format!("futureos-catalog-rename-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("make the host directory");

        let sink = crate::remote::test_support::RecordingSink::default();
        let created = IncomingCmd {
            cmd_type: "create_workspace".into(),
            path: dir.display().to_string(),
            name: "Before".into(),
            ..Default::default()
        };
        execute(&created, &sink).await;
        let workspace_id = sink.last().1["workspace"]["id"]
            .as_str()
            .expect("created id")
            .to_string();

        let sink = crate::remote::test_support::RecordingSink::default();
        let rename = IncomingCmd {
            cmd_type: "rename_workspace".into(),
            workspace_id: workspace_id.clone(),
            name: "  After  ".into(),
            ..Default::default()
        };
        execute(&rename, &sink).await;

        let (success, data, error) = sink.last();
        assert!(success, "rename must succeed: {error:?}");
        // The store trims; the answer is the catalogue the caller re-draws from.
        let rows = data["workspaces"].as_array().expect("workspaces");
        let row = rows
            .iter()
            .find(|row| row["id"] == json!(workspace_id))
            .expect("the renamed workspace is in the catalogue");
        assert_eq!(row["name"], json!("After"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A name the store refuses is reported, not confirmed.
    ///
    /// An empty name is the one the store rejects, and the phone-side client shows
    /// the reason: answering success would leave the heading unchanged with nothing
    /// to explain why.
    #[tokio::test]
    async fn rename_workspace_reports_the_stores_refusal() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-rename-refused");
        crate::remote::test_support::init_store();
        let dir = std::env::temp_dir().join(format!(
            "futureos-catalog-rename-empty-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("make the host directory");

        let sink = crate::remote::test_support::RecordingSink::default();
        let created = IncomingCmd {
            cmd_type: "create_workspace".into(),
            path: dir.display().to_string(),
            name: "Named".into(),
            ..Default::default()
        };
        execute(&created, &sink).await;
        let workspace_id = sink.last().1["workspace"]["id"]
            .as_str()
            .expect("created id")
            .to_string();

        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "rename_workspace".into(),
                workspace_id: workspace_id.clone(),
                name: "   ".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _data, error) = sink.last();
        assert!(!success, "an empty name must not be confirmed");
        assert!(
            error
                .as_deref()
                .unwrap_or_default()
                .contains("cannot be empty"),
            "the store's own reason is surfaced: {error:?}"
        );
        assert_eq!(
            crate::store::get_workspace(&workspace_id)
                .expect("get")
                .expect("still there")
                .name,
            "Named"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A missing id is the caller's protocol error and must not reach the store.
    #[tokio::test]
    async fn rename_workspace_rejects_a_missing_id_before_any_work() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-rename-args");
        crate::remote::test_support::init_store();
        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "rename_workspace".into(),
                name: "Anyname".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert_eq!(error.as_deref(), Some("missing workspace_id"));
    }

    /// A phone that opens the workspace list before the desktop's store is
    /// ready must be told the catalogue is unavailable, not shown an empty
    /// workspace list: "no workspaces" and "cannot read workspaces" are
    /// different answers, and only one of them means the user has none.
    #[tokio::test]
    async fn a_store_that_cannot_be_read_is_not_reported_as_an_empty_catalogue() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-unavailable");
        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "list_workspaces".into(),
            ..Default::default()
        };
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success, "an unreadable catalogue must not succeed");
        assert_eq!(error.as_deref(), Some("catalog_unavailable"));
    }

    /// Pinning a workspace is answered from a *fresh* snapshot. Here the write
    /// succeeds and the snapshot read does not, and the phone must be told the
    /// catalogue is unavailable rather than handed the previous snapshot as if
    /// the pin had taken effect. The store's own write path cannot produce a row
    /// that fails to decode, but an out-of-band writer can (a database from a
    /// different schema version, a hand-edited file) — so the fixture writes one
    /// row whose `name` column holds an integer, which the row decoder refuses
    /// to read as text. `pin_workspace` selects its row by id and is unaffected.
    #[tokio::test]
    async fn a_pinned_workspace_whose_snapshot_cannot_be_read_is_not_reported_as_pinned() {
        use crate::remote::test_support::{init_store, raw_store_connection, HomeGuard};
        let _home = HomeGuard::new("catalog-unavailable-after-pin");
        init_store();
        {
            let conn = raw_store_connection();
            conn.execute_batch(
                "INSERT INTO workspaces (
                     id, name, kind, path, created_at, updated_at
                 ) VALUES
                     ('ws_good', 'Good', 'user', '/tmp/good', 1, 1),
                     -- A BLOB, not an integer: the column's TEXT affinity would
                     -- convert a number to text on insert and the row would then
                     -- decode cleanly. A blob is stored as given.
                     ('ws_poison', X'00FF', 'user', '/tmp/poison', 1, 1);",
            )
            .expect("write the undecodable row");
        }
        assert!(
            crate::store::list_workspaces().is_err(),
            "the fixture must make the workspace list unreadable"
        );

        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "set_workspace_pinned".into(),
            workspace_id: "ws_good".into(),
            pinned: true,
            ..Default::default()
        };
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(
            !success,
            "the pin must not be confirmed from a snapshot we cannot read"
        );
        assert_eq!(error.as_deref(), Some("catalog_unavailable"));
    }

    /// The phone registers an existing desktop directory as a workspace — the
    /// same store write as the Desktop's own dialog, with the same
    /// directory-must-exist rule. The reply carries the created row *and* the
    /// fresh catalogue, so the phone can select the new workspace without
    /// re-deriving its id from the path it typed.
    #[tokio::test]
    async fn create_workspace_registers_a_directory_and_answers_the_catalogue() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-create-workspace");
        crate::remote::test_support::init_store();
        let dir = std::env::temp_dir().join(format!("futureos-catalog-ws-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("make the host directory");

        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "create_workspace".into(),
            path: dir.display().to_string(),
            name: "Handpicked".into(),
            ..Default::default()
        };
        execute(&cmd, &sink).await;

        let (success, data, error) = sink.last();
        assert!(success, "create must succeed: {error:?}");
        assert_eq!(data["workspace"]["name"], json!("Handpicked"));
        assert_eq!(data["workspaces"].as_array().map(Vec::len), Some(1));
        let created = data["workspace"]["id"].as_str().expect("created id");
        assert!(
            data["workspaces"]
                .as_array()
                .is_some_and(|list| list.iter().any(|w| w["id"] == json!(created))),
            "the answered catalogue contains the created row"
        );
        // The stored spelling is the directory's canonical path, in the ordinary
        // Windows spelling rather than the `\\?\` extended-length one.
        let canonical = crate::store::strip_verbatim_prefix(
            std::fs::canonicalize(&dir).expect("canonicalize the hosted directory"),
        )
        .display()
        .to_string();
        assert_eq!(data["workspace"]["path"], json!(canonical));
        assert_eq!(crate::store::list_workspaces().expect("list").len(), 1);

        // A second create for the same directory reopens the existing row: the
        // phone retrying a lost reply must not duplicate the workspace.
        let sink = crate::remote::test_support::RecordingSink::default();
        execute(&cmd, &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "re-create must succeed: {error:?}");
        assert_eq!(data["workspace"]["id"], json!(created));
        assert_eq!(crate::store::list_workspaces().expect("list").len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A missing path is the phone's own protocol error and must not reach the
    /// store; the store cannot register the empty string as a directory.
    #[tokio::test]
    async fn create_workspace_rejects_an_empty_path_before_any_work() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-create-workspace-args");
        crate::remote::test_support::init_store();
        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "create_workspace".into(),
            path: "   ".into(),
            ..Default::default()
        };
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert_eq!(error.as_deref(), Some("missing path"));
        assert!(crate::store::list_workspaces().expect("list").is_empty());
    }

    /// A path that is not an existing directory is refused with the store's own
    /// reason — the phone shows it, and no workspace row is created for a
    /// directory the desktop cannot use.
    #[tokio::test]
    async fn create_workspace_refuses_a_directory_that_does_not_exist() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-create-workspace-ghost");
        crate::remote::test_support::init_store();
        let missing = std::env::temp_dir().join(format!(
            "futureos-catalog-missing-{}-{}",
            std::process::id(),
            "nope"
        ));
        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "create_workspace".into(),
            path: missing.display().to_string(),
            ..Default::default()
        };
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success, "a missing directory must not be registered");
        assert!(
            error
                .as_deref()
                .unwrap_or_default()
                .contains("does not exist"),
            "the store's reason is surfaced: {error:?}"
        );
        assert!(crate::store::list_workspaces().expect("list").is_empty());
    }

    /// A failed lookup is not "the thread is already gone". The delete is
    /// idempotent on purpose: `Ok(None)` means the phone asked to remove a row
    /// that no longer exists, which is success. A store *read error* looks
    /// nothing like that, and reporting it as success would tell the phone a
    /// session is deleted while the desktop still holds it. An uninitialized
    /// store (the desktop has not finished starting) is the same failing state
    /// the catalogue test above uses.
    #[tokio::test]
    async fn a_failed_lookup_is_not_reported_as_already_deleted() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-delete-lookup");
        assert!(
            crate::store::get_thread("thread-1").is_err(),
            "the fixture must put the lookup in a failing state"
        );

        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "delete_session".into(),
            thread_id: "thread-1".into(),
            ..Default::default()
        };
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(
            !success,
            "an unreadable store must not be reported as a completed delete"
        );
        assert!(
            error.is_some_and(|message| !message.is_empty()),
            "the store's own read error is surfaced to the phone"
        );
    }

    /// `get_thread` can succeed and the delete still fail. The handler must
    /// then report the failure rather than confirm a delete that did not
    /// happen — the phone would drop the session while the desktop kept it.
    /// The fixture provokes a store write failure the way the store's own
    /// `db.rs` tests do: an aborting trigger. A database damaged out of band
    /// (an older schema, a hand-edit) can leave exactly that behind, and the
    /// trigger only bites the delete, so the lookup that precedes it still
    /// answers normally.
    #[tokio::test]
    async fn a_delete_the_store_refuses_is_not_reported_as_deleted() {
        use crate::remote::test_support::{init_store, raw_store_connection, HomeGuard};
        let _home = HomeGuard::new("catalog-delete-refused");
        init_store();
        let thread = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "chat".to_string(),
            title: Some("Phone".to_string()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("sess-catalog-delete-refused".to_string()),
        })
        .expect("create the thread to delete");
        {
            let conn = raw_store_connection();
            conn.execute_batch(
                "CREATE TRIGGER refuse_thread_delete BEFORE DELETE ON threads
                 BEGIN SELECT RAISE(ABORT, 'thread delete refused'); END;",
            )
            .expect("install the failing-write fixture");
        }

        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "delete_session".into(),
            thread_id: thread.id.clone(),
            ..Default::default()
        };
        execute(&cmd, &sink).await;

        let (success, _data, error) = sink.last();
        assert!(!success, "a delete the store refused must not be confirmed");
        let message = error.expect("a failed delete carries the store's reason");
        assert!(
            message.contains("refused"),
            "the store's own error is surfaced: {message}"
        );
        assert!(
            crate::store::get_thread(&thread.id)
                .expect("get after a refused delete")
                .is_some(),
            "the refused delete must leave the row in place"
        );
    }

    /// A card the user answered has to be dismissable; a card whose dismissal
    /// the store refuses must not be reported as dismissed.
    ///
    /// `dismissed: true` is what makes the client drop the card, so confirming a
    /// write that never happened takes away the only affordance for the answer —
    /// the reply still stands, but nothing on screen says it is waiting. The
    /// mark lives on the run row, and the trigger bites only that column, so the
    /// thread lookup that precedes it still answers normally.
    #[tokio::test]
    async fn a_choice_the_store_refuses_to_dismiss_is_not_reported_as_dismissed() {
        use crate::remote::test_support::{init_store, raw_store_connection, HomeGuard};
        let _home = HomeGuard::new("catalog-dismiss-refused");
        init_store();
        let thread = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "chat".to_string(),
            title: Some("Phone".to_string()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("sess-catalog-dismiss-refused".to_string()),
        })
        .expect("create the thread whose card is dismissed");
        let run = crate::store::create_run(crate::store::CreateRunInput {
            id: Some("run_catalog_dismiss_refused".to_string()),
            thread_id: thread.id.clone(),
            trigger_message_id: None,
            model_provider: None,
            model_id: None,
        })
        .expect("create the offering run");
        {
            let conn = raw_store_connection();
            conn.execute(
                "UPDATE runs SET offers_choice = 1 WHERE id = ?1",
                rusqlite::params![run.id],
            )
            .expect("mark the run as offering a choice");
            conn.execute_batch(
                "CREATE TRIGGER refuse_choice_dismissal BEFORE UPDATE OF offers_choice ON runs
                 BEGIN SELECT RAISE(ABORT, 'choice dismissal refused'); END;",
            )
            .expect("install the failing-write fixture");
        }

        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "dismiss_choice".into(),
                thread_id: thread.id.clone(),
                ..Default::default()
            },
            &sink,
        )
        .await;

        let (success, _data, error) = sink.last();
        assert!(
            !success,
            "a dismissal the store refused must not be confirmed"
        );
        let message = error.expect("a failed dismissal carries the store's reason");
        assert!(
            message.contains("refused"),
            "the store's own error is surfaced: {message}"
        );
        assert!(
            crate::store::latest_run_infos(std::slice::from_ref(&thread.id))
                .expect("read the run back")
                .first()
                .is_some_and(|info| info.offers_choice),
            "the refused dismissal must leave the card on the row"
        );
    }

    /// Shelving a conversation from another machine is the host's own tree
    /// archive, addressed by thread id — and restoring it brings the tree back.
    ///
    /// The catalogue already reported `archived` before this command existed;
    /// what this pins is that the command changes the same store state, so the
    /// next snapshot describes what the client asked for.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // mock_agent_lock serializes this family
    async fn archive_session_shelves_the_conversation_and_restore_revives_it() {
        let _lock = crate::remote::test_support::mock_agent_lock();
        let _home = crate::remote::test_support::HomeGuard::new("catalog-archive-session");
        crate::remote::test_support::init_store();
        let _agent = crate::remote::test_support::ensure_mock_agent();
        let thread = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "chat".to_string(),
            title: Some("Shelve me".to_string()),
            workspace_id: None,
            workspace_path: Some("/tmp/catalog-archive".to_string()),
            workspace_name: Some("catalog".to_string()),
            agent_session_id: Some("sess-archive-me".to_string()),
        })
        .expect("seed the conversation");

        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "archive_session".into(),
                thread_id: thread.id.clone(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _, error) = sink.last();
        assert!(success, "archive must succeed: {error:?}");
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("read the archived thread")
                .expect("the thread still exists")
                .status,
            "archived"
        );

        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "restore_session".into(),
                thread_id: thread.id.clone(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _, error) = sink.last();
        assert!(success, "restore must succeed: {error:?}");
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("read the restored thread")
                .expect("the thread still exists")
                .status,
            "active"
        );
    }

    /// An empty id is refused here, not passed on. Each of these four commands
    /// addresses a row by an id the client sends; an empty one names nothing, and
    /// handing it to the store would either answer "could not be loaded" (which
    /// reads like the row is gone) or, for a workspace, archive whatever the
    /// empty string happened to match.
    #[tokio::test]
    async fn an_archive_or_restore_without_an_id_is_refused_before_the_store() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-empty-ids");
        crate::remote::test_support::init_store();

        for (command, expected) in [
            ("archive_session", "missing thread_id"),
            ("restore_session", "missing thread_id"),
            ("archive_workspace", "missing workspace_id"),
            ("restore_workspace", "missing workspace_id"),
        ] {
            let sink = crate::remote::test_support::RecordingSink::default();
            execute(
                &IncomingCmd {
                    cmd_type: command.into(),
                    ..Default::default()
                },
                &sink,
            )
            .await;
            let (success, _, error) = sink.last();
            assert!(!success, "{command} must not confirm an empty id");
            assert_eq!(
                error.as_deref(),
                Some(expected),
                "{command} names the field it is missing"
            );
        }
    }

    /// A conversation the store does not have is a failure with the store's own
    /// reason, for archive and for restore alike. The client asked to change a
    /// row; answering `success` would tell it the change landed.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // mock_agent_lock serializes this family
    async fn archiving_or_restoring_a_conversation_that_is_gone_reports_the_reason() {
        let _lock = crate::remote::test_support::mock_agent_lock();
        let _home = crate::remote::test_support::HomeGuard::new("catalog-gone-session");
        crate::remote::test_support::init_store();
        let _agent = crate::remote::test_support::ensure_mock_agent();

        for command in ["archive_session", "restore_session"] {
            let sink = crate::remote::test_support::RecordingSink::default();
            execute(
                &IncomingCmd {
                    cmd_type: command.into(),
                    thread_id: "thread-that-was-deleted".into(),
                    ..Default::default()
                },
                &sink,
            )
            .await;
            let (success, _, error) = sink.last();
            assert!(
                !success,
                "{command} must not confirm a conversation it cannot load"
            );
            assert_eq!(
                error.as_deref(),
                Some("Conversation could not be loaded."),
                "{command} carries the store's reason"
            );
        }
    }

    /// The same split for workspaces: an id the store cannot load is reported,
    /// so the shelf does not appear to have changed on the strength of a request
    /// that matched nothing.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // mock_agent_lock serializes this family
    async fn archiving_or_restoring_a_workspace_that_is_gone_reports_the_reason() {
        let _lock = crate::remote::test_support::mock_agent_lock();
        let _home = crate::remote::test_support::HomeGuard::new("catalog-gone-workspace");
        crate::remote::test_support::init_store();
        let _agent = crate::remote::test_support::ensure_mock_agent();

        for command in ["archive_workspace", "restore_workspace"] {
            let sink = crate::remote::test_support::RecordingSink::default();
            execute(
                &IncomingCmd {
                    cmd_type: command.into(),
                    workspace_id: "workspace-that-was-deleted".into(),
                    ..Default::default()
                },
                &sink,
            )
            .await;
            let (success, _, error) = sink.last();
            assert!(
                !success,
                "{command} must not confirm a workspace it cannot load"
            );
            assert_eq!(
                error.as_deref(),
                Some("Workspace could not be loaded."),
                "{command} carries the store's reason"
            );
        }
    }

    /// A workspace is shelved and restored through the host's own functions, so
    /// the `kind='user'` rule and the running-member refusal are not restated
    /// here. What the client sees is the same `archived_at` its catalogue reads.
    #[tokio::test]
    async fn archive_workspace_shelves_it_and_restore_brings_it_back() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-archive-workspace");
        crate::remote::test_support::init_store();
        let dir = std::env::temp_dir().join(format!(
            "futureos-catalog-archive-workspace-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("make the host directory");

        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "create_workspace".into(),
                path: dir.display().to_string(),
                name: "Shelved".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let workspace_id = sink.last().1["workspace"]["id"]
            .as_str()
            .expect("created id")
            .to_string();

        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "archive_workspace".into(),
                workspace_id: workspace_id.clone(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _, error) = sink.last();
        assert!(success, "archive must succeed: {error:?}");
        assert!(crate::store::get_workspace(&workspace_id)
            .expect("read the workspace")
            .expect("the workspace still exists")
            .archived_at
            .is_some());

        let sink = crate::remote::test_support::RecordingSink::default();
        execute(
            &IncomingCmd {
                cmd_type: "restore_workspace".into(),
                workspace_id: workspace_id.clone(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _, error) = sink.last();
        assert!(success, "restore must succeed: {error:?}");
        assert!(crate::store::get_workspace(&workspace_id)
            .expect("read the workspace")
            .expect("the workspace still exists")
            .archived_at
            .is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// This handler only ever sees the names the business dispatcher routes to
    /// it. A name from another family reaching it means the routing table and
    /// the handler disagreed, which must be loud: answering `success:false`
    /// would look to the phone like an ordinary refusal for a command that was
    /// never implemented.
    #[tokio::test]
    #[should_panic(expected = "handler received")]
    async fn a_command_from_another_family_is_not_answered() {
        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            bridge_instance_id: String::new(),
            session_id: String::new(),
            run_id: String::new(),
            cmd_type: "get_settings".into(),
            ..Default::default()
        };
        execute(&cmd, &sink).await;
    }

    /// The pull path must ask the cache the question the publisher answered it
    /// under.
    ///
    /// `sessions_catalog_cached` matches on the pairing, and the publisher's
    /// tick writes that snapshot under the real `pairId` — so a request path
    /// that passes `""` can never hit, and every pull re-reads the whole store
    /// the tick had just read. Nothing about that failure is visible in the
    /// answer: the reply is correct either way, only the work behind it differs.
    /// These counters are that difference.
    ///
    /// Falsifiable by construction: revert `business/catalog.rs` to `""` and the
    /// same sequence reports hits=0, misses=3.
    #[tokio::test]
    async fn a_list_sessions_pull_reuses_the_snapshot_the_tick_already_computed() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-pull-key");
        crate::remote::test_support::init_store();
        crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "chat".to_string(),
            title: Some("A conversation the pull must see".to_string()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("sess-pull-key".to_string()),
        })
        .expect("seed a conversation");

        crate::remote_host::catalog::reset_pull_cache_counts();
        // Three rounds of the live rhythm: the publisher's 1 s tick computes and
        // caches, then a client pulls. Modelled round by round rather than as one
        // tick and two pulls, because the failure being pinned is per-*tick*: the
        // tick rewrites the cache under the real pairing each second, so a pull
        // that asks under another key misses again every second — not once ever.
        for round in 0..3 {
            // What `catalog_snapshot` does on every tick, under the real pairing.
            let _ = crate::remote_host::catalog::sessions_catalog_window("pair_pull_key", None, 0)
                .expect("store readable");
            crate::store::take_catalog_dirty();

            let sink = crate::remote::test_support::RecordingSink::default();
            execute(
                &IncomingCmd {
                    cmd_type: "list_sessions".into(),
                    // What the server stamps on every business command: the
                    // pairing it arrived on.
                    pair_id: "pair_pull_key".into(),
                    ..Default::default()
                },
                &sink,
            )
            .await;
            let (success, data, error) = sink.last();
            assert!(success, "pull {round} must succeed: {error:?}");
            assert_eq!(data["pairId"], "pair_pull_key");
        }
        let (hits, misses) = crate::remote_host::catalog::pull_cache_counts();
        assert_eq!(
            (hits, misses),
            (3, 0),
            "every pull must be answered from the tick's snapshot; a miss here \
             means the request path asked under a different key than the \
             publisher wrote ({hits} hits, {misses} store reads)"
        );
    }

    /// The same three rounds under the key this path used to pass.
    ///
    /// This is the control for the test above, not a behaviour to keep: it pins
    /// the shape the bug actually had. An empty key cannot match the publisher's
    /// snapshot, so the pull after each tick missed and re-read the whole store —
    /// once per tick, because the next tick overwrote the entry again. Measured
    /// here as `(0, 3)`: three ticks, three extra full reads.
    ///
    /// (A second pull inside the *same* tick would hit, since the miss cached
    /// itself under `""`. Modelling one pull per tick, which is the live rhythm,
    /// is what makes the per-tick cost the number this shows.)
    #[tokio::test]
    async fn an_empty_cache_key_misses_the_publishers_snapshot_once_per_tick() {
        let _home = crate::remote::test_support::HomeGuard::new("catalog-pull-key-control");
        crate::remote::test_support::init_store();

        crate::remote_host::catalog::reset_pull_cache_counts();
        for _ in 0..3 {
            let _ = crate::remote_host::catalog::sessions_catalog_window("pair_pull_key", None, 0)
                .expect("store readable");
            crate::store::take_catalog_dirty();
            let _ = crate::remote_host::catalog::sessions_catalog_cached("");
        }
        let (hits, misses) = crate::remote_host::catalog::pull_cache_counts();
        assert_eq!(
            (hits, misses),
            (0, 3),
            "an empty key cannot match a snapshot written under a real pairing, so \
             the pull after every tick re-reads the store the tick just read"
        );
    }
}
