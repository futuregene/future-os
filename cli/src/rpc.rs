//! gRPC client — port of `cli/src/rpc/grpc-client.ts` `RunClient`.
//!
//! P1 ports the methods the P1 commands use: get_agent_info, list_models,
//! get_state, list_sessions, get_session_entries, set_session_name (rename),
//! delete_session. P2 adds the `run` orchestration: session resolution
//! (fork/session/continue/fresh), config application, streaming, and the
//! fire-and-forget `notifyAgentRefreshSkills`.
//!
//! Error surface: like the TS client, transport failures and `success:false`
//! responses surface as plain `String` messages; the exact bytes of
//! transport errors differ from grpc-js (network-stack dependent), which the
//! golden diff tests accept for remote commands.

use crate::output::Output;
use future_rpc::proto::{
    Attachment, AuthUpdate, ProviderUpsert, RpcCommand, StreamEvent, StreamRequest,
    ThinkingLevelProbe,
};
use serde_json::{json, Map, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Explicit TCP override, otherwise automatic per-user local IPC discovery.
pub fn grpc_addr() -> String {
    std::env::var("FUTURE_AGENT_GRPC_ADDR")
        .unwrap_or_else(|_| future_rpc::transport::AUTO_ENDPOINT.to_string())
}

/// `String(Date.now())` — millisecond epoch, used as the request correlation id.
fn now_id() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .to_string()
}

/// The terminal record of a streamed run: `agent_end`'s state, and the reason a
/// caller must be told about — the run's own `error`, or the `incomplete`
/// marker the agent sets when the stream was cut short.
///
/// `Some` means "this run did not deliver an answer", so the caller can turn it
/// into a non-zero exit: `error`, `incomplete`, `cancelled`,
/// `cancelled_before_start`, `interrupted_by_restart`, and a `completed` whose
/// stream was flagged `reason=incomplete`. Only a clean `completed` returns
/// `None`. The state names are the agent's
/// (`agent/src/session/run_journal.rs`).
fn terminal_outcome(events: &[Value]) -> Option<(String, Option<String>)> {
    // `parse_stream_event` spreads the agent's `data` payload over the
    // envelope at the top level (the TS client's shape), so `type`/`state`/
    // `error`/`reason` sit directly on the event — there is no `data` key.
    let end = events
        .iter()
        .rev()
        .find(|event| event.get("type").and_then(Value::as_str) == Some("agent_end"))?;
    let state = end
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("completed")
        .to_string();
    let incomplete = end.get("reason").and_then(Value::as_str) == Some("incomplete");
    let error = end.get("error").and_then(Value::as_str).map(str::to_string);
    let failed = matches!(
        state.as_str(),
        "error" | "incomplete" | "cancelled" | "cancelled_before_start" | "interrupted_by_restart"
    );
    if failed || incomplete {
        let reason = error.or_else(|| incomplete.then(|| "stream incomplete".to_string()));
        return Some((state, reason));
    }
    None
}

/// Restart hook used after a local Agent answers readiness with an incompatible
/// version. Production stops the old owner and starts a new `future host`;
/// tests inject a hook that flips the mock's readiness version.
type RecoveryHook = std::sync::Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

fn default_local_recovery(addr: &str) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("agent recovery runtime failed: {error}"))?;
    runtime.block_on(future_host::agent_recovery::recover_local_agent(
        &future_rpc::home::future_home(),
        addr,
    ))
}

/// A failed Agent call. `connection` is present only when reaching the Agent
/// failed, so a caller can tell a missing local Agent from a command-level or
/// readiness failure without parsing prose.
#[derive(Debug, Clone)]
pub struct AgentCallError {
    pub message: String,
    pub connection: Option<future_rpc::connection::ConnectionError>,
}

impl AgentCallError {
    fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            connection: None,
        }
    }

    fn connection(error: future_rpc::connection::ConnectionError) -> Self {
        Self {
            message: error.to_string(),
            connection: Some(error),
        }
    }
}

/// Port of `RunClient` — fire-and-forget one-shot gRPC calls.
pub struct RunClient {
    addr: String,
    stream_idle_timeout: Duration,
    recovery: RecoveryHook,
}

impl RunClient {
    pub async fn storage_health(&self) -> Result<Value, String> {
        let data = self
            .execute_command("get_storage_health", RpcCommand::default(), None, 10)
            .await?;
        if data["databaseId"].as_str().is_none_or(str::is_empty)
            || data["restoreGeneration"].as_str().is_none_or(str::is_empty)
            || data["schemaVersion"].as_u64()
                != Some(u64::from(
                    future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION,
                ))
            || [
                "sessions",
                "deletedSessions",
                "failedImports",
                "unrecoverableQueuedInputs",
                "pendingQueuedInputs",
                "pendingHistoryIndexes",
                "catalogueConflicts",
            ]
            .iter()
            .any(|key| data[key].as_u64().is_none())
        {
            return Err("Agent returned an incomplete storage health report".into());
        }
        Ok(data)
    }

    /// Database-wide run-journal cost and reclamation evidence. Read-only.
    pub async fn journal_stats(&self) -> Result<Value, String> {
        self.execute_command("get_journal_stats", RpcCommand::default(), None, 10)
            .await
    }

    /// One bounded step of the explicit journal reclaim sweep. `dry_run` plans
    /// without writing; the caller repeats until `hasMore` is false.
    pub async fn reclaim_run_journals(&self, dry_run: bool) -> Result<Value, String> {
        self.execute_command(
            "reclaim_run_journals",
            RpcCommand {
                custom_instructions: if dry_run {
                    "dryRun".into()
                } else {
                    String::new()
                },
                ..Default::default()
            },
            None,
            10,
        )
        .await
    }

