use super::*;

#[cfg(test)]
mod watchdog_tests {
    use super::{
        plan_active_run_reconciliation, plan_settled_run_reconciliation, ActiveRunAction,
        SettledRunLedger, WATCHDOG_ORPHAN_SECS,
    };

    fn state(json: &str) -> serde_json::Value {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn attaches_when_agent_still_running_this_run() {
        let action = plan_active_run_reconciliation(
            &state(r#"{"isStreaming": true, "activeRun": {"runId": "run-1"}}"#),
            "run-1",
            120,
        );
        assert_eq!(action, ActiveRunAction::Attach);
    }

    #[test]
    fn failed_runtime_leases_are_recovered_instead_of_reattached() {
        for phase in ["cancellation_stuck", "persistence_degraded"] {
            let value =
                serde_json::json!({"isStreaming":true,"activeRun":{"runId":"run-1","state":phase}});
            assert_eq!(
                plan_active_run_reconciliation(&value, "run-1", 120),
                ActiveRunAction::RecoverFault
            );
            assert_eq!(
                plan_active_run_reconciliation(&value, "other", 120),
                ActiveRunAction::Skip
            );
        }
    }

    #[test]
    fn does_not_attach_for_a_different_active_run() {
        let action = plan_active_run_reconciliation(
            &state(r#"{"isStreaming": true, "activeRun": {"runId": "run-2"}}"#),
            "run-1",
            120,
        );
        assert_eq!(action, ActiveRunAction::Skip);
    }

    #[test]
    fn mirrors_durable_completed_marker() {
        let action = plan_active_run_reconciliation(
            &state(r#"{"requestedRun": {"status": "completed"}}"#),
            "run-1",
            120,
        );
        assert_eq!(
            action,
            ActiveRunAction::SettleTerminal {
                agent_state: "completed".to_string(),
                error: None,
            }
        );
    }

    #[test]
    fn mirrors_error_marker_with_its_message() {
        let action = plan_active_run_reconciliation(
            &state(r#"{"requestedRun": {"status": "error", "error": "boom"}}"#),
            "run-1",
            120,
        );
        assert_eq!(
            action,
            ActiveRunAction::SettleTerminal {
                agent_state: "error".to_string(),
                error: Some("boom".to_string()),
            }
        );
    }

    #[test]
    fn settles_interrupted_by_restart() {
        let action = plan_active_run_reconciliation(
            &state(r#"{"interruptedRun": {"runId": "run-1"}}"#),
            "run-1",
            120,
        );
        assert_eq!(action, ActiveRunAction::SettleInterrupted);
    }

    #[test]
    fn skips_young_runs_without_markers() {
        let action =
            plan_active_run_reconciliation(&state(r#"{"isStreaming": false}"#), "run-1", 60);
        assert_eq!(action, ActiveRunAction::Skip);
    }

    #[test]
    fn orphans_old_runs_without_markers() {
        let action = plan_active_run_reconciliation(
            &state(r#"{"isStreaming": false}"#),
            "run-1",
            WATCHDOG_ORPHAN_SECS,
        );
        assert_eq!(action, ActiveRunAction::SettleOrphaned);
    }

    #[test]
    fn skips_a_run_the_agent_has_queued() {
        let action = plan_active_run_reconciliation(
            &state(
                r#"{"isStreaming": true, "activeRun": {"runId": "run-0"},
                   "queuedRuns": [{"runId": "run-1", "queuePosition": 1}]}"#,
            ),
            "run-1",
            WATCHDOG_ORPHAN_SECS,
        );
        assert_eq!(
            action,
            ActiveRunAction::Skip,
            "a queued run is alive — never orphan-settle it"
        );
    }

    // ── settled-run repair ───────────────────────────────────────────

    #[test]
    fn settled_row_is_held_when_the_agent_queues_it_behind_another_run() {
        // The reported bug's ledger answer: our row for run-1 is terminal while
        // the Agent is working on another run and holding ours in its queue.
        // Alive — but not *executing*: restoring it as `running` put a turn that
        // had not started on the "latest run" seat, and the open conversation
        // drew a second, empty reply bubble for it.
        let ledger = plan_settled_run_reconciliation(
            &state(
                r#"{"isStreaming": true, "activeRun": {"runId": "run-0"},
                   "queuedRuns": [{"runId": "run-1", "queuePosition": 1}]}"#,
            ),
            "run-1",
        );
        assert_eq!(ledger, SettledRunLedger::Held);
    }

    #[test]
    fn settled_row_is_alive_when_the_agent_streams_it() {
        // `isStreaming` false is not evidence of anything (the run can be parked
        // on an approval); the id match is what makes it the Agent's own run.
        let ledger = plan_settled_run_reconciliation(
            &state(r#"{"isStreaming": false, "activeRun": {"runId": "run-1"}}"#),
            "run-1",
        );
        assert_eq!(ledger, SettledRunLedger::Alive);
    }

    #[test]
    fn settled_row_mirrors_the_agents_terminal_marker() {
        let ledger = plan_settled_run_reconciliation(
            &state(
                r#"{"requestedRun": {"runId": "run-1", "status": "completed", "durationMs": 90000}}"#,
            ),
            "run-1",
        );
        assert_eq!(
            ledger,
            SettledRunLedger::Terminal {
                state: "completed".to_string(),
                error: None,
                duration_ms: Some(90_000),
            }
        );
    }

    #[test]
    fn settled_row_keeps_its_own_failure_when_the_agent_reports_one() {
        let ledger = plan_settled_run_reconciliation(
            &state(r#"{"requestedRun": {"status": "error", "error": "boom"}}"#),
            "run-1",
        );
        assert_eq!(
            ledger,
            SettledRunLedger::Terminal {
                state: "error".to_string(),
                error: Some("boom".to_string()),
                duration_ms: None,
            }
        );
    }

    #[test]
    fn settled_row_is_consistent_without_a_marker_for_it() {
        // Another run is active and the journal has no terminal marker for ours:
        // the Agent has nothing to say about this run, so its row stands.
        let ledger = plan_settled_run_reconciliation(
            &state(r#"{"isStreaming": true, "activeRun": {"runId": "run-2"}}"#),
            "run-1",
        );
        assert_eq!(ledger, SettledRunLedger::Consistent);
        let ledger = plan_settled_run_reconciliation(&state(r#"{"isStreaming": false}"#), "run-1");
        assert_eq!(ledger, SettledRunLedger::Consistent);
    }
}

#[cfg(test)]
mod events_paging_tests {
    use super::next_events_cursor;
    use future_rpc::payloads::EventsSincePayload;
    use serde_json::json;

    fn replay_page(value: serde_json::Value) -> EventsSincePayload {
        serde_json::from_value(value).expect("replay page")
    }

    #[test]
    fn stops_when_the_page_reports_no_tail() {
        // hasMore absent (legacy server) or false ends the loop.
        let page = replay_page(json!({"events": [{"idx": 3}]}));
        assert_eq!(next_events_cursor(&page, -1), None);
        let page = replay_page(json!({"events": [{"idx": 3}], "hasMore": false}));
        assert_eq!(next_events_cursor(&page, -1), None);
    }

    #[test]
    fn advances_to_the_last_event_idx_while_has_more() {
        let page = replay_page(json!({"events": [{"idx": 3}, {"idx": 7}], "hasMore": true}));
        assert_eq!(next_events_cursor(&page, -1), Some(7));
        assert_eq!(next_events_cursor(&page, 7), None); // idx must advance
    }

    #[test]
    fn malformed_has_more_pages_terminate_instead_of_looping() {
        // No events, no idx, or a non-advancing idx would re-request the same
        // cursor forever — the loop must bail.
        assert_eq!(
            next_events_cursor(&replay_page(json!({"hasMore": true})), -1),
            None
        );
        assert_eq!(
            next_events_cursor(&replay_page(json!({"events": [], "hasMore": true})), -1),
            None
        );
        assert_eq!(
            next_events_cursor(
                &replay_page(json!({"events": [{"idx": 5}], "hasMore": true})),
                5,
            ),
            None
        );
    }
}

#[cfg(test)]
mod wire_decode_tests {
    use future_rpc::proto;

    fn rpc_response(command: &str, data: &str) -> proto::RpcResponse {
        proto::RpcResponse {
            id: "req".to_string(),
            r#type: "response".to_string(),
            command: command.to_string(),
            success: true,
            data: data.to_string(),
            ..Default::default()
        }
    }

    /// The dual-write guarantee as seen from the GUI: a response carrying BOTH
    /// the typed payload and the JSON string decodes to exactly the JSON, so
    /// deep reads behave identically against old and new agents.
    #[test]
    fn typed_and_data_decode_to_the_same_value() {
        let data = r#"{"models":[{"id":"m","label":"M","provider":"p","supportsImages":false,"thinkingLevel":"off","contextWindow":1,"isDefault":true,"description":null,"descriptionEn":null,"recommended":false}],"defaultModel":"m","isScoped":false}"#;
        let payload = future_rpc::encode::response_payload("list_models", &data_value(data))
            .expect("list_models encodes");
        let mut resp = rpc_response("list_models", data);
        resp.payload = Some(payload);
        assert_eq!(
            future_rpc::decode::response_data(&resp),
            data_value(data),
            "typed decode must match the dual-written JSON"
        );
    }

    /// Old agent (no typed payload) still decodes through the JSON fallback.
    #[test]
    fn data_only_falls_back_to_json() {
        let data = r#"{"sessionId":"s1"}"#;
        let resp = rpc_response("get_state", data);
        assert_eq!(future_rpc::decode::response_data(&resp), data_value(data));
    }

    /// Event byte-stability during the migration window: while the agent
    /// dual-writes `data`, the canonical event payload is the original string
    /// verbatim — persistence and the NATS mirror must not drift.
    #[test]
    fn event_payload_prefers_dual_written_data() {
        let data = r#"{"type":"tool_end","tool_id":"c1","text":"ok"}"#.to_string();
        let payload = future_rpc::encode::event_payload("tool_end", &data);
        let event = proto::StreamEvent {
            r#type: "tool_end".to_string(),
            data: data.clone(),
            payload,
            ..Default::default()
        };
        assert_eq!(future_rpc::decode::event_data_json(&event), data);
    }

    /// Once `data` is retired, the typed payload reconstructs the canonical
    /// shape (the wire JSON minus the redundant injected `type` key).
    #[test]
    fn typed_event_reconstructs_without_data() {
        let data = r#"{"type":"tool_end","tool_id":"c1","text":"ok"}"#;
        let payload = future_rpc::encode::event_payload("tool_end", data).expect("encodes");
        let event = proto::StreamEvent {
            r#type: "tool_end".to_string(),
            data: String::new(),
            payload: Some(payload),
            ..Default::default()
        };
        let reconstructed: serde_json::Value =
            serde_json::from_str(&future_rpc::decode::event_data_json(&event)).unwrap();
        assert_eq!(
            reconstructed,
            serde_json::json!({ "text": "ok", "tool_id": "c1" })
        );
    }

    fn data_value(data: &str) -> serde_json::Value {
        serde_json::from_str(data).unwrap()
    }
}

#[cfg(test)]
mod bridge_tests {
    use super::test_support::{
        break_home, get_state_payload, mock_agent, restore_home, seed_run, seed_thread,
        seed_workspace, MockAgentGuard, Reply, TestHome,
    };
    use super::*;

    // ── simple command wrappers ───────────────────────────────────────

    #[tokio::test]
    async fn session_read_wrappers_decode_or_default() {
        let _home = TestHome::new("bridge-read-schema");
        let mock = mock_agent();

        mock.push_data(
            "get_messages",
            serde_json::json!({"messages": [{"role": "user"}]}),
        );
        let value = get_session_messages("sess-1".to_string())
            .await
            .expect("messages");
        assert_eq!(value["messages"][0]["role"], "user");

        // Empty data payloads fall back to empty envelopes.
        mock.push("get_messages", Reply::Data(String::new()));
        let value = get_session_messages("sess-1".to_string())
            .await
            .expect("messages");
        assert_eq!(value, serde_json::json!({"messages": []}));

        mock.push_typed_data(
            "get_session_entries",
            serde_json::json!({"entries": [{
                "id":"e1","kind":"assistant","role":"assistant","createdAtMs":1000,"blocks":[{"kind":"text","text":"world"}]
            }]}),
        );
        let value = get_session_entries("sess-1".to_string())
            .await
            .expect("typed entries");
        assert_eq!(value["entries"][0]["id"], "e1");

        mock.push_typed_data(
            "get_session_entries",
            serde_json::json!({
                "entries": [{
                    "id":"e2","kind":"user","role":"user","createdAtMs":1000,"blocks":[{"kind":"text","text":"next"}]
                }],
                "hasMore": true,
                "nextOffset": 1
            }),
        );
        mock.push_typed_data(
            "get_session_entries",
            serde_json::json!({"entries": [{
                "id":"e3","kind":"assistant","role":"assistant","createdAtMs":1000,"blocks":[{"kind":"text","text":"done"}]
            }]}),
        );
        let value = get_session_entries("sess-1".to_string())
            .await
            .expect("paged entries");
        assert_eq!(value["entries"].as_array().expect("entries").len(), 2);
        let requests = mock.requests_of("get_session_entries");
        let last_two = &requests[requests.len() - 2..];
        assert_eq!(last_two[0].offset, Some(0));
        assert_eq!(last_two[1].offset, Some(1));

        mock.push("get_session_entries", Reply::Data(String::new()));
        assert!(get_session_entries("sess-1".to_string()).await.is_err());

        // A page that claims more pages but does not advance the cursor would
        // make the fetch loop forever: it is an error, not a retry, and one
        // page is all that is requested.
        let before = mock.requests_of("get_session_entries").len();
        mock.push_typed_data(
            "get_session_entries",
            serde_json::json!({
                "entries": [{
                    "id":"e4","kind":"assistant","role":"assistant","createdAtMs":1000,"blocks":[]
                }],
                "hasMore": true,
                "nextOffset": 0
            }),
        );
        let error = get_session_entries("sess-1".to_string())
            .await
            .expect_err("a non-advancing page must be refused");
        assert!(
            error
                .to_string()
                .contains("non-advancing offset: 0 after 0"),
            "{error}"
        );
        assert_eq!(
            mock.requests_of("get_session_entries").len() - before,
            1,
            "the loop stops at the first page that cannot advance"
        );

        mock.push_data("get_state", serde_json::json!({"isStreaming": true}));
        let value = get_session_state("sess-1".to_string())
            .await
            .expect("state");
        assert_eq!(value["isStreaming"], true);
        mock.push_typed_data("get_state", get_state_payload("sess-1", true));
        let value = get_session_state("sess-1".to_string())
            .await
            .expect("typed state");
        assert_eq!(value["sessionId"], "sess-1");
        assert_eq!(value["thinkingLevel"], "medium");
        mock.push("get_state", Reply::Data(String::new()));
        let value = get_session_state("sess-1".to_string())
            .await
            .expect("state");
        assert_eq!(value, serde_json::json!({}));

        mock.push_data("list_models", serde_json::json!({"models": [{"id": "m"}]}));
        let value = get_available_models().await.expect("models");
        assert_eq!(value["models"][0]["id"], "m");
        mock.push_typed_data(
            "list_models",
            serde_json::json!({
                "models": [{
                    "id": "typed-model", "label": "Typed", "provider": "future",
                    "supportsImages": false, "thinkingLevel": "medium",
                    "contextWindow": 1000, "isDefault": true, "description": null,
                    "descriptionEn": null, "recommended": true
                }],
                "defaultModel": "future/typed-model",
                "isScoped": false,
                "builtinProviders": {}
            }),
        );
        let value = get_available_models().await.expect("typed models");
        assert_eq!(value["models"][0]["id"], "typed-model");
        mock.push("list_models", Reply::Data(String::new()));
        let value = get_available_models().await.expect("models");
        assert_eq!(value, serde_json::json!({"models": []}));
    }

    #[tokio::test]
    async fn session_read_wrappers_surface_failures() {
        let _home = TestHome::new("bridge-read-errors-schema");
        let mock = mock_agent();

        mock.push("get_messages", Reply::Status(tonic::Code::Internal, "boom"));
        let error = get_session_messages("s".to_string())
            .await
            .expect_err("transport");
        assert!(error.to_string().contains("get_messages failed"), "{error}");
        mock.push("get_messages", Reply::Reject("bad".to_string()));
        let error = get_session_messages("s".to_string())
            .await
            .expect_err("reject");
        assert_eq!(error.to_string(), "bad");

        mock.push(
            "get_session_entries",
            Reply::Status(tonic::Code::Internal, "boom"),
        );
        let error = get_session_entries("s".to_string())
            .await
            .expect_err("transport");
        assert!(
            error.to_string().contains("get_session_entries failed"),
            "{error}"
        );
        mock.push("get_session_entries", Reply::Reject(String::new()));
        let error = get_session_entries("s".to_string())
            .await
            .expect_err("reject");
        assert_eq!(error.to_string(), "get_session_entries returned an error");

        mock.push(
            "get_session_entries",
            Reply::Reject("history unavailable".to_string()),
        );
        let error = get_session_entries("s".to_string())
            .await
            .expect_err("reject with explanation");
        assert_eq!(error.to_string(), "history unavailable");

        mock.push("get_state", Reply::Status(tonic::Code::Internal, "boom"));
        let error = get_session_state("s".to_string())
            .await
            .expect_err("transport");
        assert!(error.to_string().contains("get_state failed"), "{error}");
        mock.push("get_state", Reply::Reject("bad".to_string()));
        let error = get_session_state("s".to_string())
            .await
            .expect_err("reject");
        assert_eq!(error.to_string(), "bad");

        mock.push("list_models", Reply::Status(tonic::Code::Internal, "boom"));
        let error = get_available_models().await.expect_err("transport");
        assert!(
            error.to_string().contains("get_available_models failed"),
            "{error}"
        );
        mock.push("list_models", Reply::Reject("bad".to_string()));
        let error = get_available_models().await.expect_err("reject");
        assert_eq!(error.to_string(), "bad");
    }

    #[tokio::test]
    async fn session_setter_wrappers() {
        let _home = TestHome::new("bridge-setters-schema");
        let mock = mock_agent();

        mock.push("set_model", Reply::Data("{}".to_string()));
        set_session_model("sess-1".to_string(), "future/k3".to_string())
            .await
            .expect("set model");
        let request = &mock.requests_of("set_model")[0];
        assert_eq!(request.model_id, "future/k3");
        assert_eq!(request.session_id, "sess-1");
        mock.push("set_model", Reply::Status(tonic::Code::Internal, "boom"));
        let error = set_session_model("s".to_string(), "m".to_string())
            .await
            .expect_err("transport");
        assert!(error.to_string().contains("set_model failed"), "{error}");
        mock.push("set_model", Reply::Reject("bad".to_string()));
        let error = set_session_model("s".to_string(), "m".to_string())
            .await
            .expect_err("reject");
        assert_eq!(error.to_string(), "bad");

        mock.push("set_default_model", Reply::Data("{}".to_string()));
        set_default_model("future/k3".to_string())
            .await
            .expect("default");
        assert_eq!(
            mock.requests_of("set_default_model")[0].model_id,
            "future/k3"
        );
        mock.push(
            "set_default_model",
            Reply::Status(tonic::Code::Internal, "boom"),
        );
        let error = set_default_model("m".to_string())
            .await
            .expect_err("transport");
        assert!(
            error.to_string().contains("set_default_model failed"),
            "{error}"
        );
        mock.push("set_default_model", Reply::Reject("bad".to_string()));
        let error = set_default_model("m".to_string())
            .await
            .expect_err("reject");
        assert_eq!(error.to_string(), "bad");

        mock.push("set_thinking_level", Reply::Data("{}".to_string()));
        set_session_thinking_level("sess-1".to_string(), "high".to_string())
            .await
            .expect("thinking");
        assert_eq!(mock.requests_of("set_thinking_level")[0].level, "high");
        mock.push(
            "set_thinking_level",
            Reply::Status(tonic::Code::Internal, "boom"),
        );
        let error = set_session_thinking_level("s".to_string(), "l".to_string())
            .await
            .expect_err("transport");
        assert!(
            error.to_string().contains("set_thinking_level failed"),
            "{error}"
        );
        mock.push("set_thinking_level", Reply::Reject("bad".to_string()));
        let error = set_session_thinking_level("s".to_string(), "l".to_string())
            .await
            .expect_err("reject");
        assert_eq!(error.to_string(), "bad");
    }

    #[tokio::test]
    async fn rename_session_reports_a_mirror_write_the_store_refused() {
        use crate::remote::test_support::{init_store, raw_store_connection, HomeGuard};
        let _home = HomeGuard::new("bridge-rename-mirror-refused");
        init_store();
        let thread = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "chat".to_string(),
            title: Some("Before".to_string()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("sess-mirror-refused".to_string()),
        })
        .expect("create the thread to rename");
        {
            let conn = raw_store_connection();
            conn.execute_batch(
                "CREATE TRIGGER refuse_thread_rename BEFORE UPDATE ON threads
                 BEGIN SELECT RAISE(ABORT, 'thread rename refused'); END;",
            )
            .expect("install the failing-write fixture");
        }

        let mock = mock_agent();
        mock.push("set_session_name", Reply::Data("{}".to_string()));
        let error = crate::agent_bridge::rename_session(
            "sess-mirror-refused".to_string(),
            "After".to_string(),
        )
        .await
        .expect_err("a mirror write the store refused must not be reported as a rename");

        // The Agent did take the name; the caller has to learn that the local
        // title did not follow, instead of the two stores silently disagreeing
        // until the discovery pass reverts one of them.
        assert_eq!(mock.requests_of("set_session_name").len(), 1);
        assert!(
            error.to_string().contains("could not be saved"),
            "the mirror failure is surfaced: {error}"
        );
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("thread")
                .expect("exists")
                .title,
            "Before",
            "a refused write leaves the stored title untouched"
        );
    }

    #[tokio::test]
    async fn rename_session_mirrors_into_the_store() {
        let home = TestHome::new("bridge-rename");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));

        mock.push("set_session_name", Reply::Data("{}".to_string()));
        rename_session("sess-1".to_string(), "New Title".to_string())
            .await
            .expect("rename");
        assert_eq!(mock.requests_of("set_session_name")[0].name, "New Title");
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("thread")
                .expect("exists")
                .title,
            "New Title",
            "store mirror keeps the sidebar in sync"
        );

        // Unknown session: the agent call still succeeds, no mirror.
        mock.push("set_session_name", Reply::Data("{}".to_string()));
        rename_session("sess-unknown".to_string(), "T".to_string())
            .await
            .expect("rename");

        mock.push(
            "set_session_name",
            Reply::Status(tonic::Code::Internal, "boom"),
        );
        let error = rename_session("sess-1".to_string(), "T".to_string())
            .await
            .expect_err("transport");
        assert!(
            error.to_string().contains("set_session_name failed"),
            "{error}"
        );
        mock.push("set_session_name", Reply::Reject("bad".to_string()));
        let error = rename_session("sess-1".to_string(), "T".to_string())
            .await
            .expect_err("reject");
        assert_eq!(error.to_string(), "bad");
    }

    #[tokio::test]
    async fn reload_agent_credentials_tolerates_a_down_agent() {
        let mock = mock_agent();

        mock.push("reload_auth", Reply::Data("{}".to_string()));
        reload_agent_credentials().await.expect("reload");
        assert_eq!(mock.requests_of("reload_auth").len(), 1);

        // Unreachable agent (unparseable endpoint) → Ok.
        let prev = std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("mock addr");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");
        reload_agent_credentials().await.expect("down is ok");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", prev);

        // Transport failure surfaces via map_rpc_error; rejection via the body.
        mock.push("reload_auth", Reply::Status(tonic::Code::Internal, "boom"));
        let error = reload_agent_credentials().await.expect_err("transport");
        assert!(matches!(error, crate::Error::Message(_)), "{error}");
        mock.push("reload_auth", Reply::Reject("bad".to_string()));
        let error = reload_agent_credentials().await.expect_err("reject");
        assert_eq!(error.to_string(), "bad");
    }

    #[tokio::test]
    async fn sync_future_models_variants() {
        let mock = mock_agent();

        mock.push_data(
            "sync_future_models",
            serde_json::json!({"synced": true, "modelCount": 7, "revision": 11}),
        );
        let result = sync_future_models().await.expect("sync");
        assert!(result.synced);
        assert_eq!(result.model_count, 7);
        assert_eq!(result.revision, 11);

        // Down agent → zeroed result.
        let prev = std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("mock addr");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");
        let result = sync_future_models().await.expect("down is zeroed");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", prev);
        assert!(!result.synced);
        assert_eq!(result.model_count, 0);
        assert_eq!(result.revision, 0);

        mock.push(
            "sync_future_models",
            Reply::Status(tonic::Code::Unavailable, "gone"),
        );
        let error = sync_future_models().await.expect_err("transport");
        assert!(
            matches!(error, crate::Error::AgentUnavailable(_)),
            "{error}"
        );
        mock.push("sync_future_models", Reply::Reject("bad".to_string()));
        let error = sync_future_models().await.expect_err("reject");
        assert_eq!(error.to_string(), "bad");
        mock.push_data("sync_future_models", serde_json::json!({"synced": "yes"}));
        let error = sync_future_models().await.expect_err("invalid");
        assert!(error.to_string().contains("invalid sync result"), "{error}");
    }

    #[tokio::test]
    async fn request_future_models_refresh_variants() {
        let mock = mock_agent();

        mock.push_data(
            "request_future_models_refresh",
            serde_json::json!({ "requested": true }),
        );
        let result = request_future_models_refresh().await.expect("request");
        assert!(result.requested);

        // The agent declined (backoff window open / no credential) — still a
        // success for the picker that asked.
        mock.push_data(
            "request_future_models_refresh",
            serde_json::json!({ "requested": false }),
        );
        assert!(
            !request_future_models_refresh()
                .await
                .expect("declined")
                .requested
        );

        // Down agent → not requested, not an error: opening a picker is not a
        // place to report a connection failure.
        let prev = std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("mock addr");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");
        let result = request_future_models_refresh().await.expect("down");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", prev);
        assert!(!result.requested);

        mock.push(
            "request_future_models_refresh",
            Reply::Status(tonic::Code::Internal, "boom"),
        );
        let error = request_future_models_refresh()
            .await
            .expect_err("transport");
        assert!(matches!(error, crate::Error::Message(_)), "{error}");
        mock.push(
            "request_future_models_refresh",
            Reply::Reject("bad".to_string()),
        );
        let error = request_future_models_refresh().await.expect_err("reject");
        assert_eq!(error.to_string(), "bad");
        mock.push_data("request_future_models_refresh", serde_json::json!({}));
        let error = request_future_models_refresh().await.expect_err("invalid");
        assert!(
            error.to_string().contains("invalid refresh result"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn run_snapshot_validates_identity_and_only_falls_back_for_explicit_unsupported() {
        let mock = mock_agent();
        let snapshot = serde_json::json!({"runSnapshot":true,"watermark":100,"events":[],
            "projection":{"runId":"r","cursor":100,"events":[{"type":"agent_start","idx":0}]}});
        mock.push_data("get_run_snapshot", snapshot.clone());
        assert_eq!(
            get_run_snapshot("s".into(), "r".into()).await.unwrap(),
            Some(snapshot.clone())
        );
        assert_eq!(mock.requests_of("get_run_snapshot")[0].run_id, "r");
        mock.push(
            "get_run_snapshot",
            Reply::Reject("unknown command: get_run_snapshot".into()),
        );
        assert!(get_run_snapshot("s".into(), "r".into())
            .await
            .unwrap()
            .is_none());
        mock.push(
            "get_run_snapshot",
            Reply::Reject("storage unreadable".into()),
        );
        assert!(get_run_snapshot("s".into(), "r".into()).await.is_err());
        mock.push(
            "get_run_snapshot",
            Reply::Status(tonic::Code::Unavailable, "offline"),
        );
        assert!(get_run_snapshot("s".into(), "r".into()).await.is_err());
        let mut wrong_run = snapshot.clone();
        wrong_run["projection"]["runId"] = serde_json::json!("other");
        mock.push_data("get_run_snapshot", wrong_run);
        assert!(get_run_snapshot("s".into(), "r".into()).await.is_err());
        let mut wrong_cursor = snapshot;
        wrong_cursor["watermark"] = serde_json::json!(101);
        mock.push_data("get_run_snapshot", wrong_cursor);
        assert!(get_run_snapshot("s".into(), "r".into()).await.is_err());
    }

    // ── get_events_since paging ───────────────────────────────────────

    #[tokio::test]
    async fn events_since_merges_pages_and_strips_has_more() {
        let mock = mock_agent();
        mock.push_data(
            "get_events_since",
            serde_json::json!({"events": [{"idx": 1}, {"idx": 2}], "hasMore": true}),
        );
        mock.push_data(
            "get_events_since",
            serde_json::json!({"events": [{"idx": 3}], "hasMore": false}),
        );
        let merged = get_events_since("sess-1".to_string(), "run-1".to_string(), -1)
            .await
            .expect("merged");
        let idxs: Vec<i64> = merged["events"]
            .as_array()
            .expect("array")
            .iter()
            .map(|event| event["idx"].as_i64().unwrap_or_default())
            .collect();
        assert_eq!(idxs, vec![1, 2, 3]);
        assert!(
            merged.get("hasMore").is_none(),
            "merged envelope drops hasMore"
        );

        let requests = mock.requests_of("get_events_since");
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].since_idx, -1);
        assert_eq!(requests[0].max_events, EVENTS_PAGE_SIZE);
        assert_eq!(requests[1].since_idx, 2, "paging resumes at the last idx");
        assert_eq!(requests[0].run_id, "run-1");
    }

    #[tokio::test]
    async fn events_since_pins_the_first_durable_watermark_on_following_agent_pages() {
        let mock = mock_agent();
        mock.push_typed_data(
            "get_events_since",
            serde_json::json!({"runId":"r","events":[{"idx":1}],"hasMore":true,"watermark":3}),
        );
        mock.push_typed_data("get_events_since", serde_json::json!({"runId":"r","events":[{"idx":2},{"idx":3}],"hasMore":false,"watermark":3}));
        let result = get_events_since("s".into(), "r".into(), -1).await.unwrap();
        assert_eq!(result["watermark"], 3);
        assert_eq!(result["events"].as_array().unwrap().len(), 3);
        let requests = mock.requests_of("get_events_since");
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].replay_until_idx, None);
        assert_eq!(requests[1].replay_until_idx, Some(3));
    }

    #[tokio::test]
    async fn events_since_refuses_a_window_that_changes_between_agent_pages() {
        let mock = mock_agent();
        mock.push_typed_data(
            "get_events_since",
            serde_json::json!({"runId":"r","events":[{"idx":1}],"hasMore":true,"watermark":3}),
        );
        mock.push_typed_data(
            "get_events_since",
            serde_json::json!({"runId":"r","events":[{"idx":2}],"hasMore":false,"watermark":4}),
        );
        assert!(get_events_since("s".into(), "r".into(), -1)
            .await
            .unwrap_err()
            .to_string()
            .contains("replay_window_changed"));
    }

    #[tokio::test]
    async fn events_since_remote_page_is_bounded_and_preserves_has_more() {
        let mock = mock_agent();
        mock.push_typed_data(
            "get_events_since",
            serde_json::json!({"runId": "r", "events": [{"idx": 100}], "hasMore": true}),
        );
        let page = get_events_since_page("s".into(), "r".into(), 99, 100)
            .await
            .unwrap();
        assert_eq!(page["hasMore"], true);
        assert_eq!(page["events"][0]["idx"], 100);
        let requests = mock.requests_of("get_events_since");
        assert_eq!(
            requests.len(),
            1,
            "must not drain the remaining Agent pages"
        );
        assert_eq!(requests[0].max_events, 100);
        assert_eq!(requests[0].since_idx, 99);
        assert_eq!(requests[0].run_id, "r");
    }

    #[tokio::test]
    async fn events_since_payload_decodes_typed_pages_without_json_reparse() {
        let mock = mock_agent();
        mock.push_typed_data(
            "get_events_since",
            serde_json::json!({
                "runId": "run-typed",
                "events": [
                    {
                        "type": "thinking_delta",
                        "data": "{\"text\":\"reason\"}",
                        "runId": "run-typed",
                        "idx": 0
                    },
                    {
                        "type": "text_chunk",
                        "data": "{\"text\":\"answer\"}",
                        "runId": "run-typed",
                        "idx": 1
                    }
                ],
                "truncated": false,
                "hasMore": false
            }),
        );

        let replay =
            get_events_since_payload("session-typed".to_string(), "run-typed".to_string(), -1)
                .await
                .expect("typed replay");

        assert_eq!(replay.run_id, "run-typed");
        assert_eq!(replay.events.len(), 2);
        assert_eq!(replay.events[0].event_type, "thinking_delta");
        assert_eq!(replay.events[0].data, r#"{"text":"reason"}"#);
        assert_eq!(replay.events[1].event_type, "text_chunk");
        assert_eq!(replay.events[1].data, r#"{"text":"answer"}"#);
        assert!(!replay.has_more);
    }

    #[tokio::test]
    async fn events_since_payload_rejects_cross_run_response() {
        let mock = mock_agent();
        mock.push_typed_data(
            "get_events_since",
            serde_json::json!({
                "runId": "wrong-run",
                "events": [],
                "truncated": false
            }),
        );

        let error =
            get_events_since_payload("session-typed".to_string(), "expected-run".to_string(), -1)
                .await
                .expect_err("cross-run replay must fail");
        assert!(error.to_string().contains("wrong-run"), "{error}");
        assert!(error.to_string().contains("expected-run"), "{error}");
    }

    #[tokio::test]
    async fn events_since_empty_and_terminating_pages() {
        let mock = mock_agent();

        // Empty data payload → empty envelope.
        mock.push("get_events_since", Reply::Data(String::new()));
        let merged = get_events_since("s".to_string(), "r".to_string(), 0)
            .await
            .expect("empty");
        assert_eq!(
            merged,
            serde_json::json!({"runId": "r", "events": [], "truncated": false})
        );

        // A non-advancing hasMore page is a protocol error, never a silently
        // truncated successful replay.
        mock.push_data(
            "get_events_since",
            serde_json::json!({"events": [{"idx": 5}], "hasMore": true}),
        );
        let error = get_events_since("s".to_string(), "r".to_string(), 5)
            .await
            .expect_err("non-advancing replay must be rejected");
        assert!(error.to_string().contains("did not advance"), "{error}");

        // Transport failure and rejection.
        mock.push(
            "get_events_since",
            Reply::Status(tonic::Code::Internal, "boom"),
        );
        let error = get_events_since("s".to_string(), "r".to_string(), 0)
            .await
            .expect_err("transport");
        assert!(
            error.to_string().contains("get_events_since failed"),
            "{error}"
        );

        // OutOfRange (the agent rejecting its own oversized tail) gets the
        // tailored rebuild-and-restart message.
        mock.push(
            "get_events_since",
            Reply::Status(tonic::Code::OutOfRange, "too big"),
        );
        let error = get_events_since("s".to_string(), "r".to_string(), 0)
            .await
            .expect_err("out-of-range");
        assert!(
            error.to_string().contains("exceeded the 32 MiB gRPC cap"),
            "{error}"
        );
        mock.push("get_events_since", Reply::Reject("stale run".to_string()));
        let error = get_events_since("s".to_string(), "r".to_string(), 0)
            .await
            .expect_err("reject");
        assert_eq!(error.to_string(), "stale run");
    }

    // ── provision_agent_session ───────────────────────────────────────

    #[tokio::test]
    async fn provision_creates_and_records_the_agent_session() {
        let home = TestHome::new("bridge-provision");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, None);

        mock.push_data("new_session", serde_json::json!({"sessionId": "sess-prov"}));
        let session_id = provision_agent_session(
            &thread.id,
            Some("future/k3".to_string()),
            Some("high".to_string()),
        )
        .await
        .expect("provision");
        assert_eq!(session_id, "sess-prov");
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("thread")
                .expect("exists")
                .agent_session_id
                .as_deref(),
            Some("sess-prov")
        );
        let created = &mock.requests_of("new_session")[0];
        assert_eq!(created.cwd, workspace.path);
        assert_eq!(created.model_id, "future/k3");
        assert_eq!(created.level, "high");
        assert_eq!(
            mock.requests_of("set_permission_level")[0].level,
            "workspace"
        );
        assert_eq!(mock.requests_of("set_sandbox_policy").len(), 1);

        // Unknown thread → workspace path resolution fails first.
        let error = provision_agent_session("no-such-thread", None, None)
            .await
            .expect_err("missing thread");
        assert_eq!(error.to_string(), "Thread could not be loaded.");
    }

    // ── session_has_entries ───────────────────────────────────────────

    /// A session that holds only the `session_info` snapshot it was born with
    /// holds no record: that is the shell a task run leaves when its prompt never
    /// reached the Agent (and what `future session transcript` reports as empty).
    #[tokio::test]
    async fn a_session_with_only_its_birth_snapshot_has_no_entries() {
        let _home = TestHome::new("bridge-empty-session");
        let mock = mock_agent();
        mock.push_typed_data(
            "get_session_entries",
            serde_json::json!({"entries": [
                {"id":"s1", "kind":"session_info", "role":"", "createdAtMs":1000, "blocks":[]}
            ]}),
        );
        assert!(!session_has_entries("sess-born")
            .await
            .expect("history read"));
    }

    /// …and one record is enough. A page that reports more behind it is never an
    /// empty session either, whatever its first entries are — reading one page
    /// and calling it empty would throw a conversation away.
    #[tokio::test]
    async fn a_session_with_a_turn_has_entries_even_when_the_page_is_cut_short() {
        let _home = TestHome::new("bridge-filled-session");
        let mock = mock_agent();
        for page in [
            serde_json::json!({"entries": [
                {"id":"s1", "kind":"session_info", "role":"", "createdAtMs":1000, "blocks":[]},
                {"id":"u1", "kind":"user", "role":"user", "createdAtMs":1001, "blocks":[]}
            ]}),
            serde_json::json!({"hasMore": true, "entries": [
                {"id":"s1", "kind":"session_info", "role":"", "createdAtMs":1000, "blocks":[]}
            ]}),
        ] {
            mock.push_typed_data("get_session_entries", page);
            assert!(session_has_entries("sess-filled")
                .await
                .expect("history read"));
        }
    }

    // ── delete outbox ─────────────────────────────────────────────────

    fn enqueue_delete(home: &TestHome, session_id: &str) {
        // Distinct, increasing requested_at keeps delivery order deterministic.
        static SEQ: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
        let conn =
            rusqlite::Connection::open(home.path().join(".future/app/app.db")).expect("open db");
        conn.execute(
            "INSERT INTO agent_delete_outbox(session_id, requested_at, attempts) VALUES (?1, ?2, 0)",
            rusqlite::params![
                session_id,
                SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ],
        )
        .expect("enqueue");
        conn.execute("INSERT INTO agent_delete_sources(session_id,database_id) VALUES (?1,'test-agent-database')",[session_id]).unwrap();
    }

    fn delete_reply(outcomes: &[(&str, bool, &str)]) -> serde_json::Value {
        serde_json::json!({"results": outcomes.iter().map(|(session, deleted, error)| {
            serde_json::json!({"sessionId": session, "deleted": deleted, "error": error,
                "errorCode": if *deleted { "" } else { "deleting" },
                "errorData": if *deleted { serde_json::Value::Null }
                    else { serde_json::json!({"retryable": true}) }})
        }).collect::<Vec<_>>()})
    }

    #[tokio::test]
    async fn delete_outbox_delivers_acknowledges_and_notes_failures() {
        let home = TestHome::new("bridge-outbox");
        let mock = mock_agent();
        reconcile_delete_outbox().await;
        assert!(mock.requests().is_empty());

        enqueue_delete(&home, "sess-del-ok");
        enqueue_delete(&home, "sess-del-gone");
        enqueue_delete(&home, "sess-del-busy");
        mock.push_data(
            "delete_sessions",
            delete_reply(&[
                ("sess-del-ok", true, ""),
                ("sess-del-gone", true, ""),
                ("sess-del-busy", false, "session is running"),
            ]),
        );
        reconcile_delete_outbox().await;
        assert!(!crate::store::is_agent_session_tombstoned("sess-del-ok").unwrap());
        assert!(!crate::store::is_agent_session_tombstoned("sess-del-gone").unwrap());
        assert!(crate::store::is_agent_session_tombstoned("sess-del-busy").unwrap());
        assert_eq!(mock.requests_of("delete_sessions").len(), 1);

        enqueue_delete(&home, "sess-del-down");
        mock.push(
            "delete_sessions",
            Reply::Status(tonic::Code::Unavailable, "down"),
        );
        reconcile_delete_outbox().await;
        assert!(crate::store::is_agent_session_tombstoned("sess-del-down").unwrap());
        assert!(crate::store::is_agent_session_tombstoned("sess-del-busy").unwrap());
        let prev = break_home();
        reconcile_delete_outbox().await;
        restore_home(prev);
    }

    #[tokio::test]
    async fn delete_outbox_acknowledges_missing_sessions_but_keeps_storage_failures() {
        let home = TestHome::new("bridge-outbox-missing");
        let mock = mock_agent();
        for session in ["coded-missing", "legacy-missing", "storage-failure"] {
            enqueue_delete(&home, session);
        }
        mock.push_data(
            "delete_sessions",
            serde_json::json!({"results": [
                {"sessionId":"coded-missing","deleted":false,"error":"absent",
                 "errorCode":"session_not_found","errorData":null},
                {"sessionId":"legacy-missing","deleted":false,"error":"No such session",
                 "errorCode":"","errorData":null},
                {"sessionId":"storage-failure","deleted":false,
                 "error":"session not found in recovery archive",
                 "errorCode":"session_storage_unavailable","errorData":{"retryable":true}}
            ]}),
        );

        reconcile_delete_outbox().await;

        assert_eq!(
            crate::store::pending_agent_session_deletes().unwrap(),
            vec!["storage-failure"]
        );
    }

    #[tokio::test]
    async fn delete_outbox_retains_foreign_and_unverified_intent() {
        let home = TestHome::new("delete-source-fence");
        let mock = mock_agent();
        enqueue_delete(&home, "owned-elsewhere");
        enqueue_delete(&home, "unknown-source");
        let conn = rusqlite::Connection::open(home.path().join(".future/app/app.db")).unwrap();
        conn.execute("UPDATE agent_delete_sources SET database_id='original-database' WHERE session_id='owned-elsewhere'",[]).unwrap();
        conn.execute(
            "DELETE FROM agent_delete_sources WHERE session_id='unknown-source'",
            [],
        )
        .unwrap();
        reconcile_delete_outbox().await;
        assert!(mock.requests_of("delete_sessions").is_empty());
        assert_eq!(
            crate::store::pending_agent_session_deletes().unwrap().len(),
            2
        );
        mock.push_data("get_session_presence",serde_json::json!({"databaseId":"original-database","restoreGeneration":"restored","sessions":[]}));
        reconcile_delete_outbox().await;
        assert_eq!(
            mock.requests_of("delete_sessions")[0].session_ids,
            vec!["owned-elsewhere"]
        );
        assert_eq!(
            crate::store::pending_agent_session_deletes().unwrap(),
            vec!["unknown-source"]
        );
    }

    #[test]
    fn deletion_source_survives_thread_deletion_and_explicit_reset() {
        let home = TestHome::new("delete-source-reset");
        let workspace = seed_workspace(home.path(), "delete");
        let thread = seed_thread(&workspace.id, Some("session"));
        crate::store::record_thread_source(
            &thread.id,
            "session",
            "original-database",
            "generation",
        )
        .unwrap();
        crate::store::delete_thread_tree(&thread.id, false).unwrap();
        crate::store::clear_all_data().unwrap();
        assert_eq!(
            crate::store::pending_agent_session_deletes_with_sources().unwrap(),
            vec![("session".into(), Some("original-database".into()))]
        );
    }

    #[tokio::test]
    async fn delete_outbox_keeps_intent_when_the_agent_is_unreachable_or_unclear() {
        let home = TestHome::new("bridge-outbox-unclear");
        let mock = mock_agent();

        // The Agent cannot be attached at all: intent must stay durable rather
        // than being dropped on the floor.
        enqueue_delete(&home, "sess-del-unreachable");
        let previous = std::env::var("FUTURE_AGENT_GRPC_ADDR").ok();
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");
        reconcile_delete_outbox().await;
        match previous {
            Some(value) => std::env::set_var("FUTURE_AGENT_GRPC_ADDR", value),
            None => std::env::remove_var("FUTURE_AGENT_GRPC_ADDR"),
        }
        assert!(
            crate::store::is_agent_session_tombstoned("sess-del-unreachable").unwrap(),
            "an unattachable Agent must not clear the deletion intent"
        );

        // A reply that is a success but not a decodable deletion page is
        // ambiguous: keep the tombstone and do not panic on the decode error.
        enqueue_delete(&home, "sess-del-garbled");
        mock.push_data(
            "delete_sessions",
            serde_json::json!({"results": "not-a-page"}),
        );
        reconcile_delete_outbox().await;
        assert!(crate::store::is_agent_session_tombstoned("sess-del-garbled").unwrap());

        // A refusal with no message still records a reason, so the user is not
        // shown an empty diagnostic. The reply answers *every* pending session
        // (the unattachable one from above included) so it is unambiguous and
        // reaches the per-result projection.
        enqueue_delete(&home, "sess-del-unnamed");
        let results = crate::store::pending_agent_session_deletes()
            .unwrap()
            .iter()
            .map(|session_id| {
                let deleted = session_id != "sess-del-unnamed";
                serde_json::json!({
                    "sessionId": session_id,
                    "deleted": deleted,
                    "error": "",
                    "errorCode": if deleted { "" } else { "deleting" },
                    "errorData": null
                })
            })
            .collect::<Vec<_>>();
        mock.push_data("delete_sessions", serde_json::json!({"results": results}));
        reconcile_delete_outbox().await;
        assert!(
            crate::store::is_agent_session_tombstoned("sess-del-unnamed").unwrap(),
            "a refusal without a message still keeps the intent"
        );
        let pending = crate::store::pending_agent_session_deletes().unwrap();
        assert!(pending.contains(&"sess-del-unnamed".to_string()));
    }

    #[tokio::test]
    async fn delete_outbox_bounds_batches_and_preserves_ambiguous_replies() {
        let home = TestHome::new("bridge-outbox-batches");
        let mock = mock_agent();
        for i in 0..33 {
            enqueue_delete(&home, &format!("sess-{i}"));
        }
        reconcile_delete_outbox().await;
        let requests = mock.requests_of("delete_sessions");
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].session_ids.len(), 32);
        assert_eq!(requests[1].session_ids.len(), 1);
        assert!(crate::store::pending_agent_session_deletes()
            .unwrap()
            .is_empty());

        enqueue_delete(&home, "a");
        enqueue_delete(&home, "b");
        // Missing, duplicated and unrelated successful outcomes must never
        // clear either tombstone, even when the response itself says success.
        for outcomes in [
            vec![("a", true, "")],
            vec![("a", true, ""), ("a", true, "")],
            vec![("a", true, ""), ("foreign", true, "")],
        ] {
            mock.push_data("delete_sessions", delete_reply(&outcomes));
            reconcile_delete_outbox().await;
            assert!(crate::store::is_agent_session_tombstoned("a").unwrap());
            assert!(crate::store::is_agent_session_tombstoned("b").unwrap());
        }
        mock.push(
            "delete_sessions",
            Reply::Reject("storage unavailable".into()),
        );
        reconcile_delete_outbox().await;
        assert_eq!(
            crate::store::pending_agent_session_deletes().unwrap().len(),
            2
        );
        // Retried deletion is idempotent and eventually clears both rows.
        reconcile_delete_outbox().await;
        assert!(crate::store::pending_agent_session_deletes()
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn concurrent_delete_outbox_drains_send_only_one_batch() {
        let home = TestHome::new("bridge-outbox-concurrent");
        let mock = mock_agent();
        enqueue_delete(&home, "concurrent-session");
        let (entered, arrived) = tokio::sync::oneshot::channel();
        let (reply, data) = tokio::sync::oneshot::channel();
        mock.push("delete_sessions", Reply::Deferred { entered, data });
        let first = tokio::spawn(reconcile_delete_outbox());
        arrived.await.unwrap();
        reconcile_delete_outbox().await;
        assert_eq!(mock.requests_of("delete_sessions").len(), 1);
        reply
            .send(delete_reply(&[("concurrent-session", true, "")]))
            .unwrap();
        first.await.unwrap();
        assert!(!crate::store::is_agent_session_tombstoned("concurrent-session").unwrap());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delete_outbox_worker_loops_until_stopped() {
        let home = TestHome::new("bridge-outbox-worker");
        let mock = mock_agent();
        enqueue_delete(&home, "sess-worker");
        mock.push_data(
            "delete_sessions",
            delete_reply(&[("sess-worker", true, "")]),
        );
        std::env::set_var("FUTURE_TEST_OUTBOX_INTERVAL_MS", "20");

        spawn_delete_outbox_worker();
        // Wait for the worker to deliver the pending deletion.
        for _ in 0..100 {
            if !crate::store::is_agent_session_tombstoned("sess-worker").expect("query") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(!crate::store::is_agent_session_tombstoned("sess-worker").expect("query"));
        TEST_OUTBOX_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        std::env::remove_var("FUTURE_TEST_OUTBOX_INTERVAL_MS");
        // With the shrink seam removed the default (5s) interval is used.
        assert_eq!(delete_outbox_interval(), std::time::Duration::from_secs(5));
    }

    // ── active run watchdog ───────────────────────────────────────────

    #[tokio::test]
    async fn watchdog_pass_skips_young_runs_and_reconciles_old_ones() {
        let home = TestHome::new("bridge-watchdog-pass");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = seed_run(&thread.id);
        let mut memory = WatchdogMemory::default();

        // A young run (now) is inside the grace window → skipped silently.
        let now = run.created_at;
        active_run_watchdog_pass(now, &mut memory).await;
        assert!(mock.requests().is_empty());

        // Aged past the grace window: the agent has no marker and the run is
        // below the orphan age → Skip (row untouched), but the probe went out.
        mock.push_run_state(&run.id, serde_json::json!({"isStreaming": false}));
        let aged_now = run.created_at + (WATCHDOG_GRACE_SECS as i64 + 1) * 1000;
        active_run_watchdog_pass(aged_now, &mut memory).await;
        assert_eq!(mock.requests_of("get_state").len(), 1);
        assert_eq!(mock.requests_of("get_state")[0].run_id, run.id);
        assert_eq!(
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("some")
                .status,
            "running"
        );

        // Past the orphan age with no marker → settled failed.
        mock.push_run_state(&run.id, serde_json::json!({"isStreaming": false}));
        let orphan_now = run.created_at + (WATCHDOG_ORPHAN_SECS as i64) * 1000;
        active_run_watchdog_pass(orphan_now, &mut memory).await;
        let record = crate::store::get_run(&run.id).expect("run").expect("some");
        assert_eq!(record.status, "failed");
        assert_eq!(record.error_type.as_deref(), Some("stream_interrupted"));

        // Reconcile transport error on an aged active run → logged, row
        // untouched (the watchdog continues instead of propagating).
        let run2 = seed_run(&thread.id);
        mock.push(
            &format!("get_state#{}", run2.id),
            Reply::Status(tonic::Code::Unavailable, "down"),
        );
        active_run_watchdog_pass(orphan_now, &mut memory).await;
        assert_eq!(
            crate::store::get_run(&run2.id)
                .expect("run")
                .expect("some")
                .status,
            "running",
            "transport error leaves the row untouched"
        );

        // Store unreadable → the pass returns immediately.
        let prev = break_home();
        active_run_watchdog_pass(orphan_now, &mut memory).await;
        restore_home(prev);
    }

    /// A run whose reconcile fails the *same* way every pass will never heal by
    /// being asked again. Measured 2026-11-01: two runs retried every 30 s from
    /// 06:21 to 14:54 (91 log lines), settled only by restarting the Agent, and
    /// the row kept the conversation reading as "generating" the whole time.
    #[tokio::test]
    async fn watchdog_gives_up_on_a_run_it_can_never_reconcile() {
        let home = TestHome::new("bridge-watchdog-give-up");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-give-up"));
        let run = seed_run(&thread.id);
        let mut memory = WatchdogMemory::default();
        let now = run.created_at + (WATCHDOG_GRACE_SECS as i64 + 1) * 1000;

        let status = || {
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("some")
                .status
        };

        // One short of the threshold: still retrying, row untouched.
        for _ in 0..WATCHDOG_RECONCILE_GIVE_UP_PASSES - 1 {
            mock.push(
                &format!("get_state#{}", run.id),
                Reply::Status(tonic::Code::Unavailable, "down"),
            );
            active_run_watchdog_pass(now, &mut memory).await;
            assert_eq!(status(), "running");
        }

        // A *different* error is a different diagnosis: it restarts the count
        // rather than inheriting the streak.
        mock.push(
            &format!("get_state#{}", run.id),
            Reply::Status(tonic::Code::Unavailable, "still down"),
        );
        active_run_watchdog_pass(now, &mut memory).await;
        assert_eq!(status(), "running", "a changed error restarts the count");

        // The same error again, to the threshold: settled once, with a reason.
        for _ in 0..WATCHDOG_RECONCILE_GIVE_UP_PASSES {
            mock.push(
                &format!("get_state#{}", run.id),
                Reply::Status(tonic::Code::Unavailable, "still down"),
            );
            active_run_watchdog_pass(now, &mut memory).await;
            if status() != "running" {
                break;
            }
        }
        let record = crate::store::get_run(&run.id).expect("run").expect("some");
        assert_eq!(record.status, "failed");
        assert_eq!(record.error_type.as_deref(), Some("stream_interrupted"));
        let message = record.error_message.unwrap_or_default();
        assert!(
            message.contains("could not reconcile"),
            "the row must say why it was settled: {message}"
        );
        assert!(
            message.contains("watchdog passes"),
            "and how long it tried: {message}"
        );

        // Nothing is retried after the give-up: one more pass sends no probe.
        let probes = mock.requests_of("get_state").len();
        active_run_watchdog_pass(now, &mut memory).await;
        assert_eq!(
            mock.requests_of("get_state").len(),
            probes,
            "a settled run leaves the active set"
        );
    }

    // ── settled-run repair ───────────────────────────────────────────

    /// Settle a seeded run the way the frontend's failure path does: status and
    /// message only (no `error_type`), which is what the repair pass has to
    /// recognize.
    fn failed_run(thread_id: &str) -> crate::store::RunRecord {
        let run = seed_run(thread_id);
        crate::store::update_run_status_if_active(crate::store::UpdateRunStatusInput {
            run_id: run.id.clone(),
            status: "failed".to_string(),
            error_message: Some("[RESPONSE_UNCONFIRMED] response did not complete".to_string()),
            error_type: None,
        })
        .expect("settle failed");
        crate::store::get_run(&run.id).expect("run").expect("row")
    }

    /// The Agent's ledger reads issued for one run id (the pass probes by run id,
    /// so this counts only the repair pass' own reads — not an observer's).
    fn ledger_reads(mock: &MockAgentGuard, run_id: &str) -> usize {
        mock.requests_of("get_state")
            .iter()
            .filter(|request| request.run_id == run_id)
            .count()
    }

    #[tokio::test]
    async fn watchdog_revives_a_failed_row_the_agent_still_owns() {
        // The regression this pass exists for: an accepted-but-queued prompt
        // returns its invoke response at the ack, so the row is settled `failed`
        // while the Agent still owes that run an answer. Nothing drives a
        // terminal run, so it would stay failed for the rest of the run's life.
        let home = TestHome::new("bridge-settled-revive");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = failed_run(&thread.id);
        let mut memory = WatchdogMemory::default();
        assert!(mock.requests().is_empty());

        // Our run is queued behind the one the Agent is executing.
        mock.push_run_state(
            &run.id,
            serde_json::json!({
                "isStreaming": true,
                "activeRun": {"runId": "run-active"},
                "queuedRuns": [{"runId": run.id, "queuePosition": 1}],
            }),
        );
        active_run_watchdog_pass(run.updated_at + 30_000, &mut memory).await;

        assert_eq!(ledger_reads(&mock, &run.id), 1);
        let record = crate::store::get_run(&run.id).expect("run").expect("some");
        // Restored as *queued*, not `running`: the ledger owns this run, but it
        // is holding it behind the one executing. `running` put a turn that has
        // not started on the "latest run" seat, and the open conversation then
        // drew a live preview bubble for it — the duplicate empty reply of
        // 2026-11-26.
        assert_eq!(
            record.status,
            crate::store::QUEUED_RUN_STATUS,
            "the ledger owns this run, but is only holding it"
        );
        assert_eq!(record.error_message, None);
        assert_eq!(
            record.error_type.as_deref(),
            Some("queue_accepted"),
            "the same marker `mark_run_queued` writes for an accepted turn"
        );
        assert_eq!(record.ended_at, None);
    }

    #[tokio::test]
    async fn watchdog_settles_a_failed_row_the_agent_completed() {
        // The other half of the same repair: by the time we look, the Agent has
        // already finished the run it was working on. Its own duration, anchored
        // on our row's start, is what the row's end time becomes.
        let home = TestHome::new("bridge-settled-complete");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = failed_run(&thread.id);
        let mut memory = WatchdogMemory::default();
        let started_at = run.started_at.expect("seeded start");

        mock.push_run_state(
            &run.id,
            serde_json::json!({"requestedRun": {"runId": run.id, "status": "completed", "durationMs": 90_000}}),
        );
        active_run_watchdog_pass(run.updated_at + 30_000, &mut memory).await;

        let record = crate::store::get_run(&run.id).expect("run").expect("some");
        assert_eq!(record.status, "completed");
        assert_eq!(record.error_message, None, "the failure message is gone");
        assert_eq!(record.error_type, None);
        assert_eq!(record.ended_at, Some(started_at + 90_000));
    }

    #[tokio::test]
    async fn watchdog_leaves_an_agreed_failure_and_stops_re_reading_it() {
        // The Agent reports the run failed too. The row keeps the desktop's own
        // message (it is the one written for the reader), and the read is not
        // repeated on every tick: a row cannot settle twice.
        let home = TestHome::new("bridge-settled-agreed");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = failed_run(&thread.id);
        let mut memory = WatchdogMemory::default();
        let now = run.updated_at + 30_000;

        mock.push_run_state(
            &run.id,
            serde_json::json!({"requestedRun": {"runId": run.id, "status": "error", "error": "model exploded"}}),
        );
        active_run_watchdog_pass(now, &mut memory).await;
        let record = crate::store::get_run(&run.id).expect("run").expect("some");
        assert_eq!(record.status, "failed");
        assert_eq!(
            record.error_message.as_deref(),
            Some("[RESPONSE_UNCONFIRMED] response did not complete")
        );

        // A later pass has nothing left to ask about this row.
        let reads = ledger_reads(&mock, &run.id);
        active_run_watchdog_pass(now + 60_000, &mut memory).await;
        assert_eq!(ledger_reads(&mock, &run.id), reads);
    }

    #[tokio::test]
    async fn watchdog_retries_a_settled_row_the_agent_could_not_be_asked_about() {
        // A non-answer is not an answer: the row is left alone AND not
        // remembered, so the next tick asks again (the Agent may be restarting).
        let home = TestHome::new("bridge-settled-retry");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = failed_run(&thread.id);
        let mut memory = WatchdogMemory::default();
        let now = run.updated_at + 30_000;

        mock.push(
            &format!("get_state#{}", run.id),
            Reply::Status(tonic::Code::Unavailable, "down"),
        );
        active_run_watchdog_pass(now, &mut memory).await;
        assert_eq!(
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("some")
                .status,
            "failed"
        );

        mock.push_run_state(
            &run.id,
            serde_json::json!({"requestedRun": {"runId": run.id, "status": "completed"}}),
        );
        active_run_watchdog_pass(now + 30_000, &mut memory).await;
        assert_eq!(
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("some")
                .status,
            "completed"
        );
    }

    #[tokio::test]
    async fn watchdog_leaves_a_settled_row_the_agent_refuses_to_resolve() {
        // The Agent answers — successfully, and says no: it cannot resolve this
        // session, so its ledger says nothing about the row either way. That is
        // `Unknown`, which must leave the row exactly as it was and must NOT be
        // memoized as verified (the session may reappear after a restart), so the
        // row stays a candidate for the next pass.
        let home = TestHome::new("bridge-settled-unknown");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-unknown"));
        let run = failed_run(&thread.id);
        let mut memory = WatchdogMemory::default();
        let now = run.updated_at + 30_000;

        // A refused read: `success = false`, so the pass gets an answer rather
        // than a transport error.
        mock.push(
            &format!("get_state#{}", run.id),
            Reply::Reject("unknown session".into()),
        );
        active_run_watchdog_pass(now, &mut memory).await;
        assert_eq!(ledger_reads(&mock, &run.id), 1, "the ledger was read once");
        let record = crate::store::get_run(&run.id).expect("run").expect("some");
        assert_eq!(
            record.status, "failed",
            "a non-answer never rewrites the row"
        );
        assert_eq!(
            record.error_message.as_deref(),
            Some("[RESPONSE_UNCONFIRMED] response did not complete"),
            "its own message stays"
        );

        // Not memoized: the next pass asks again (a second read).
        mock.push(
            &format!("get_state#{}", run.id),
            Reply::Reject("unknown session".into()),
        );
        active_run_watchdog_pass(now + 30_000, &mut memory).await;
        assert_eq!(ledger_reads(&mock, &run.id), 2);
        assert!(
            memory.settled_verified_count() == 0,
            "Unknown is not Verified"
        );
    }

    #[tokio::test]
    async fn watchdog_never_asks_about_a_row_the_user_settled() {
        // Scope guard: only the two terminal shapes the desktop writes without the
        // Agent's evidence are candidates. A user abort — and a completed row,
        // which has the Agent's own marker behind it — are never re-read, let
        // alone rewritten.
        let home = TestHome::new("bridge-settled-scope");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let aborted = seed_run(&thread.id);
        crate::store::update_run_status_if_active(crate::store::UpdateRunStatusInput {
            run_id: aborted.id.clone(),
            status: "cancelled".to_string(),
            error_message: Some("Terminated by user.".to_string()),
            error_type: Some("abort_requested".to_string()),
        })
        .expect("user abort");
        let done = seed_run(&thread.id);
        crate::store::update_run_status_if_active(crate::store::UpdateRunStatusInput {
            run_id: done.id.clone(),
            status: "completed".to_string(),
            error_message: None,
            error_type: None,
        })
        .expect("complete");
        let mut memory = WatchdogMemory::default();

        active_run_watchdog_pass(done.updated_at + 30_000, &mut memory).await;

        assert_eq!(ledger_reads(&mock, &aborted.id), 0);
        assert_eq!(ledger_reads(&mock, &done.id), 0);
        let aborted_row = crate::store::get_run(&aborted.id)
            .expect("run")
            .expect("some");
        assert_eq!(aborted_row.status, "cancelled");
        assert_eq!(
            aborted_row.error_message.as_deref(),
            Some("Terminated by user.")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn watchdog_loop_ticks_and_stops() {
        let _home = TestHome::new("bridge-watchdog-loop");
        let mock = mock_agent();
        std::env::set_var("FUTURE_TEST_WATCHDOG_INTERVAL_MS", "20");
        spawn_active_run_watchdog();

        // Agent unreachable (unparseable endpoint): the tick continues quietly.
        let prev = std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("mock addr");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", prev);

        // Agent reachable: the pass runs (no active runs → no probe traffic,
        // but the tick exercises the full loop).
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        TEST_WATCHDOG_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        std::env::remove_var("FUTURE_TEST_WATCHDOG_INTERVAL_MS");
        // With the shrink seam removed the default interval is used.
        assert_eq!(
            watchdog_interval(),
            std::time::Duration::from_secs(WATCHDOG_INTERVAL_SECS)
        );
        let _ = &mock;
    }

    #[tokio::test]
    async fn reconcile_active_run_once_variants() {
        let home = TestHome::new("bridge-reconcile-once");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-1"));
        let run = seed_run(&thread.id);
        let active = crate::store::ActiveRun {
            run_id: run.id.clone(),
            thread_id: thread.id.clone(),
            session_id: "sess-1".to_string(),
            created_at: run.created_at,
        };

        // Agent still streaming this run → observer ensured (attach action).
        mock.push_run_state(
            &run.id,
            serde_json::json!({"isStreaming": true, "activeRun": {"runId": run.id}}),
        );
        reconcile_active_run_once(&active, &run.id, 120)
            .await
            .expect("attach");

        // Durable terminal marker → mirrored onto the row.
        mock.push_run_state(
            &run.id,
            serde_json::json!({"requestedRun": {"status": "completed"}}),
        );
        reconcile_active_run_once(&active, &run.id, 120)
            .await
            .expect("settle");
        assert_eq!(
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("some")
                .status,
            "completed"
        );

        // get_state rejected → row untouched, Ok.
        mock.push(
            &format!("get_state#{}", run.id),
            Reply::Reject("unknown session".to_string()),
        );
        reconcile_active_run_once(&active, &run.id, 120)
            .await
            .expect("rejected is ok");

        // A session the Agent has no record of, past the orphan age → the row
        // is settled. No run and no session can ever reconcile it, and leaving
        // it non-terminal keeps the conversation reading as "generating" and
        // blocks that conversation's deletion, which waits for the session to
        // stop. The legacy wording covers an agent older than the error code.
        let run_missing = seed_run(&thread.id);
        let active_missing = crate::store::ActiveRun {
            run_id: run_missing.id.clone(),
            thread_id: thread.id.clone(),
            session_id: "thread-20260927-000000-abcdef".to_string(),
            created_at: run_missing.created_at,
        };
        mock.push(
            &format!("get_state#{}", run_missing.id),
            Reply::Reject("session not found".to_string()),
        );
        reconcile_active_run_once(&active_missing, &run_missing.id, WATCHDOG_ORPHAN_SECS + 60)
            .await
            .expect("settle missing session");
        let settled = crate::store::get_run(&run_missing.id)
            .expect("run")
            .expect("some");
        assert_eq!(settled.status, "failed");
        assert_eq!(settled.error_type.as_deref(), Some("stream_interrupted"));
        assert!(settled.ended_at.is_some(), "the row ends when it settles");

        // ...but not while the row is still inside the orphan age: the prompt
        // may yet arrive and create the session.
        let run_fresh = seed_run(&thread.id);
        let active_fresh = crate::store::ActiveRun {
            run_id: run_fresh.id.clone(),
            thread_id: thread.id.clone(),
            session_id: "thread-20260927-000001-abcdef".to_string(),
            created_at: run_fresh.created_at,
        };
        mock.push(
            &format!("get_state#{}", run_fresh.id),
            Reply::Reject("session not found".to_string()),
        );
        reconcile_active_run_once(&active_fresh, &run_fresh.id, WATCHDOG_ORPHAN_SECS - 60)
            .await
            .expect("young rows are left alone");
        assert_eq!(
            crate::store::get_run(&run_fresh.id)
                .expect("run")
                .expect("some")
                .status,
            "running"
        );

        // Transport failure → Err (the watchdog logs it).
        mock.push(
            &format!("get_state#{}", run.id),
            Reply::Status(tonic::Code::Unavailable, "down"),
        );
        let error = reconcile_active_run_once(&active, &run.id, 120)
            .await
            .expect_err("transport");
        assert!(error.contains("get_run_state"), "{error}");

        // Interrupted-by-restart marker → the row is cancelled.
        let run_i = seed_run(&thread.id);
        let active_i = crate::store::ActiveRun {
            run_id: run_i.id.clone(),
            thread_id: thread.id.clone(),
            session_id: "sess-1".to_string(),
            created_at: run_i.created_at,
        };
        mock.push_run_state(
            &run_i.id,
            serde_json::json!({"interruptedRun": {"runId": run_i.id}}),
        );
        reconcile_active_run_once(&active_i, &run_i.id, 120)
            .await
            .expect("interrupted");
        assert_eq!(
            crate::store::get_run(&run_i.id)
                .expect("run")
                .expect("some")
                .status,
            "cancelled"
        );
    }
}

#[cfg(test)]
mod pipeline_tests {
    use super::test_support::{
        mock_agent, seed_run, seed_thread, seed_workspace, stream_event, MockAgentGuard, Reply,
        StreamScript, TestHome,
    };
    use super::*;

    struct PipelineFixture {
        _home: TestHome,
        mock: MockAgentGuard,
        workspace: crate::store::WorkspaceRecord,
        thread: crate::store::ThreadRecord,
        run: crate::store::RunRecord,
    }

    /// A `MakeWriter` that keeps everything the subscriber formats, so a test
    /// can assert on the line an operator would read in the host log.
    #[derive(Clone, Default)]
    struct LogCapture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogCapture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogCapture {
        type Writer = LogCapture;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    impl LogCapture {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap_or_else(|error| error.into_inner()))
                .into_owned()
        }
    }

    /// Thread + run with a fresh (unstored) agent session; the observer the
    /// pipeline spawns parks on the default plain Hang stream.
    fn pipeline_fixture(tag: &str, title: &str) -> PipelineFixture {
        let home = TestHome::new(tag);
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let mut thread = seed_thread(&workspace.id, None);
        thread.title = title.to_string();
        crate::store::rename_thread(crate::store::RenameThreadInput {
            thread_id: thread.id.clone(),
            title: title.to_string(),
        })
        .expect("rename");
        let run = seed_run(&thread.id);
        PipelineFixture {
            _home: home,
            mock,
            workspace,
            thread,
            run,
        }
    }

    /// A prompt carrying neither text nor an attachment never reaches the
    /// Agent. It used to be admitted as an ordinary run (queued, on a busy
    /// session), which produced exactly what nobody can act on: a run row, an
    /// agent receipt whose user entry is empty, and - because a queued send
    /// draws no bubble - no visible turn to retry or take back.
    ///
    /// Removing the guard in `agent_prompt_inner` turns both assertions red.
    #[tokio::test]
    async fn a_prompt_with_neither_text_nor_attachment_is_refused_before_the_agent() {
        let fixture = pipeline_fixture("pipe-empty-prompt", "Empty");
        let error = agent_prompt_with_model_context(AgentPromptRequest {
            message: "   \r\n\t".to_string(),
            model_context: String::new(),
            attachments: Some(Vec::new()),
            thread_id: fixture.thread.id.clone(),
            session_id: None,
            run_id: Some(fixture.run.id.clone()),
            model_id: None,
            thinking_level: None,
            busy_policy: "enqueue_coalescing".to_string(),
            choice: None,
            computer_use_enabled: None,
            multi_agent_enabled: None,
        })
        .await
        .expect_err("an empty prompt is not a turn");
        assert_eq!(error.to_string(), "A message needs text or an attachment.");
        assert!(
            fixture.mock.requests_of("prompt").is_empty(),
            "no prompt may be sent to the Agent"
        );
        assert!(
            fixture.mock.requests_of("new_session").is_empty(),
            "and no session is created for it either"
        );
    }

    /// A reply whose closing frame offers a choice is badged on the **run**, which
    /// is where every list reads it (`latest_run_infos`). A follow-up turn creates
    /// its own row, so the mark clears when the reader answers and no second
    /// bookkeeping pass is needed; without this write the rail shows a
    /// conversation waiting on nothing.
    #[tokio::test]
    async fn a_reply_that_offers_a_choice_badges_its_run() {
        let fixture = pipeline_fixture("pipe-offers-choice", "Waiting");
        let (message, thread_id, run_id) = prompt_args(&fixture);
        fixture.mock.push_data(
            "new_session",
            serde_json::json!({"sessionId": "sess-choice"}),
        );
        fixture.mock.push_stream(StreamScript::Events(
            vec![
                stream_event(&run_id, 0, "text_chunk", r#"{"text":"pick one"}"#),
                stream_event(
                    &run_id,
                    1,
                    "agent_end",
                    r#"{"reason":"complete","offers_choice":true}"#,
                ),
            ],
            None,
        ));

        let response = agent_prompt_with_model_context(AgentPromptRequest {
            message,
            model_context: String::new(),
            attachments: None,
            thread_id: thread_id.clone(),
            session_id: None,
            run_id: Some(run_id.clone()),
            model_id: None,
            thinking_level: None,
            busy_policy: String::new(),
            choice: None,
            computer_use_enabled: None,
            multi_agent_enabled: None,
        })
        .await
        .expect("prompt");

        assert!(response.complete);
        assert!(
            response.offers_choice,
            "the closing frame offered the reader a choice"
        );
        let info = crate::store::latest_run_infos(std::slice::from_ref(&thread_id))
            .expect("latest runs")
            .pop()
            .expect("the conversation has a run");
        assert_eq!(info.run_id, run_id);
        assert!(
            info.offers_choice,
            "the badge rides with the run a list reads, not just the reply"
        );
    }

    /// `/fusion` with no task is a mistake the Host can name. It must not travel
    /// as plain text (an older Agent would run it as an ordinary turn) and must
    /// not be sent as an empty task either, so nothing is asked of the Agent —
    /// not even whether it speaks Fusion.
    #[tokio::test]
    async fn a_fusion_prompt_without_a_task_is_refused_on_the_host() {
        let fixture = pipeline_fixture("pipe-fusion-empty", "Fusion");
        let error = agent_prompt_with_model_context(AgentPromptRequest {
            message: "/fusion   ".to_string(),
            model_context: String::new(),
            attachments: None,
            thread_id: fixture.thread.id.clone(),
            session_id: None,
            run_id: Some(fixture.run.id.clone()),
            model_id: None,
            thinking_level: None,
            busy_policy: String::new(),
            choice: None,
            computer_use_enabled: None,
            multi_agent_enabled: None,
        })
        .await
        .expect_err("an empty fusion task is not a turn");

        assert_eq!(error.to_string(), "Use /fusion followed by a task");
        assert!(
            fixture.mock.requests_of("get_fusion_status").is_empty(),
            "a request already refused needs nothing from the Agent"
        );
        assert!(fixture.mock.requests_of("prompt").is_empty());
    }

    /// A Host that speaks Fusion may be talking to an Agent that does not. The
    /// capability is asked of the Agent before the task is sent, so the task
    /// never degrades into ordinary text on the other side — and every shape of
    /// refusal says what it is: a transport refusal names the needed upgrade, a
    /// bare rejection falls back to it, and an answered rejection keeps the
    /// Agent's own words.
    #[tokio::test]
    async fn a_fusion_prompt_is_refused_when_the_agent_cannot_answer_for_it() {
        let fixture = pipeline_fixture("pipe-fusion-agent", "Fusion agent");
        let ask = || {
            agent_prompt_with_model_context(AgentPromptRequest {
                message: "/fusion summarise the last answer".to_string(),
                model_context: String::new(),
                attachments: None,
                thread_id: fixture.thread.id.clone(),
                session_id: None,
                run_id: Some(fixture.run.id.clone()),
                model_id: None,
                thinking_level: None,
                busy_policy: String::new(),
                choice: None,
                computer_use_enabled: None,
                multi_agent_enabled: None,
            })
        };

        fixture.mock.push(
            "get_fusion_status",
            Reply::Status(tonic::Code::Unimplemented, "unknown method"),
        );
        let text = ask()
            .await
            .expect_err("an Agent without fusion must not receive the task")
            .to_string();
        assert!(
            text.starts_with("Fusion requires an upgraded Agent: "),
            "{text}"
        );
        assert!(text.contains("unknown method"), "{text}");

        fixture
            .mock
            .push("get_fusion_status", Reply::Reject(String::new()));
        let text = ask()
            .await
            .expect_err("a silent refusal is still a refusal")
            .to_string();
        assert_eq!(text, "Fusion requires an upgraded Agent");

        fixture.mock.push(
            "get_fusion_status",
            Reply::Reject("unknown command: get_fusion_status".into()),
        );
        let text = ask()
            .await
            .expect_err("an agent that rejects the probe is refused too")
            .to_string();
        assert_eq!(text, "unknown command: get_fusion_status");

        assert_eq!(
            fixture.mock.requests_of("get_fusion_status").len(),
            3,
            "each attempt asks the Agent itself rather than trusting a version string"
        );
        assert!(
            fixture.mock.requests_of("prompt").is_empty(),
            "no fusion task ever reached an Agent that refused the probe"
        );
    }

    /// Opens the app database the fixture installed, for the rows only the
    /// preservation path writes (no store API creates them on demand).
    fn app_db() -> std::path::PathBuf {
        std::path::Path::new(&std::env::var("HOME").expect("test home")).join(".future/app/app.db")
    }

    /// A conversation whose GUI history was preserved but whose Agent session is
    /// gone must be refused by name. Continuing it would create a fresh empty
    /// session and quietly detach the history the user can still read — the one
    /// outcome a recovery archive exists to prevent — so nothing is created on
    /// the Agent for it either.
    #[tokio::test]
    async fn a_preserved_binding_without_a_writable_session_is_refused() {
        let fixture = pipeline_fixture("pipe-legacy-binding", "Legacy");
        let conn = rusqlite::Connection::open(app_db()).expect("open db");
        conn.execute(
            "INSERT INTO legacy_thread_bindings(thread_id,session_id) VALUES (?1,'sess-legacy')",
            [&fixture.thread.id],
        )
        .expect("preserve the binding");
        drop(conn);

        let error = agent_prompt_with_model_context(AgentPromptRequest {
            message: "continue where we left off".to_string(),
            model_context: String::new(),
            attachments: None,
            thread_id: fixture.thread.id.clone(),
            session_id: None,
            run_id: Some(fixture.run.id.clone()),
            model_id: None,
            thinking_level: None,
            busy_policy: String::new(),
            choice: None,
            computer_use_enabled: None,
            multi_agent_enabled: None,
        })
        .await
        .expect_err("a preserved history without its Agent session is not continuable");

        let text = error.to_string();
        assert!(
            text.starts_with(
                "This conversation has preserved history but no writable Agent session."
            ),
            "{text}"
        );
        assert!(
            fixture.mock.requests_of("new_session").is_empty(),
            "a new session would detach the preserved history"
        );
        assert!(fixture.mock.requests_of("prompt").is_empty());
        let thread = crate::store::get_thread(&fixture.thread.id)
            .expect("thread")
            .expect("exists");
        assert!(
            thread.agent_session_id.is_none(),
            "the refused prompt may not bind a session on the way out"
        );
    }

    /// The other half of the recovery boundary: the thread still carries a
    /// session id, the archive still holds messages, and the Agent answers that
    /// session with no user/assistant/tool entry. An empty Agent session beside a
    /// GUI archive means the two copies are not the same conversation, so the
    /// prompt is refused instead of continuing on top of a stranger's history.
    #[tokio::test]
    async fn a_legacy_thread_whose_agent_session_holds_no_turns_is_refused() {
        let fixture = pipeline_fixture("pipe-legacy-empty", "Recovered");
        let thread = seed_thread(&fixture.workspace.id, Some("sess-recovered"));
        let run = seed_run(&thread.id);
        let conn = rusqlite::Connection::open(app_db()).expect("open db");
        conn.execute_batch(
            "CREATE TABLE legacy_messages(id TEXT,thread_id TEXT,role TEXT,content TEXT,created_at INTEGER);",
        )
        .expect("preserved message table");
        conn.execute(
            "INSERT INTO legacy_messages(id,thread_id,role,content,created_at) VALUES('m1',?1,'user','preserved',1)",
            [&thread.id],
        )
        .expect("preserve one message");
        drop(conn);
        fixture.mock.push_data(
            "get_session_entries",
            serde_json::json!({"entries": [], "hasMore": false, "nextOffset": 0}),
        );

        let error = agent_prompt_with_model_context(AgentPromptRequest {
            message: "carry on".to_string(),
            model_context: String::new(),
            attachments: None,
            thread_id: thread.id.clone(),
            session_id: None,
            run_id: Some(run.id.clone()),
            model_id: None,
            thinking_level: None,
            busy_policy: String::new(),
            choice: None,
            computer_use_enabled: None,
            multi_agent_enabled: None,
        })
        .await
        .expect_err("an empty Agent session beside a GUI archive is refused");

        let text = error.to_string();
        assert!(
            text.starts_with(
                "The Agent session has no conversation history, but a GUI recovery archive exists."
            ),
            "{text}"
        );
        assert_eq!(
            fixture.mock.requests_of("get_session_entries").len(),
            1,
            "the Agent was asked once, then the mismatch was refused"
        );
        assert!(
            fixture.mock.requests_of("new_session").is_empty(),
            "the existing binding is the point: no replacement session is created"
        );
        assert!(fixture.mock.requests_of("prompt").is_empty());
    }

    /// The accepting half of the same recovery boundary: when the Agent session
    /// holds turns and the GUI archive exists, the two copies are the same
    /// conversation, so the prompt must continue on that session rather than be
    /// refused. Refusing here would strand every recovered conversation that is
    /// actually intact — the archive check is a consistency test, not a veto.
    #[tokio::test]
    async fn a_legacy_thread_whose_agent_session_holds_turns_continues_on_it() {
        let fixture = pipeline_fixture("pipe-legacy-pass", "Recovered");
        let thread = seed_thread(&fixture.workspace.id, Some("sess-recovered"));
        let run = seed_run(&thread.id);
        let conn = rusqlite::Connection::open(app_db()).expect("open db");
        conn.execute_batch(
            "CREATE TABLE legacy_messages(id TEXT,thread_id TEXT,role TEXT,content TEXT,created_at INTEGER);",
        )
        .expect("preserved message table");
        conn.execute(
            "INSERT INTO legacy_messages(id,thread_id,role,content,created_at) VALUES('m1',?1,'user','preserved',1)",
            [&thread.id],
        )
        .expect("preserve one message");
        drop(conn);

        // The Agent's copy of the same session still has the user's turn, so the
        // archive and the session agree.
        fixture.mock.push_data(
            "get_session_entries",
            serde_json::json!({
                "entries": [{
                    "id": "e1",
                    "kind": "message",
                    "role": "user",
                    "createdAtMs": 1,
                    "blocks": [{"kind": "text", "text": "preserved"}]
                }],
                "hasMore": false,
                "nextOffset": 1
            }),
        );
        fixture.mock.push_data(
            "get_state",
            serde_json::json!({"sessionId": "sess-recovered", "cwd": fixture.workspace.path}),
        );
        fixture.mock.push_stream(StreamScript::Events(
            vec![
                stream_event(&run.id, 0, "text_chunk", r#"{"text":"carried on"}"#),
                stream_event(&run.id, 1, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));

        let response = agent_prompt_with_model_context(AgentPromptRequest {
            message: "carry on".to_string(),
            model_context: String::new(),
            attachments: None,
            thread_id: thread.id.clone(),
            session_id: None,
            run_id: Some(run.id.clone()),
            model_id: None,
            thinking_level: None,
            busy_policy: String::new(),
            choice: None,
            computer_use_enabled: None,
            multi_agent_enabled: None,
        })
        .await
        .expect("an archive that matches its Agent session is not a reason to refuse");

        assert!(response.complete);
        assert_eq!(response.content, "carried on");
        assert_eq!(response.session_id, "sess-recovered");
        // The consistent archive is read, then the conversation continues on the
        // session it vouched for — never on a replacement.
        assert_eq!(
            fixture.mock.requests_of("get_session_entries").len(),
            1,
            "the archive is checked once, before the prompt is sent"
        );
        assert!(
            fixture.mock.requests_of("new_session").is_empty(),
            "the preserved session is the conversation; no empty one replaces it"
        );
        let prompts = fixture.mock.requests_of("prompt");
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].session_id, "sess-recovered");
        assert_eq!(prompts[0].message, "carry on");
    }

    fn prompt_args(fixture: &PipelineFixture) -> (String, String, String) {
        (
            "hello from the test".to_string(),
            fixture.thread.id.clone(),
            fixture.run.id.clone(),
        )
    }

    #[tokio::test]
    async fn agent_prompt_new_session_full_pipeline() {
        let fixture = pipeline_fixture("pipe-new", "New Chat");
        let (message, thread_id, run_id) = prompt_args(&fixture);

        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-p1"}));
        fixture.mock.push_stream(StreamScript::Events(
            vec![
                stream_event(&run_id, 0, "text_chunk", r#"{"text":"hi there"}"#),
                stream_event(&run_id, 1, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));

        let response = agent_prompt_with_model_context(AgentPromptRequest {
            message: message.clone(),
            model_context: "Referenced FutureOS objects:\n1. file:utils/a.py".to_string(),
            attachments: None,
            thread_id: thread_id.clone(),
            session_id: None,
            run_id: Some(run_id.clone()),
            model_id: Some("future/k3".to_string()),
            thinking_level: Some("high".to_string()),
            busy_policy: String::new(),
            choice: None,
            computer_use_enabled: None,
            multi_agent_enabled: None,
        })
        .await
        .expect("prompt");

        assert!(response.complete);
        assert_eq!(response.content, "hi there");
        assert_eq!(response.session_id, "sess-p1");

        // Session id persisted; thread auto-named from the first message.
        let thread = crate::store::get_thread(&thread_id)
            .expect("thread")
            .expect("exists");
        assert_eq!(thread.agent_session_id.as_deref(), Some("sess-p1"));
        assert_eq!(thread.title, message);
        assert_eq!(
            crate::store::get_run(&run_id)
                .expect("run")
                .expect("some")
                .status,
            "completed",
            "the backend settles the run row"
        );

        // Creation carries the selection; sending a first prompt must not
        // repeat model/thinking mutations after the session has been published.
        let new_session = &fixture.mock.requests_of("new_session")[0];
        assert_eq!(new_session.cwd, fixture.workspace.path);
        assert_eq!(new_session.model_id, "future/k3");
        assert_eq!(new_session.level, "high");
        assert!(fixture.mock.requests_of("set_model").is_empty());
        assert!(fixture.mock.requests_of("set_thinking_level").is_empty());
        assert!(
            fixture
                .mock
                .requests_of("set_session_computer_use")
                .is_empty(),
            "a send without the opt-in must not touch the session's Computer Use switch"
        );
        let prompt = &fixture.mock.requests_of("prompt")[0];
        assert_eq!(prompt.message, message);
        assert_eq!(
            prompt.model_context,
            "Referenced FutureOS objects:\n1. file:utils/a.py"
        );
        assert_eq!(prompt.requested_run_id, run_id);
        assert_eq!(prompt.session_id, "sess-p1");
        // The observer was registered before the prompt reached the agent.
        assert!(
            observer::OBSERVERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key("sess-p1"),
            "session observer registered"
        );
    }

    /// The new-conversation composer's Computer Use switch has no agent session
    /// when it is flipped, so its value rides the first prompt. The Host must
    /// apply it to the session the prompt creates — before the prompt, because
    /// the run's tool gate and prompt are built from the flag — and the same
    /// send without the field must leave the switch alone.
    #[tokio::test]
    async fn new_conversation_modes_are_applied_before_the_first_prompt() {
        let fixture = pipeline_fixture("pipe-cu-opt-in", "CU opt-in");
        let (message, thread_id, run_id) = prompt_args(&fixture);

        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-cu"}));
        fixture.mock.push_stream(StreamScript::Events(
            vec![
                stream_event(&run_id, 0, "text_chunk", r#"{"text":"done"}"#),
                stream_event(&run_id, 1, "agent_end", r#"{"reason":"complete"}"#),
            ],
            None,
        ));

        let response = agent_prompt_with_model_context(AgentPromptRequest {
            message,
            model_context: String::new(),
            attachments: None,
            thread_id: thread_id.clone(),
            session_id: None,
            run_id: Some(run_id.clone()),
            model_id: None,
            thinking_level: None,
            busy_policy: String::new(),
            choice: None,
            computer_use_enabled: Some(true),
            multi_agent_enabled: Some(true),
        })
        .await
        .expect("prompt");

        assert!(response.complete);
        let switches = fixture.mock.requests_of("set_session_computer_use");
        assert_eq!(switches.len(), 1, "the opt-in reaches the created session");
        assert_eq!(switches[0].session_id, "sess-cu");
        assert!(switches[0].enabled, "the opt-in is on");
        // The command must have landed before the prompt: the prompt's run is
        // what reads the session's Computer Use flag.
        let requests = fixture.mock.requests();
        let switch_at = requests
            .iter()
            .position(|request| request.r#type == "set_session_computer_use")
            .expect("switch request");
        let prompt_at = requests
            .iter()
            .position(|request| request.r#type == "prompt")
            .expect("prompt request");
        assert!(requests[..prompt_at]
            .iter()
            .any(|r| r.r#type == "set_session_multi_agent"
                && r.session_id == "sess-cu"
                && r.enabled));
        assert!(
            switch_at < prompt_at,
            "the switch must be applied before the prompt: {switch_at} vs {prompt_at}"
        );
    }

    #[tokio::test]
    async fn agent_prompt_existing_session_reuses_without_model_reapply() {
        let home = TestHome::new("pipe-existing");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-existing"));
        let run = seed_run(&thread.id);

        mock.push_data(
            "get_state",
            serde_json::json!({"sessionId": "sess-existing", "cwd": workspace.path}),
        );
        mock.push_stream(StreamScript::Events(
            vec![stream_event(
                &run.id,
                0,
                "agent_end",
                r#"{"reason":"incomplete"}"#,
            )],
            None,
        ));

        let response = agent_prompt(
            "follow-up".to_string(),
            Some(vec![AttachmentInput {
                path: "/tmp/a.txt".to_string(),
                kind: "file".to_string(),
                name: "a.txt".to_string(),
                thumbnail: None,
            }]),
            thread.id.clone(),
            None, // falls back to the thread's stored session id
            Some(run.id.clone()),
            Some("future/other".to_string()),
            None,
        )
        .await
        .expect("prompt");

        assert!(!response.complete, "incomplete agent_end is not clean");
        assert_eq!(response.session_id, "sess-existing");
        assert!(
            mock.requests_of("new_session").is_empty(),
            "the stored session was reused"
        );
        assert!(
            mock.requests_of("set_model").is_empty(),
            "an existing session keeps its authoritative model"
        );
        assert_eq!(
            mock.requests_of("prompt")[0].attachments.len(),
            1,
            "attachments forwarded"
        );
        let record = crate::store::get_run(&run.id).expect("run").expect("some");
        assert_eq!(
            record.status, "failed",
            "an interrupted stream fails the run"
        );
    }

    #[tokio::test]
    async fn agent_prompt_repairs_cwd_without_replacing_the_session() {
        let home = TestHome::new("pipe-cwd-repair");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-old"));
        let run = seed_run(&thread.id);

        // A fork/workspace transition may leave the session metadata pointed at
        // another cwd. The live session and its history remain authoritative.
        mock.push_data(
            "get_state",
            serde_json::json!({"sessionId": "sess-old", "cwd": "/moved/elsewhere"}),
        );
        mock.push_data("set_cwd", serde_json::json!({"cwd": workspace.path}));
        mock.push_stream(StreamScript::Events(
            vec![stream_event(
                &run.id,
                0,
                "agent_end",
                r#"{"reason":"complete"}"#,
            )],
            None,
        ));

        let response = agent_prompt(
            "hi".to_string(),
            None,
            thread.id.clone(),
            Some("sess-old".to_string()),
            Some(run.id.clone()),
            Some("future/k3".to_string()),
            None,
        )
        .await
        .expect("prompt");

        assert_eq!(response.session_id, "sess-old");
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("thread")
                .expect("exists")
                .agent_session_id
                .as_deref(),
            Some("sess-old")
        );
        assert!(mock.requests_of("new_session").is_empty());
        assert_eq!(mock.requests_of("set_cwd").len(), 1);
        // An existing session keeps its own authoritative model and context.
        assert!(mock.requests_of("set_model").is_empty());
    }

    #[tokio::test]
    async fn agent_prompt_missing_session_preserves_the_thread_binding() {
        let home = TestHome::new("pipe-missing-session");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-missing"));
        let run = seed_run(&thread.id);

        mock.push("get_state", Reply::Reject("session not found".to_string()));

        let error = agent_prompt(
            "keep my history".to_string(),
            None,
            thread.id.clone(),
            Some("sess-missing".to_string()),
            Some(run.id),
            Some("future/k3".to_string()),
            None,
        )
        .await
        .expect_err("a missing bound session must be explicit");

        assert!(error.to_string().contains("binding was preserved"));
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("thread")
                .expect("exists")
                .agent_session_id
                .as_deref(),
            Some("sess-missing")
        );
        assert!(mock.requests_of("new_session").is_empty());
        assert!(mock.requests_of("prompt").is_empty());
    }

    #[tokio::test]
    async fn agent_prompt_rejects_a_stale_client_session_identity() {
        let home = TestHome::new("pipe-stale-session");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-parent"));
        let run = seed_run(&thread.id);

        let error = agent_prompt(
            "must stay on parent".to_string(),
            None,
            thread.id.clone(),
            Some("sess-child".to_string()),
            Some(run.id),
            None,
            None,
        )
        .await
        .expect_err("stale client identity must not route the prompt");

        assert!(error.to_string().contains("session changed"));
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("thread")
                .expect("exists")
                .agent_session_id
                .as_deref(),
            Some("sess-parent")
        );
        assert!(mock.requests_of("new_session").is_empty());
        assert!(mock.requests_of("prompt").is_empty());
        assert!(mock
            .requests_of("get_state")
            .iter()
            .all(|request| request.session_id == "sess-parent"));
    }

    #[tokio::test]
    async fn agent_prompt_transport_and_rejection_failures_settle_the_run() {
        let fixture = pipeline_fixture("pipe-prompt-fail", "t");
        let (message, thread_id, run_id) = prompt_args(&fixture);
        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-pf"}));

        fixture.mock.push(
            "prompt",
            Reply::Status(tonic::Code::Internal, "write failed"),
        );
        let error = agent_prompt(
            message.clone(),
            None,
            thread_id.clone(),
            None,
            Some(run_id.clone()),
            None,
            None,
        )
        .await
        .expect_err("transport");
        assert!(
            error
                .to_string()
                .contains("Unable to send prompt to Future Agent"),
            "{error}"
        );
        assert_eq!(
            crate::store::get_run(&run_id)
                .expect("run")
                .expect("some")
                .status,
            "failed"
        );

        // Release the first fixture before building the second: each fixture
        // holds the process-global TEST_HOME_LOCK + MOCK_LOCK guards, so two
        // live fixtures on one test thread would self-deadlock.
        drop(fixture);
        let fixture2 = pipeline_fixture("pipe-prompt-reject", "t");
        fixture2
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-pr"}));
        fixture2
            .mock
            .push("prompt", Reply::Reject("busy".to_string()));
        let error = agent_prompt(
            message,
            None,
            fixture2.thread.id.clone(),
            None,
            Some(fixture2.run.id.clone()),
            None,
            None,
        )
        .await
        .expect_err("reject");
        assert_eq!(error.to_string(), "busy");
    }

    #[tokio::test]
    async fn agent_prompt_ack_must_carry_the_requested_run_id() {
        let fixture = pipeline_fixture("pipe-ack", "t");
        let (message, thread_id, run_id) = prompt_args(&fixture);
        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-pa"}));

        // Ack without run_id.
        fixture
            .mock
            .push("prompt", Reply::Data(r#"{"ok":true}"#.to_string()));
        let error = agent_prompt(
            message.clone(),
            None,
            thread_id.clone(),
            None,
            Some(run_id.clone()),
            None,
            None,
        )
        .await
        .expect_err("missing run id");
        assert_eq!(
            error.to_string(),
            "Future Agent prompt acknowledgement omitted run_id."
        );

        // Ack with a DIFFERENT run id. Release the first fixture first: two
        // live fixtures on one test thread self-deadlock on the
        // process-global TEST_HOME_LOCK + MOCK_LOCK guards.
        drop(fixture);
        let fixture2 = pipeline_fixture("pipe-ack-mismatch", "t");
        fixture2
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-pam"}));
        fixture2.mock.push(
            "prompt",
            Reply::Data(r#"{"run_id":"run-other"}"#.to_string()),
        );
        let error = agent_prompt(
            message,
            None,
            fixture2.thread.id.clone(),
            None,
            Some(fixture2.run.id.clone()),
            None,
            None,
        )
        .await
        .expect_err("mismatch");
        assert!(
            error.to_string().contains("adopted run id run-other"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn agent_prompt_generates_a_run_id_when_absent() {
        let fixture = pipeline_fixture("pipe-gen-run", "t");
        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-pg"}));
        // First attach closes with zero events: the collector treats a stream
        // that ends before a terminal event as a drop and reattaches. The
        // reattach then delivers an unclean agent_end → complete = false.
        fixture.mock.push_stream(StreamScript::Events(vec![], None));
        fixture.mock.push_stream(StreamScript::Events(
            vec![stream_event(
                "@attach",
                0,
                "agent_end",
                r#"{"reason":"incomplete"}"#,
            )],
            None,
        ));
        // No run_id: the pipeline generates one; the mock's default prompt
        // reply echoes the requested_run_id.
        let response = agent_prompt(
            "hi".to_string(),
            None,
            fixture.thread.id.clone(),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("prompt");
        assert!(!response.complete, "an instantly-closed stream is a prefix");
        let prompt = &fixture.mock.requests_of("prompt")[0];
        let generated = uuid::Uuid::parse_str(&prompt.requested_run_id)
            .expect("Host-generated run identity must reach the Agent as a UUID");
        assert_eq!(generated.get_version(), Some(uuid::Version::Random));
        assert_eq!(generated.to_string(), prompt.requested_run_id);
    }

    #[tokio::test]
    async fn agent_prompt_rejects_when_the_run_already_has_a_collector() {
        let fixture = pipeline_fixture("pipe-lease", "t");
        let (message, thread_id, run_id) = prompt_args(&fixture);
        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-pl"}));

        let lease = AGENT_REPLICAS.acquire(&run_id).expect("pre-acquire");
        let error = agent_prompt(
            message,
            None,
            thread_id,
            None,
            Some(run_id.clone()),
            None,
            None,
        )
        .await
        .expect_err("lease conflict");
        assert!(
            error.to_string().contains("already owns Agent run"),
            "{error}"
        );
        drop(lease);
    }

    #[tokio::test]
    async fn agent_prompt_run_gone_reconciles_from_the_journal() {
        let fixture = pipeline_fixture("pipe-rungone", "t");
        let (message, thread_id, run_id) = prompt_args(&fixture);
        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-prg"}));
        fixture.mock.push_stream(StreamScript::AttachError(
            tonic::Code::FailedPrecondition,
            "no such run",
        ));
        // The journal holds a durable completed marker for the run.
        fixture.mock.push_run_state(
            &run_id,
            serde_json::json!({"requestedRun": {"status": "completed"}}),
        );
        let error = agent_prompt(
            message,
            None,
            thread_id,
            None,
            Some(run_id.clone()),
            None,
            None,
        )
        .await
        .expect_err("run gone");
        assert!(
            error
                .to_string()
                .contains("run ended before the stream attached"),
            "{error}"
        );
        assert_eq!(
            crate::store::get_run(&run_id)
                .expect("run")
                .expect("some")
                .status,
            "completed",
            "the journal marker settles the row"
        );
    }

    /// A queued run whose user entry is *not* in the Agent's page yet is normal
    /// timing, not a failed session read: the pass leaves the journal as the
    /// source of truth rather than persisting a stub, and the run stays alive
    /// for the observer to settle.
    #[tokio::test]
    async fn agent_prompt_queued_run_without_its_entry_persists_no_stub() {
        let fixture = pipeline_fixture("pipe-queued-no-entry", "t");
        let (message, thread_id, run_id) = prompt_args(&fixture);
        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-pqne"}));
        fixture.mock.push_stream(StreamScript::AttachError(
            tonic::Code::FailedPrecondition,
            "run is not the active run",
        ));
        fixture.mock.push_run_state(
            &run_id,
            serde_json::json!({"queuedRuns": [{"runId": run_id, "queuePosition": 1}]}),
        );
        // The page comes back, but without this run's user entry.
        fixture
            .mock
            .push_typed_data("get_session_entries", serde_json::json!({"entries": []}));

        let response = agent_prompt(
            message,
            None,
            thread_id,
            None,
            Some(run_id.clone()),
            None,
            None,
        )
        .await
        .expect("a queued prompt is not a failure");

        assert_eq!(response.termination_kind.as_deref(), Some("run_queued"));
        let events = crate::store::list_run_events(&run_id).expect("events");
        assert!(
            events
                .iter()
                .all(|event| event.event_type != "user_message"),
            "no stub user entry may be persisted: {events:?}"
        );
        assert_eq!(
            crate::store::get_run(&run_id)
                .expect("run")
                .expect("some")
                .status,
            crate::store::QUEUED_RUN_STATUS,
            "a held prompt is queued, not running: nothing is streaming for it"
        );
    }

    /// A queued prompt's user entry is appended by the Agent only when the run
    /// starts, so acceptance-time absence is normal timing: it must not log the
    /// "queued user-entry persistence failed" ERROR, and once the entry appears
    /// the run-start backfill still mirrors it into the run-event log.
    ///
    /// Reverting the missing-entry branch to `Err` turns this red: the capture
    /// then carries the ERROR line.
    #[tokio::test]
    async fn agent_prompt_queued_run_with_late_user_entry_logs_no_error_and_backfills() {
        let fixture = pipeline_fixture("pipe-queued-late-entry", "t");
        let (message, thread_id, run_id) = prompt_args(&fixture);
        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-pqle"}));
        fixture.mock.push_stream(StreamScript::AttachError(
            tonic::Code::FailedPrecondition,
            "run is not the active run",
        ));
        fixture.mock.push_run_state(
            &run_id,
            serde_json::json!({"queuedRuns": [{"runId": run_id, "queuePosition": 1}]}),
        );
        // Acceptance-time page: the run's user entry is still only in the
        // Agent's queued receipt, not yet in the session journal.
        fixture
            .mock
            .push_typed_data("get_session_entries", serde_json::json!({"entries": []}));

        let capture = LogCapture::default();
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(capture.clone())
                .with_ansi(false)
                .with_max_level(tracing::Level::ERROR)
                .finish(),
        );
        let response = agent_prompt(
            message,
            None,
            thread_id,
            None,
            Some(run_id.clone()),
            None,
            None,
        )
        .await
        .expect("a queued prompt is not a failure");

        assert_eq!(response.termination_kind.as_deref(), Some("run_queued"));
        let logged = capture.text();
        assert!(
            !logged.contains("queued user-entry persistence failed"),
            "a not-yet-visible queued entry is normal timing, not an ERROR: {logged}"
        );

        // The run starts: the Agent appends the user entry to the session
        // journal and journals its user_message at idx 0. The run-start
        // backfill finds it and completes the mirror.
        fixture.mock.push_typed_data(
            "get_session_entries",
            serde_json::json!({"entries": [{
                "id": "e-queued-late",
                "kind": "user",
                "role": "user",
                "createdAtMs": 1000,
                "runId": run_id,
                "blocks": [{"kind": "text", "text": "hello from the test"}],
            }]}),
        );
        let outcome = super::prompt::persist_queued_user_entry("sess-pqle", &run_id)
            .await
            .expect("the late entry is mirrorable");
        assert_eq!(
            outcome,
            super::prompt::QueuedUserEntryPersist::Persisted,
            "the entry that appeared at run start must still be backfilled"
        );
    }

    #[tokio::test]
    async fn agent_prompt_queued_run_attaches_later_and_stays_running() {
        let fixture = pipeline_fixture("pipe-queued", "t");
        let (message, thread_id, run_id) = prompt_args(&fixture);
        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-pq"}));
        // The Agent accepted the prompt but queued it behind an older run:
        // attach fails with RunGone (a queued run has no execution epoch).
        fixture.mock.push_stream(StreamScript::AttachError(
            tonic::Code::FailedPrecondition,
            "run is not the active run",
        ));
        fixture.mock.push_run_state(
            &run_id,
            serde_json::json!({"queuedRuns": [{"runId": run_id, "queuePosition": 1}]}),
        );
        // The queued run's user entry is already durable on the Agent; the
        // pre-persistence replay fetches it through the typed entries page.
        fixture.mock.push_typed_data(
            "get_session_entries",
            serde_json::json!({
                "entries": [{
                    "id": "e-queued",
                    "kind": "user",
                    "role": "user",
                    "createdAtMs": 1000,
                    "runId": run_id,
                    "blocks": [{"kind": "text", "text": "hello from the test"}]
                }]
            }),
        );

        let response = agent_prompt(
            message,
            None,
            thread_id,
            None,
            Some(run_id.clone()),
            None,
            None,
        )
        .await
        .expect("queued prompt is not a failure");

        assert!(!response.complete, "a queued prompt ends its own stream");
        assert_eq!(response.termination_kind.as_deref(), Some("run_queued"));
        let run = crate::store::get_run(&run_id).expect("run").expect("some");
        assert_eq!(
            run.status,
            crate::store::QUEUED_RUN_STATUS,
            "a held prompt is queued — alive, but not the run this view is watching stream"
        );
        assert!(
            crate::store::has_active_run(&run.thread_id).expect("active run"),
            "a queued row still owes its turn, so the conversation is not idle"
        );
        assert!(
            run.error_message.is_none(),
            "no failure recorded: {:?}",
            run.error_message
        );
    }

    #[tokio::test]
    async fn agent_prompt_run_gone_with_a_failed_reconcile_reports_both() {
        let fixture = pipeline_fixture("pipe-rungone-fail", "t");
        let (message, thread_id, run_id) = prompt_args(&fixture);
        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-prgf"}));
        fixture.mock.push_stream(StreamScript::AttachError(
            tonic::Code::NotFound,
            "unknown run",
        ));
        fixture.mock.push(
            &format!("get_state#{run_id}"),
            Reply::Status(tonic::Code::Unavailable, "agent restarting"),
        );
        let error = agent_prompt(
            message,
            None,
            thread_id,
            None,
            Some(run_id.clone()),
            None,
            None,
        )
        .await
        .expect_err("run gone");
        let message = error.to_string();
        assert!(message.contains("unknown run"), "{message}");
        assert!(
            message.contains("terminal reconciliation failed"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn agent_prompt_stream_error_aborts_the_agent_run() {
        let fixture = pipeline_fixture("pipe-stream-err", "t");
        let (message, thread_id, run_id) = prompt_args(&fixture);
        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-pse"}));
        fixture.mock.push_stream(StreamScript::Events(
            vec![stream_event(
                &run_id,
                0,
                "error",
                r#"{"error":"provider down"}"#,
            )],
            None,
        ));
        let error = agent_prompt(
            message,
            None,
            thread_id,
            None,
            Some(run_id.clone()),
            None,
            None,
        )
        .await
        .expect_err("stream error");
        assert_eq!(error.to_string(), "provider down");
        // The orphaned agent-side run is aborted best-effort.
        let aborts = fixture.mock.requests_of("abort");
        assert_eq!(aborts.len(), 1);
        assert_eq!(aborts[0].run_id, run_id);
        assert_eq!(aborts[0].session_id, "sess-pse");
        assert_eq!(
            crate::store::get_run(&run_id)
                .expect("run")
                .expect("some")
                .status,
            "failed"
        );
    }

    /// When the stream fails and the best-effort abort is itself rejected, the
    /// abort error is logged and the original stream error still surfaces.
    #[tokio::test]
    async fn agent_prompt_stream_error_logs_a_failed_abort() {
        let fixture = pipeline_fixture("pipe-stream-err-abort", "t");
        let (message, thread_id, run_id) = prompt_args(&fixture);
        fixture
            .mock
            .push_data("new_session", serde_json::json!({"sessionId": "sess-psea"}));
        fixture.mock.push_stream(StreamScript::Events(
            vec![stream_event(
                &run_id,
                0,
                "error",
                r#"{"error":"provider down"}"#,
            )],
            None,
        ));
        // The best-effort abort transport-fails — exercise the abort-failure log.
        fixture
            .mock
            .push("abort", Reply::Status(tonic::Code::Internal, "abort down"));

        let error = agent_prompt(
            message,
            None,
            thread_id,
            None,
            Some(run_id.clone()),
            None,
            None,
        )
        .await
        .expect_err("stream error");
        assert_eq!(error.to_string(), "provider down");
        assert_eq!(fixture.mock.requests_of("abort").len(), 1);
    }

    #[tokio::test]
    async fn agent_prompt_requires_a_real_thread() {
        let _home = TestHome::new("pipe-no-thread");
        let _mock = mock_agent();
        let error = agent_prompt(
            "hi".to_string(),
            None,
            "no-such-thread".to_string(),
            None,
            None,
            None,
            None,
        )
        .await
        .expect_err("missing thread");
        assert_eq!(error.to_string(), "Thread could not be loaded.");
    }

    // ── auto_name_thread ──────────────────────────────────────────────

    #[tokio::test]
    async fn auto_name_thread_variants() {
        let home = TestHome::new("pipe-autoname");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");

        // Missing thread: silent.
        auto_name_thread("no-such-thread", "hello");

        // Default-titled variants are renamed; the agent is told (fire-and-forget).
        // (rename_thread rejects empty titles, so the empty-titled row is made
        // through create_thread, which takes the caller's title verbatim.)
        let empty_titled = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "workspace".to_string(),
            title: Some(String::new()),
            workspace_id: Some(workspace.id.clone()),
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("sess-an-empty".to_string()),
        })
        .expect("empty-titled thread");
        auto_name_thread(&empty_titled.id, "  a fresh question  ");
        assert_eq!(
            crate::store::get_thread(&empty_titled.id)
                .expect("thread")
                .expect("exists")
                .title,
            "a fresh question",
            "an empty title is auto-named"
        );
        for (tag, title) in [("zh", "新对话"), ("newchat", "New Chat")] {
            let thread = seed_thread(&workspace.id, Some(&format!("sess-an-{tag}")));
            crate::store::rename_thread(crate::store::RenameThreadInput {
                thread_id: thread.id.clone(),
                title: title.to_string(),
            })
            .expect("rename");
            auto_name_thread(&thread.id, "  a fresh question  ");
            assert_eq!(
                crate::store::get_thread(&thread.id)
                    .expect("thread")
                    .expect("exists")
                    .title,
                "a fresh question",
                "title {title:?} is auto-named"
            );
        }

        // Long messages truncate to 40 chars + ellipsis.
        let thread = seed_thread(&workspace.id, Some("sess-an-long"));
        crate::store::rename_thread(crate::store::RenameThreadInput {
            thread_id: thread.id.clone(),
            title: "New Chat".to_string(),
        })
        .expect("rename");
        let long = "x".repeat(50);
        auto_name_thread(&thread.id, &long);
        let titled = crate::store::get_thread(&thread.id)
            .expect("thread")
            .expect("exists")
            .title;
        assert!(titled.ends_with('…'), "truncated: {titled}");
        assert_eq!(titled.chars().count(), 41);

        // A message that opens with a reference to another conversation is
        // named by its question: the reference is addressing, not the topic
        // (the Agent derives `session_name` from the message the same way).
        let thread = seed_thread(&workspace.id, Some("sess-an-reference"));
        crate::store::rename_thread(crate::store::RenameThreadInput {
            thread_id: thread.id.clone(),
            title: "New Chat".to_string(),
        })
        .expect("rename");
        auto_name_thread(
            &thread.id,
            "[登录修复](futureos://session/20261016-142101-2a944dead697482d8a6adad9942fe403) 还是坏的",
        );
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("thread")
                .expect("exists")
                .title,
            "还是坏的"
        );

        // User-set titles are never overwritten.
        let thread = seed_thread(&workspace.id, Some("sess-an-custom"));
        auto_name_thread(&thread.id, "new message");
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("thread")
                .expect("exists")
                .title,
            "test thread"
        );

        // Blank messages never rename (empty-titled row via create_thread —
        // rename_thread rejects empty titles).
        let thread = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "workspace".to_string(),
            title: Some(String::new()),
            workspace_id: Some(workspace.id.clone()),
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("sess-an-blank".to_string()),
        })
        .expect("empty-titled thread");
        auto_name_thread(&thread.id, "   ");
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("thread")
                .expect("exists")
                .title,
            ""
        );
    }

    /// The auto-name fire-and-forget agent rename silently skips the agent
    /// call when the agent is unreachable (the `if let Ok` else path).
    #[tokio::test]
    async fn auto_name_thread_survives_an_unreachable_agent() {
        let home = TestHome::new("pipe-autoname-down");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-an-down"));
        crate::store::rename_thread(crate::store::RenameThreadInput {
            thread_id: thread.id.clone(),
            title: "New Chat".to_string(),
        })
        .expect("rename");

        let prev = std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("mock addr");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");

        auto_name_thread(&thread.id, "hello");
        // Let the fire-and-forget rename task run against the dead endpoint.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;

        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", prev);
        // The local rename still happened; only the agent propagation was
        // skipped.
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("thread")
                .expect("exists")
                .title,
            "hello"
        );
    }

    // ── crash recovery ────────────────────────────────────────────────

    fn mark_interrupted(run_id: &str) {
        crate::store::update_run_status_if_active(crate::store::UpdateRunStatusInput {
            run_id: run_id.to_string(),
            status: "cancelled".to_string(),
            error_message: Some("Interrupted because Future Agent restarted.".to_string()),
            error_type: Some("interrupted".to_string()),
        })
        .expect("mark interrupted");
    }

    #[tokio::test]
    async fn reconcile_interrupted_runs_edge_cases() {
        let _home = TestHome::new("pipe-reconcile-empty");
        let mock = mock_agent();

        // Empty list → no traffic.
        reconcile_interrupted_runs().await;
        assert!(mock.requests().is_empty());

        // Store unreadable → silent return.
        let prev = test_support::break_home();
        reconcile_interrupted_runs().await;
        test_support::restore_home(prev);
    }

    /// A crash-recovery pass over an interrupted run whose reanimation hits an
    /// unreachable agent logs the failure (rather than panicking) and keeps
    /// going.
    #[tokio::test]
    async fn reconcile_interrupted_runs_logs_a_reanimation_error() {
        let home = TestHome::new("pipe-reconcile-err");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-re-err"));
        let run = seed_run(&thread.id);
        mark_interrupted(&run.id);

        // Agent unreachable → check_and_reanimate_run returns Err → logged.
        let prev = std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("mock addr");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");
        reconcile_interrupted_runs().await;
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", prev);
    }

    #[tokio::test]
    async fn reanimate_still_streaming_run_attaches_an_observer() {
        let home = TestHome::new("pipe-reanimate");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-re"));
        let run = seed_run(&thread.id);
        mark_interrupted(&run.id);

        mock.push_run_state(
            &run.id,
            serde_json::json!({"isStreaming": true, "activeRun": {"runId": run.id}}),
        );
        reconcile_interrupted_runs().await;
        assert_eq!(
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("some")
                .status,
            "running",
            "reanimated back to running"
        );
        assert!(
            observer::OBSERVERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key("sess-re"),
            "observer attached for the live run"
        );
    }

    #[tokio::test]
    async fn check_and_reanimate_run_variants() {
        let home = TestHome::new("pipe-check-variants");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-cv"));

        // Agent cannot resolve the session → leave interrupted, Ok.
        let run = seed_run(&thread.id);
        mark_interrupted(&run.id);
        mock.push(
            &format!("get_state#{}", run.id),
            Reply::Reject("unknown session".to_string()),
        );
        check_and_reanimate_run("sess-cv", &run.id, &thread.id)
            .await
            .expect("unresolved is ok");
        assert_eq!(
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("some")
                .status,
            "cancelled"
        );

        // Streaming THIS run but the row is no longer interrupted → skip.
        let run2 = seed_run(&thread.id); // still "running" — never interrupted
        mock.push_run_state(
            &run2.id,
            serde_json::json!({"isStreaming": true, "activeRun": {"runId": run2.id}}),
        );
        check_and_reanimate_run("sess-cv", &run2.id, &thread.id)
            .await
            .expect("skip");
        assert!(
            !observer::OBSERVERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key("sess-cv"),
            "no observer for the skipped reanimation"
        );

        // Interrupted-by-restart marker → left cancelled.
        let run3 = seed_run(&thread.id);
        mark_interrupted(&run3.id);
        mock.push_run_state(
            &run3.id,
            serde_json::json!({"interruptedRun": {"runId": run3.id}}),
        );
        check_and_reanimate_run("sess-cv", &run3.id, &thread.id)
            .await
            .expect("interrupted");
        assert_eq!(
            crate::store::get_run(&run3.id)
                .expect("run")
                .expect("some")
                .status,
            "cancelled"
        );

        // Durable terminal marker → mirrored.
        let run4 = seed_run(&thread.id);
        mark_interrupted(&run4.id);
        mock.push_run_state(
            &run4.id,
            serde_json::json!({"requestedRun": {"status": "error", "error": "boom"}}),
        );
        check_and_reanimate_run("sess-cv", &run4.id, &thread.id)
            .await
            .expect("settle");
        let record = crate::store::get_run(&run4.id).expect("run").expect("some");
        assert_eq!(record.status, "failed");
        assert_eq!(record.error_message.as_deref(), Some("boom"));

        // No markers at all → conservatively left interrupted.
        let run5 = seed_run(&thread.id);
        mark_interrupted(&run5.id);
        mock.push_run_state(&run5.id, serde_json::json!({"isStreaming": false}));
        check_and_reanimate_run("sess-cv", &run5.id, &thread.id)
            .await
            .expect("leave");
        assert_eq!(
            crate::store::get_run(&run5.id)
                .expect("run")
                .expect("some")
                .status,
            "cancelled"
        );

        // Transport failure → Err.
        mock.push(
            &format!("get_state#{}", run5.id),
            Reply::Status(tonic::Code::Unavailable, "down"),
        );
        let error = check_and_reanimate_run("sess-cv", &run5.id, &thread.id)
            .await
            .expect_err("transport");
        assert!(error.contains("get_state"), "{error}");

        // Connect failure → Err.
        let prev = std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("mock addr");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");
        let error = check_and_reanimate_run("sess-cv", &run5.id, &thread.id)
            .await
            .expect_err("connect");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", prev);
        assert!(error.contains("connect"), "{error}");
    }

    #[tokio::test]
    async fn reconcile_run_gone_marker_precedence() {
        let home = TestHome::new("pipe-rungone-precedence");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-rgp"));

        // Still active agent-side (attach raced start_run) → left running.
        let run = seed_run(&thread.id);
        mock.push_run_state(&run.id, serde_json::json!({"activeRun": {"runId": run.id}}));
        reconcile_run_gone(&run.id, &run.id, "sess-rgp", &thread.id, "test")
            .await
            .expect("still active");
        assert_eq!(
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("some")
                .status,
            "running"
        );

        // Interrupted marker → cancelled/interrupted.
        let run2 = seed_run(&thread.id);
        mock.push_run_state(
            &run2.id,
            serde_json::json!({"interruptedRun": {"runId": run2.id}}),
        );
        reconcile_run_gone(&run2.id, &run2.id, "sess-rgp", &thread.id, "test")
            .await
            .expect("interrupted");
        let record = crate::store::get_run(&run2.id).expect("run").expect("some");
        assert_eq!(record.status, "cancelled");
        assert_eq!(record.error_type.as_deref(), Some("interrupted"));

        // No marker at all → settled failed.
        let run3 = seed_run(&thread.id);
        mock.push_run_state(&run3.id, serde_json::json!({}));
        reconcile_run_gone(&run3.id, &run3.id, "sess-rgp", &thread.id, "vanished")
            .await
            .expect("failed");
        let record = crate::store::get_run(&run3.id).expect("run").expect("some");
        assert_eq!(record.status, "failed");
        assert!(
            record
                .error_message
                .as_deref()
                .unwrap_or_default()
                .contains("vanished"),
            "message: {:?}",
            record.error_message
        );

        // A rejected query is not an empty authoritative state. Preserve the
        // running row and submitted ownership until terminal evidence arrives.
        let run4 = seed_run(&thread.id);
        crate::request_scope::own_run(
            "sess-rgp".into(),
            run4.id.clone(),
            (*connect_agent().await.expect("verified mock")).clone(),
        );
        mock.push(
            &format!("get_state#{}", run4.id),
            Reply::Reject("gone".to_string()),
        );
        let error = reconcile_run_gone(&run4.id, &run4.id, "sess-rgp", &thread.id, "gone")
            .await
            .expect_err("rejected query must remain unknown");
        assert!(
            error.contains("reconcile get_state rejected: gone"),
            "{error}"
        );
        assert_eq!(
            crate::store::get_run(&run4.id)
                .expect("run")
                .expect("some")
                .status,
            "running"
        );
        assert_eq!(crate::request_scope::owned_count(), 1);

        // Connect failure → Err.
        let prev = std::env::var("FUTURE_AGENT_GRPC_ADDR").expect("mock addr");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", "http://[::1");
        let error = reconcile_run_gone(&run4.id, &run4.id, "sess-rgp", &thread.id, "test")
            .await
            .expect_err("connect");
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", prev);
        assert!(error.contains("reconcile connect"), "{error}");
        assert_eq!(crate::request_scope::owned_count(), 1);
        crate::request_scope::release_run("sess-rgp", &run4.id);
    }

    /// The observer settles a run from the run's own terminal event. Before this
    /// split every non-finish became the same `unknown` failure, so a run the
    /// user had stopped read as a crash — 29 rows in one Agent database, 12 of
    /// them on the morning of 2026-11-02, while the Agent's ledger said
    /// `cancelled` all along.
    #[test]
    fn the_observer_mirrors_the_runs_own_terminal_state() {
        let home = TestHome::new("bridge-settle-agent-end");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-end"));

        // A clean finish is exercised end-to-end by `agent_prompt_new_session_full_pipeline`
        // (its `completed` settle needs no runtime here).
        let cases = [
            (r#"{"state":"cancelled"}"#, "cancelled", Some("cancelled")),
            (
                r#"{"state":"interrupted_by_restart"}"#,
                "failed",
                Some("stream_interrupted"),
            ),
            (r#"{"state":"failed"}"#, "failed", Some("agent_error")),
            // A state this build does not know keeps the conservative answer.
            (
                r#"{"state":"teleported"}"#,
                "failed",
                Some("stream_interrupted"),
            ),
            // A finish contradicted by an error is not a finish.
            (
                r#"{"state":"completed","error":"provider exploded"}"#,
                "failed",
                Some("stream_interrupted"),
            ),
            ("not json", "failed", Some("stream_interrupted")),
        ];
        for (data, status, error_type) in cases {
            let run = seed_run(&thread.id);
            settle_agent_end(&run.id, data);
            let record = crate::store::get_run(&run.id).expect("run").expect("some");
            assert_eq!(record.status, status, "{data}");
            assert_eq!(record.error_type.as_deref(), error_type, "{data}");
        }

        // The Agent's own error text is preserved rather than replaced.
        let run = seed_run(&thread.id);
        settle_agent_end(&run.id, r#"{"state":"failed","error":"provider exploded"}"#);
        let record = crate::store::get_run(&run.id).expect("run").expect("some");
        assert_eq!(record.error_message.as_deref(), Some("provider exploded"));

        // And an already-terminal row is never rewritten by a late event.
        let run = seed_run(&thread.id);
        settle_agent_end(&run.id, r#"{"state":"cancelled"}"#);
        settle_agent_end(&run.id, r#"{"state":"completed"}"#);
        let record = crate::store::get_run(&run.id).expect("run").expect("some");
        assert_eq!(
            record.status, "cancelled",
            "compare-and-set: the first terminal write wins"
        );
    }

    /// A run this host did not start (a TUI or an IM channel prompting the Agent
    /// directly) settles here, and the same `agent_end` carries whether the reply
    /// closed with a choice card. Recorded before the status CAS, so a list that
    /// reads the row afterwards gets both facts from one read.
    #[test]
    fn the_observer_records_a_reply_that_offered_a_choice() {
        let home = TestHome::new("bridge-settle-offers-choice");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-choice"));

        let offered = seed_run(&thread.id);
        settle_agent_end(&offered.id, r#"{"state":"completed","offers_choice":true}"#);
        let record = crate::store::get_run(&offered.id)
            .expect("run")
            .expect("some");
        assert_eq!(record.status, "completed");
        let infos =
            crate::store::latest_run_infos(std::slice::from_ref(&thread.id)).expect("infos");
        assert!(
            infos[0].offers_choice,
            "the mark travels with the settled run"
        );

        // An ordinary reply offers nothing, and neither does an event that never
        // carried the field (every producer before it).
        let plain = seed_run(&thread.id);
        settle_agent_end(&plain.id, r#"{"state":"completed"}"#);
        let infos =
            crate::store::latest_run_infos(std::slice::from_ref(&thread.id)).expect("infos");
        assert_eq!(infos[0].run_id, plain.id);
        assert!(!infos[0].offers_choice);
    }

    #[test]
    fn settle_from_agent_terminal_maps_all_states() {
        let home = TestHome::new("pipe-settle");
        let workspace = seed_workspace(home.path(), "ws");
        let thread = seed_thread(&workspace.id, Some("sess-s"));

        let cases = [
            ("completed", "completed", None, None),
            (
                "cancelled",
                "cancelled",
                Some("cancelled"),
                Some("Run was cancelled."),
            ),
            (
                "error",
                "failed",
                Some("agent_error"),
                Some("Future Agent run failed."),
            ),
            (
                "mystery",
                "failed",
                Some("stream_interrupted"),
                Some("Future Agent response ended before a clean terminal."),
            ),
        ];
        for (agent_state, status, error_type, default_message) in cases {
            let run = seed_run(&thread.id);
            settle_from_agent_terminal(&run.id, agent_state, None).expect("settle");
            let record = crate::store::get_run(&run.id).expect("run").expect("some");
            assert_eq!(record.status, status, "agent state {agent_state}");
            assert_eq!(record.error_type.as_deref(), error_type);
            assert_eq!(record.error_message.as_deref(), default_message);
        }

        // The agent's own error message wins over the default.
        let run = seed_run(&thread.id);
        settle_from_agent_terminal(&run.id, "error", Some("provider exploded")).expect("settle");
        assert_eq!(
            crate::store::get_run(&run.id)
                .expect("run")
                .expect("some")
                .error_message
                .as_deref(),
            Some("provider exploded")
        );
    }

    // ── attach_remote_stream ──────────────────────────────────────────

    #[tokio::test]
    async fn attach_remote_stream_variants() {
        let home = TestHome::new("pipe-attach");
        let mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");

        // Missing thread / missing session.
        let error = attach_remote_stream("no-such-thread")
            .await
            .expect_err("missing");
        assert_eq!(error, "Thread not found");
        let no_session = seed_thread(&workspace.id, None);
        let error = attach_remote_stream(&no_session.id)
            .await
            .expect_err("no session");
        assert_eq!(error, "Thread has no agent session");

        // An active local run short-circuits (no get_state round-trip).
        let thread = seed_thread(&workspace.id, Some("sess-at"));
        let active = seed_run(&thread.id);
        let run_id = attach_remote_stream(&thread.id).await.expect("attach");
        assert_eq!(run_id, active.id);
        assert!(mock.requests_of("get_state").is_empty());

        // Same for a run parked on an approval.
        let thread2 = seed_thread(&workspace.id, Some("sess-at2"));
        let parked = seed_run(&thread2.id);
        crate::store::update_run_status_if_active(crate::store::UpdateRunStatusInput {
            run_id: parked.id.clone(),
            status: "waiting_approval".to_string(),
            error_message: None,
            error_type: None,
        })
        .expect("park");
        let run_id = attach_remote_stream(&thread2.id).await.expect("attach");
        assert_eq!(run_id, parked.id);

        // The short-circuit paths above spawned observers for `sess-at` /
        // `sess-at2`; their async `get_state` probes would otherwise race the
        // scripted reply below (the mock's get_state queue is per command
        // type, not per session). Cancel them so the reply is deterministic.
        super::observer::cancel_all_observers();

        // No local run: the agent's active run gets a local row + observer.
        let thread3 = seed_thread(&workspace.id, Some("sess-at3"));
        mock.push_state_for_session(
            "sess-at3",
            Reply::Data(r#"{"activeRun": {"runId": "run-remote-1"}}"#.to_string()),
        );
        let run_id = attach_remote_stream(&thread3.id).await.expect("attach");
        assert_eq!(run_id, "run-remote-1");
        let row = crate::store::get_run("run-remote-1")
            .expect("run")
            .expect("some");
        assert_eq!(row.thread_id, thread3.id);

        // No active run agent-side → error.
        let thread4 = seed_thread(&workspace.id, Some("sess-at4"));
        mock.push_state_for_session(
            "sess-at4",
            Reply::Data(r#"{"isStreaming": false}"#.to_string()),
        );
        let error = attach_remote_stream(&thread4.id)
            .await
            .expect_err("no active");
        assert_eq!(error, "Agent session has no active canonical run");

        // Transport failure → error.
        let thread5 = seed_thread(&workspace.id, Some("sess-at5"));
        mock.push_state_for_session("sess-at5", Reply::Status(tonic::Code::Unavailable, "down"));
        let error = attach_remote_stream(&thread5.id)
            .await
            .expect_err("transport");
        assert!(error.contains("get_state"), "{error}");
    }

    // ── reconcile_thread_workspace ────────────────────────────────────

    #[tokio::test]
    async fn reconcile_thread_workspace_variants() {
        let home = TestHome::new("pipe-reconcile-ws");
        let _mock = mock_agent();
        let workspace = seed_workspace(home.path(), "ws");

        let error = reconcile_thread_workspace("sess-missing", "/tmp/x").expect_err("no thread");
        assert_eq!(error, "No thread found for this session");

        // Empty cwd is a no-op.
        let thread = seed_thread(&workspace.id, Some("sess-rw"));
        reconcile_thread_workspace("sess-rw", "   ").expect("empty ok");
        assert_eq!(
            crate::store::get_thread(&thread.id)
                .expect("thread")
                .expect("exists")
                .workspace_id,
            workspace.id
        );

        // Chat cwd → rename the chat thread's temporary workspace in place.
        // The rename only applies to threads created in chat mode (their
        // workspace row is the per-thread temporary one).
        let chat_thread = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "chat".to_string(),
            title: None,
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: Some("sess-rwc".to_string()),
        })
        .expect("chat thread");
        let chat_cwd = format!("{}/.future/workspaces/chat/sess-rwc", home.path().display());
        reconcile_thread_workspace("sess-rwc", &chat_cwd).expect("chat");
        let moved = crate::store::get_thread(&chat_thread.id)
            .expect("thread")
            .expect("exists");
        let moved_ws = crate::store::get_workspace(&moved.workspace_id)
            .expect("ws")
            .expect("exists");
        assert_eq!(moved_ws.path, chat_cwd);

        // Project cwd matching an existing workspace → move there.
        let target = seed_workspace(home.path(), "target");
        let thread2 = seed_thread(&workspace.id, Some("sess-rw2"));
        reconcile_thread_workspace("sess-rw2", &target.path).expect("move");
        assert_eq!(
            crate::store::get_thread(&thread2.id)
                .expect("thread")
                .expect("exists")
                .workspace_id,
            target.id
        );

        // Brand-new project cwd → a workspace is created, then moved to.
        let thread3 = seed_thread(&workspace.id, Some("sess-rw3"));
        let new_dir = home.path().join("brand-new");
        std::fs::create_dir_all(&new_dir).expect("mkdir");
        reconcile_thread_workspace("sess-rw3", &new_dir.display().to_string())
            .expect("create+move");
        let moved = crate::store::get_thread(&thread3.id)
            .expect("thread")
            .expect("exists");
        assert_ne!(moved.workspace_id, workspace.id);
        let created = crate::store::get_workspace(&moved.workspace_id)
            .expect("ws")
            .expect("exists");
        // Stored canonicalized, so the agent's spelling and every other
        // client's map to this one workspace (the temp HOME sits behind
        // macOS's `/var` → `/private/var` symlink), and in the ordinary
        // spelling — Windows' `\\?\` form must not leak into the row the GUI
        // renders and a shell is pointed at.
        let canonical = crate::store::strip_verbatim_prefix(new_dir.canonicalize().expect("canon"));
        assert_eq!(created.path, canonical.display().to_string());
        assert!(
            !created.path.starts_with(r"\\?\"),
            "the verbatim prefix must not leak into a stored workspace path: {}",
            created.path
        );
        assert_eq!(created.name, "brand-new");
    }
}

/// Presence answers from a lane that does not queue behind the agent's ordered
/// writer (see `agent::session::database::Database::fence`). That is what keeps
/// a long writer job from stalling every remote command — and what costs the
/// ordering a fence used to get for free: a session whose placeholder commit is
/// still queued reads `missing` for a moment.
///
/// So a `missing` answer is a question, not a verdict: ask once more before
/// refusing. `deleted` and `import_failed` are verdicts and are never re-asked.
#[cfg(test)]
mod presence_fence_tests {
    use super::test_support::{mock_agent, TestHome};
    use super::*;
    use serde_json::json;

    fn presence(status: &str) -> serde_json::Value {
        json!({
            "databaseId": "database",
            "restoreGeneration": "generation",
            "sessions": [{"sessionId": "s1", "status": status}],
        })
    }

    #[tokio::test]
    async fn a_missing_session_is_asked_again_before_it_is_refused() {
        let _home = TestHome::new("presence-recheck-missing");
        let mock = mock_agent();
        mock.push_data("get_session_presence", presence("missing"));
        mock.push_data("get_session_presence", presence("present"));
        let mut client = connect_agent().await.expect("mock agent");

        let answer = require_present_with_client(&mut client, "s1")
            .await
            .expect("presence");

        assert_eq!(answer.sessions[0].status, "present");
        assert_eq!(
            mock.requests_of("get_session_presence").len(),
            2,
            "a missing session must be confirmed before it is refused"
        );
    }

    #[tokio::test]
    async fn a_deleted_session_is_not_asked_twice() {
        let _home = TestHome::new("presence-recheck-deleted");
        let mock = mock_agent();
        mock.push_data("get_session_presence", presence("deleted"));
        mock.push_data("get_session_presence", presence("present"));
        let mut client = connect_agent().await.expect("mock agent");

        let answer = require_present_with_client(&mut client, "s1")
            .await
            .expect("presence");

        assert_eq!(answer.sessions[0].status, "deleted");
        assert_eq!(
            mock.requests_of("get_session_presence").len(),
            1,
            "a deletion is a decision, not a race"
        );
    }

    #[tokio::test]
    async fn a_present_session_is_answered_once() {
        let _home = TestHome::new("presence-recheck-present");
        let mock = mock_agent();
        mock.push_data("get_session_presence", presence("present"));
        let mut client = connect_agent().await.expect("mock agent");

        let answer = require_present_with_client(&mut client, "s1")
            .await
            .expect("presence");

        assert_eq!(answer.sessions[0].status, "present");
        assert_eq!(mock.requests_of("get_session_presence").len(), 1);
    }
}

/// Measure a run's first paint against the live Agent, both ways.
///
/// Read-only: it asks the same `get_events_since` and `get_state` the remote
/// path asks, and never issues a command that writes. Run it with real ids:
///
/// ```text
/// $env:FUTURE_REPLAY_SESSION = "<session of an in-flight run>"
/// $env:FUTURE_REPLAY_RUN     = "<its run id>"
/// cargo test -p future-host --lib measure_first_paint_on_a_real_run -- --ignored --nocapture
/// ```
#[cfg(test)]
mod first_paint_measurement {
    use std::time::Instant;

    /// The number of events a client page carries (`REPLAY_PAGE_EVENTS`).
    const CLIENT_PAGE: usize = 1_000;

    /// The Agent channel is entry-owned (the probe documents the same
    /// precondition): the library needs a process-lifetime runtime before it can
    /// dial the running Agent.
    fn runtime() {
        crate::install_rustls_provider();
        let _ = crate::agent_client::provide_channel_runtime("first-paint-measure", || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .thread_name("first-paint-measure")
                .build()
                .expect("build the measurement's Agent channel runtime")
        });
    }

    #[ignore = "live measurement: reads the running Agent"]
    #[tokio::test]
    async fn measure_first_paint_on_a_real_run() {
        let Ok(session) = std::env::var("FUTURE_REPLAY_SESSION") else {
            return;
        };
        let run = std::env::var("FUTURE_REPLAY_RUN").expect("FUTURE_REPLAY_RUN");
        runtime();

        // Before: the run from its beginning, paged the way a client pages it.
        let started = Instant::now();
        let mut cursor = -1i64;
        let (mut pages, mut events) = (0usize, 0usize);
        let mut watermark = None;
        loop {
            let page = crate::agent_bridge::get_events_since_page_until(
                session.clone(),
                run.clone(),
                cursor,
                CLIENT_PAGE,
                watermark,
            )
            .await
            .expect("page");
            pages += 1;
            events += page["events"].as_array().map_or(0, Vec::len);
            watermark = page["watermark"].as_i64();
            let next = page["nextSinceIdx"].as_i64().unwrap_or(-1);
            if page["hasMore"].as_bool() != Some(true) || next <= cursor || pages >= 64 {
                break;
            }
            cursor = next;
        }
        let before = started.elapsed();

        // After: the same run, from the boundary the handler chooses — the newest
        // index (the watermark the read above pinned) minus one client page.
        let newest = watermark.unwrap_or(-1);
        let start = (newest - (CLIENT_PAGE as i64 - 1)).max(0);
        let started = Instant::now();
        let page = crate::agent_bridge::get_events_since_page_until(
            session.clone(),
            run.clone(),
            start,
            CLIENT_PAGE,
            Some(newest),
        )
        .await
        .expect("page");
        let first_paint_events = page["events"].as_array().map_or(0, Vec::len);
        let after = started.elapsed();

        println!(
            "run {run}: from the beginning = {pages} round trips, {events} events, {before:?}; \
             first paint = 1 round trip from idx {start} (watermark {newest}), \
             {first_paint_events} events, {after:?}"
        );
    }
}

/// The first paint's budget is spent on what the lean lane will send.
///
/// The weight is the number the completion walk spends, so it has to be the
/// bytes the client receives: a tool row's body and shell envelope are removed
/// by the trim, and counting them would buy thirty rows where the shipped bytes
/// hold a few hundred.
#[cfg(test)]
mod first_paint_weight {
    use serde_json::json;

    fn tool_row() -> future_rpc::payloads::SessionEntryPayload {
        serde_json::from_value(json!({
            "id": "e1",
            "kind": "tool",
            "role": "tool",
            "createdAtMs": 1,
            "runId": "r",
            "blocks": [{
                "kind": "tool_result",
                "toolCallId": "c1",
                "text": "x".repeat(50_000),
            }],
            "metadata": {"shell_result": {
                "status": "exited",
                "is_error": false,
                "command": "future session transcript",
                "attempts": [{"output": "y".repeat(50_000)}],
            }},
        }))
        .expect("a tool row")
    }

    #[tokio::test]
    async fn a_lean_row_weighs_what_the_trim_leaves() {
        let entry = tool_row();
        let raw = crate::agent_bridge::queries::page_weight_as_sent(&entry);
        assert!(
            raw > 100_000,
            "the row itself is what the Agent sent: {raw}"
        );
        let lean = crate::remote_host::lean::in_request(true, async {
            crate::agent_bridge::queries::page_weight_as_sent(&entry)
        })
        .await;
        assert!(
            lean * 4 < raw,
            "a lean page is weighed after the trim, not before it: {lean} of {raw}"
        );
    }

    #[tokio::test]
    async fn a_client_without_the_lane_is_weighed_by_its_own_bytes() {
        let entry = tool_row();
        let plain = crate::remote_host::lean::in_request(false, async {
            crate::agent_bridge::queries::page_weight_as_sent(&entry)
        })
        .await;
        assert_eq!(
            plain,
            crate::agent_bridge::queries::page_weight_as_sent(&entry),
            "nothing is removed for this client, so nothing is discounted"
        );
    }
}

#[cfg(test)]
mod queries_tests {
    use super::test_support::{mock_agent, Reply, TestHome};
    use super::*;

    /// A page the Agent answers with nothing is still a page: the envelope keeps
    /// its `messages` key, so a client that reads `messages.length` sees zero
    /// rather than an undefined field. The reader asks for one page and this side
    /// does not slice again — the offsets travel unchanged, which is the whole
    /// point of letting the Agent page (it stopped ignoring them).
    #[tokio::test]
    async fn a_page_that_answers_with_nothing_still_reads_as_an_empty_page() {
        let _home = TestHome::new("queries-page-empty");
        let mock = mock_agent();

        mock.push("get_messages", Reply::Data(String::new()));
        let value = get_session_messages_page("sess-1".to_string(), 40, 20)
            .await
            .expect("an empty page is not an error");
        assert_eq!(value, serde_json::json!({ "messages": [] }));

        let asked = mock.requests_of("get_messages");
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0].offset, Some(40));
        assert_eq!(asked[0].limit, Some(20));

        // A page that has rows is passed through as the Agent shaped it.
        mock.push_data(
            "get_messages",
            serde_json::json!({ "messages": [{"role": "user", "content": "hi"}] }),
        );
        let value = get_session_messages_page("sess-1".to_string(), 0, 50)
            .await
            .expect("page");
        assert_eq!(value["messages"][0]["content"], "hi");
        assert_eq!(
            mock.requests_of("get_messages").len(),
            2,
            "one request per page: the page is not re-read or re-sliced here"
        );
    }

    /// An unknown phase is refused *before* the Agent is asked: the maintenance
    /// dialog drives three named steps, and a typo must not reach a sessionless
    /// `organize_database` call that could start work nobody asked for.
    #[tokio::test]
    async fn an_unknown_database_phase_is_refused_before_the_agent_is_asked() {
        let _home = TestHome::new("queries-organize-unknown");
        let mock = mock_agent();

        let error = organize_agent_database("compact".to_string(), None)
            .await
            .expect_err("an unknown phase is refused");
        assert!(
            error
                .to_string()
                .contains("Unknown database organization phase"),
            "{error}"
        );
        assert!(
            mock.requests_of("organize_database").is_empty(),
            "nothing is sent for a phase this build does not run"
        );
    }

    /// The phase is what the Agent dispatches on, so it travels in the
    /// instructions field; `plan`/`finish` are sessionless (empty id) while
    /// `session` carries the id the frozen list is walking.
    #[tokio::test]
    async fn each_database_phase_travels_in_the_instructions_field() {
        let _home = TestHome::new("queries-organize-phases");
        let mock = mock_agent();

        mock.push_data("organize_database", serde_json::json!({ "planned": 3 }));
        let value = organize_agent_database("plan".to_string(), None)
            .await
            .expect("plan");
        assert_eq!(value["planned"], 3, "the Agent's step report is returned");
        assert_eq!(
            mock.requests_of("organize_database")[0].custom_instructions,
            "plan"
        );
        assert_eq!(mock.requests_of("organize_database")[0].session_id, "");

        mock.push_data("organize_database", serde_json::json!({ "organized": 1 }));
        organize_agent_database("session".to_string(), Some("sess-9".to_string()))
            .await
            .expect("session");
        let asked = &mock.requests_of("organize_database")[1];
        assert_eq!(asked.custom_instructions, "session");
        assert_eq!(asked.session_id, "sess-9");

        mock.push_data("organize_database", serde_json::json!({ "done": true }));
        organize_agent_database("finish".to_string(), None)
            .await
            .expect("finish");
        assert_eq!(
            mock.requests_of("organize_database")[2].custom_instructions,
            "finish"
        );
    }
}