    pub fn new(addr: &str) -> Self {
        Self {
            addr: addr.to_string(),
            stream_idle_timeout: Duration::from_secs(300),
            recovery: std::sync::Arc::new(default_local_recovery),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_recovery(addr: &str, recovery: RecoveryHook) -> Self {
        Self {
            addr: addr.to_string(),
            stream_idle_timeout: Duration::from_secs(300),
            recovery,
        }
    }

    /// Connect to the verified Agent, replacing a stale local Agent once when
    /// readiness reports an incompatible version. Remote endpoints never take
    /// the restart path; their error carries the instruction for that host.
    async fn connect_verified_or_recover(
        &self,
        connect_timeout: Duration,
        handshake_timeout: Duration,
    ) -> Result<future_rpc::connection::VerifiedAgentClient, AgentCallError> {
        let connect = || {
            Box::pin(async {
                future_rpc::connection::connect_verified_with(
                    &self.addr,
                    future_rpc::connection::EXPECTED_AGENT_VERSION,
                    connect_timeout,
                    handshake_timeout,
                    crate::dns::tcp_resolver(),
                )
                .await
            })
        };
        match connect().await {
            Ok(client) => Ok(client),
            Err(error @ future_rpc::connection::ConnectionError::Incompatible { .. })
                if future_rpc::connection::is_local_endpoint(&self.addr) =>
            {
                let recovery = self.recovery.clone();
                let addr = self.addr.clone();
                let recovered = match tokio::task::spawn_blocking(move || recovery(&addr)).await {
                    Ok(result) => result,
                    Err(join_error) => {
                        return Err(AgentCallError::message(format!(
                            "{error}\nagent recovery task failed: {join_error}"
                        )))
                    }
                };
                match recovered {
                    Ok(()) => connect().await.map_err(AgentCallError::connection),
                    Err(recovery_error) => Err(AgentCallError::message(format!(
                        "{error}\nRestarting the local Agent failed: {recovery_error}"
                    ))),
                }
            }
            Err(error) => Err(AgentCallError::connection(error)),
        }
    }

    /// Low-level `executeCommand(type, cmd, sessionId?, timeoutSecs=10)`.
    ///
    /// The TS client reuses one channel per command instance; this port
    /// connects per call — equivalent for one-shot CLI usage and keeps the
    /// client usable across `.await` points without interior mutability.
    async fn execute_command(
        &self,
        r#type: &str,
        cmd: RpcCommand,
        session_id: Option<&str>,
        timeout_secs: u64,
    ) -> Result<Value, String> {
        self.execute_command_detailed(r#type, cmd, session_id, timeout_secs)
            .await
            .map_err(|error| error.message)
    }

    async fn execute_command_detailed(
        &self,
        r#type: &str,
        mut cmd: RpcCommand,
        session_id: Option<&str>,
        timeout_secs: u64,
    ) -> Result<Value, AgentCallError> {
        if cmd.id.is_empty() {
            cmd.id = now_id();
        }
        cmd.r#type = r#type.to_string();
        if let Some(sid) = session_id {
            cmd.session_id = sid.to_string();
        }

        crate::dns::preflight(&self.addr)
            .await
            .map_err(AgentCallError::message)?;
        let mut client = self
            .connect_verified_or_recover(
                Duration::from_secs(timeout_secs.min(5)),
                Duration::from_secs(5),
            )
            .await?;
        // Box the readiness-check + command future: left inline it inflates
        // every `RunClient` method future, and debug-build poll frames in the
        // large command dispatchers await dozens of those by value — enough
        // stack to overflow a Windows test thread.
        let response =
            Box::pin(client.execute_command(future_rpc::command_policy::request_with_timeout(cmd)))
                .await
                .map_err(|status| {
                    let msg = status.message();
                    if msg.is_empty() {
                        status.to_string()
                    } else {
                        msg.to_string()
                    }
                })
                .map_err(AgentCallError::message)?
                .into_inner();

        if !response.success {
            return Err(AgentCallError::message(if response.error.is_empty() {
                "unknown error".to_string()
            } else {
                response.error
            }));
        }

        // Typed-first decode, shared with the TUI/GUI clients: the typed
        // `payload` wins, then the JSON `data` string. Non-JSON `data` yields
        // `Null` rather than a string passthrough — no CLI consumer relies on
        // the raw-string form (the only non-JSON producer, `refresh_skills`,
        // discards its result).
        Ok(future_rpc::decode::response_data(&response))
    }

    /// User-triggered manual compaction. Returns admission only, not a summary.
    pub async fn compact_session(
        &self,
        session_id: &str,
        instructions: &str,
    ) -> Result<Value, String> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = format!(
            "compact-{}-{}-{}",
            std::process::id(),
            now_id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.execute_command(
            "compact",
            RpcCommand {
                id,
                custom_instructions: instructions.to_string(),
                ..Default::default()
            },
            Some(session_id),
            5,
        )
        .await
    }

    /// In-place history reset. One bounded round trip: the report (plan or the
    /// applied result) comes back with the request, because the caller decides
    /// what to do next from the numbers and the backup path.
    ///
    /// `selectors` carries the typed proto sub-message, so the Agent validates
    /// the drop kinds and the bounds rather than decoding a JSON string.
    pub async fn reset_session_history(
        &self,
        session_id: &str,
        selectors: &future_rpc::proto::HistoryReset,
    ) -> Result<Value, String> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = format!(
            "reset-{}-{}-{}",
            std::process::id(),
            now_id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.execute_command(
            "reset_session_history",
            RpcCommand {
                id,
                reset_history: Some(selectors.clone()),
                ..Default::default()
            },
            Some(session_id),
            30,
        )
        .await
    }

    /// `getAgentInfo()` — `get_agent_info` → `{version, skillsCount}`.
    pub async fn get_agent_info(&self) -> Result<Value, String> {
        self.execute_command("get_agent_info", RpcCommand::default(), None, 5)
            .await
    }

    /// The Agent's resident streaming sessions (`{sessionIds: [...]}`) — the
    /// sessions with a run in flight right now.
    ///
    /// The archive precondition needs it: a run another client started has no
    /// local row to read, and shelving a conversation would hide the run — and
    /// any approval request it is waiting on — behind the shelf.
    pub async fn list_streaming_sessions(&self) -> Result<Value, String> {
        self.execute_command("list_streaming_sessions", RpcCommand::default(), None, 5)
            .await
    }

    /// Check that an Agent can handle a command without triggering skill
    /// discovery. This works with older Agents as well as current builds.
    pub async fn probe_agent(&self) -> Result<(), String> {
        self.list_streaming_sessions().await.map(|_| ())
    }

    pub async fn fusion_discussion(
        &self,
        session_id: &str,
        run_id: &str,
        tool_call_id: &str,
        step: &str,
        offset: i64,
    ) -> Result<Value, String> {
        self.execute_command(
            "get_fusion",
            RpcCommand {
                run_id: run_id.into(),
                tool_call_id: (!tool_call_id.is_empty()).then(|| tool_call_id.into()),
                entry_id: step.into(),
                offset: Some(offset),
                ..Default::default()
            },
            Some(session_id),
            10,
        )
        .await
    }

    pub async fn fusion_settings(
        &self,
        patch: Option<future_fusion::SettingsPatch>,
    ) -> Result<future_fusion::Settings, String> {
        let (command, fields) = if let Some(patch) = patch {
            (
                "update_fusion_settings",
                RpcCommand {
                    fusion_settings_json: serde_json::to_string(&patch)
                        .map_err(|error| error.to_string())?,
                    ..Default::default()
                },
            )
        } else {
            ("get_fusion_settings", RpcCommand::default())
        };
        let data = self.execute_command(command, fields, None, 10).await?;
        serde_json::from_value(data).map_err(|error| error.to_string())
    }

    pub async fn list_models(&self) -> Result<Value, String> {
        self.execute_command("list_models", RpcCommand::default(), None, 5)
            .await
    }

    pub async fn cli_adapter(
        &self,
        adapter: future_rpc::cli_adapter::CliAdapter,
        action: &str,
        enabled_models: Vec<String>,
    ) -> Result<Value, String> {
        self.execute_command(
            adapter.command(),
            RpcCommand {
                message: action.into(),
                enabled_models,
                ..Default::default()
            },
            None,
            20,
        )
        .await
    }

    /// Pull the Future platform catalogue into the agent: it fetches, warms the
    /// cache, rebuilds the registry and publishes `provider_config_changed`, so
    /// the next `list_models` and every connected GUI see the new catalogue.
    ///
    /// → `{synced, modelCount, revision}`. `synced: false` means the fetch did
    /// not complete (no Future credential, or the platform was unreachable); it
    /// is not a transport error.
    pub async fn sync_future_models(&self) -> Result<Value, String> {
        // The connect budget only bounds reaching the agent (`execute_command`
        // clamps it); the platform fetch itself is bounded by the command's own
        // NETWORK_TIMEOUT policy on the wire.
        self.execute_command("sync_future_models", RpcCommand::default(), None, 20)
            .await
    }

    /// Agent-authoritative, secret-redacted provider snapshot.
    pub async fn list_providers(&self) -> Result<Value, String> {
        self.execute_command("list_providers", RpcCommand::default(), None, 5)
            .await
    }

    /// Persist one auth mutation through the Agent's sole-writer path.
    pub async fn set_auth(&self, update: AuthUpdate) -> Result<Value, String> {
        self.execute_command(
            "set_auth",
            RpcCommand {
                auth_update: Some(update),
                ..Default::default()
            },
            None,
            10,
        )
        .await
    }

    /// Create or update a custom model provider and refresh the running
    /// agent's provider registry.
    pub async fn upsert_provider(&self, provider: ProviderUpsert) -> Result<Value, String> {
        self.execute_command(
            "upsert_provider",
            RpcCommand {
                provider_config: Some(provider),
                ..Default::default()
            },
            None,
            10,
        )
        .await
    }

    /// Remove a provider's `models.json` and `auth.json` entries.
    pub async fn delete_provider(&self, id: &str) -> Result<Value, String> {
        self.execute_command(
            "delete_provider",
            RpcCommand {
                provider_config: Some(ProviderUpsert {
                    id: id.to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            None,
            10,
        )
        .await
    }

    /// Ask the agent whether one thinking level is accepted by a provider.
    ///
    /// A refused level is a successful call carrying `ok: false`; only an
    /// unreachable agent or a malformed request is an error here.
    pub async fn probe_thinking_level(&self, probe: ThinkingLevelProbe) -> Result<Value, String> {
        self.execute_command(
            "probe_thinking_level",
            RpcCommand {
                thinking_probe: Some(probe),
                ..Default::default()
            },
            None,
            10,
        )
        .await
    }

    /// `getState(sessionId?)` — `get_state` → SessionState JSON.
    pub async fn get_state(&self, session_id: Option<&str>) -> Result<Value, String> {
        self.execute_command("get_state", RpcCommand::default(), session_id, 5)
            .await
    }

    /// `getLastAssistantText(sessionId)` — `get_last_assistant_text` → `{text}`.
    ///
    /// The session's last assistant message: the full text behind a run's
    /// ledger summary, which the host truncates before storing it.
    pub async fn last_assistant_text(&self, session_id: &str) -> Result<String, String> {
        let value = self
            .execute_command(
                "get_last_assistant_text",
                RpcCommand::default(),
                Some(session_id),
                20,
            )
            .await?;
        Ok(value
            .get("text")
            .and_then(|text| text.as_str())
            .unwrap_or_default()
            .to_string())
    }

    /// `listSessions()` — `list_sessions` → `{sessions: [...]}`.
    pub async fn list_sessions(&self) -> Result<Value, String> {
        self.execute_command("list_sessions", RpcCommand::default(), None, 5)
            .await
    }

    /// [`Self::list_sessions`] with the connection failure preserved, so a
    /// command can distinguish an absent local Agent from a genuine error.
    pub async fn list_sessions_detailed(&self) -> Result<Value, AgentCallError> {
        self.execute_command_detailed("list_sessions", RpcCommand::default(), None, 5)
            .await
    }

    /// `getSessionEntries(sessionId)` — `get_session_entries` → `{entries}`.
    pub async fn get_session_entries(&self, session_id: &str) -> Result<Value, String> {
        let mut entries = Vec::new();
        let mut offset = 0;
        loop {
            let page = self
                .get_session_entries_page(session_id, offset, 250)
                .await?;
            entries.extend(
                page["entries"]
                    .as_array()
                    .ok_or("invalid history entries")?
                    .iter()
                    .cloned(),
            );
            if page["hasMore"] != true {
                break;
            }
            let next = page["nextOffset"]
                .as_i64()
                .ok_or("history page has no cursor")?;
            if next <= offset {
                return Err("history returned a non-advancing cursor".into());
            }
            offset = next;
        }
        Ok(serde_json::json!({"entries":entries}))
    }

    /// The bounded tail of a session's display history: the last `exchanges`
    /// user turns, newest entries included. `before` is the exclusive backward
    /// cursor and a huge value means "start at the current tail"; `limit`
    /// counts user exchanges rather than raw rows, so this is one cheap page
    /// even for a session with a very long history.
    pub async fn get_session_entries_tail(
        &self,
        session_id: &str,
        exchanges: i64,
    ) -> Result<Value, String> {
        self.history_page(
            RpcCommand {
                before: Some(i64::MAX),
                limit: Some(exchanges),
                ..Default::default()
            },
            session_id,
        )
        .await
    }

    /// One forward page of `get_session_entries`. `offset` is a display-entry
    /// ordinal (not a byte offset) and `limit` counts entries (the Agent clamps
    /// it to 1..=1000). A cut-short page answers with `hasMore`/`nextOffset`;
    /// an exhausted one omits both. The longer timeout covers the Agent's
    /// per-page materialization budget for a heavy session.
    pub async fn get_session_entries_page(
        &self,
        session_id: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Value, String> {
        self.history_page(
            RpcCommand {
                offset: Some(offset),
                limit: Some(limit),
                ..Default::default()
            },
            session_id,
        )
        .await
    }

    async fn history_page(&self, command: RpcCommand, session_id: &str) -> Result<Value, String> {
        let page: future_rpc::payloads::SessionEntriesPage<Value> =
            future_rpc::history::read_page(command, |command| async move {
                let value = self
                    .execute_command("get_session_entries", command, Some(session_id), 30)
                    .await?;
                serde_json::from_value(value)
                    .map_err(|error| format!("invalid history page: {error}"))
            })
            .await?;
        serde_json::to_value(page).map_err(|error| error.to_string())
    }

    /// Search original visible history. The existing message field carries the literal query.
    pub async fn search_session_history(
        &self,
        session_id: &str,
        query: &str,
        limit: i64,
    ) -> Result<Value, String> {
        self.execute_command(
            "search_session_history",
            RpcCommand {
                message: query.to_string(),
                limit: Some(limit),
                ..Default::default()
            },
            Some(session_id),
            30,
        )
        .await
    }

    /// The same literal search across the `max_sessions` most recently updated
    /// sessions. No session id: the Agent chooses the scan window and reports
    /// both `scannedSessions` and `truncated`.
    pub async fn search_all_session_history(
        &self,
        query: &str,
        limit: i64,
        max_sessions: i64,
    ) -> Result<Value, String> {
        self.execute_command(
            "search_all_session_history",
            RpcCommand {
                message: query.to_string(),
                limit: Some(limit),
                max_sessions: Some(max_sessions),
                ..Default::default()
            },
            None,
            30,
        )
        .await
    }

    /// Indexed original entry read; offset/limit are UTF-8 bytes, not display-page cursors.
    pub async fn get_session_history_entry(
        &self,
        session_id: &str,
        entry_id: &str,
        offset: i64,
        limit: i64,
    ) -> Result<Value, String> {
        self.execute_command(
            "get_session_history_entry",
            RpcCommand {
                entry_id: entry_id.to_string(),
                offset: Some(offset),
                limit: Some(limit),
                ..Default::default()
            },
            Some(session_id),
            30,
        )
        .await
    }

    /// `setParentSession(sessionId, parentId)` — `set_parent_session`. An
    /// empty parent detaches the session from its current parent.
    pub async fn set_parent_session(
        &self,
        session_id: &str,
        parent_id: &str,
    ) -> Result<(), String> {
        let cmd = RpcCommand {
            parent_session: parent_id.to_string(),
            ..Default::default()
        };
        self.execute_command("set_parent_session", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `renameSession(sessionId, name)` — `set_session_name`; errors on failure.
    pub async fn rename_session(&self, session_id: &str, name: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            name: name.to_string(),
            ..Default::default()
        };
        self.execute_command("set_session_name", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `deleteSession(sessionId)` — `delete_session` → `{deleted: bool}`.
    pub async fn delete_session(&self, session_id: &str) -> Result<Value, String> {
        self.execute_command("delete_session", RpcCommand::default(), Some(session_id), 5)
            .await
    }

    /// `deleteSessions(sessionIds)` — `delete_sessions` → `{results: [...]}`.
    /// The Agent answers per session (1..=32 distinct ids), so one refused
    /// session (an active run, a running compaction) does not roll back the
    /// others: the caller reports each outcome instead of one batch verdict.
    pub async fn delete_sessions(&self, session_ids: &[String]) -> Result<Value, String> {
        let cmd = RpcCommand {
            session_ids: session_ids.to_vec(),
            ..Default::default()
        };
        self.execute_command("delete_sessions", cmd, None, 30).await
    }

    // ─── Run orchestration (P2 — port of `RunClient.run`) ─────────────────

    /// `switchSession(sessionId)` — `switch_session` → `{cancelled}`.
    pub async fn switch_session(&self, session_id: &str) -> Result<Value, String> {
        self.execute_command("switch_session", RpcCommand::default(), Some(session_id), 5)
            .await
    }

    /// `fork(entryId, sessionId?)` — `fork` → `{cancelled, sessionId?}`.
    pub async fn fork(&self, entry_id: &str, session_id: &str) -> Result<Value, String> {
        let cmd = RpcCommand {
            entry_id: entry_id.to_string(),
            ..Default::default()
        };
        self.execute_command("fork", cmd, Some(session_id), 5).await
    }

    /// `newSession(cwd)` — `new_session` with `createdBy: "cli"`.
    pub async fn new_session(&self, cwd: &str) -> Result<Value, String> {
        let cmd = RpcCommand {
            cwd: cwd.to_string(),
            created_by: "cli".to_string(),
            ..Default::default()
        };
        self.execute_command("new_session", cmd, None, 5).await
    }

    /// `setModel(modelId, sessionId?)` — `set_model`.
    pub async fn set_model(&self, model_id: &str, session_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            model_id: model_id.to_string(),
            ..Default::default()
        };
        self.execute_command("set_model", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `setThinkingLevel(level, sessionId?)` — `set_thinking_level`.
    pub async fn set_thinking_level(&self, level: &str, session_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            level: level.to_string(),
            ..Default::default()
        };
        self.execute_command("set_thinking_level", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `setSessionComputerUse(enabled, sessionId?)` — opt this conversation
    /// into Computer Use. The global `computerUse.enabled` setting is a second
    /// gate; this flag is the per-session choice the desktop toggle normally
    /// sets.
    pub async fn set_session_computer_use(
        &self,
        enabled: bool,
        session_id: &str,
    ) -> Result<(), String> {
        let cmd = RpcCommand {
            enabled,
            ..Default::default()
        };
        self.execute_command("set_session_computer_use", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `setTools(toolNames, sessionId?)` — `set_tools`.
    pub async fn set_tools(&self, tool_names: &[String], session_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            tools: tool_names.to_vec(),
            ..Default::default()
        };
        self.execute_command("set_tools", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `disableTools(sessionId?)` — `disable_tools`.
    pub async fn disable_tools(&self, session_id: &str) -> Result<(), String> {
        self.execute_command("disable_tools", RpcCommand::default(), Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `disableBuiltinTools(sessionId?)` — `disable_builtin_tools`.
    pub async fn disable_builtin_tools(&self, session_id: &str) -> Result<(), String> {
        self.execute_command(
            "disable_builtin_tools",
            RpcCommand::default(),
            Some(session_id),
            5,
        )
        .await?;
        Ok(())
    }

    /// `setSystemPrompt(prompt, sessionId?)` — `set_system_prompt`.
    pub async fn set_system_prompt(&self, prompt: &str, session_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            system_prompt: prompt.to_string(),
            ..Default::default()
        };
        self.execute_command("set_system_prompt", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `appendSystemPrompt(prompt, sessionId?)` — `append_system_prompt`. Sets
    /// the session's persistent append segment (empty clears it); the agent
    /// stores it in `session_info` and re-appends it on every run.
    pub async fn append_system_prompt(&self, prompt: &str, session_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            system_prompt: prompt.to_string(),
            ..Default::default()
        };
        self.execute_command("append_system_prompt", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `getSystemPrompt(sessionId)` — `get_system_prompt`. The full system
    /// prompt the session's next run would send, plus the append segment and
    /// the project-context files it folds in.
    pub async fn get_system_prompt(&self, session_id: &str) -> Result<Value, String> {
        self.execute_command(
            "get_system_prompt",
            RpcCommand::default(),
            Some(session_id),
            15,
        )
        .await
    }

    /// `setEphemeral(ephemeral, sessionId?)` — `set_ephemeral`.
    pub async fn set_ephemeral(&self, ephemeral: bool, session_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            ephemeral,
            ..Default::default()
        };
        self.execute_command("set_ephemeral", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `setPermissionLevel(level, sessionId?)` — `set_permission_level`.
    pub async fn set_permission_level(&self, level: &str, session_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            level: level.to_string(),
            ..Default::default()
        };
        self.execute_command("set_permission_level", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `setCwd(cwd, sessionId?)` — `set_cwd`.
    pub async fn set_cwd(&self, cwd: &str, session_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            cwd: cwd.to_string(),
            ..Default::default()
        };
        self.execute_command("set_cwd", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `setSandboxPolicy(tier, sessionId?)` — `set_sandbox_policy`. The mode
    /// travels as `(tier, reviewer)`: `auto` is `sandbox` plus the `model`
    /// reviewer, everything else keeps `user`. The agent probes the OS sandbox
    /// (and, for `auto`, the Future account) before accepting the request, so a
    /// downgrade is visible in the returned summary (`effectiveMode` vs
    /// `configuredMode`).
    pub async fn set_sandbox_policy(&self, tier: &str, session_id: &str) -> Result<Value, String> {
        use future_rpc::proto::SandboxPolicy;
        let cmd = RpcCommand {
            sandbox_policy: Some(SandboxPolicy {
                reviewer: if tier == "auto" { "model" } else { "user" }.to_string(),
                tier: if tier == "auto" { "sandbox" } else { tier }.to_string(),
            }),
            ..Default::default()
        };
        self.execute_command("set_sandbox_policy", cmd, Some(session_id), 5)
            .await
    }

    /// `setContextFiles(enabled, sessionId?)` — `set_context_files`. `enabled`
    /// is inverted into the session's `no_context_files` flag.
    pub async fn set_context_files(&self, enabled: bool, session_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            enabled,
            ..Default::default()
        };
        self.execute_command("set_context_files", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `setAutoCompaction(enabled, sessionId?)` — `set_auto_compaction`.
    pub async fn set_auto_compaction(&self, enabled: bool, session_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            enabled,
            ..Default::default()
        };
        self.execute_command("set_auto_compaction", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `setAutoRetry(enabled, sessionId?)` — `set_auto_retry`.
    pub async fn set_auto_retry(&self, enabled: bool, session_id: &str) -> Result<(), String> {
        let cmd = RpcCommand {
            enabled,
            ..Default::default()
        };
        self.execute_command("set_auto_retry", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `addSessionRule(glob, access, sessionId?)` — `add_session_rule`. Applies
    /// an allow rule to the *live* session, the same-run counterpart of the
    /// persisted approval rule the desktop writes.
    pub async fn add_session_rule(
        &self,
        glob: &str,
        access: &str,
        session_id: &str,
    ) -> Result<(), String> {
        let cmd = RpcCommand {
            message: glob.to_string(),
            mode: access.to_string(),
            ..Default::default()
        };
        self.execute_command("add_session_rule", cmd, Some(session_id), 5)
            .await?;
        Ok(())
    }

    /// `abortSession(sessionId?)` — `abort_session`: cancels every queued run
    /// and requests an abort of the active one. Reports what it acted on.
    pub async fn abort_session(&self, session_id: &str) -> Result<Value, String> {
        self.execute_command("abort_session", RpcCommand::default(), Some(session_id), 5)
            .await
    }

    /// `recover_session`: clear a recorded journal failure on a session that is
    /// not running, so prompts are admitted again. Removes no entry.
    pub async fn recover_session(&self, session_id: &str) -> Result<Value, String> {
        self.execute_command(
            "recover_session",
            RpcCommand::default(),
            Some(session_id),
            30,
        )
        .await
    }

    /// `cancelQueuedRun(runId, sessionId?)` — `cancel_queued_run` for a run that
    /// has not started yet.
    pub async fn cancel_queued_run(&self, run_id: &str, session_id: &str) -> Result<Value, String> {
        let cmd = RpcCommand {
            run_id: run_id.to_string(),
            ..Default::default()
        };
        self.execute_command("cancel_queued_run", cmd, Some(session_id), 5)
            .await
    }

    /// `approvalDecision(requestId, mode, note, sessionId?)` — `approval_decision`.
    /// `mode` is `approved`, `rejected` or `cancelled`.
    pub async fn approval_decision(
        &self,
        request_id: &str,
        mode: &str,
        note: &str,
        session_id: &str,
    ) -> Result<Value, String> {
        let cmd = RpcCommand {
            entry_id: request_id.to_string(),
            mode: mode.to_string(),
            message: note.to_string(),
            ..Default::default()
        };
        self.execute_command("approval_decision", cmd, Some(session_id), 10)
            .await
    }

    /// `getForkMessages(sessionId)` — `get_fork_messages`: the user turns a
    /// session can be forked at.
    pub async fn get_fork_messages(&self, session_id: &str) -> Result<Value, String> {
        self.execute_command(
            "get_fork_messages",
            RpcCommand::default(),
            Some(session_id),
            10,
        )
        .await
    }

    /// `cloneSession(sessionId)` — `clone`: fork at the latest settled point.
    pub async fn clone_session(&self, session_id: &str) -> Result<Value, String> {
        self.execute_command("clone", RpcCommand::default(), Some(session_id), 10)
            .await
    }

    /// `generateSessionTitle(sessionId, language)` — `generate_session_title`.
    /// This is a model call: it spends credits and can fail without a provider.
    /// `mode` carries the UI locale, not a behaviour switch.
    pub async fn generate_session_title(
        &self,
        session_id: &str,
        language: &str,
    ) -> Result<Value, String> {
        let cmd = RpcCommand {
            mode: language.to_string(),
            ..Default::default()
        };
        self.execute_command("generate_session_title", cmd, Some(session_id), 60)
            .await
    }

    /// `exportHtml(sessionId)` — `export_html` → `{path}` of the agent-written file.
    pub async fn export_html(&self, session_id: &str) -> Result<Value, String> {
        self.execute_command("export_html", RpcCommand::default(), Some(session_id), 30)
            .await
    }

    /// `getRuntimeMetrics(sessionId)` — `get_runtime_metrics`.
    pub async fn get_runtime_metrics(&self, session_id: &str) -> Result<Value, String> {
        self.execute_command(
            "get_runtime_metrics",
            RpcCommand::default(),
            Some(session_id),
            5,
        )
        .await
    }

    /// `getSessionStats(sessionId)` — `get_session_stats`.
    pub async fn get_session_stats(&self, session_id: &str) -> Result<Value, String> {
        self.execute_command(
            "get_session_stats",
            RpcCommand::default(),
            Some(session_id),
            5,
        )
        .await
    }

    /// `newSession(cwd, name?, appendSystemPrompt?)` — `new_session` with
    /// `createdBy: "cli"`. The append segment rides the generic
    /// `system_prompt` field, which `new_session` has no other use for, so a
    /// session created with rules and one that sets them right after creation
    /// land in the same storage.
    pub async fn new_named_session(
        &self,
        cwd: &str,
        name: &str,
        append_system_prompt: Option<&str>,
        parent: Option<&str>,
    ) -> Result<Value, String> {
        let cmd = RpcCommand {
            cwd: cwd.to_string(),
            name: name.to_string(),
            system_prompt: append_system_prompt.unwrap_or_default().to_string(),
            parent_session: parent.unwrap_or_default().to_string(),
            created_by: "cli".to_string(),
            ..Default::default()
        };
        self.execute_command("new_session", cmd, None, 5).await
    }

    /// `prompt(message, sessionId?, busyPolicy?)` — `prompt` with a 30 s timeout.
    /// Returns the parsed prompt acknowledgement (run_id / accepted_state / …)
    /// so callers can route the event stream to the accepted run.
    pub async fn prompt(
        &self,
        message: &str,
        session_id: &str,
        busy_policy: &str,
        images: &[String],
    ) -> Result<Value, String> {
        if let Some(task) = future_fusion::fusion_prompt(message) {
            if task.is_empty() {
                return Err("Use /fusion followed by a task".into());
            }
            let status = self
                .execute_command("get_fusion_status", RpcCommand::default(), None, 10)
                .await?;
            if status["enabled"] == false {
                return Err("Fusion is disabled in settings".into());
            }
            if status["available"] != true {
                return Err("Fusion is unavailable: start or upgrade the FutureOS host".into());
            }
        }
        let attachments: Vec<Attachment> = images
            .iter()
            .map(|path| {
                let absolute =
                    std::fs::canonicalize(path).unwrap_or_else(|_| std::path::PathBuf::from(path));
                let name = absolute
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| absolute.to_string_lossy().into_owned());
                Attachment {
                    path: absolute.to_string_lossy().into_owned(),
                    kind: "image".to_string(),
                    name,
                    thumbnail: String::new(),
                }
            })
            .collect();
        let cmd = RpcCommand {
            message: message.to_string(),
            busy_policy: busy_policy.to_string(),
            attachments,
            ..Default::default()
        };
        self.execute_command("prompt", cmd, Some(session_id), 30)
            .await
    }

    /// `streamEvents(sessionId, onText?, verbose)` — subscribe to the event
    /// stream for a session and accumulate text/events until `agent_end`,
    /// or the server closes the stream. Five minutes without any event is
    /// an error, as are transport failures. This is an inactivity watchdog,
    /// not an overall deadline: healthy long-running streams remain supported.
    #[allow(clippy::type_complexity)]
    pub async fn stream_events(
        &self,
        session_id: &str,
        on_text: Option<Box<dyn Fn(&str) + Send>>,
        verbose: bool,
        out: &Output,
    ) -> Result<(Vec<Value>, String), String> {
        self.stream_events_filtered(session_id, None, on_text, verbose, out)
            .await
    }

    /// `stream_events` scoped to a single run. When `target_run_id` is set,
    /// events from any other run — including a superseded run's abort tail or
    /// a queued predecessor's final tokens — are skipped, so the accumulated
    /// text and the `agent_end` that terminates the stream belong exactly to
    /// the accepted run. This is what lets `--steer` / `--follow-up` wait for
    /// the new question's answer instead of the in-flight run's.
    #[allow(clippy::type_complexity)]
    pub async fn stream_events_filtered(
        &self,
        session_id: &str,
        target_run_id: Option<&str>,
        on_text: Option<Box<dyn Fn(&str) + Send>>,
        verbose: bool,
        out: &Output,
    ) -> Result<(Vec<Value>, String), String> {
        crate::dns::preflight(&self.addr).await?;
        let mut client = self
            .connect_verified_or_recover(Duration::from_secs(5), Duration::from_secs(5))
            .await
            .map_err(|error| error.message)?;
        let request = StreamRequest {
            session_id: session_id.to_string(),
            ..Default::default()
        };
        let mut stream = Box::pin(client.stream_events(request))
            .await
            .map_err(|status| {
                let msg = status.message();
                if msg.is_empty() {
                    status.to_string()
                } else {
                    msg.to_string()
                }
            })?
            .into_inner();

        let mut events: Vec<Value> = Vec::new();
        let mut text = String::new();
        loop {
            let mut message = match tokio::time::timeout(self.stream_idle_timeout, stream.message())
                .await
                .map_err(|_| "Event stream timed out waiting for an event".to_string())?
            {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(status) => return Err(format!("Event stream failed: {status}")),
            };
            // Route to a single run when the caller targets one: skip events
            // from any other run. An empty run_id is treated as a match so a
            // session-scoped or legacy frame can never wedge the filter.
            if let Some(target) = target_run_id {
                if !message.run_id.is_empty() && message.run_id != target {
                    continue;
                }
            }
            if message.r#type == "ping" {
                // Agent keepalive: receiving it already reset the idle watchdog
                // above, and it is not part of the run's event history.
                continue;
            }
            future_rpc::content_body::hydrate_stream_event(&mut client, session_id, &mut message)
                .await?;
            // `raw_data`: parsed `data` payload (empty object when absent).
            let raw_data: Map<String, Value> = if message.data.is_empty() {
                Map::new()
            } else {
                match serde_json::from_str::<Value>(&message.data) {
                    Ok(Value::Object(map)) => map,
                    // TS: parse errors inside the data handler are swallowed
                    // and the whole event is dropped.
                    _ => continue,
                }
            };
            let event_json = parse_stream_event(&message, &raw_data);

            if message.r#type == "text_chunk" {
                let chunk = raw_data
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                text.push_str(&chunk);
                if let Some(cb) = &on_text {
                    cb(&chunk);
                }
            } else if message.r#type == "tool_start" && verbose {
                // `\x1b[2m⚙ ${toolName}${inputStr ? " " + inputStr.slice(0, 80) : ""}\x1b[0m\n`
                let tool_name = raw_data
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .or_else(|| raw_data.get("name").and_then(Value::as_str))
                    .unwrap_or("unknown");
                let tool_input = raw_data
                    .get("tool_args")
                    .or_else(|| raw_data.get("input"))
                    .cloned()
                    .unwrap_or_else(|| Value::String(String::new()));
                let input_str = match tool_input {
                    Value::String(s) => s,
                    other => serde_json::to_string(&other).unwrap_or_default(),
                };
                let suffix = if input_str.is_empty() {
                    String::new()
                } else {
                    // JS `inputStr.slice(0, 80)` — first 80 chars, safe at
                    // UTF-8 char boundaries.
                    let clipped: String = input_str.chars().take(80).collect();
                    format!(" {clipped}")
                };
                out.write_err(&format!("\x1b[2m⚙ {tool_name}{suffix}\x1b[0m\n"));
            } else if message.r#type == "approval_request" {
                let request_id = raw_data
                    .get("approval_request_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let title = raw_data
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .or_else(|| raw_data.get("kind").and_then(Value::as_str))
                    .or_else(|| raw_data.get("tool_name").and_then(Value::as_str))
                    .unwrap_or("approval required");
                out.write_err(&format!(
                    "\nApproval required: {title}\n  Request: {request_id}\n  Approve with: future session approve {session_id} {request_id}\n"
                ));
            } else if message.r#type == "error" {
                // `\x1b[31mError: ${rawData?.error || "unknown"}\x1b[0m\n`
                let error = raw_data
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                out.write_err(&format!("\x1b[31mError: {error}\x1b[0m\n"));
            }
            events.push(event_json);
            if message.r#type == "agent_end" {
                // Only the targeted run's terminal ends a filtered stream. The
                // per-event filter above already skipped any foreign run_id, so
                // by this point run_id is either empty or the target (no
                // re-check needed).
                break;
            }
        }
        Ok((events, text))
    }

    /// High-level `run(config)` — port of `RunClient.run`.
    ///
    /// Resolve the target session (fork → session → continue → fresh), apply
    /// configuration, start streaming, send the prompt, and await completion.
    pub async fn run(&self, config: &RunConfig, out: &Output) -> Result<RunResult, String> {
        let verbose = config.verbose;

        // 1. Establish session
        if verbose {
            out.write_err(&format!("Connecting to {}...\n", self.addr));
        }

        // The directory a session created by this run starts in: an explicit
        // `--cwd`, else the caller's directory. Resolved once so the
        // `new_session` call and the post-creation `set_cwd` agree.
        let run_cwd = config.cwd.clone().unwrap_or_else(|| {
            std::env::current_dir()
                .map(|d| d.display().to_string())
                .unwrap_or_default()
        });

        let mut session_id: String;
        // A freshly-created session (fork / no --session / no --continue) is
        // guaranteed idle, so the stream can subscribe before the prompt
        // without missing an early event. An existing session may be busy, so
        // follow-up/steering there must prompt first and filter by run_id.
        let mut is_fresh = false;
        // Whether THIS invocation minted the session it is about to prompt.
        // Distinct from `is_fresh`: a `--fork` also produces an idle session
        // (so it is "fresh" for streaming) but it carries the parent's
        // conversation, and renaming it would be renaming somebody else's chat.
        // Only the `new_session` path below is a session this run owns.
        let mut created_session = false;
        if let Some(fork_entry) = &config.fork {
            is_fresh = true;
            // Fork needs an explicit parent session. Without --session, fork
            // from the most recently updated session.
            let mut parent_id = config.session.clone();
            if parent_id.is_none() {
                let sessions = self.list_sessions().await?;
                parent_id = most_recent_session(&sessions).map(|(id, _)| id);
                if parent_id.is_none() {
                    return Err("No previous session to fork from.".to_string());
                }
            }
            self.switch_session(parent_id.as_deref().unwrap_or_default())
                .await?;
            session_id = parent_id.unwrap_or_default();
            if verbose {
                out.write_err(&format!("Forking from entry {fork_entry}...\n"));
            }
            let result = self.fork(fork_entry, &session_id).await?;
            if result
                .get("cancelled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Err("Fork was cancelled".to_string());
            }
            if let Some(sid) = result.get("sessionId").and_then(Value::as_str) {
                session_id = sid.to_string();
            }
        } else if let Some(sid) = &config.session {
            self.switch_session(sid).await?;
            session_id = sid.clone();
            if verbose {
                out.write_err(&format!("Switched to session {sid}\n"));
            }
        } else if config.continue_last {
            let sessions = self.list_sessions().await?;
            let Some((id, name)) = most_recent_session(&sessions) else {
                return Err(
                    "No previous session to continue; run without --continue to start a new one."
                        .to_string(),
                );
            };
            self.switch_session(&id).await?;
            session_id = id.clone();
            if verbose {
                let label = if name.is_empty() { id } else { name };
                out.write_err(&format!("Continuing session {label}...\n"));
            }
        } else {
            // Fresh session for every standalone run — isolates model/thinking/
            // tool changes so they never bleed into subsequent invocations.
            is_fresh = true;
            created_session = true;
            let new_session = self.new_session(&run_cwd).await?;
            session_id = new_session
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| "new_session returned no sessionId".to_string())?
                .to_string();
            if config.no_session {
                self.set_ephemeral(true, &session_id).await?;
                if verbose {
                    out.write_err(&format!("Created ephemeral session {session_id}\n"));
                }
            } else if verbose {
                out.write_err(&format!("Created session {session_id}\n"));
            }
        }

        // 3. Apply configuration options (all scoped to this run's session)
        if let Some(model) = &config.model {
            if verbose {
                out.write_err(&format!("Model: {model}\n"));
            }
            self.set_model(model, &session_id).await?;
        }
        if let Some(thinking) = &config.thinking {
            if verbose {
                out.write_err(&format!("Thinking: {thinking}\n"));
            }
            self.set_thinking_level(thinking, &session_id).await?;
        }
        if config.computer_use {
            if verbose {
                out.write_err("Computer Use: on\n");
            }
            self.set_session_computer_use(true, &session_id).await?;
        }
        if let Some(tools) = &config.tools {
            if !tools.is_empty() {
                self.set_tools(tools, &session_id).await?;
            }
        } else if config.no_tools {
            self.disable_tools(&session_id).await?;
        }
        if config.no_builtin_tools {
            self.disable_builtin_tools(&session_id).await?;
        }
        if let Some(system_prompt) = &config.system_prompt {
            self.set_system_prompt(system_prompt, &session_id).await?;
        }
        if let Some(append_system_prompt) = &config.append_system_prompt {
            self.append_system_prompt(append_system_prompt, &session_id)
                .await?;
        }
        if let Some(permission) = &config.permission {
            if verbose {
                out.write_err(&format!("Permission: {permission}\n"));
            }
            self.set_permission_level(permission, &session_id).await?;
        }
        // Bring the session's approval tier in line with the desktop setting,
        // like every host prompt does. Without this a session created by the
        // CLI has no SandboxPolicy, which resolves as `manual` and makes
        // Computer Use ask for per-app consent even when the setting is off
        // (fully open). Best-effort: an older agent still runs without it.
        let approval_tier = match crate::commands::desktop::load() {
            Ok(settings) => settings.approval_tier,
            Err(error) => {
                if verbose {
                    out.write_err(&format!(
                        "Could not read approval tier; using default: {error}\n"
                    ));
                }
                "off".to_string()
            }
        };
        if verbose {
            out.write_err(&format!("Approval: {approval_tier}\n"));
        }
        if let Err(error) = self.set_sandbox_policy(&approval_tier, &session_id).await {
            if verbose {
                out.write_err(&format!("Could not set approval tier: {error}\n"));
            }
        }
        // Rewrite the session's cwd only when the caller asked for it, or when
        // this run created the session (a new session starts in the caller's
        // directory, and the fresh path has always announced it with set_cwd).
        // Attaching to an existing session via --session/--continue without
        // --cwd leaves its recorded cwd untouched — the alternative, silently
        // re-homing that session to the CLI's directory, moves its tools and
        // its workspace grouping out from under the user.
        let explicit_cwd = config.cwd.as_deref().is_some_and(|cwd| !cwd.is_empty());
        if explicit_cwd || (is_fresh && !run_cwd.is_empty()) {
            self.set_cwd(&run_cwd, &session_id).await?;
        }

        // 4. Stream + prompt. The default follow-up policy (enqueue_if_busy)
        // on a fresh session keeps the subscribe-before-prompt order so no
        // early event is missed; steering and follow-up on an existing session
        // prompt first so we learn the accepted run's id, then subscribe scoped
        // to that run (skipping a superseded/queued predecessor's tail).
        if verbose {
            out.write_err("Running...\n");
        }
        let is_supersede = config.busy_policy == BUSY_SUPERSEDE;
        let is_no_wait = config.no_wait;
        let busy_policy: &str = if is_supersede {
            BUSY_SUPERSEDE
        } else if is_no_wait {
            "enqueue_coalescing"
        } else {
            BUSY_ENQUEUE
        };
        #[allow(clippy::type_complexity)]
        let on_text: Option<Box<dyn Fn(&str) + Send>> = if config.mode == "text" {
            let out_text = out.clone();
            Some(Box::new(move |chunk: &str| out_text.write_out(chunk)))
        } else {
            None
        };

        let (events, text) = if is_no_wait {
            // Fire-and-forget: prompt and return immediately. The caller gets
            // the ack (run id / accepted state / queue position) but does not
            // subscribe to the event stream.
            let ack = self
                .prompt(&config.message, &session_id, busy_policy, &config.images)
                .await?;
            if config.mode == "json" {
                let mut result = Map::new();
                result.insert("sessionId".to_string(), Value::String(session_id.clone()));
                result.insert(
                    "runId".to_string(),
                    Value::String(
                        ack.get("run_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    ),
                );
                result.insert(
                    "acceptedState".to_string(),
                    Value::String(
                        ack.get("accepted_state")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    ),
                );
                if let Some(pos) = ack.get("queue_position") {
                    result.insert("queuePosition".to_string(), pos.clone());
                }
                out.write_out(
                    &serde_json::to_string_pretty(&Value::Object(result)).unwrap_or_default(),
                );
                out.write_out("\n");
            } else {
                let run_id = ack.get("run_id").and_then(Value::as_str).unwrap_or("");
                let state = ack
                    .get("accepted_state")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mut line = format!("Run {run_id} accepted ({state}) in session {session_id}");
                if let Some(pos) = ack.get("queue_position") {
                    line.push_str(&format!(" | queue position: {pos}"));
                }
                out.write_out(&line);
            }
            return Ok(RunResult {
                session_id,
                text: String::new(),
                events: Vec::new(),
                model: None,
                thinking_level: None,
            });
        } else if !is_supersede && is_fresh {
            // Fresh session + follow-up (idle): subscribe before prompting so
            // no early event is missed, then prompt and wait for the run.
            let stream_session = session_id.clone();
            let stream_addr = self.addr.clone();
            let out_stream = out.clone();
            let (tx, rx) = tokio::sync::oneshot::channel::<Result<(Vec<Value>, String), String>>();
            let handle = tokio::spawn(async move {
                let client = RunClient::new(&stream_addr);
                let result = client
                    .stream_events(&stream_session, on_text, verbose, &out_stream)
                    .await;
                let _ = tx.send(result);
            });

            // 5. Send prompt (must target the same session as streamEvents)
            self.prompt(&config.message, &session_id, busy_policy, &config.images)
                .await?;

            // 6. Wait for events to complete
            await_stream(rx, handle).await?
        } else {
            // steering, or follow-up on a possibly-busy existing session:
            // prompt first to learn the accepted run id, then stream that run
            // only. The agent queues (or, for steering, aborts the active run
            // and queues) the new prompt, so its events arrive after the ack.
            let ack = self
                .prompt(&config.message, &session_id, busy_policy, &config.images)
                .await?;
            let target = ack
                .get("run_id")
                .and_then(Value::as_str)
                .map(str::to_string);
            self.stream_events_filtered(&session_id, target.as_deref(), on_text, verbose, out)
                .await?
        };

        // 6b. A run that ended in failure must not look like a successful one.
        //
        // `agent_end` carries the terminal state, and nothing used to read it:
        // a run the agent ended with `state="error"` printed nothing, exited 0,
        // and left a caller to conclude the answer was simply empty. The
        // partial text has already been streamed (that is the honest thing to
        // show), so this turns the exit status into the signal instead.
        if let Some((state, detail)) = terminal_outcome(&events) {
            if let Some(reason) = detail.as_deref() {
                return Err(format!(
                    "the run ended {state} ({reason}); the answer above is incomplete"
                ));
            }
        }

        // 7. Get final state for model info (query the run's own session)
        let mut model: Option<String> = None;
        let mut thinking_level: Option<String> = None;
        if let Ok(final_state) = self.get_state(Some(&session_id)).await {
            model = final_state
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string);
            thinking_level = final_state
                .get("thinkingLevel")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        // (get_state failure is ignored — non-critical, exactly like TS)

        // 7b. First-turn title. Only a session this invocation CREATED is
        // eligible — attaching to one that already existed (`--session`,
        // `--continue`, `--fork`) must never rename somebody else's
        // conversation, and an ephemeral `--no-session` run has no persisted
        // session for a name to live in. Best-effort by construction: the
        // answer is already streamed and this is a model call that may time
        // out, cost credits or have no provider at all, so a failure is
        // reported and then ignored (never a failed run, never a changed exit
        // code).
        if created_session && !config.no_session && config.auto_title {
            if let Err(error) = self.title_first_turn(&session_id, verbose, out).await {
                out.write_err(&format!("First-turn title skipped: {error}\n"));
            }
        }

        // 8. Output (for text mode, already streamed to stdout)
        if config.mode == "json" {
            let mut result = Map::new();
            result.insert("sessionId".to_string(), Value::String(session_id.clone()));
            if let Some(model) = &model {
                result.insert("model".to_string(), Value::String(model.clone()));
            }
            if let Some(level) = &thinking_level {
                result.insert("thinkingLevel".to_string(), Value::String(level.clone()));
            }
            result.insert("text".to_string(), Value::String(text.clone()));
            result.insert("messages".to_string(), Value::Array(events.clone()));
            out.write_out(
                &serde_json::to_string_pretty(&Value::Object(result)).unwrap_or_default(),
            );
            out.write_out("\n");
        } else {
            // Add trailing newline if text doesn't already end with one
            if !text.is_empty() && !text.ends_with('\n') {
                out.write_out("\n");
            }
        }

        Ok(RunResult {
            session_id,
            text,
            events,
            model,
            thinking_level,
        })
    }

    /// Generate and apply a title for a session this invocation just created.
    ///
    /// Two rules keep this away from conversations it does not own. The
    /// caller only passes a session it created (never `--session` /
    /// `--continue` / `--fork`), and the session itself must still be on its
    /// first turn — see [`first_turn_title_eligible`].
    async fn title_first_turn(
        &self,
        session_id: &str,
        verbose: bool,
        out: &Output,
    ) -> Result<(), String> {
        let state = self.wait_for_idle_state(session_id).await?;
        if !first_turn_title_eligible(&state) {
            return Ok(());
        }
        // Same default as `future session title`: the desktop app's
        // `titleLanguage` preference, English when the store was never written.
        let language = crate::commands::desktop::load()
            .map(|settings| settings.title_language)
            .unwrap_or_else(|_| "en".to_string());
        // What the conversation looked like before the (slow) model call.
        let before = first_turn_title_baseline(&state);
        let suggestion = self.generate_session_title(session_id, &language).await?;
        let title = suggestion["title"].as_str().unwrap_or("").trim();
        if title.is_empty() {
            return Err("model returned an empty title".to_string());
        }
        if !self
            .suggestion_still_applies(session_id, before.as_deref())
            .await?
        {
            return Ok(());
        }
        self.rename_session(session_id, title).await?;
        if verbose {
            out.write_err(&format!("Titled session {session_id}: {title}\n"));
        }
        Ok(())
    }

    /// `get_state`, waiting out the flag-clear window after `agent_end`. The
    /// terminal event can arrive just before the agent releases its streaming
    /// flag; without this the eligibility check would race that window and
    /// silently skip a title. A state that never turns idle is returned as-is
    /// (the caller then treats it as ineligible) — give up, never block a run
    /// that is already finished.
    async fn wait_for_idle_state(&self, session_id: &str) -> Result<Value, String> {
        // ~5s budget, matching the desktop's own post-run wait.
        let mut state = self.get_state(Some(session_id)).await?;
        for _ in 0..24 {
            if state["isStreaming"].as_bool() != Some(true) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            state = self.get_state(Some(session_id)).await?;
        }
        Ok(state)
    }

    /// Re-read the session after the (slow) title model call and decide whether
    /// the suggestion is still safe to write.
    ///
    /// The user can rename the conversation, send another turn, or leave while
    /// the model is thinking; applying a now-stale name would overwrite a
    /// deliberate choice. `queryCount` catches the extra turn (it counts user
    /// messages), `sessionName` catches the rename, and eligibility catches a
    /// run that has since started. This is the same post-generation re-check
    /// the desktop app performs before it saves a first-turn title.
    async fn suggestion_still_applies(
        &self,
        session_id: &str,
        before: Option<&str>,
    ) -> Result<bool, String> {
        let current = self.get_state(Some(session_id)).await?;
        Ok(first_turn_title_eligible(&current)
            && first_turn_title_baseline(&current)
                .is_none_or(|after| Some(after.as_str()) == before))
    }
}

/// Whether a get_state payload describes a session that is still on its first
/// turn: exactly one user prompt, and nothing running. `queryCount` counts the
/// session's user messages (follow-ups included) and excludes tool/assistant
/// traffic, which is what makes "one prompt so far" distinguishable from a
/// conversation with a history of its own.
fn first_turn_title_eligible(state: &Value) -> bool {
    state["queryCount"].as_u64() == Some(1) && state["isStreaming"].as_bool() != Some(true)
}

/// The conditions an applied title must still agree with, captured before and
/// after the (slow) model call. `None` when the payload cannot answer — a
/// missing baseline must never read as "unchanged", or an unanswerable state
/// would wave the write through.
fn first_turn_title_baseline(state: &Value) -> Option<String> {
    let name = state["sessionName"].as_str().unwrap_or("").to_string();
    state["queryCount"]
        .as_u64()
        .map(|count| format!("{count}\u{1f}{name}"))
}

/// Await the spawned stream_events task's oneshot result; a dropped task
/// (panic) aborts the handle and surfaces a fixed message. Free function so
/// the dropped-sender arm is unit-testable.
#[allow(clippy::type_complexity)]
async fn await_stream(
    rx: tokio::sync::oneshot::Receiver<Result<(Vec<Value>, String), String>>,
    handle: tokio::task::JoinHandle<()>,
) -> Result<(Vec<Value>, String), String> {
    match rx.await {
        Ok(result) => result,
        Err(_) => {
            handle.abort();
            Err("Event stream task was dropped".to_string())
        }
    }
}

/// `(id, name)` of the most recently updated session in a `list_sessions`
/// payload, or `None` when there is none.
///
/// Reads the canonical `updatedAtMs` / `sessionName` the Agent emits. A client
/// that read a retired key instead would see every session at timestamp 0 and
/// silently continue whichever one the Agent happened to list first.
fn most_recent_session(sessions: &Value) -> Option<(String, String)> {
    let list = sessions.get("sessions").and_then(Value::as_array)?;
    let mut rows = list
        .iter()
        .filter_map(|session| {
            let obj = session.as_object()?;
            let id = obj.get("id")?.as_str()?.to_string();
            let name = obj
                .get("sessionName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let updated = obj.get("updatedAtMs").and_then(Value::as_i64).unwrap_or(0);
            Some((updated, id, name))
        })
        .collect::<Vec<_>>();
    // Ties keep the Agent's own order (newest first), never a random one.
    rows.sort_by_key(|(updated, _, _)| std::cmp::Reverse(*updated));
    rows.into_iter().next().map(|(_, id, name)| (id, name))
}

/// Build the event JSON the TS client pushes: the envelope keys in order,
/// then the parsed `data` spread over them (data wins on key collisions,
/// envelope keys keep their position).
fn parse_stream_event(event: &StreamEvent, raw_data: &Map<String, Value>) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "type".to_string(),
        Value::String(if event.r#type.is_empty() {
            "message".to_string()
        } else {
            event.r#type.clone()
        }),
    );
    obj.insert(
        "sessionId".to_string(),
        Value::String(event.session_id.clone()),
    );
    obj.insert("runId".to_string(), Value::String(event.run_id.clone()));
    obj.insert("epoch".to_string(), json!(event.epoch));
    obj.insert("idx".to_string(), json!(event.idx));
    obj.insert("eventId".to_string(), Value::String(event.event_id.clone()));
    obj.insert(
        "timestamp".to_string(),
        Value::String(event.timestamp.clone()),
    );
    obj.insert(
        "projectionSnapshot".to_string(),
        Value::Bool(event.projection_snapshot),
    );
    obj.insert("snapshotCursor".to_string(), json!(event.snapshot_cursor));
    obj.insert(
        "snapshotEvents".to_string(),
        Value::Array(
            event
                .snapshot_events
                .iter()
                .map(|e| {
                    json!({
                        "type": e.r#type,
                        "data": e.data,
                        "idx": e.idx,
                    })
                })
                .collect(),
        ),
    );
    for (k, v) in raw_data {
        obj.insert(k.clone(), v.clone());
    }
    Value::Object(obj)
}

/// `busy_policy` values carried on the `prompt` command (mirror the agent's
/// `BusyPolicy`). Empty is treated as the default `enqueue_if_busy`.
pub const BUSY_ENQUEUE: &str = "enqueue_if_busy";
pub const BUSY_SUPERSEDE: &str = "supersede_session";

/// `RunConfig` from grpc-client.ts.
///
/// `auto_title` is the one field whose default here is the OPPOSITE of
/// `false`: the behaviour is opt-out, so `..Default::default()` in tests
/// would silently disable it. [`RunConfig::default`] is written out by hand
/// instead of derived so a caller that forgets the field still gets the
/// production default.
#[derive(Debug, Clone)]
pub struct RunConfig {
    pub fork: Option<String>,
    pub session: Option<String>,
    pub continue_last: bool,
    pub model: Option<String>,
    pub thinking: Option<String>,
    pub tools: Option<Vec<String>>,
    pub no_tools: bool,
    pub computer_use: bool,
    pub no_builtin_tools: bool,
    pub system_prompt: Option<String>,
    pub append_system_prompt: Option<String>,
    pub permission: Option<String>,
    pub no_session: bool,
    pub mode: String,
    /// Absolute paths of images attached to this prompt (`--image`). The agent
    /// reads and encodes them itself, and only sends `image_url` when the
    /// active model accepts image input; otherwise they degrade to a path
    /// reference. Empty means a text-only prompt.
    pub images: Vec<String>,
    /// Explicit `--cwd <dir>`. `None` means the caller did not ask for a
    /// working directory: a session created by this run then starts in the
    /// current directory, while an existing session keeps the cwd it already
    /// has (the CLI's own directory must not leak into it).
    pub cwd: Option<String>,
    pub verbose: bool,
    pub message: String,
    /// Title the session this run creates after its first answer. On by
    /// default (the desktop app's `autoTitleFirstTurn` behaviour, which the
    /// CLI did not have); `--no-title` opts out. Never applies to a session
    /// that already existed.
    pub auto_title: bool,
    /// How a prompt interacts with an in-progress run: empty / `enqueue_if_busy`
    /// (follow-up, the default) or `supersede_session` (steering — interrupts
    /// the active run).
    pub busy_policy: String,
    /// When true, the CLI prints the prompt ack and exits without streaming
    /// the response. This is the fire-and-forget path used by scripts and
    /// by callers that want to retrieve the result later.
    pub no_wait: bool,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            fork: None,
            session: None,
            continue_last: false,
            model: None,
            thinking: None,
            tools: None,
            no_tools: false,
            computer_use: false,
            no_builtin_tools: false,
            system_prompt: None,
            append_system_prompt: None,
            permission: None,
            no_session: false,
            mode: String::new(),
            images: Vec::new(),
            cwd: None,
            verbose: false,
            message: String::new(),
            auto_title: true,
            busy_policy: String::new(),
            no_wait: false,
        }
    }
}

/// `RunResult` from grpc-client.ts.
#[derive(Debug)]
pub struct RunResult {
    pub session_id: String,
    pub text: String,
    pub events: Vec<Value>,
    pub model: Option<String>,
    pub thinking_level: Option<String>,
}

/// `notifyAgentRefreshSkills(grpcAddr?)` — best-effort 1-second refresh RPC
/// after skills are installed/removed, so the agent drops its skills cache.
/// Errors are silently dropped (agent often not running when skills are
/// installed from a bare shell; the TTL-based refresh picks it up).
pub async fn notify_agent_refresh_skills() {
    let client = RunClient::new(&grpc_addr());
    let _ = client
        .execute_command("refresh_skills", RpcCommand::default(), None, 1)
        .await;
}

/// `process.env.FUTURE_AGENT_GRPC_ADDR ?? "127.0.0.1:50051"` (doctor.ts).
pub fn grpc_addr_env() -> String {
    grpc_addr()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{spawn_mock, stream_event, stream_event_with_run, MockAgent};

    #[tokio::test]
    async fn full_history_assembles_fragments_and_follows_the_forward_cursor() {
        use sha2::{Digest, Sha256};
        let entry = serde_json::json!({"id":"large","kind":"assistant","role":"assistant","blocks":[{"kind":"text","text":"中🙂\\n".repeat(1000)}]});
        let raw = serde_json::to_string(&entry).unwrap();
        let split = raw.floor_char_boundary(raw.len() / 2);
        let hash = format!("{:x}", Sha256::digest(raw.as_bytes()));
        let fragment = |offset: usize, json: &str| {
            serde_json::json!({"entries":[],"hasMore":true,"nextOffset":1,"fragment":{"entryId":"large","ordinal":0,"offset":offset,"totalBytes":raw.len(),"sha256":hash,"json":json}}).to_string()
        };
        let mut agent = MockAgent::default();
        agent.sequences.insert("get_session_entries".into(),vec![fragment(0,&raw[..split]),fragment(split,&raw[split..]),serde_json::json!({"entries":[{"id":"tail","kind":"user","role":"user","blocks":[]}],"hasMore":false,"nextOffset":2}).to_string()]);
        let address = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&address);
        let all = client.get_session_entries("s").await.unwrap();
        assert_eq!(
            all["entries"],
            serde_json::json!([entry,{"id":"tail","kind":"user","role":"user","blocks":[]} ])
        );
        let seen = agent.seen_of("get_session_entries");
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0].offset, Some(0));
        assert_eq!(seen[1].fragment_offset, Some(split as i64));
        assert_eq!(seen[2].offset, Some(1));
    }

    // ── addr / helpers ──────────────────────────────────────────────

    #[tokio::test]
    async fn grpc_addr_default_and_env_override() {
        let _guard = crate::test_env::lock_env().await;
        let _env = crate::test_env::EnvGuard::remove(&["FUTURE_AGENT_GRPC_ADDR"]);
        assert_eq!(grpc_addr(), "auto");
        assert_eq!(grpc_addr_env(), "auto");
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from("10.0.0.1:1234"),
        )]);
        assert_eq!(grpc_addr(), "10.0.0.1:1234");
        assert_eq!(grpc_addr_env(), "10.0.0.1:1234");
    }

    #[test]
    fn now_id_is_millis() {
        let id = now_id();
        let millis: u128 = id.parse().expect("numeric id");
        assert!(millis > 1_000_000_000_000); // past 2001-09-09
    }

    /// The canonical `list_sessions` shape — the same keys the Agent emits,
    /// not the retired snake_case one. Hand-written snake_case JSON is exactly
    /// how this selection silently degraded to "whatever came first".
    #[test]
    fn most_recent_session_reads_the_canonical_shape() {
        let sessions = serde_json::json!({"sessions": [
            {"id": "old", "sessionName": "Old", "updatedAtMs": 1786017600000i64},
            {"id": "new", "sessionName": "Latest", "updatedAtMs": 1786104000000i64},
            {"id": "untimed"},
            {"bogus": true}
        ]});
        assert_eq!(
            super::most_recent_session(&sessions),
            Some(("new".to_string(), "Latest".to_string()))
        );

        // No usable rows → None, never a panic.
        assert_eq!(super::most_recent_session(&serde_json::json!({})), None);
        assert_eq!(
            super::most_recent_session(&serde_json::json!({"sessions": []})),
            None
        );
    }

    // ── stale local Agent recovery ──────────────────────────────────

    /// mesh #1738 defect 2: a new CLI meeting a running old-version Agent
    /// restarts it and completes `session list` instead of only reporting
    /// `local startup is forbidden`.
    #[tokio::test]
    async fn local_old_agent_is_restarted_and_session_list_succeeds() {
        let mut agent = MockAgent::default();
        let version_slot = agent.pin_readiness_version("2.1.2");
        agent
            .responses
            .insert("list_sessions".into(), "{\"sessions\":[]}".into());
        let addr = spawn_mock(agent.clone()).await;
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hooked_calls = calls.clone();
        let client = RunClient::with_recovery(
            &addr,
            std::sync::Arc::new(move |_addr: &str| {
                hooked_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                *version_slot.lock().unwrap() =
                    future_rpc::connection::EXPECTED_AGENT_VERSION.to_string();
                Ok(())
            }),
        );
        let sessions = client
            .list_sessions()
            .await
            .expect("the CLI restarts the stale local Agent and retries");
        assert_eq!(sessions["sessions"], serde_json::json!([]));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(agent.seen_of("list_sessions").len(), 1);
    }

    /// When recovery itself cannot run, the error still tells the user what to
    /// execute and never claims a bare forbidden start.
    #[tokio::test]
    async fn failed_local_recovery_keeps_an_executable_fix_in_the_error() {
        let mut agent = MockAgent::default();
        let _slot = agent.pin_readiness_version("2.1.2");
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::with_recovery(
            &addr,
            std::sync::Arc::new(|_addr: &str| Err("stop failed".into())),
        );
        let error = client
            .list_sessions()
            .await
            .expect_err("the old Agent stays incompatible when recovery fails");
        assert!(error.contains("Incompatible Future Agent"), "{error}");
        assert!(error.contains("local startup is forbidden"), "{error}");
        assert!(error.contains("future init --restart-agent"), "{error}");
        assert!(
            error.contains("Restarting the local Agent failed: stop failed"),
            "{error}"
        );
        assert!(
            agent.seen_of("list_sessions").is_empty(),
            "no business call may reach an incompatible Agent"
        );
    }

    // ── storage health contract ─────────────────────────────────────

    /// A storage-health report with every field `storage_health` requires.
    fn complete_storage_health() -> serde_json::Value {
        serde_json::json!({
            "databaseId": "mock-db",
            "restoreGeneration": "mock-restore",
            "schemaVersion": future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION,
            "sessions": 0,
            "deletedSessions": 0,
            "failedImports": 0,
            "unrecoverableQueuedInputs": 0,
            "pendingQueuedInputs": 0,
            "pendingHistoryIndexes": 0,
            "catalogueConflicts": 0,
        })
    }

    /// Run `storage_health` against a mock that answers with `report`.
    async fn storage_health_against(report: serde_json::Value) -> Result<Value, String> {
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("get_storage_health".into(), report.to_string());
        let addr = spawn_mock(agent).await;
        RunClient::new(&addr).storage_health().await
    }

    #[tokio::test]
    async fn storage_health_accepts_a_complete_report() {
        let report = complete_storage_health();
        let data = storage_health_against(report.clone())
            .await
            .expect("a complete report must be accepted");
        assert_eq!(data["databaseId"], report["databaseId"]);
        assert_eq!(data["pendingQueuedInputs"], 0);
    }

    /// Missing counters are rejected verbatim, not silently defaulted: a
    /// forgetful Agent must not read as a healthy database.
    #[tokio::test]
    async fn storage_health_rejects_a_report_without_pending_queued_inputs() {
        let mut report = complete_storage_health();
        report
            .as_object_mut()
            .expect("object report")
            .remove("pendingQueuedInputs");
        let error = storage_health_against(report)
            .await
            .expect_err("a report without pendingQueuedInputs must be rejected");
        assert!(
            error.contains("incomplete storage health report"),
            "unexpected error: {error}"
        );
    }

    #[tokio::test]
    async fn storage_health_rejects_a_schema_version_mismatch() {
        let mut report = complete_storage_health();
        report["schemaVersion"] =
            serde_json::json!(u64::from(future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION) + 1);
        let error = storage_health_against(report)
            .await
            .expect_err("a schema version mismatch must be rejected");
        assert!(
            error.contains("incomplete storage health report"),
            "unexpected error: {error}"
        );
    }

    // ── execute_command surface ─────────────────────────────────────

    /// Every one-shot wrapper surfaces a command failure as Err.
    #[tokio::test(flavor = "multi_thread")]
    async fn one_shot_methods_propagate_failures() {
        let fail_all: &[&str] = &[
            "upsert_provider",
            "set_session_name",
            "delete_session",
            "set_model",
            "set_thinking_level",
            "set_session_computer_use",
            "set_tools",
            "disable_tools",
            "disable_builtin_tools",
            "set_system_prompt",
            "append_system_prompt",
            "set_ephemeral",
            "set_permission_level",
            "set_cwd",
        ];
        let mut agent = MockAgent::default();
        for t in fail_all {
            agent.fail_types.insert(t.to_string());
        }
        let addr = crate::test_server::spawn_mock(agent).await;
        let client = RunClient::new(&addr);

        assert!(client
            .upsert_provider(ProviderUpsert {
                id: "acme".to_string(),
                ..Default::default()
            })
            .await
            .is_err());
        assert!(client.rename_session("s", "n").await.is_err());
        assert!(client.delete_session("s").await.is_err());
        assert!(client.set_model("m", "s").await.is_err());
        assert!(client.set_thinking_level("high", "s").await.is_err());
        assert!(client.set_tools(&["a".to_string()], "s").await.is_err());
        assert!(client.disable_tools("s").await.is_err());
        assert!(client.disable_builtin_tools("s").await.is_err());
        assert!(client.set_system_prompt("p", "s").await.is_err());
        assert!(client.append_system_prompt("p", "s").await.is_err());
        assert!(client.set_ephemeral(true, "s").await.is_err());
        assert!(client.set_permission_level("auto", "s").await.is_err());
        assert!(client.set_cwd("/tmp", "s").await.is_err());
    }

    /// await_stream: a dropped stream task aborts the join handle and
    /// surfaces the fixed message.
    #[tokio::test(flavor = "multi_thread")]
    async fn await_stream_handles_dropped_sender() {
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<(Vec<Value>, String), String>>();
        let handle = tokio::spawn(async move {
            // Short enough to complete within the test (an aborted task's
            // final line never executes).
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        });
        // Let the task finish before dropping the sender.
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        drop(tx);
        let err = await_stream(rx, handle).await.unwrap_err();
        assert_eq!(err, "Event stream task was dropped");
    }

    /// run --continue verbose labels: unnamed session falls back to the id,
    /// named session uses the name.
    #[tokio::test(flavor = "multi_thread")]
    async fn run_continue_verbose_labels() {
        for (name, expect_label) in [("", "s1"), ("Work", "Work")] {
            let mut agent = MockAgent::default();
            agent.responses.insert(
                "list_sessions".into(),
                format!(
                    "{{\"sessions\":[{{\"id\":\"s1\",\"updatedAtMs\":1786017600000,\"sessionName\":\"{name}\"}}]}}"
                ),
            );
            agent
                .responses
                .insert("new_session".into(), "{\"sessionId\":\"s-new\"}".into());
            let addr = crate::test_server::spawn_mock(agent.clone()).await;
            let client = RunClient::new(&addr);
            let (out, cap) = Output::memory();
            let config = RunConfig {
                message: "hi".to_string(),
                continue_last: true,
                verbose: true,
                ..Default::default()
            };
            let _ = client.run(&config, &out).await;
            let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
            assert!(
                stderr.contains(&format!("Continuing session {expect_label}")),
                "name={name:?} stderr: {stderr}"
            );
        }
    }

    /// run --continue when list_sessions succeeds but the array is empty.
    #[tokio::test(flavor = "multi_thread")]
    async fn run_continue_empty_sessions_list_errors() {
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("list_sessions".into(), "{\"sessions\":[]}".into());
        let addr = crate::test_server::spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _cap) = Output::memory();
        let config = RunConfig {
            message: "hi".to_string(),
            continue_last: true,
            ..Default::default()
        };
        let err = client.run(&config, &out).await.unwrap_err();
        assert!(err.contains("No previous session to continue"), "{err}");
    }

    /// run --continue non-verbose: no "Continuing ..." line.
    #[tokio::test(flavor = "multi_thread")]
    async fn run_continue_nonverbose_is_quiet() {
        let mut agent = fresh_run_agent();
        agent.responses.insert(
            "list_sessions".into(),
            "{\"sessions\":[{\"id\":\"s1\",\"updated_at\":\"2026-08-09T00:00:00Z\"}]}".into(),
        );
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hi");
        config.continue_last = true;
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.session_id, "s1");
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(!stderr.contains("Continuing session"), "stderr: {stderr}");
    }

    /// run --continue with only malformed session rows → inner error arm.
    #[tokio::test(flavor = "multi_thread")]
    async fn run_continue_with_malformed_sessions_errors() {
        let mut agent = MockAgent::default();
        agent.responses.insert(
            "list_sessions".into(),
            "{\"sessions\":[{\"no_id\":true},42,\"junk\"]}".into(),
        );
        let addr = crate::test_server::spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _cap) = Output::memory();
        let config = RunConfig {
            message: "hi".to_string(),
            continue_last: true,
            ..Default::default()
        };
        let err = client.run(&config, &out).await.unwrap_err();
        assert!(err.contains("No previous session to continue"), "{err}");
    }

    /// run --no-session verbose: the ephemeral-session notice prints.
    #[tokio::test(flavor = "multi_thread")]
    async fn run_no_session_verbose_notice() {
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("new_session".into(), "{\"sessionId\":\"s-e\"}".into());
        agent.fail_types.insert("prompt".into());
        let addr = crate::test_server::spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let config = RunConfig {
            message: "hi".to_string(),
            no_session: true,
            verbose: true,
            ..Default::default()
        };
        let _ = client.run(&config, &out).await;
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(stderr.contains("Created ephemeral session s-e"), "{stderr}");
    }

    // ── execute_command surface ─────────────────────────────────────

    #[tokio::test]
    async fn new_session_sends_cli_creator() {
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("new_session".into(), "{\"sessionId\":\"s1\"}".into());
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);

        assert_eq!(
            client.new_session("/tmp").await.expect("new_session")["sessionId"],
            "s1"
        );
        let seen = agent.seen_of("new_session");
        assert_eq!(seen[0].cwd, "/tmp");
        assert_eq!(seen[0].created_by, "cli");
        assert!(seen[0].parent_session.is_empty());
        assert!(seen[0].name.is_empty());
        assert!(seen[0].model_id.is_empty());
        assert!(seen[0].level.is_empty());
        assert!(seen[0].session_id.is_empty());
    }

    #[tokio::test]
    async fn set_parent_session_reaches_the_wire() {
        let agent = MockAgent::default();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);

        client
            .set_parent_session("s1", "parent-1")
            .await
            .expect("set_parent_session");
        // An empty parent is the detach signal — it must still be sent.
        client
            .set_parent_session("s1", "")
            .await
            .expect("set_parent_session");

        let seen = agent.seen_of("set_parent_session");
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].parent_session, "parent-1");
        assert_eq!(seen[0].session_id, "s1");
        assert_eq!(seen[1].parent_session, "");
    }

    #[tokio::test]
    async fn one_shot_methods_roundtrip() {
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("get_agent_info".into(), "{\"version\":\"1.0\"}".into());
        agent
            .responses
            .insert("list_models".into(), "{\"models\":[]}".into());
        agent.responses.insert(
            "get_state".into(),
            "{\"model\":\"m1\",\"thinkingLevel\":\"high\"}".into(),
        );
        agent.responses.insert(
            "list_sessions".into(),
            "{\"sessions\":[{\"id\":\"s1\"}]}".into(),
        );
        agent
            .responses
            .insert("get_session_entries".into(), "{\"entries\":[]}".into());
        agent
            .responses
            .insert("delete_session".into(), "{\"deleted\":true}".into());
        agent
            .responses
            .insert("switch_session".into(), "{\"cancelled\":false}".into());
        agent
            .responses
            .insert("fork".into(), "{\"cancelled\":false}".into());
        agent
            .responses
            .insert("new_session".into(), "{\"sessionId\":\"s9\"}".into());
        agent
            .responses
            .insert("list_providers".into(), "{\"providers\":[]}".into());
        agent
            .responses
            .insert("set_auth".into(), "{\"ok\":true}".into());
        agent
            .responses
            .insert("upsert_provider".into(), "{\"ok\":true}".into());
        agent
            .responses
            .insert("notify".into(), "not json at all".into());
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);

        assert_eq!(client.get_agent_info().await.unwrap()["version"], "1.0");
        assert!(client.list_models().await.unwrap()["models"].is_array());
        assert!(client.list_providers().await.unwrap()["providers"].is_array());
        assert_eq!(
            client
                .set_auth(future_rpc::proto::AuthUpdate {
                    provider: "builtin".to_string(),
                    key: "k".to_string(),
                    ..Default::default()
                })
                .await
                .unwrap()["ok"],
            true
        );
        assert_eq!(
            client
                .upsert_provider(ProviderUpsert {
                    id: "acme".to_string(),
                    api: "openai-completions".to_string(),
                    base_url: "https://api.acme.test/v1".to_string(),
                    replace_models: true,
                    models: vec![future_rpc::proto::ProviderModel {
                        id: "m1".to_string(),
                        name: "Model One".to_string(),
                        modalities: vec!["text".to_string()],
                        context_window: 128_000,
                        max_tokens: 16_384,
                        reasoning: Some(true),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .await
                .unwrap()["ok"],
            true
        );
        let state = client.get_state(Some("s1")).await.unwrap();
        assert_eq!(state["model"], "m1");
        let state = client.get_state(None).await.unwrap();
        assert_eq!(state["thinkingLevel"], "high");
        assert_eq!(
            client.list_sessions().await.unwrap()["sessions"][0]["id"],
            "s1"
        );
        assert!(client.get_session_entries("s1").await.unwrap()["entries"].is_array());
        assert_eq!(client.delete_session("s1").await.unwrap()["deleted"], true);
        assert_eq!(
            client.switch_session("s1").await.unwrap()["cancelled"],
            false
        );
        assert!(client.fork("e1", "s1").await.unwrap()["cancelled"].is_boolean());
        assert_eq!(client.new_session("/tmp").await.unwrap()["sessionId"], "s9");

        // Field-carrying commands land on the wire.
        client.rename_session("s1", "hello").await.unwrap();
        client.set_model("m2", "s1").await.unwrap();
        client.set_thinking_level("low", "s1").await.unwrap();
        client
            .set_tools(&["a".to_string(), "b".to_string()], "s1")
            .await
            .unwrap();
        client.disable_tools("s1").await.unwrap();
        client.disable_builtin_tools("s1").await.unwrap();
        client.set_system_prompt("p", "s1").await.unwrap();
        client.append_system_prompt("q", "s1").await.unwrap();
        client.set_ephemeral(true, "s1").await.unwrap();
        client.set_permission_level("full", "s1").await.unwrap();
        client.set_cwd("/work", "s1").await.unwrap();
        client
            .prompt("hi", "s1", "enqueue_if_busy", &[])
            .await
            .unwrap();

        let seen = agent.seen.lock().expect("seen").clone();
        let by_type = |t: &str| seen.iter().find(|c| c.r#type == t).expect(t).clone();
        assert_eq!(by_type("set_session_name").name, "hello");
        assert_eq!(by_type("set_session_name").session_id, "s1");
        assert_eq!(by_type("set_model").model_id, "m2");
        assert_eq!(by_type("set_thinking_level").level, "low");
        assert_eq!(by_type("set_tools").tools, vec!["a", "b"]);
        assert_eq!(by_type("set_system_prompt").system_prompt, "p");
        assert_eq!(by_type("append_system_prompt").system_prompt, "q");
        assert!(by_type("set_ephemeral").ephemeral);
        assert_eq!(by_type("set_permission_level").level, "full");
        assert_eq!(by_type("set_cwd").cwd, "/work");
        assert_eq!(by_type("prompt").message, "hi");
        assert_eq!(by_type("prompt").busy_policy, "enqueue_if_busy");
        assert_eq!(by_type("fork").entry_id, "e1");
        assert_eq!(by_type("new_session").created_by, "cli");
        let provider = by_type("upsert_provider").provider_config.unwrap();
        assert_eq!(provider.id, "acme");
        assert_eq!(provider.models[0].id, "m1");
        assert!(provider.replace_models);
        assert_eq!(by_type("get_session_entries").session_id, "s1");
        // get_state without a session leaves the field empty.
        let no_session = seen
            .iter()
            .filter(|c| c.r#type == "get_state")
            .find(|c| c.session_id.is_empty());
        assert!(no_session.is_some());
        // Every command got a millis id assigned.
        assert!(seen.iter().all(|c| !c.id.is_empty()));

        // Non-JSON data now decodes to Null (typed-first decode, no string
        // passthrough); unknown command types return the default "{}" object.
        let raw = client
            .execute_command("notify", RpcCommand::default(), None, 5)
            .await
            .unwrap();
        assert_eq!(raw, Value::Null);
        let empty = client
            .execute_command("unknown_type", RpcCommand::default(), None, 5)
            .await
            .unwrap();
        assert_eq!(empty, json!({}));
    }

    #[tokio::test]
    async fn agent_probe_does_not_request_skill_count() {
        let agent = MockAgent::default();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);

        client.probe_agent().await.expect("agent probe");
        assert_eq!(agent.seen_of("list_streaming_sessions").len(), 1);
        assert!(agent.seen_of("get_agent_info").is_empty());
    }

    #[tokio::test]
    async fn empty_data_yields_null() {
        let agent = MockAgent::respond("get_agent_info", "");
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        assert_eq!(client.get_agent_info().await.unwrap(), Value::Null);
    }

    #[tokio::test]
    async fn error_surface_variants() {
        let mut agent = MockAgent::default();
        agent.fail_types.insert("list_models".into());
        agent.fail_silent_types.insert("get_state".into());
        agent.status_empty_types.insert("list_sessions".into());
        agent.status_message_types.insert("delete_session".into());
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);

        // success=false with an error string surfaces it.
        assert_eq!(client.list_models().await.unwrap_err(), "boom");
        // success=false with empty error → "unknown error".
        assert_eq!(client.get_state(None).await.unwrap_err(), "unknown error");
        // tonic Status without message → Status Display fallback.
        let err = client.list_sessions().await.unwrap_err();
        assert!(err.contains("Unknown"), "err: {err}");
        // tonic Status with a message surfaces the message.
        assert_eq!(
            client.delete_session("s1").await.unwrap_err(),
            "transport down"
        );
    }

    /// The terminal record decides the exit status: a run the agent ended with
    /// `state="error"` used to print nothing and exit 0.
    ///
    /// The events have the shape `parse_stream_event` really emits: the agent's
    /// `data` payload spread over the envelope at the top level, no `data` key.
    #[test]
    fn terminal_outcome_reports_only_failures() {
        assert_eq!(
            terminal_outcome(&[json!({"type": "agent_end", "state": "completed"})]),
            None
        );
        let (state, reason) = terminal_outcome(&[json!({
            "type": "agent_end",
            "state": "error",
            "error": "provider refused"
        })])
        .expect("an error run is a failure");
        assert_eq!(state, "error");
        assert_eq!(reason.as_deref(), Some("provider refused"));

        // Cancelled and restart-interrupted runs are not answers either.
        for state in [
            "cancelled",
            "interrupted_by_restart",
            "cancelled_before_start",
        ] {
            let (reported, _) = terminal_outcome(&[json!({ "type": "agent_end", "state": state })])
                .unwrap_or_else(|| panic!("{state} must be reported"));
            assert_eq!(reported, state);
        }

        // A `completed` whose stream was cut short says so.
        let (state, reason) = terminal_outcome(&[json!({
            "type": "agent_end",
            "state": "completed",
            "reason": "incomplete"
        })])
        .expect("an incomplete stream is a failure");
        assert_eq!(state, "completed");
        assert_eq!(reason.as_deref(), Some("stream incomplete"));

        // No terminal record at all is not a failure claim.
        assert_eq!(terminal_outcome(&[]), None);
        assert_eq!(
            terminal_outcome(&[json!({"type": "text_chunk", "text": "hi"})]),
            None
        );
    }

    /// End-to-end through the real stream parser and `RunClient::run`: a run
    /// whose `agent_end` carries `state="error"` must fail (so the CLI exits
    /// non-zero), while a clean `completed` still succeeds.
    #[tokio::test]
    async fn run_returns_err_for_error_agent_end_and_ok_for_completed() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();

        let mut failing = fresh_run_agent();
        failing.events = vec![
            stream_event("error", "{\"error\":\"dns lookup failed\"}"),
            stream_event(
                "agent_end",
                "{\"type\":\"agent_end\",\"state\":\"error\",\"error\":\"provider refused\"}",
            ),
        ];
        let addr = spawn_mock(failing).await;
        let client = RunClient::new(&addr);
        let (out, _cap) = Output::memory();
        let config = RunConfig {
            mode: "text".to_string(),
            auto_title: false,
            ..run_config("hello")
        };
        let error = client
            .run(&config, &out)
            .await
            .expect_err("an error run must not exit 0");
        assert!(error.contains("ended error"), "{error}");
        assert!(error.contains("provider refused"), "{error}");

        let mut clean = fresh_run_agent();
        clean.events = vec![
            stream_event("text_chunk", "{\"text\":\"answer\"}"),
            stream_event(
                "agent_end",
                "{\"type\":\"agent_end\",\"state\":\"completed\"}",
            ),
        ];
        let addr = spawn_mock(clean).await;
        let client = RunClient::new(&addr);
        let (out, _cap) = Output::memory();
        let result = client
            .run(&config, &out)
            .await
            .expect("a clean completed run is Ok");
        assert_eq!(result.text, "answer");
    }

    #[tokio::test]
    async fn connect_failure_is_err() {
        let client = RunClient::new("127.0.0.1:1");
        assert!(client.get_agent_info().await.is_err());
        // Endpoint parse failure (garbage addr) also surfaces as Err.
        let client = RunClient::new("not a valid addr %%");
        assert!(client.get_agent_info().await.is_err());
    }

    // ── streaming ───────────────────────────────────────────────────

    #[tokio::test]
    async fn stream_events_accumulates_text_and_events() {
        let agent = MockAgent {
            events: vec![
                stream_event("text_chunk", "{\"text\":\"hel\"}"),
                stream_event("text_chunk", "{\"text\":\"lo\"}"),
                stream_event(
                    "tool_start",
                    "{\"tool_name\":\"bash\",\"tool_args\":{\"cmd\":\"ls\"}}",
                ),
                stream_event("error", "{\"error\":\"nope\"}"),
                stream_event("agent_end", "{}"),
                // Never reached: agent_end breaks the loop.
                stream_event("text_chunk", "{\"text\":\"late\"}"),
            ],
            ..Default::default()
        };
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let seen_text = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let sink = seen_text.clone();
        let (events, text) = client
            .stream_events(
                "s1",
                Some(Box::new(move |c: &str| sink.lock().unwrap().push_str(c))),
                true,
                &out,
            )
            .await
            .unwrap();
        assert_eq!(text, "hello");
        assert_eq!(*seen_text.lock().unwrap(), "hello");
        // text chunks + tool_start + error + agent_end (the late event dropped).
        assert_eq!(events.len(), 5);
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(
            stderr.contains("⚙ bash {\"cmd\":\"ls\"}"),
            "stderr: {stderr}"
        );
        assert!(stderr.contains("Error: nope"), "stderr: {stderr}");
        // Envelope fields on every event.
        assert_eq!(events[0]["type"], "text_chunk");
        assert_eq!(events[0]["text"], "hel");
        assert!(events[0].get("projectionSnapshot").is_some());
    }

    #[tokio::test]
    async fn stream_events_edge_inputs() {
        let agent = MockAgent {
            events: vec![
                // Unparseable data → event dropped.
                StreamEvent {
                    r#type: "text_chunk".into(),
                    data: "{bad".into(),
                    ..Default::default()
                },
                // Non-object data → dropped.
                stream_event("text_chunk", "[1,2]"),
                // Empty data → event kept with empty object payload.
                stream_event("lifecycle", ""),
                // Empty type → "message".
                StreamEvent {
                    r#type: "".into(),
                    data: "{}".into(),
                    ..Default::default()
                },
                // tool_start fallbacks: `name`/`input` fields, empty input.
                stream_event("tool_start", "{\"name\":\"read\"}"),
                // tool_start with string input, clipped at 80 chars.
                stream_event(
                    "tool_start",
                    &format!(
                        "{{\"tool_name\":\"big\",\"tool_args\":\"{}\"}}",
                        "x".repeat(100)
                    ),
                ),
                // error without payload → "unknown".
                stream_event("error", "{}"),
            ],
            ..Default::default()
        };
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let (events, text) = client.stream_events("s1", None, true, &out).await.unwrap();
        assert_eq!(text, "");
        // Dropped: bad JSON + array. Kept: lifecycle, message, 2 tool_start, error.
        assert_eq!(events.len(), 5);
        assert_eq!(events[0]["type"], "lifecycle");
        assert_eq!(events[1]["type"], "message");
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(stderr.contains("⚙ read"), "stderr: {stderr}");
        assert!(stderr.contains(&"x".repeat(80)), "clip at 80: {stderr}");
        assert!(!stderr.contains(&"x".repeat(81)), "clip at 80: {stderr}");
        assert!(stderr.contains("Error: unknown"), "stderr: {stderr}");
    }

    #[tokio::test]
    async fn stream_events_not_verbose_hides_tool_lines() {
        let agent = MockAgent {
            events: vec![stream_event("tool_start", "{\"tool_name\":\"bash\"}")],
            ..Default::default()
        };
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        // Stream end (Ok(None)) terminates without agent_end.
        let (events, _) = client.stream_events("s1", None, false, &out).await.unwrap();
        assert_eq!(events.len(), 1);
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(stderr.is_empty());
    }

    #[tokio::test]
    async fn silent_event_stream_times_out_instead_of_hanging() {
        let addr = spawn_mock(MockAgent {
            stream_hang_after: true,
            ..Default::default()
        })
        .await;
        let mut client = RunClient::new(&addr);
        client.stream_idle_timeout = Duration::from_millis(50);
        let (out, _) = Output::memory();
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            client.stream_events("s1", None, false, &out),
        )
        .await;
        assert!(result
            .expect("idle stream must terminate")
            .unwrap_err()
            .contains("timed out waiting"));
    }

    #[tokio::test]
    async fn stream_events_treats_ping_as_keepalive_not_run_history() {
        let agent = MockAgent {
            events: vec![
                stream_event("ping", "{\"type\":\"ping\"}"),
                stream_event("text_chunk", "{\"text\":\"hi\"}"),
                stream_event("agent_end", "{}"),
            ],
            ..Default::default()
        };
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let (events, text) = client.stream_events("s1", None, false, &out).await.unwrap();
        assert_eq!(text, "hi");
        let types: Vec<&str> = events
            .iter()
            .filter_map(|event| event.get("type").and_then(Value::as_str))
            .collect();
        assert_eq!(types, ["text_chunk", "agent_end"], "ping is not an event");
    }

    #[tokio::test]
    async fn stream_events_mid_stream_error_is_reported() {
        let agent = MockAgent {
            events: vec![stream_event("text_chunk", "{\"text\":\"a\"}")],
            stream_error_after: true,
            ..Default::default()
        };
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let error = client
            .stream_events("s1", None, false, &out)
            .await
            .unwrap_err();
        assert!(error.contains("Event stream failed"), "{error}");
    }

    #[tokio::test]
    async fn stream_events_rpc_failures() {
        // stream_events RPC rejected with a message-bearing Status.
        let agent = MockAgent {
            stream_status_error: Some(tonic::Status::unavailable("stream down")),
            ..Default::default()
        };
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        assert_eq!(
            client
                .stream_events("s1", None, false, &out)
                .await
                .unwrap_err(),
            "stream down"
        );
        // Message-less Status → Display fallback; and connect failure.
        let agent = MockAgent {
            stream_status_error: Some(tonic::Status::new(tonic::Code::Unknown, "")),
            ..Default::default()
        };
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let err = client
            .stream_events("s1", None, false, &out)
            .await
            .unwrap_err();
        assert!(err.contains("Unknown"), "err: {err}");
        let client = RunClient::new("127.0.0.1:1");
        assert!(client.stream_events("s1", None, false, &out).await.is_err());
        let client = RunClient::new("garbage addr %%");
        assert!(client.stream_events("s1", None, false, &out).await.is_err());
    }

    #[tokio::test]
    async fn stream_event_envelope_includes_snapshot_events() {
        let agent = MockAgent {
            events: vec![StreamEvent {
                r#type: "agent_end".into(),
                data: "{}".into(),
                session_id: "s1".into(),
                run_id: "r1".into(),
                epoch: 2,
                idx: 3,
                event_id: "e1".into(),
                timestamp: "2026-08-10T00:00:00Z".into(),
                projection_snapshot: true,
                snapshot_cursor: 7,
                snapshot_events: vec![future_rpc::proto::ProjectedRunEvent {
                    r#type: "text_chunk".into(),
                    data: "{\"text\":\"x\"}".into(),
                    idx: 1,
                    payload: None,
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let (events, _) = client.stream_events("s1", None, false, &out).await.unwrap();
        let event = &events[0];
        assert_eq!(event["sessionId"], "s1");
        assert_eq!(event["runId"], "r1");
        assert_eq!(event["epoch"], 2);
        assert_eq!(event["idx"], 3);
        assert_eq!(event["eventId"], "e1");
        assert_eq!(event["timestamp"], "2026-08-10T00:00:00Z");
        assert_eq!(event["projectionSnapshot"], true);
        assert_eq!(event["snapshotCursor"], 7);
        assert_eq!(event["snapshotEvents"][0]["type"], "text_chunk");
        assert_eq!(event["snapshotEvents"][0]["idx"], 1);
    }

    #[tokio::test]
    async fn stream_events_filtered_skips_other_runs_and_breaks_on_target_end() {
        let agent = MockAgent {
            events: vec![
                // A superseded run's tail — must be skipped.
                stream_event_with_run("text_chunk", "{\"text\":\"stale\"}", "run-old"),
                stream_event_with_run("agent_end", "{}", "run-old"),
                // The targeted run.
                stream_event_with_run("text_chunk", "{\"text\":\"fresh\"}", "run-new"),
                // An interleaved foreign event between our chunks.
                stream_event_with_run("text_chunk", "{\"text\":\"noise\"}", "run-other"),
                stream_event_with_run("agent_end", "{}", "run-new"),
                // Never reached: the targeted agent_end breaks the loop.
                stream_event_with_run("text_chunk", "{\"text\":\"late\"}", "run-new"),
            ],
            ..Default::default()
        };
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let (events, text) = client
            .stream_events_filtered("s1", Some("run-new"), None, false, &out)
            .await
            .unwrap();
        assert_eq!(text, "fresh");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["runId"], "run-new");
        assert_eq!(events[1]["type"], "agent_end");
    }

    #[tokio::test]
    async fn stream_events_filtered_empty_run_id_is_a_match() {
        // A legacy/session-scoped frame with an empty run_id must not wedge
        // the filter; it is treated as belonging to the targeted run.
        let agent = MockAgent {
            events: vec![
                stream_event("text_chunk", "{\"text\":\"x\"}"),
                stream_event("agent_end", "{}"),
            ],
            ..Default::default()
        };
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let (events, text) = client
            .stream_events_filtered("s1", Some("run-x"), None, false, &out)
            .await
            .unwrap();
        assert_eq!(text, "x");
        assert_eq!(events.len(), 2);
    }

    // ── run() orchestration ─────────────────────────────────────────

    fn run_config(message: &str) -> RunConfig {
        RunConfig {
            message: message.to_string(),
            cwd: Some("/tmp".to_string()),
            ..Default::default()
        }
    }

    /// The `--no-title` default really lives in `RunConfig::default`: the
    /// behaviour is opt-out, so a forgotten field must still title.
    #[test]
    fn run_config_default_titles_first_turn() {
        assert!(RunConfig::default().auto_title);
    }

    /// A CLI-created session must carry the desktop approval tier so an
    /// off (fully open) setting skips Computer Use's per-app consent gate.
    #[tokio::test]
    async fn run_applies_desktop_approval_tier_before_prompt() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let agent = fresh_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _cap) = Output::memory();
        let config = RunConfig {
            mode: "text".to_string(),
            ..run_config("hello")
        };
        client.run(&config, &out).await.expect("run");

        let policies = agent.seen_of("set_sandbox_policy");
        assert_eq!(policies.len(), 1);
        assert_eq!(policies[0].session_id, "s-new");
        let policy = policies[0].sandbox_policy.as_ref().expect("policy");
        assert_eq!(policy.tier, "off");
        assert_eq!(policy.reviewer, "user");
        // The prompt still follows the policy so the first tool call sees it.
        let requests = agent
            .seen
            .lock()
            .expect("seen")
            .iter()
            .map(|command| command.r#type.clone())
            .collect::<Vec<_>>();
        let policy_at = requests
            .iter()
            .position(|kind| kind == "set_sandbox_policy")
            .expect("policy command");
        let prompt_at = requests
            .iter()
            .position(|kind| kind == "prompt")
            .expect("prompt command");
        assert!(policy_at < prompt_at, "{requests:?}");
    }

    /// Mock pre-loaded for a fresh-session run: new_session + agent_end event.
    fn fresh_run_agent() -> MockAgent {
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("new_session".into(), "{\"sessionId\":\"s-new\"}".into());
        agent.events = vec![
            stream_event("text_chunk", "{\"text\":\"answer\"}"),
            stream_event("agent_end", "{}"),
        ];
        agent
    }

    /// The `get_state` payload of a session still on its first turn.
    fn first_turn_state() -> String {
        "{\"queryCount\":1,\"isStreaming\":false,\"sessionName\":\"\"}".to_string()
    }

    /// A fresh-session mock that is also ready for the first-turn title:
    /// one user prompt, idle, and a nameable conversation.
    fn titled_run_agent() -> MockAgent {
        let mut agent = fresh_run_agent();
        agent
            .responses
            .insert("get_state".into(), first_turn_state());
        agent.responses.insert(
            "generate_session_title".into(),
            "{\"title\":\"First turn\"}".into(),
        );
        agent
    }

    // ── first-turn title ────────────────────────────────────────────

    /// A session this run created is named from its first answer, and the
    /// answer still reaches stdout byte-for-byte.
    #[tokio::test]
    async fn run_titles_a_new_session_after_the_first_answer() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let agent = titled_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let config = RunConfig {
            mode: "text".to_string(),
            ..run_config("hello")
        };
        let result = client.run(&config, &out).await.expect("run");
        // The answer is untouched by the extra work.
        assert_eq!(result.text, "answer");
        assert_eq!(
            String::from_utf8(cap.out.lock().unwrap().clone()).unwrap(),
            "answer\n"
        );
        assert_eq!(agent.seen_of("generate_session_title").len(), 1);
        // The generator is told which language to answer in, like
        // `future session title` does (the desktop preference, en by default).
        assert_eq!(agent.seen_of("generate_session_title")[0].mode, "en");
        let renamed = agent.seen_of("set_session_name");
        assert_eq!(renamed.len(), 1);
        assert_eq!(renamed[0].name, "First turn");
        assert_eq!(renamed[0].session_id, "s-new");
    }

    /// `--no-title` is the off switch for the extra model call.
    #[tokio::test]
    async fn run_no_title_skips_generation_entirely() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let agent = titled_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let config = RunConfig {
            auto_title: false,
            ..run_config("hello")
        };
        client.run(&config, &out).await.expect("run");
        assert!(agent.seen_of("generate_session_title").is_empty());
        assert!(agent.seen_of("set_session_name").is_empty());
        // No extra reads for the decision either: the only get_state is the
        // one the run already made for its model/thinking report.
        assert_eq!(agent.seen_of("get_state").len(), 1);
    }

    /// A pre-existing session is never renamed — not even one that looks
    /// exactly like a first turn. `--session`, `--continue` and `--fork` all
    /// attach to a conversation this run did not create, so the freshness gate
    /// (not the first-turn shape) is what has to protect them.
    #[tokio::test]
    async fn run_never_titles_an_existing_session() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        for config in [
            RunConfig {
                session: Some("s-keep".to_string()),
                ..run_config("hello")
            },
            RunConfig {
                continue_last: true,
                ..run_config("hello")
            },
            RunConfig {
                fork: Some("entry-1".to_string()),
                session: Some("s-parent".to_string()),
                ..run_config("hello")
            },
        ] {
            let mut agent = titled_run_agent();
            // One prompt, idle, unnamed: eligible on SHAPE, so the only thing
            // keeping this run away from the conversation is that this run did
            // not create it.
            agent
                .responses
                .insert("get_state".into(), first_turn_state());
            agent.responses.insert(
                "list_sessions".into(),
                "{\"sessions\":[{\"id\":\"s-prev\",\"updatedAtMs\":1786233600000}]}".into(),
            );
            agent
                .responses
                .insert("fork".into(), "{\"cancelled\":false}".into());
            let addr = spawn_mock(agent.clone()).await;
            let client = RunClient::new(&addr);
            let (out, _) = Output::memory();
            client.run(&config, &out).await.expect("run");
            assert!(
                agent.seen_of("generate_session_title").is_empty(),
                "title RPC must not be sent for an existing session: {config:?}"
            );
            assert!(
                agent.seen_of("set_session_name").is_empty(),
                "an existing session must not be renamed: {config:?}"
            );
            // Not even a probe: the only get_state is the run's own read for
            // its model/thinking report.
            assert_eq!(
                agent.seen_of("get_state").len(),
                1,
                "no title-related read for an existing session: {config:?}"
            );
        }
    }

    /// A session this run creates is the only one it may rename; an ephemeral
    /// run (`--no-session`) keeps nothing, so it has nothing to name.
    #[tokio::test]
    async fn run_does_not_title_an_ephemeral_session() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let agent = titled_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let config = RunConfig {
            no_session: true,
            ..run_config("hello")
        };
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.text, "answer");
        assert!(agent.seen_of("generate_session_title").is_empty());
        assert!(agent.seen_of("set_session_name").is_empty());
        // The run itself still marked the session ephemeral.
        assert_eq!(agent.seen_of("set_ephemeral").len(), 1);
    }

    /// A title failure (no provider, timeout, no credits) must not fail the
    /// run nor eat the answer: the text stays on stdout and the result is Ok.
    #[tokio::test]
    async fn run_survives_a_title_failure() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let mut agent = titled_run_agent();
        // json mode: stdout is the finished JSON result, so this asserts the
        // answer survives in the one output a pipeline consumes.
        agent.responses.insert(
            "generate_session_title".into(),
            "no provider configured".into(),
        );
        agent.fail_with.insert(
            "generate_session_title".into(),
            "no provider configured".into(),
        );
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let config = RunConfig {
            mode: "json".to_string(),
            ..run_config("hello")
        };
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.text, "answer");
        assert_eq!(result.session_id, "s-new");
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        let parsed: Value = serde_json::from_str(&stdout).expect("json result");
        assert_eq!(parsed["text"], "answer");
        assert_eq!(parsed["sessionId"], "s-new");
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(
            stderr.contains("First-turn title skipped: no provider configured"),
            "stderr: {stderr}"
        );
        // Nothing was renamed from a failed suggestion.
        assert!(agent.seen_of("set_session_name").is_empty());
    }

    /// A rename the user performed while the title was being generated wins:
    /// the suggestion is dropped instead of overwriting their name.
    #[tokio::test]
    async fn run_does_not_overwrite_a_rename_made_during_generation() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let mut agent = titled_run_agent();
        // First read: the run's own post-stream state read (still unnamed).
        // Second: the title eligibility read. Third: the re-check after the
        // model call, by which point the user has named the conversation.
        agent.sequences.insert(
            "get_state".into(),
            vec![
                first_turn_state(),
                first_turn_state(),
                "{\"queryCount\":1,\"isStreaming\":false,\"sessionName\":\"Mine\"}".to_string(),
            ],
        );
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        client.run(&run_config("hello"), &out).await.expect("run");
        assert_eq!(agent.seen_of("generate_session_title").len(), 1);
        assert!(
            agent.seen_of("set_session_name").is_empty(),
            "a rename made during generation must survive: {:?}",
            agent.seen_of("set_session_name")
        );
    }

    /// A follow-up prompt that arrives while the title is being generated also
    /// invalidates the suggestion — the conversation is no longer "first turn".
    #[tokio::test]
    async fn run_does_not_overwrite_upon_a_follow_up_during_generation() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let mut agent = titled_run_agent();
        // Post-run state read, eligibility read, then the re-check after the
        // model call — by which point a second prompt has landed.
        agent.sequences.insert(
            "get_state".into(),
            vec![
                first_turn_state(),
                first_turn_state(),
                "{\"queryCount\":2,\"isStreaming\":false,\"sessionName\":\"\"}".to_string(),
            ],
        );
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        client.run(&run_config("hello"), &out).await.expect("run");
        assert!(agent.seen_of("set_session_name").is_empty());
    }

    /// A session that already has history is skipped before any model spend.
    #[tokio::test]
    async fn run_skips_title_when_the_session_is_not_on_its_first_turn() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let mut agent = titled_run_agent();
        agent.responses.insert(
            "get_state".into(),
            "{\"queryCount\":3,\"isStreaming\":false}".into(),
        );
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        client.run(&run_config("hello"), &out).await.expect("run");
        assert!(agent.seen_of("generate_session_title").is_empty());
    }

    /// `fresh_run_agent` (no get_state canned) still exercises the ordinary
    /// path: the title attempt is skipped, not failed.
    #[tokio::test]
    async fn run_skip_is_not_an_error_when_state_is_unavailable() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let agent = fresh_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let result = client.run(&run_config("hello"), &out).await.expect("run");
        assert_eq!(result.text, "answer");
        assert!(agent.seen_of("generate_session_title").is_empty());
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(!stderr.contains("First-turn title"), "stderr: {stderr}");
    }

    #[tokio::test]
    async fn run_fresh_session_text_mode() {
        let agent = fresh_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hello");
        config.verbose = true;
        config.mode = "text".to_string();
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.session_id, "s-new");
        assert_eq!(result.text, "answer");
        assert_eq!(result.events.len(), 2);
        assert!(result.model.is_none());
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        // Text streamed live + trailing newline added.
        assert_eq!(stdout, "answer\n");
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(stderr.contains("Connecting to"), "stderr: {stderr}");
        assert!(stderr.contains("Created session s-new"), "stderr: {stderr}");
        assert!(stderr.contains("Running..."), "stderr: {stderr}");
        // set_cwd fires for the run's explicit cwd (`run_config` sets /tmp).
        assert_eq!(agent.seen_of("set_cwd").len(), 1);
        assert_eq!(agent.seen_of("prompt")[0].message, "hello");
        assert_eq!(agent.seen_of("prompt")[0].session_id, "s-new");
        // The default follow-up policy is enqueue_if_busy (reject is gone).
        assert_eq!(agent.seen_of("prompt")[0].busy_policy, "enqueue_if_busy");
    }

    #[tokio::test]
    async fn run_steer_prompts_first_and_filters_stream_to_accepted_run() {
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("new_session".into(), "{\"sessionId\":\"s-steer\"}".into());
        agent.responses.insert(
            "prompt".into(),
            "{\"run_id\":\"run-new\",\"run_epoch\":2,\"accepted_state\":\"queued\"}".into(),
        );
        // The superseded run's tail must be skipped; only the accepted run's
        // text and terminal count.
        agent.events = vec![
            stream_event_with_run("text_chunk", "{\"text\":\"stale\"}", "run-old"),
            stream_event_with_run("agent_end", "{}", "run-old"),
            stream_event_with_run("text_chunk", "{\"text\":\"fresh\"}", "run-new"),
            stream_event_with_run("agent_end", "{}", "run-new"),
        ];
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("steer me");
        config.busy_policy = BUSY_SUPERSEDE.to_string();
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.session_id, "s-steer");
        assert_eq!(result.text, "fresh");
        assert_eq!(result.events.len(), 2);
        let prompts = agent.seen_of("prompt");
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].busy_policy, "supersede_session");
        assert_eq!(prompts[0].message, "steer me");
    }

    /// `--no-wait` returns the ack and exits without subscribing.
    #[tokio::test]
    async fn run_no_wait_returns_ack_and_exits() {
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("new_session".into(), "{\"sessionId\":\"s-nw\"}".into());
        agent.responses.insert(
            "prompt".into(),
            "{\"run_id\":\"r-nw\",\"run_epoch\":1,\"accepted_state\":\"running\",\"queue_position\":0}".into(),
        );
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hi");
        config.no_wait = true;
        let result = client.run(&config, &out).await.expect("run --no-wait");
        assert_eq!(result.session_id, "s-nw");
        assert!(result.text.is_empty());
        assert!(result.events.is_empty());
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        assert!(stdout.contains("Run r-nw accepted (running) in session s-nw"));
        // It did not open an event stream.
        assert!(agent.seen_of("stream_events").is_empty());
        // It used the fire-and-forget busy policy.
        assert_eq!(agent.seen_of("prompt")[0].busy_policy, "enqueue_coalescing");
    }

    /// `--no-wait` in json mode emits a structured ack.
    #[tokio::test]
    async fn run_no_wait_json_mode() {
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("new_session".into(), "{\"sessionId\":\"s-nw\"}".into());
        agent.responses.insert(
            "prompt".into(),
            "{\"run_id\":\"r-nw\",\"run_epoch\":1,\"accepted_state\":\"queued\",\"queue_position\":3}".into(),
        );
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hi");
        config.no_wait = true;
        config.mode = "json".to_string();
        client.run(&config, &out).await.expect("run --no-wait json");
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        let parsed: Value = serde_json::from_str(&stdout).expect("json");
        assert_eq!(parsed["sessionId"], "s-nw");
        assert_eq!(parsed["runId"], "r-nw");
        assert_eq!(parsed["acceptedState"], "queued");
        assert_eq!(parsed["queuePosition"], 3);
    }

    /// `--no-wait` with `--steer` still uses `supersede_session`.
    #[tokio::test]
    async fn run_no_wait_with_steer_keeps_supersede() {
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("new_session".into(), "{\"sessionId\":\"s-nw\"}".into());
        agent.responses.insert(
            "prompt".into(),
            "{\"run_id\":\"r-nw\",\"run_epoch\":1,\"accepted_state\":\"running\"}".into(),
        );
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("hi");
        config.no_wait = true;
        config.busy_policy = BUSY_SUPERSEDE.to_string();
        client
            .run(&config, &out)
            .await
            .expect("run --no-wait --steer");
        assert_eq!(agent.seen_of("prompt")[0].busy_policy, "supersede_session");
    }

    #[tokio::test]
    async fn run_follow_up_on_existing_session_enqueues_and_filters() {
        // The default follow-up policy on an EXISTING (possibly busy) session:
        // the prompt is enqueued behind the active run and the stream waits for
        // the queued run's answer, skipping the active run's tail.
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("switch_session".into(), "{\"cancelled\":false}".into());
        agent.responses.insert(
            "prompt".into(),
            "{\"run_id\":\"run-q\",\"run_epoch\":1,\"accepted_state\":\"queued\",\"queue_position\":1}"
                .into(),
        );
        agent.events = vec![
            stream_event_with_run("text_chunk", "{\"text\":\"old\"}", "run-active"),
            stream_event_with_run("agent_end", "{}", "run-active"),
            stream_event_with_run("text_chunk", "{\"text\":\"queued answer\"}", "run-q"),
            stream_event_with_run("agent_end", "{}", "run-q"),
        ];
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("continue please");
        config.session = Some("s-busy".to_string());
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.text, "queued answer");
        assert_eq!(result.events.len(), 2);
        let prompts = agent.seen_of("prompt");
        assert_eq!(prompts[0].busy_policy, "enqueue_if_busy");
        assert_eq!(agent.seen_of("switch_session")[0].session_id, "s-busy");
    }

    #[tokio::test]
    async fn run_steer_existing_session_filters_superseded_tail() {
        // The realistic steering scenario: an in-progress session is
        // interrupted and the new question's answer is what comes back.
        let mut agent = MockAgent::default();
        agent
            .responses
            .insert("switch_session".into(), "{\"cancelled\":false}".into());
        agent.responses.insert(
            "prompt".into(),
            "{\"run_id\":\"run-2\",\"run_epoch\":2,\"accepted_state\":\"queued\"}".into(),
        );
        agent.events = vec![
            stream_event_with_run("text_chunk", "{\"text\":\"old answer\"}", "run-1"),
            stream_event_with_run("agent_end", "{}", "run-1"),
            stream_event_with_run("text_chunk", "{\"text\":\"new answer\"}", "run-2"),
            stream_event_with_run("agent_end", "{}", "run-2"),
        ];
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("redirect now");
        config.session = Some("s-busy".to_string());
        config.busy_policy = BUSY_SUPERSEDE.to_string();
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.text, "new answer");
        assert_eq!(result.events.len(), 2);
        assert_eq!(agent.seen_of("switch_session")[0].session_id, "s-busy");
    }

    #[tokio::test]
    async fn run_fresh_session_json_mode_with_final_state() {
        let mut agent = fresh_run_agent();
        agent.responses.insert(
            "get_state".into(),
            "{\"model\":\"m1\",\"thinkingLevel\":\"high\"}".into(),
        );
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hello");
        config.mode = "json".to_string();
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.model.as_deref(), Some("m1"));
        assert_eq!(result.thinking_level.as_deref(), Some("high"));
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        let parsed: Value = serde_json::from_str(&stdout).expect("json out");
        assert_eq!(parsed["sessionId"], "s-new");
        assert_eq!(parsed["model"], "m1");
        assert_eq!(parsed["thinkingLevel"], "high");
        assert_eq!(parsed["text"], "answer");
        assert_eq!(parsed["messages"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn run_no_session_sets_ephemeral() {
        let agent = fresh_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hi");
        config.no_session = true;
        config.verbose = true;
        client.run(&config, &out).await.expect("run");
        let seen = agent.seen_of("set_ephemeral");
        assert_eq!(seen.len(), 1);
        assert!(seen[0].ephemeral);
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(stderr.contains("Created ephemeral session s-new"));
    }

    #[tokio::test]
    async fn run_applies_full_configuration() {
        let agent = fresh_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("hi");
        config.verbose = true;
        config.model = Some("m-x".to_string());
        config.thinking = Some("max".to_string());
        config.tools = Some(vec!["bash".to_string()]);
        config.no_builtin_tools = true;
        config.computer_use = true;
        config.system_prompt = Some("sys".to_string());
        config.append_system_prompt = Some("app".to_string());
        config.permission = Some("strict".to_string());
        client.run(&config, &out).await.expect("run");
        for t in [
            "set_model",
            "set_thinking_level",
            "set_session_computer_use",
            "set_tools",
            "disable_builtin_tools",
            "set_system_prompt",
            "append_system_prompt",
            "set_permission_level",
            "set_cwd",
        ] {
            assert_eq!(agent.seen_of(t).len(), 1, "missing {t}");
        }
        assert!(agent.seen_of("set_session_computer_use")[0].enabled);
        let stderr_config = agent.seen_of("set_model");
        assert_eq!(stderr_config[0].model_id, "m-x");
        // tools Some(empty) → no set_tools call; no_tools → disable_tools.
        let agent = fresh_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("hi");
        config.tools = Some(vec![]);
        client.run(&config, &out).await.expect("run");
        assert!(agent.seen_of("set_tools").is_empty());

        let agent = fresh_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("hi");
        config.no_tools = true;
        client.run(&config, &out).await.expect("run");
        assert_eq!(agent.seen_of("disable_tools").len(), 1);
    }

    #[tokio::test]
    async fn run_explicit_session_switch() {
        let agent = fresh_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hi");
        config.session = Some("s-explicit".to_string());
        config.verbose = true;
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.session_id, "s-explicit");
        assert_eq!(agent.seen_of("switch_session")[0].session_id, "s-explicit");
        // No new_session needed.
        assert!(agent.seen_of("new_session").is_empty());
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(stderr.contains("Switched to session s-explicit"));
    }

    /// Regression: `future run --session <id>` without `--cwd` must leave that
    /// session's recorded cwd alone. The CLI used to fill the cwd with its own
    /// directory and unconditionally call set_cwd, which re-homed the session
    /// (and its workspace grouping) to wherever the command was typed.
    #[tokio::test]
    async fn run_existing_session_without_cwd_does_not_rewrite_cwd() {
        let agent = fresh_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let config = RunConfig {
            message: "hi".to_string(),
            session: Some("s-keep".to_string()),
            ..Default::default()
        };
        assert!(config.cwd.is_none(), "no --cwd means no cwd");
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.session_id, "s-keep");
        assert_eq!(agent.seen_of("switch_session")[0].session_id, "s-keep");
        assert_eq!(agent.seen_of("prompt")[0].session_id, "s-keep");
        assert!(
            agent.seen_of("set_cwd").is_empty(),
            "set_cwd must not fire for an existing session: {:?}",
            agent.seen_of("set_cwd")
        );
    }

    /// The same rule on the `--continue` path.
    #[tokio::test]
    async fn run_continue_last_without_cwd_does_not_rewrite_cwd() {
        let mut agent = fresh_run_agent();
        agent.responses.insert(
            "list_sessions".into(),
            "{\"sessions\":[{\"id\":\"s-prev\",\"updatedAtMs\":1786233600000}]}".into(),
        );
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let config = RunConfig {
            message: "hi".to_string(),
            continue_last: true,
            ..Default::default()
        };
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.session_id, "s-prev");
        assert!(agent.seen_of("new_session").is_empty());
        assert!(
            agent.seen_of("set_cwd").is_empty(),
            "set_cwd must not fire for a continued session: {:?}",
            agent.seen_of("set_cwd")
        );
    }

    /// `--cwd ""` is treated as "no cwd" (`is_empty` guard from the original
    /// code): it must not send a set_cwd that would blank the session's cwd.
    #[tokio::test]
    async fn run_existing_session_with_empty_cwd_sends_no_set_cwd() {
        let agent = fresh_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let config = RunConfig {
            message: "hi".to_string(),
            session: Some("s-keep".to_string()),
            cwd: Some(String::new()),
            ..Default::default()
        };
        client.run(&config, &out).await.expect("run");
        assert!(
            agent.seen_of("set_cwd").is_empty(),
            "an empty --cwd must not rewrite the session: {:?}",
            agent.seen_of("set_cwd")
        );
    }

    /// An explicit `--cwd` still applies to an existing session.
    #[tokio::test]
    async fn run_existing_session_with_explicit_cwd_sets_it() {
        let agent = fresh_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let config = RunConfig {
            message: "hi".to_string(),
            session: Some("s-move".to_string()),
            cwd: Some("/work".to_string()),
            ..Default::default()
        };
        client.run(&config, &out).await.expect("run");
        let set = agent.seen_of("set_cwd");
        assert_eq!(set.len(), 1, "explicit --cwd must be applied");
        assert_eq!(set[0].cwd, "/work");
        assert_eq!(set[0].session_id, "s-move");
    }

    #[tokio::test]
    async fn run_continue_last_picks_most_recent() {
        let mut agent = fresh_run_agent();
        agent.responses.insert(
            "list_sessions".into(),
            "{\"sessions\":[\
                {\"id\":\"old\",\"updatedAtMs\":1785542400000},\
                {\"id\":\"new\",\"sessionName\":\"Latest\",\"updatedAtMs\":1786233600000},\
                {\"bogus\":true},\
                {\"id\":\"middle\",\"updatedAtMs\":1786147200000}\
            ]}"
            .into(),
        );
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hi");
        config.continue_last = true;
        config.verbose = true;
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.session_id, "new");
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(
            stderr.contains("Continuing session Latest..."),
            "stderr: {stderr}"
        );
    }

    #[tokio::test]
    async fn run_continue_without_sessions_errors() {
        let mut agent = fresh_run_agent();
        agent
            .responses
            .insert("list_sessions".into(), "{\"sessions\":[]}".into());
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("hi");
        config.continue_last = true;
        let err = client.run(&config, &out).await.unwrap_err();
        assert!(
            err.contains("No previous session to continue"),
            "err: {err}"
        );
    }

    #[tokio::test]
    async fn run_fork_with_explicit_parent() {
        let mut agent = fresh_run_agent();
        agent.responses.insert(
            "fork".into(),
            "{\"cancelled\":false,\"sessionId\":\"s-forked\"}".into(),
        );
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hi");
        config.fork = Some("entry-1".to_string());
        config.session = Some("s-parent".to_string());
        config.verbose = true;
        let result = client.run(&config, &out).await.expect("run");
        assert_eq!(result.session_id, "s-forked");
        assert_eq!(agent.seen_of("fork")[0].entry_id, "entry-1");
        assert_eq!(agent.seen_of("fork")[0].session_id, "s-parent");
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(stderr.contains("Forking from entry entry-1..."));
    }

    #[tokio::test]
    async fn run_fork_without_session_picks_latest() {
        let mut agent = fresh_run_agent();
        agent.responses.insert(
            "list_sessions".into(),
            "{\"sessions\":[{\"id\":\"s-latest\",\"updatedAtMs\":1786104000000}]}".into(),
        );
        agent
            .responses
            .insert("fork".into(), "{\"cancelled\":false}".into());
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("hi");
        config.fork = Some("e9".to_string());
        let result = client.run(&config, &out).await.expect("run");
        // No sessionId in fork response → stays on the parent.
        assert_eq!(result.session_id, "s-latest");
        assert_eq!(agent.seen_of("fork")[0].session_id, "s-latest");
    }

    #[tokio::test]
    async fn run_fork_cancelled_errors() {
        let mut agent = fresh_run_agent();
        agent.responses.insert(
            "list_sessions".into(),
            "{\"sessions\":[{\"id\":\"s1\",\"updatedAtMs\":1786233600000}]}".into(),
        );
        agent
            .responses
            .insert("fork".into(), "{\"cancelled\":true}".into());
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("hi");
        config.fork = Some("e9".to_string());
        assert_eq!(
            client.run(&config, &out).await.unwrap_err(),
            "Fork was cancelled"
        );
    }

    #[tokio::test]
    async fn run_fork_without_any_session_errors() {
        let mut agent = fresh_run_agent();
        agent
            .responses
            .insert("list_sessions".into(), "{\"sessions\":[]}".into());
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("hi");
        config.fork = Some("e9".to_string());
        let err = client.run(&config, &out).await.unwrap_err();
        assert_eq!(err, "No previous session to fork from.");
        // Sessions present but all unparseable → same error.
        let mut agent = fresh_run_agent();
        agent.responses.insert(
            "list_sessions".into(),
            "{\"sessions\":[{\"bogus\":1}]}".into(),
        );
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let err = client.run(&config, &out).await.unwrap_err();
        assert_eq!(err, "No previous session to fork from.");
    }

    #[tokio::test]
    async fn run_new_session_missing_id_errors() {
        let mut agent = MockAgent::default();
        agent.responses.insert("new_session".into(), "{}".into());
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let config = run_config("hi");
        assert_eq!(
            client.run(&config, &out).await.unwrap_err(),
            "new_session returned no sessionId"
        );
    }

    #[tokio::test]
    async fn run_prompt_failure_propagates() {
        let mut agent = fresh_run_agent();
        agent.fail_types.insert("prompt".into());
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let config = run_config("hi");
        assert_eq!(client.run(&config, &out).await.unwrap_err(), "boom");
    }

    #[tokio::test]
    async fn run_get_state_failure_is_ignored() {
        let mut agent = fresh_run_agent();
        agent.fail_types.insert("get_state".into());
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, _) = Output::memory();
        let mut config = run_config("hi");
        config.mode = "json".to_string();
        let result = client.run(&config, &out).await.expect("run");
        assert!(result.model.is_none());
        assert!(result.thinking_level.is_none());
    }

    #[tokio::test]
    async fn run_text_mode_trailing_newline_rules() {
        // Text already ending in \n → no extra newline.
        let mut agent = fresh_run_agent();
        agent.events = vec![stream_event("text_chunk", "{\"text\":\"done\\n\"}")];
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hi");
        config.mode = "text".to_string();
        client.run(&config, &out).await.expect("run");
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        assert_eq!(stdout, "done\n");

        // Empty text → nothing at all.
        let mut agent = fresh_run_agent();
        agent.events = vec![stream_event("agent_end", "{}")];
        let addr = spawn_mock(agent).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hi");
        config.mode = "text".to_string();
        client.run(&config, &out).await.expect("run");
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        assert_eq!(stdout, "");
    }

    #[tokio::test]
    async fn notify_agent_refresh_skills_best_effort() {
        let _guard = crate::test_env::lock_env().await;
        // Against a live mock: covers the success path.
        let agent = MockAgent::default();
        let addr = spawn_mock(agent.clone()).await;
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from(addr),
        )]);
        notify_agent_refresh_skills().await;
        // Wait for the fire-and-forget call to land.
        assert!(crate::test_env::wait_for(|| !agent.seen_of("refresh_skills").is_empty()).await);
        assert_eq!(agent.seen_of("refresh_skills").len(), 1);
        // Against a dead port: errors are swallowed.
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from("127.0.0.1:1"),
        )]);
        notify_agent_refresh_skills().await;
    }

    // ── client surface the CLI exposes but no command drives yet ────────────

    /// `getSessionStats` is part of the client surface every consumer shares;
    /// nothing in the CLI reads it today, so this is the only place its request
    /// shape is pinned.
    #[tokio::test]
    async fn get_session_stats_round_trips_through_the_client() {
        let _guard = crate::test_env::lock_env().await;
        let agent = MockAgent::respond("get_session_stats", "{\"entries\":7,\"turns\":3}");
        let addr = spawn_mock(agent.clone()).await;
        let stats = RunClient::new(&addr)
            .get_session_stats("s1")
            .await
            .expect("stats");
        assert_eq!(stats["entries"], json!(7));
        let seen = agent.seen_of("get_session_stats");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].session_id, "s1");
    }

    /// The post-run wait only leaves while the flag is clear, and it is bounded:
    /// a session that keeps streaming gives up rather than blocking a finished
    /// run forever.
    #[tokio::test]
    async fn wait_for_idle_state_polls_the_streaming_flag_to_clear() {
        let _guard = crate::test_env::lock_env().await;
        let mut agent = MockAgent::default();
        agent.sequences.insert(
            "get_state".into(),
            vec![
                "{\"isStreaming\":true}".to_string(),
                "{\"isStreaming\":true}".to_string(),
                "{\"isStreaming\":false,\"sessionName\":\"\"}".to_string(),
            ],
        );
        let addr = spawn_mock(agent.clone()).await;
        let state = RunClient::new(&addr)
            .wait_for_idle_state("s1")
            .await
            .expect("idle state");
        assert_eq!(state["isStreaming"], json!(false));
        assert_eq!(
            agent.seen_of("get_state").len(),
            3,
            "one read plus two polls, stopping at the first idle answer"
        );
    }

    /// A model that answers with an empty title is a failure with a message the
    /// caller can act on, and it never renames: the empty suggestion is dropped
    /// by the same path a refused one takes.
    #[tokio::test]
    async fn an_empty_title_is_skipped_not_applied() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let mut agent = titled_run_agent();
        agent
            .responses
            .insert("generate_session_title".into(), "{\"title\":\"  \"}".into());
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        client
            .run(&run_config("hello"), &out)
            .await
            .expect("the answer survives an unusable title");
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(
            stderr.contains("First-turn title skipped: model returned an empty title"),
            "stderr: {stderr}"
        );
        assert!(agent.seen_of("set_session_name").is_empty());
    }

    /// `--verbose` names the session a generated title was applied to, so a
    /// scripted run leaves a trace of the extra write it made.
    #[tokio::test]
    async fn a_verbose_run_reports_the_title_it_applied() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let agent = titled_run_agent();
        let addr = spawn_mock(agent.clone()).await;
        let client = RunClient::new(&addr);
        let (out, cap) = Output::memory();
        let mut config = run_config("hello");
        config.verbose = true;
        client.run(&config, &out).await.expect("run");
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        assert!(
            stderr.contains("Titled session s-new: First turn"),
            "stderr: {stderr}"
        );
        assert_eq!(agent.seen_of("set_session_name").len(), 1);
    }

    /// A history page that keeps answering the same cursor would page for
    /// ever, so a cursor that does not advance is refused by name.
    #[tokio::test]
    async fn a_history_cursor_that_does_not_advance_is_refused() {
        let mut agent = MockAgent::default();
        agent.responses.insert(
            "get_session_entries".into(),
            r#"{"entries":[],"hasMore":true,"nextOffset":0}"#.into(),
        );
        let addr = spawn_mock(agent).await;
        let error = RunClient::new(&addr)
            .get_session_entries("s")
            .await
            .expect_err("a still cursor cannot page forward");
        assert_eq!(error, "history returned a non-advancing cursor");
    }

    /// A `/fusion` prompt is checked before it is sent: an empty task, a switch
    /// that is off and a host that cannot run fusion are three different fixes,
    /// and none of them should cost a model turn.
    #[tokio::test]
    async fn a_fusion_prompt_is_checked_before_the_model_sees_it() {
        // An empty task is refused before the status is even read.
        let disabled = MockAgent::respond(
            "get_fusion_status",
            r#"{"enabled":false,"available":false}"#,
        );
        let addr = spawn_mock(disabled.clone()).await;
        let client = RunClient::new(&addr);
        let error = client
            .prompt("/fusion", "s", "enqueue_if_busy", &[])
            .await
            .expect_err("an empty task");
        assert_eq!(error, "Use /fusion followed by a task");
        assert!(
            disabled.seen_of("get_fusion_status").is_empty(),
            "the task is checked first"
        );

        let error = client
            .prompt("/fusion do the thing", "s", "enqueue_if_busy", &[])
            .await
            .expect_err("fusion off");
        assert_eq!(error, "Fusion is disabled in settings");
        assert!(disabled.seen_of("prompt").is_empty(), "nothing was sent");

        let unavailable =
            MockAgent::respond("get_fusion_status", r#"{"enabled":true,"available":false}"#);
        let addr = spawn_mock(unavailable.clone()).await;
        let error = RunClient::new(&addr)
            .prompt("/fusion do the thing", "s", "enqueue_if_busy", &[])
            .await
            .expect_err("no host for fusion");
        assert_eq!(
            error,
            "Fusion is unavailable: start or upgrade the FutureOS host"
        );
        assert!(unavailable.seen_of("prompt").is_empty());
    }

    /// An image argument travels as an attachment whose path is absolute and
    /// whose name is the file's own: a path that cannot be canonicalized is
    /// still carried verbatim rather than dropped.
    #[tokio::test]
    async fn image_arguments_travel_as_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shot.png");
        std::fs::write(&file, b"\x89PNG").unwrap();
        let missing = dir.path().join("gone.png");
        let agent = MockAgent::respond("prompt", r#"{"run_id":"run-1"}"#);
        let addr = spawn_mock(agent.clone()).await;
        RunClient::new(&addr)
            .prompt(
                "look",
                "s",
                "enqueue_if_busy",
                &[
                    file.to_string_lossy().into_owned(),
                    missing.to_string_lossy().into_owned(),
                ],
            )
            .await
            .expect("prompt");

        let sent = agent.seen_of("prompt");
        let attachments = &sent[0].attachments;
        assert_eq!(attachments.len(), 2);
        assert_eq!(attachments[0].name, "shot.png");
        assert_eq!(attachments[0].kind, "image");
        let path = std::path::Path::new(&attachments[0].path);
        assert!(path.is_absolute());
        assert!(attachments[0].thumbnail.is_empty());
        // The unreadable path is carried as the caller wrote it, not dropped.
        assert_eq!(attachments[1].name, "gone.png");
        assert_eq!(attachments[1].path, missing.to_string_lossy());
    }
}
