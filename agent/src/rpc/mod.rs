//! RPC Server - Command handling for gRPC

mod approval;
mod broadcaster;
pub(crate) mod commands;
mod control_plane;
pub use control_plane::ControlPlane;
mod export_html;
mod prompt_helpers;
mod protocol;
pub(crate) mod run_snapshot;
mod session;
mod session_prompt;
mod standalone_compaction;

// Wire payload carriers live in the future-rpc crate (typed-RPC milestone);
// the agent keeps constructing them via these re-exports.
pub(crate) use future_rpc::payloads;

use crate::models::Registry as ModelRegistry;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub use approval::{ApprovalDecision, ApprovalDecisionStatus, ApprovalGate};
pub use broadcaster::{
    RunAttachment, RunProjectionSnapshot, SseBroadcaster, BROADCAST_RING_CAPACITY,
};
pub use commands::handle_command_internal;
#[cfg(test)]
pub(crate) use commands::test_support::make_app_state as service_test_state;
pub(crate) use export_html::generate_session_html;
pub use protocol::{HistoryResetCommand, RpcCommand, RpcResponse, SseEvent};
/// The level → thinking-budget map is the session's, and the custom-provider
/// probe has to send exactly what a session would; one definition, re-exported.
pub(crate) use session::thinking_budget_for;
pub use session::ServerSession;

/// Map one broadcaster/journal event into its replay payload carrier. The
/// wire type lives in the future-rpc crate; the mapping needs the
/// agent-internal `SseEvent`, so this adapter stays on the agent side.
pub(crate) fn replay_event_payload(event: &SseEvent) -> payloads::ReplayEventPayload {
    payloads::ReplayEventPayload {
        event_type: event.event_type.clone(),
        data: event.data.clone(),
        run_id: event.run_id.clone(),
        idx: event.idx,
        session_id: event.session_id.clone(),
        epoch: event.epoch,
        event_id: event.event_id.clone(),
        timestamp: event.timestamp.clone(),
        session_idx: event.session_idx,
        run_sequence: event.run_sequence,
    }
}

// ─── App State ─────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct AppState {
    /// Changes on every Agent process start. Clients use it to distinguish a
    /// reconnect to the same in-memory scheduler from a restart that dropped
    /// queued runs and process-local idempotency state.
    pub agent_instance_id: String,
    pub control_plane: Arc<ControlPlane>,
    pub data_root_id: String,
    /// All live sessions keyed by session_id.  Sessions are equal peers —
    /// there is no privileged "default"/"current" session; clients address
    /// sessions explicitly and the agent hydrates them on demand.
    pub sessions: Arc<RwLock<HashMap<String, Arc<RwLock<ServerSession>>>>>,
    pub queue_budget: Arc<crate::runtime::GlobalQueueBudget>,
    /// On-disk session store (JSONL).  Used for hydration and sessionless
    /// disk operations (delete, fork previews).
    pub session_manager: Arc<crate::session::Manager>,
    pub welcome_version: String,
    pub welcome_cwd: String,
    pub welcome_skills: Arc<RwLock<Vec<String>>>,
    pub welcome_exts: Vec<String>,
    pub explicit_session: bool,
    pub approval_gate: ApprovalGate,
    pub verbose: bool,
    /// When true, new prompt requests are rejected. Existing
    /// streaming runs continue to completion.  Read-only and control commands
    /// (abort, status, etc.) are still accepted.
    pub shutting_down: Arc<AtomicBool>,
    pub service_work: Arc<crate::service::work::ServiceWork>,
    /// Cached model registry populated once at startup.  Avoids repeated
    /// blocking network I/O on every get_state → Registry::new() call.
    pub model_registry: Arc<RwLock<ModelRegistry>>,
    /// Template for minting per-session agent loops (`Loop::independent_copy`).
    /// Every session gets its OWN loop — never a shared one — so a streaming
    /// run's long-held read lock can't block another session's `set_model`
    /// (`try_write`), and interrupt flags / tool hooks /
    /// token counters stay session-local.  The template itself is never used
    /// to run prompts.
    pub loop_template: Arc<crate::agent::Loop>,
}

impl AppState {
    /// Resolve a session by id: in-memory hit, else hydrate from disk.
    /// Returns None for an empty id or an id that exists neither in memory
    /// nor on disk — callers NEVER silently receive a different session
    /// (the old default-session fallback leaked one conversation's state
    /// into another's caller).
    ///
    /// Disk loading (switch_session → JSONL parse) happens **outside** the
    /// write lock.  Only the final map insertion acquires the write lock
    /// (with a double-check), so a slow session load never stalls concurrent
    /// session lookups.
    pub fn try_get_session(
        &self,
        session_id: &str,
    ) -> anyhow::Result<Option<Arc<RwLock<ServerSession>>>> {
        if session_id.is_empty() {
            return Ok(None);
        }
        {
            let sessions = self.sessions.read();
            if let Some(sess) = sessions.get(session_id) {
                let sess = sess.clone();
                drop(sessions);
                ServerSession::ensure_scheduler_worker(&sess);
                return Ok(Some(sess));
            }
        }
        if !self.session_manager.contains(session_id)? {
            return Ok(None);
        }

        // Load session from disk OUTSIDE any lock — switch_session parses
        // the JSONL file and can be slow for large histories.
        //
        // The hydrated session gets its OWN agent loop (minted from the
        // template), so switch_session → set_model configures only this
        // session's provider and can never fail with "agent is currently
        // streaming" just because ANOTHER session is mid-run.
        let broadcaster = Arc::new(SseBroadcaster::new());
        let mut new_sess = ServerSession::new_with_queue_budget(
            session_id.to_string(),
            Arc::new(tokio::sync::RwLock::new(
                self.loop_template.independent_copy(),
            )),
            self.session_manager.clone(),
            &self.welcome_cwd.clone(),
            broadcaster,
            self.approval_gate.clone(),
            self.model_registry.clone(),
            self.queue_budget.clone(),
        );
        new_sess.switch_session_metadata(session_id)?;
        // Cold history is reconciled on hydration as well as during a live
        // provider-config commit. Only a genuinely stale reference (model gone
        // from a healthy catalog, or provider removed) may be replaced here:
        // a transient gap — an environment switch that drops the provider's
        // key until the next login, or a catalog that is still cold on startup
        // — must keep the conversation's own model. `set_model` appends the
        // authoritative session_info without rewriting any historical messages.
        let stale_reference = {
            let registry = self.model_registry.read();
            registry.reference_is_stale(&new_sess.model)
        };
        if stale_reference {
            let default_model = self
                .model_registry
                .read()
                .replacement_model(&new_sess.model);
            match default_model {
                None => {
                    // Even with no usable provider, replace the template's
                    // static client with an identity-only live client. The next
                    // request must fail cleanly instead of reusing a startup key.
                    let unresolved = new_sess.model.clone();
                    let _ = new_sess.set_model(&unresolved).inspect_err(|e| {
                        tracing::warn!(
                            "[session] could not install unresolved live model identity: {e}"
                        );
                    });
                }
                Some(default_model) => {
                    // set_model persists via update_session_info, which fails
                    // for legacy session files lacking a session_info entry —
                    // log and defer to an explicit /model instead of failing
                    // the hydrate.
                    let _ = new_sess.set_model(&default_model).inspect_err(|e| {
                        tracing::warn!("[session] could not apply default model on hydrate: {e}");
                    });
                }
            }
        }

        new_sess.service_work = self.service_work.clone();

        // Only acquire the write lock for the final insertion — double-check
        // that another caller didn't beat us to it while we were loading.
        #[cfg(test)]
        {
            // Id-gated so unrelated hydrate-path tests never consume it.
            let mut slot = GET_SESSION_PRE_INSERT_HOOK.lock();
            if matches!(slot.as_ref(), Some((sid, _)) if sid == session_id) {
                if let Some((_, hook)) = slot.take() {
                    hook(self);
                }
            }
        }
        {
            let mut sessions = self.sessions.write();
            if let Some(sess) = sessions.get(session_id) {
                let sess = sess.clone();
                drop(sessions);
                ServerSession::ensure_scheduler_worker(&sess);
                return Ok(Some(sess));
            }
            self.control_plane
                .register_streaming(session_id, &new_sess.is_streaming);
            let sess_arc = Arc::new(RwLock::new(new_sess));
            sessions.insert(session_id.to_string(), sess_arc.clone());
            drop(sessions);
            ServerSession::ensure_scheduler_worker(&sess_arc);
            Ok(Some(sess_arc))
        }
    }

    /// Convenience lookup for internal paths that already have a separately
    /// established storage-success boundary. Command admission must use
    /// [`Self::try_get_session`] so an I/O failure is not reported as missing.
    pub fn get_session(&self, session_id: &str) -> Option<Arc<RwLock<ServerSession>>> {
        match self.try_get_session(session_id) {
            Ok(session) => session,
            Err(error) => {
                tracing::warn!(session_id, "session load failed: {error:#}");
                None
            }
        }
    }

    /// Create a new session and return its ID.
    /// A normal session arrives with its final, privately-owned broadcaster
    /// already bound by construction. Registration never rebinds a journal;
    /// it retains the owner, or replaces a foreign broadcaster with a fresh
    /// private one as a defensive boundary.
    pub fn create_session(&self, mut session: ServerSession) -> String {
        let id = session.session_id.clone();
        let created_by = session.created_by.clone();
        let creator_id = session.creator_id.clone();
        let cwd = session.cwd.clone();
        if session.broadcaster.journal_session_id() != id {
            tracing::error!(
                session_id = %id,
                broadcaster_owner = %session.broadcaster.journal_session_id(),
                "session arrived with a foreign event journal; installing a private broadcaster"
            );
            let broadcaster = Arc::new(SseBroadcaster::new());
            if let Err(error) = broadcaster.configure_journal(id.clone(), &session.session_manager)
            {
                tracing::error!(session_id = %id, "failed to configure replacement event journal: {error:#}");
            }
            session.broadcaster = broadcaster;
        }
        session.service_work = self.service_work.clone();
        self.control_plane
            .register_streaming(&id, &session.is_streaming);
        let session = Arc::new(RwLock::new(session));
        self.sessions.write().insert(id.clone(), session.clone());
        ServerSession::ensure_scheduler_worker(&session);
        // Announce after the map insert so subscribers can resolve the
        // session (e.g. get_state) the moment they see the event.
        self.control_plane.publish_session_created_with_creator(
            &id,
            &created_by,
            &creator_id,
            &cwd,
        );
        id
    }

    /// Activate a session that has already crossed its SQLite commit boundary.
    /// Fork/clone use this instead of hand-building a second runtime shape, so
    /// a fresh child and a child restored after process restart have identical
    /// model, thinking, scheduler, provenance, history-loading, and journal
    /// behavior.
    pub fn activate_persisted_session(
        &self,
        session_id: &str,
    ) -> anyhow::Result<Arc<RwLock<ServerSession>>> {
        #[cfg(test)]
        {
            // Test-only: simulate a hydrate that fails *after* the caller
            // committed the session. Nothing is hydrated, inserted into the
            // live registry or announced, so a test can assert the caller
            // reports the failure and the committed session stays readable.
            let mut slot = ACTIVATE_PERSISTED_SESSION_FAIL_HOOK.lock();
            if matches!(slot.as_ref(), Some(armed) if armed == session_id) {
                slot.take();
                drop(slot);
                anyhow::bail!("injected activation failure after the session was committed");
            }
        }
        let was_resident = self.sessions.read().contains_key(session_id);
        let session = self
            .try_get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("persisted session disappeared before activation"))?;
        if !was_resident {
            let session = session.read();
            self.control_plane.publish_session_created_with_creator(
                session_id,
                &session.created_by,
                &session.creator_id,
                &session.cwd,
            );
        }
        Ok(session)
    }

    /// Reconcile live sessions after the Agent atomically replaces its
    /// authoritative provider/model Registry.
    ///
    /// Sessions own only a canonical `provider/model` reference. They never own
    /// credentials, base URLs, protocol settings, modalities, context windows,
    /// or token limits; the LLM request path resolves all of those from the
    /// latest Registry snapshot. Consequently provider edits require no
    /// per-session credential refresh. This pass exists only to replace a
    /// genuinely stale reference — see [`crate::models::Registry::reference_is_stale`];
    /// a temporarily unusable provider keeps the reference it has.
    pub fn reconcile_provider_references(&self) {
        let sessions = self.sessions.read().values().cloned().collect::<Vec<_>>();
        for sess in &sessions {
            let reference_needs_reselection = {
                let session = sess.read();
                self.model_registry
                    .read()
                    .reference_is_stale(&session.model)
            };
            if reference_needs_reselection {
                // Session created before login — resolve and apply default model.
                // Re-check emptiness inside the write lock to avoid TOCTOU: another
                // thread may have set a model between our read and write locks.
                {
                    let mut session = sess.write();
                    #[cfg(test)]
                    {
                        // Id-gated; the hook receives the held write guard so it
                        // mutates the session WITHOUT re-locking (re-locking
                        // would deadlock: parking_lot locks are not reentrant).
                        let mut slot = RELOAD_RACE_HOOK.lock();
                        if matches!(slot.as_ref(), Some((sid, _)) if sid == &session.session_id) {
                            if let Some((_, hook)) = slot.take() {
                                hook(&mut session);
                            }
                        }
                    }
                    let still_needs_reselection = self
                        .model_registry
                        .read()
                        .reference_is_stale(&session.model);
                    if still_needs_reselection {
                        let registry = self.model_registry.read();
                        let default_model = registry.replacement_model(&session.model);
                        drop(registry);
                        let Some(default_model) = default_model else {
                            tracing::warn!(
                                session_id = %session.session_id,
                                model = %session.model,
                                "provider update left no configured replacement model"
                            );
                            continue;
                        };
                        loop {
                            match session.set_model(&default_model) {
                                Ok(()) => break,
                                Err(error)
                                    if error
                                        .to_string()
                                        .contains("session configuration is busy") =>
                                {
                                    // Config writes only complete after every
                                    // live session observes the new registry.
                                    // Ordinary /model remains non-blocking,
                                    // but this control-plane reconciliation
                                    // waits out its short loop lock.
                                    std::thread::yield_now();
                                }
                                Err(error) => {
                                    tracing::error!(
                                        session_id = %session.session_id,
                                        model = %default_model,
                                        "failed to persist provider-removal model reconciliation: {error:#}"
                                    );
                                    break;
                                }
                            }
                        }
                        session.broadcaster.broadcast(SseEvent::new(
                            "model_changed",
                            serde_json::json!({"model": session.model}),
                        ));
                    }
                }
            }
        }
    }
}

/// Test-only hook fired by `get_session` right before the final write-lock
/// insertion, so tests can deterministically win the hydrate race and
/// exercise the double-check arm.
#[cfg(test)]
#[allow(clippy::type_complexity)]
static GET_SESSION_PRE_INSERT_HOOK: parking_lot::Mutex<
    Option<(String, Box<dyn Fn(&AppState) + Send>)>,
> = parking_lot::Mutex::new(None);

/// Test-only hook fired by `reconcile_provider_references` inside the write lock,
/// before the model-emptiness re-check, so tests can deterministically win
/// the TOCTOU race and exercise the "model was set concurrently" arm. The
/// hook receives the already-held write guard (never re-locks) and only
/// fires for the session id it was registered for.
#[cfg(test)]
#[allow(clippy::type_complexity)]
static RELOAD_RACE_HOOK: parking_lot::Mutex<
    Option<(String, Box<dyn Fn(&mut ServerSession) + Send>)>,
> = parking_lot::Mutex::new(None);

/// Serializes provider-reconciliation tests: they mutate the process-global
/// model registry and RELOAD_RACE_HOOK, which races when the suite runs the
/// tests in parallel (observed: repeated CI failures of
/// reconcile_provider_references_reselects_invalid_model_installed_mid_check).
#[cfg(test)]
static TEST_RELOAD_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// Test-only hook that makes `activate_persisted_session` fail the way a
/// hydrate failure does: before anything is registered or announced, but only
/// for a session whose row has already crossed the caller's durable commit
/// boundary. Id-gated and consumed once, so an unrelated activation in a
/// parallel test is never affected. In a non-test build neither the hook nor
/// the check inside `activate_persisted_session` exists.
#[cfg(test)]
static ACTIVATE_PERSISTED_SESSION_FAIL_HOOK: parking_lot::Mutex<Option<String>> =
    parking_lot::Mutex::new(None);

/// Arm [`ACTIVATE_PERSISTED_SESSION_FAIL_HOOK`] for one session id.
#[cfg(test)]
fn fail_next_session_activation_for_test(session_id: &str) {
    *ACTIVATE_PERSISTED_SESSION_FAIL_HOOK.lock() = Some(session_id.to_string());
}

fn get_state_internal(
    state: &AppState,
    session_id: &str,
    requested_run_id: Option<&str>,
) -> Option<serde_json::Value> {
    let session = state.get_session(session_id)?;
    let sess = session.read();

    // Resolve context window: use the cached model registry from AppState.
    // Avoids repeated blocking network I/O from Registry::new() on every poll.
    let registry = state.model_registry.read();
    let context_window = registry
        .resolve(&sess.model)
        .map(|m| m.context_window)
        .or_else(|| {
            crate::models::builtin_models()
                .into_iter()
                .find(|m| m.id == sess.model)
                .map(|m| m.context_window)
        })
        .unwrap_or(200000) as i64;

    let image_support = registry
        .resolve(&sess.model)
        .map(|m| m.input.contains(&"image".to_string()))
        .unwrap_or(false);

    let session_id = sess.session_id();
    let cwd = sess.cwd.clone();

    // Read cumulative token usage directly from Arc<AtomicI64> — lock-free
    use std::sync::atomic::Ordering;
    let tokens_in = sess.tokens_in.load(Ordering::Relaxed);
    let tokens_out = sess.tokens_out.load(Ordering::Relaxed);
    let cache_r = sess.tokens_cache_r.load(Ordering::Relaxed);
    let cache_w = sess.tokens_cache_w.load(Ordering::Relaxed);

    // `cumulative_cost` accumulates the cost of every request: Future
    // providers report an authoritative `credit_cost`, and other providers
    // fall back to a token×price estimate inside the run loop. The estimate
    // below is only a legacy fallback for sessions created before per-request
    // accumulation existed (their journal records token usage but a zero
    // cumulative cost).
    let api_cost = *sess.cumulative_cost.lock();
    let total_cost = if api_cost > 0.0 {
        api_cost
    } else if let Some(model_config) = registry.resolve(&sess.model) {
        model_config
            .cost
            .estimate(tokens_in, tokens_out, cache_r, cache_w)
    } else {
        0.0
    };

    // Per-category split of the amount, accumulated one request at a time with
    // the rates of the model that served it — so a session that switched models
    // keeps each request billed at the price in force when it ran. A provider
    // that bills itself reports one `credit_cost` number with no breakdown, so
    // the split is always an estimate of where the money went, not a
    // re-labelling of the provider's invoice. Unpriced models leave every figure
    // at 0 so clients can show tokens only.
    //
    // Never derived from the session's token totals here: pricing the whole
    // history at whatever model happens to be current re-bills every earlier
    // request at the wrong rates (a model switched and switched back turns a
    // ¥8.41 session into a ¥1925 breakdown). Sessions recorded before the split
    // was accumulated supply one by replaying their journal on load instead —
    // see `RpcSession::replay_cost_split`.
    let split = *sess.cumulative_cost_split.lock();

    // Use API-reported prompt_tokens from the last request as actual context usage.
    //
    // A compaction resets that counter — the checkpoint replaces the history the
    // next request sends, and no request has been sent since — so a session that
    // was just compacted would report an empty context until its next turn. It
    // is not empty: the checkpoint's own `tokens_after` is the estimate of that
    // next prompt, which is exactly the figure a context gauge should show in
    // between (and the one the next request's usage will replace with the real
    // count). Reporting 0 there drove every client's gauge to `0 / 200k` right
    // after a compaction that had just said "62,203 → 33,281 tokens".
    let context_tokens = {
        let reported = sess.last_prompt_tokens.load(Ordering::Relaxed);
        if reported > 0 {
            reported
        } else {
            sess.active_checkpoint
                .lock()
                .as_ref()
                .map(|checkpoint| checkpoint.tokens_after as i64)
                .unwrap_or(0)
        }
    };
    // Query count: number of user messages (prompts and follow-ups).
    // Excludes internal tool/assistant messages.
    let stored_metadata = sess.session_manager.state_metadata(&session_id).ok();
    let query_count = if sess.history_loaded {
        sess.messages
            .read()
            .iter()
            .filter(|m| m.role == "user")
            .count()
    } else {
        stored_metadata
            .as_ref()
            .map(|(count, _)| *count)
            .unwrap_or(0)
    };
    let context_percent = if context_window > 0 {
        (context_tokens as f64 / context_window as f64) * 100.0
    } else {
        0.0
    };

    // In-memory first: a session created via `new_session` knows its parent
    // immediately, but only commits it to disk (session_info) at its first
    // run boundary. Reading disk-first therefore reported `parentSessionId`
    // as absent for every freshly created, not-yet-prompted session — clients
    // that bind lineage on `session_created` (desktop `import_discovered_session`)
    // lost the parent permanently, since a session with no entries never
    // reappears in `list_sessions` for a later heal pass. Disk stays the
    // durable fallback (it is written from this same field).
    let parent_session_id = if !sess.parent_session_id.is_empty() {
        sess.parent_session_id.clone()
    } else {
        stored_metadata
            .as_ref()
            .map(|(_, parent)| parent.clone())
            .unwrap_or_default()
    };
    let active_run = sess
        .runtime
        .snapshot()
        .map(|run| payloads::RunStateSnapshot {
            run_id: run.run_id,
            epoch: Some(run.epoch),
            run_sequence: run.run_sequence,
            state: run.phase.as_str().to_string(),
            last_event_idx: Some(sess.broadcaster.last_idx()),
        });
    let queued_runs = sess
        .scheduler
        .queued()
        .into_iter()
        .enumerate()
        .map(|(index, run)| {
            let held = sess.scheduler.held_reason(&run.run_id);
            let display_text = run
                .payload
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            payloads::QueuedRunState {
                run_id: run.run_id,
                run_sequence: run.run_sequence,
                client_request_id: run.client_request_id,
                // "queued" runs at the turn boundary; "stale" waited too long;
                // "stale:unknown_age" has no readable age, and is parked for the
                // same reason rather than let through on a guess. Same field: a
                // client renders the same row with one different sentence.
                state: match held {
                    None => "queued".to_string(),
                    Some(reason) => format!("stale:{}", reason.as_str()),
                },
                queue_position: index + 1,
                accepted_at: run.accepted_at,
                display_text,
                attachments: queued_attachments(&run.payload),
                choice: queued_choice(&run.payload),
            }
        })
        .collect::<Vec<_>>();
    let queued_count = queued_runs.len();
    let recent_terminal_acks = sess
        .scheduler
        .recent_terminal_acks()
        .into_iter()
        .map(|ack| payloads::TerminalAck {
            run_id: ack.run_id,
            run_sequence: ack.run_sequence,
            client_request_id: ack.client_request_id,
            state: ack.state,
            reason: ack.reason,
        })
        .collect::<Vec<_>>();
    // Restart recovery: when no run is live but the journal still records a run
    // that began without committing (a run_started marker with no run_terminal),
    // the previous run was interrupted by a crash or agent restart. Surface it
    // explicitly so clients never mistake it for a completed run.
    let interrupted_run = if active_run.is_none() {
        sess.session_manager
            .unterminated_run_id(&session_id)
            .ok()
            .flatten()
            .map(|run_id| payloads::RunStateSnapshot {
                run_id,
                epoch: None,
                run_sequence: None,
                state: crate::session::RUN_STATE_INTERRUPTED_BY_RESTART.to_string(),
                last_event_idx: None,
            })
    } else {
        None
    };
    let requested_run = requested_run_id
        .filter(|run_id| !run_id.is_empty())
        .and_then(|run_id| {
            sess.session_manager
                .run_terminal(&session_id, run_id)
                .ok()
                .flatten()
                .map(|terminal| future_rpc::message::run_terminal(&terminal))
        });
    // Approvals this session is parked on, with the full card payload. A client
    // that (re)connects after a crash uses this to rebuild approval UI it
    // missed — the in-memory pending map is the live source, the broadcast
    // event is only a notification.
    let pending_approvals = state.approval_gate.pending_for_session(&session_id);

    // Typed payload (audit item 1): canonical camelCase keys from the
    // GetStatePayload struct.
    let payload = serde_json::to_value(payloads::GetStatePayload {
        agent_instance_id: state.agent_instance_id.clone(),
        model: sess.model.clone(),
        image_support,
        thinking_level: sess.thinking_level.clone(),
        is_streaming: sess.is_streaming.load(std::sync::atomic::Ordering::Relaxed),
        is_compacting: sess
            .compaction_in_progress
            .load(std::sync::atomic::Ordering::Relaxed),
        // Always non-empty here: get_session returns None for an empty id,
        // and only map-stored (hydrated or created) sessions reach this point.
        session_file: None,
        session_id: Some(session_id.clone()),
        session_name: if sess.session_name.is_empty() {
            None
        } else {
            Some(sess.session_name.clone())
        },
        explicit_session: state.explicit_session,
        auto_compaction_enabled: sess.auto_compaction,
        query_count,
        version: crate::utils::VERSION.to_string(),
        cwd,
        skills: state.welcome_skills.read().clone(),
        context_files: crate::prompt::load_project_context(&sess.cwd, !sess.no_context_files)
            .file_names(),
        extensions: None,
        context_window,
        context_tokens,
        context_percent,
        catalogue_fetched_at: crate::models::future_catalogue_fetched_at(),
        usage: future_rpc::message::SessionUsage {
            input_tokens: tokens_in,
            output_tokens: tokens_out,
            reasoning_tokens: sess.tokens_reasoning.lock().total,
            cache_read_tokens: cache_r,
            cache_write_tokens: cache_w,
            cost_cny: total_cost,
            cost_input_cny: split.input,
            cost_output_cny: split.output,
            cost_cache_read_cny: split.cache_read,
            cost_cache_write_cny: split.cache_write,
        },
        permission_level: sess.permission_level.clone(),
        parent_session_id: if parent_session_id.is_empty() {
            None
        } else {
            Some(parent_session_id)
        },
        created_by: sess.created_by.clone(),
        source_meta: sess.source_meta.clone(),
        active_run,
        queued_runs,
        recent_terminal_acks,
        queued_count,
        interrupted_run,
        requested_run,
        pending_approvals,
        // `None` until a client sets a policy, which is deliberately distinct
        // from a policy of "off": the former means the default (no OS
        // wrapping), the latter an explicit choice. The value is the full mode
        // ("auto" when a model reviewer is configured), so clients can tell
        // automatic review apart from the plain sandbox tier.
        sandbox_tier: sess
            .sandbox_policy
            .as_ref()
            .map(|policy| policy.mode().to_string()),
        // The persistent per-session append segment (read-back half of
        // `append_system_prompt`) and whether project context is folded in.
        // `context_files` alone cannot answer the latter: an enabled session
        // with no instruction files present also reports an empty list.
        append_system_prompt: sess.append_system_prompt.clone(),
        context_files_enabled: !sess.no_context_files,
        custom_system_prompt: sess.custom_system_prompt.clone(),
        // A blocked journal is otherwise invisible: the session reads as idle
        // and healthy while every prompt fails at the journal flush barrier.
        event_journal_error: sess.broadcaster.persistence_error(),
    })
    .unwrap_or_default();
    Some(payload)
}

/// The files one queued prompt carries, as the queue reports them.
///
/// The payload is the frozen command the run was accepted with, so its
/// `attachments` are the same paths the run will read when its turn comes. The
/// size is measured here rather than carried in the payload (nothing needs it
/// until a client draws the row), and an unreadable file is reported with 0
/// instead of dropping the row's whole attachment list.
fn queued_attachments(payload: &serde_json::Value) -> Vec<payloads::QueuedRunAttachment> {
    payload
        .get("attachments")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let path = item
                        .get("path")
                        .and_then(serde_json::Value::as_str)
                        .filter(|path| !path.is_empty())?
                        .to_string();
                    let size = std::fs::metadata(&path)
                        .map(|metadata| metadata.len())
                        .unwrap_or(0);
                    Some(payloads::QueuedRunAttachment {
                        kind: item
                            .get("kind")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        name: item
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        size,
                        path,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The answer a `futureos-choice` card gave one queued prompt.
///
/// Read back from the acceptance's own payload, the same way the files are
/// (`queued_attachments`): the client wrote it there when it submitted, so this
/// is a read of what it said rather than a guess at what its text meant.
///
/// A prompt that answered no card — and every prompt from a client that predates
/// the field — carries none, which draws the row exactly as it was drawn before.
fn queued_choice(payload: &serde_json::Value) -> Option<payloads::QueuedRunChoice> {
    let choice = payload.get("choice")?.as_object()?;
    let title = choice.get("title")?.as_str()?.to_string();
    let mode = choice
        .get("mode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("single")
        .to_string();
    let options = choice
        .get("options")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item.get("id")?.as_str()?.to_string();
                    let label = item.get("label")?.as_str()?.to_string();
                    Some(payloads::QueuedRunChoiceOption { id, label })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let selected_ids = choice
        .get("selectedIds")
        .or_else(|| choice.get("selected_ids"))
        .and_then(serde_json::Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(|id| id.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    // A row with no option left to switch to is not an answer any row can offer
    // to change, so it is reported as no answer rather than as a card with an
    // empty list — the chip would otherwise open onto nothing.
    if options.is_empty() {
        return None;
    }
    Some(payloads::QueuedRunChoice {
        mode,
        title,
        options,
        selected_ids,
    })
}

/// The file path a tool call operates on: the first of `path` / `file_path` /
/// `filePath` present in its arguments (a JSON object, or a JSON string that
/// parses to one). Shared by the approval gate and the prompt path rewriter.
fn argument_path(arguments: &serde_json::Value) -> Option<String> {
    let normalized = match arguments {
        serde_json::Value::String(raw) => {
            serde_json::from_str::<serde_json::Value>(raw).unwrap_or_else(|_| arguments.clone())
        }
        _ => arguments.clone(),
    };
    ["path", "file_path", "filePath"]
        .iter()
        .find_map(|key| normalized.get(*key).and_then(|value| value.as_str()))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ─── queued_choice ───────────────────────────────────────────────────

    /// The chip that answers a choice card is rebuilt from the payload the
    /// prompt was submitted with, so every field the row draws has to survive
    /// that round trip — and a payload that cannot describe a usable card has
    /// to come back as no answer rather than as an empty one.
    #[test]
    fn a_queued_choice_is_read_back_from_its_submitted_payload() {
        let payload = serde_json::json!({
            "choice": {
                "title": "Which model?",
                "options": [
                    {"id": "a", "label": "Claude"},
                    {"id": "b", "label": "GPT"},
                    {"id": "c"},
                    {"label": "no id"},
                ],
                "selectedIds": ["b", "a", 7],
            }
        });
        let choice = queued_choice(&payload).expect("a complete card is an answer");
        assert_eq!(choice.title, "Which model?", "the question is kept");
        assert_eq!(
            choice.mode, "single",
            "a payload from a client that predates `mode` reads as a single pick"
        );
        assert_eq!(
            choice
                .options
                .iter()
                .map(|option| option.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"],
            "an option without an id or a label cannot be drawn and is dropped"
        );
        assert_eq!(
            choice.selected_ids,
            ["b", "a"],
            "picks keep their order and a non-string pick is dropped"
        );

        // The snake_case spelling is what an older client wrote.
        let snake = serde_json::json!({
            "choice": {
                "title": "How many?",
                "mode": "multi",
                "options": [{"id": "1", "label": "one"}],
                "selected_ids": ["1"],
            }
        });
        let choice = queued_choice(&snake).expect("snake_case ids are still an answer");
        assert_eq!(choice.mode, "multi");
        assert_eq!(choice.selected_ids, ["1"]);
    }

    #[test]
    fn a_payload_that_cannot_describe_a_card_has_no_choice() {
        // No answer at all.
        assert!(queued_choice(&serde_json::json!({"message": "hello"})).is_none());
        // An answer with no question is not drawable.
        assert!(queued_choice(
            &serde_json::json!({"choice": {"options": [{"id":"a","label":"A"}]}})
        )
        .is_none());
        // A card whose options all failed to parse has nothing to switch to.
        assert!(
            queued_choice(&serde_json::json!({
                "choice": {"title": "Empty", "options": [{"id": "a"}]}
            }))
            .is_none(),
            "an empty option list must read as no answer, not as an empty card"
        );
    }

    // ─── argument_path ─────────────────────────────────────────────────────

    #[test]
    fn argument_path_extracts_path() {
        let args = serde_json::json!({"path": "/tmp/file.txt"});
        assert_eq!(argument_path(&args), Some("/tmp/file.txt".to_string()));
    }

    #[test]
    fn argument_path_extracts_file_path() {
        let args = serde_json::json!({"file_path": "/tmp/file.txt"});
        assert_eq!(argument_path(&args), Some("/tmp/file.txt".to_string()));
    }

    #[test]
    fn argument_path_extracts_camel_case() {
        let args = serde_json::json!({"filePath": "/tmp/file.txt"});
        assert_eq!(argument_path(&args), Some("/tmp/file.txt".to_string()));
    }

    #[test]
    fn argument_path_prefers_path_over_others() {
        let args = serde_json::json!({"path": "/tmp/a.txt", "file_path": "/tmp/b.txt"});
        assert_eq!(argument_path(&args), Some("/tmp/a.txt".to_string()));
    }

    #[test]
    fn argument_path_from_string_json() {
        let args = serde_json::json!("{\"path\": \"/tmp/file.txt\"}");
        assert_eq!(argument_path(&args), Some("/tmp/file.txt".to_string()));
    }

    #[test]
    fn argument_path_no_path_returns_none() {
        let args = serde_json::json!({"command": "ls"});
        assert_eq!(argument_path(&args), None);
    }

    #[test]
    fn argument_path_empty_json_returns_none() {
        let args = serde_json::json!({});
        assert_eq!(argument_path(&args), None);
    }

    // ─── AppState helpers ──────────────────────────────────────────────────

    #[test]
    fn app_state_get_session_empty_id_returns_none() {
        let state = AppState {
            agent_instance_id: "agent-test-instance".to_string(),
            control_plane: std::sync::Arc::new(crate::rpc::ControlPlane::default()),
            data_root_id: "0".repeat(64),
            sessions: std::sync::Arc::new(parking_lot::RwLock::new(
                std::collections::HashMap::new(),
            )),
            queue_budget: std::sync::Arc::new(crate::runtime::GlobalQueueBudget::defaults()),
            session_manager: std::sync::Arc::new(crate::session::Manager::new(
                std::path::PathBuf::from("/tmp/futureos-test-sessions"),
            )),
            welcome_version: "1.0".to_string(),
            welcome_cwd: "/tmp".to_string(),
            welcome_skills: std::sync::Arc::new(parking_lot::RwLock::new(vec![])),
            welcome_exts: vec![],
            explicit_session: false,
            approval_gate: crate::rpc::ApprovalGate::default(),
            verbose: false,
            shutting_down: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            service_work: Arc::new(crate::service::work::ServiceWork::default()),
            model_registry: std::sync::Arc::new(parking_lot::RwLock::new(
                crate::models::Registry::new(),
            )),
            loop_template: std::sync::Arc::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "test-model",
            )),
        };
        assert!(state.get_session("").is_none());
    }

    // ─── coverage batch: hydrate + get_state arms ──────────────────────────

    fn bare_app_state() -> (tempfile::TempDir, AppState) {
        bare_app_state_with_template_model("test-model")
    }

    fn bare_app_state_with_template_model(model: &str) -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().expect("tempdir");
        let session_dir = dir.path().join("sessions");
        let state = AppState {
            agent_instance_id: "agent-test-instance".to_string(),
            control_plane: std::sync::Arc::new(crate::rpc::ControlPlane::default()),
            data_root_id: "0".repeat(64),
            sessions: std::sync::Arc::new(parking_lot::RwLock::new(
                std::collections::HashMap::new(),
            )),
            queue_budget: std::sync::Arc::new(crate::runtime::GlobalQueueBudget::defaults()),
            session_manager: std::sync::Arc::new(crate::session::Manager::new(session_dir)),
            welcome_version: "1.0".to_string(),
            welcome_cwd: "/tmp".to_string(),
            welcome_skills: std::sync::Arc::new(parking_lot::RwLock::new(vec![])),
            welcome_exts: vec![],
            explicit_session: false,
            approval_gate: crate::rpc::ApprovalGate::default(),
            verbose: false,
            shutting_down: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            service_work: Arc::new(crate::service::work::ServiceWork::default()),
            model_registry: std::sync::Arc::new(parking_lot::RwLock::new(
                crate::models::Registry::new(),
            )),
            loop_template: std::sync::Arc::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                model,
            )),
        };
        (dir, state)
    }

    fn resident_session(state: &AppState, id: &str) -> ServerSession {
        ServerSession::new_with_queue_budget(
            id.to_string(),
            Arc::new(tokio::sync::RwLock::new(
                state.loop_template.independent_copy(),
            )),
            state.session_manager.clone(),
            "/tmp",
            Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        )
    }

    #[test]
    fn idle_session_lookup_preserves_process_local_permission_state() {
        let (_dir, state) = bare_app_state();
        let mut protected = resident_session(&state, "permission-pinned");
        protected.set_permission_level("none");
        state.create_session(protected);
        state
            .session_manager
            .save(&crate::session::Session::snapshot(
                "permission-pinned".into(),
                "/tmp".into(),
                "test-model".into(),
                String::new(),
                String::new(),
                vec![crate::session::SessionEntry::session_info(
                    serde_json::json!({"cwd":"/tmp","model":"test-model"}),
                    "test-model".into(),
                    "default".into(),
                )],
            ))
            .unwrap();

        // Resident handles are not caches for process-local policy. Keep enough
        // other sessions here to catch reintroducing an LRU that rehydrates the
        // protected handle with the default, broader permission level.
        for index in 0..70 {
            state.create_session(resident_session(&state, &format!("other-{index:02}")));
        }
        let restored = state.get_session("permission-pinned").unwrap();
        assert_eq!(restored.read().get_permission_level(), "none");
    }

    #[test]
    fn get_session_hydrates_disk_session_without_model() {
        // Sink subscriber so the set_model-failure warn! region is evaluated.
        let _sink = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .with_ansi(false)
                .finish(),
        );
        let (_dir, state) = bare_app_state();
        let model = crate::models::Model {
            id: "replacement".to_string(),
            name: "Replacement".to_string(),
            provider: "provider-a".to_string(),
            api: "chat".to_string(),
            base_url: "https://api.example".to_string(),
            input: vec!["text".to_string()],
            output: vec!["text".to_string()],
            ..Default::default()
        };
        *state.model_registry.write() = crate::models::Registry::from_models_and_auth(
            vec![model],
            r#"{"provider-a":{"type":"api_key","key":"key"}}"#,
        );
        // A persisted session with no model info anywhere → the hydrate path
        // applies the registry/loop default model.
        let snapshot = crate::session::Session::snapshot(
            "hyd-1".to_string(),
            "/tmp".to_string(),
            String::new(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::new_user(
                "user",
                serde_json::json!("hello"),
            )],
        );
        state.session_manager.save(&snapshot).unwrap();

        let session = state.get_session("hyd-1").expect("hydrated from disk");
        assert!(
            !session.read().model.is_empty(),
            "default model applied on hydrate"
        );
        // Second fetch hits the live map.
        assert!(state.get_session("hyd-1").is_some());
    }

    #[test]
    fn get_session_hydrate_skips_model_application_when_no_default_exists() {
        // Isolated empty HOME: no auth and no user models, so the registry
        // yields no credential-reachable default — and the empty template
        // model leaves nothing to apply.
        let _home = crate::test_support::TestHome::new();
        let (_dir, state) = bare_app_state_with_template_model("");
        let snapshot = crate::session::Session::snapshot(
            "hyd-empty".to_string(),
            "/tmp".to_string(),
            String::new(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::new_user(
                "user",
                serde_json::json!("hello"),
            )],
        );
        state.session_manager.save(&snapshot).unwrap();
        let session = state.get_session("hyd-empty").expect("hydrated from disk");
        assert!(
            session.read().model.is_empty(),
            "no default available — model application skipped"
        );
    }

    #[test]
    fn provider_reconcile_keeps_a_model_less_session_when_no_replacement_exists() {
        let _reload_lock = TEST_RELOAD_LOCK.lock();

        // An empty registry offers neither a default nor a same-provider
        // candidate, so a model-less session has nothing to be reconciled to.
        // It must stay resident with its empty model instead of being failed,
        // dropped, or left with a model that does not exist.
        let (_dir, state) = bare_app_state();
        // `Registry::new()` reads the user's on-disk models and the built-in
        // catalogue, so it is never actually empty: force the state this arm
        // describes.
        *state.model_registry.write() = crate::models::Registry::from_models_and_auth(vec![], "{}");
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "no-replacement".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "",
            ))),
            state.session_manager.clone(),
            "/tmp",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        state.create_session(session);
        let state = std::sync::Arc::new(state);

        state.reconcile_provider_references();

        let session = state
            .sessions
            .read()
            .get("no-replacement")
            .cloned()
            .expect("the session stays resident");
        assert_eq!(
            session.read().model,
            "",
            "no replacement configured means no model is invented"
        );
    }

    #[test]
    fn provider_reconcile_waits_out_a_busy_session_loop() {
        let _reload_lock = TEST_RELOAD_LOCK.lock();

        // A replaced model is applied through `set_model`, which reports
        // "busy" while a run holds the loop lock. The control-plane
        // reconciliation must wait that short window out rather than abandon
        // the session on a stale model reference.
        let (_dir, state) = bare_app_state();
        *state.model_registry.write() = crate::models::Registry::from_models_and_auth(
            vec![crate::models::Model {
                id: "replacement".to_string(),
                name: "Replacement".to_string(),
                provider: "provider-a".to_string(),
                api: "chat".to_string(),
                base_url: "https://api.example".to_string(),
                input: vec!["text".to_string()],
                output: vec!["text".to_string()],
                ..Default::default()
            }],
            r#"{"provider-a":{"type":"api_key","key":"key"}}"#,
        );
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "busy-loop".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "",
            ))),
            state.session_manager.clone(),
            "/tmp",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        state.create_session(session);
        let state = std::sync::Arc::new(state);
        let handle = state
            .sessions
            .read()
            .get("busy-loop")
            .cloned()
            .expect("created above");
        let agent_loop = handle.read().agent_loop.clone();

        // Hold the loop's exclusive lock: the first `set_model` attempt must
        // report busy, and the loop must keep retrying until this is released.
        let guard = agent_loop.try_write().expect("exclusive loop lock");
        let reload_state = state.clone();
        let worker = std::thread::spawn(move || reload_state.reconcile_provider_references());
        std::thread::sleep(std::time::Duration::from_millis(50));
        drop(guard);
        worker.join().unwrap();

        assert_eq!(handle.read().model, "provider-a/replacement");
    }

    #[test]
    fn create_session_replaces_a_foreign_broadcaster_and_reports_a_failed_rebind() {
        let (_dir, state) = bare_app_state();
        // A broadcaster whose journal belongs to another session: registration
        // must not adopt it, and it must install a private one instead.
        let foreign = std::sync::Arc::new(SseBroadcaster::new());
        foreign
            .configure_journal("other-session", &state.session_manager)
            .unwrap();
        assert_eq!(foreign.journal_session_id(), "other-session");
        let mut session = crate::rpc::ServerSession::new_with_queue_budget(
            "foreign-journal".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "mock",
            ))),
            state.session_manager.clone(),
            "/tmp",
            foreign,
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        // `ServerSession::new` already bound the broadcaster to its own id, so
        // put the foreign owner back: this is the shape a session arrives in
        // when it was built against another session's journal.
        {
            let foreign = std::sync::Arc::new(SseBroadcaster::new());
            foreign
                .configure_journal("other-session", &state.session_manager)
                .unwrap();
            session.broadcaster = foreign;
        }

        let id = state.create_session(session);

        assert_eq!(id, "foreign-journal");
        let registered = state.sessions.read()["foreign-journal"].clone();
        // The private replacement is bound to this session, and its rebind
        // failure (the old owner refuses the id) is logged rather than fatal.
        assert_eq!(
            registered.read().broadcaster.journal_session_id(),
            "foreign-journal",
            "registration must install a private broadcaster, not adopt the foreign one"
        );

        // The rebind itself can also fail. A session whose legacy import was
        // skipped cannot bind an event journal (`bind_events` refuses it), so
        // the replacement broadcaster stays unconfigured and the failure is
        // reported rather than fatal.
        state.session_manager.test_execute(
            "INSERT INTO legacy_imports(session_id,status,fingerprint) \
             VALUES('skipped-journal','skipped','hash')",
        );
        let foreign = std::sync::Arc::new(SseBroadcaster::new());
        foreign
            .configure_journal("other-session", &state.session_manager)
            .unwrap();
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "skipped-journal".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "mock",
            ))),
            state.session_manager.clone(),
            "/tmp",
            foreign,
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        assert_eq!(
            state.create_session(session),
            "skipped-journal",
            "a session whose journal cannot be configured is still registered"
        );
    }

    #[test]
    fn provider_reconcile_reports_a_replacement_whose_protocol_cannot_be_built() {
        let _reload_lock = TEST_RELOAD_LOCK.lock();

        // The reconciliation is a control-plane repair: it must surface a
        // replacement it cannot use rather than abandoning the session
        // silently, and it must stop trying (the retry loop is for busy, not
        // for a model whose provider protocol cannot even be constructed).
        let (_dir, state) = bare_app_state();
        *state.model_registry.write() = crate::models::Registry::from_models_and_auth(
            vec![crate::models::Model {
                id: "replacement".to_string(),
                name: "Replacement".to_string(),
                provider: "provider-a".to_string(),
                // An unknown protocol: `ResolvedModelTarget::from_model`
                // rejects it, which is the non-busy `set_model` failure.
                api: "bogus".to_string(),
                base_url: "https://api.example".to_string(),
                input: vec!["text".to_string()],
                output: vec!["text".to_string()],
                ..Default::default()
            }],
            r#"{"provider-a":{"type":"api_key","key":"key"}}"#,
        );
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "bad-replacement".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "",
            ))),
            state.session_manager.clone(),
            "/tmp",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        state.create_session(session);
        let state = std::sync::Arc::new(state);
        let handle = state
            .sessions
            .read()
            .get("bad-replacement")
            .cloned()
            .expect("created above");

        state.reconcile_provider_references();

        assert_eq!(
            handle.read().model,
            "",
            "a replacement whose protocol cannot be built must not be adopted"
        );
    }

    #[test]
    fn provider_reconcile_waits_only_when_a_model_reference_needs_replacement() {
        let _reload_lock = TEST_RELOAD_LOCK.lock();

        let (_dir, state) = bare_app_state();
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "locked".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "",
            ))),
            state.session_manager.clone(),
            "/tmp",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        state.create_session(session);
        let state = std::sync::Arc::new(state);
        let session = state.get_session("locked").unwrap();
        // A model-less session requires a persisted default selection, so the
        // model-reconciliation pass waits for its session write lock. Ordinary
        // key/base-url/metadata changes never visit valid sessions at all.
        let guard = session.read();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let reload_state = state.clone();
        let worker = std::thread::spawn(move || {
            reload_state.reconcile_provider_references();
            done_tx.send(()).unwrap();
        });
        assert!(done_rx
            .recv_timeout(std::time::Duration::from_millis(20))
            .is_err());
        drop(guard);
        done_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("refresh completes after the session lock is released");
        worker.join().unwrap();
    }

    // ─── coverage batch 16: hydrate/reload/get_state residuals ─────────────

    #[test]
    fn try_get_session_reports_an_unloadable_session_file() {
        let (_dir, state) = bare_app_state();
        // The file exists (find succeeds) but cannot be parsed, so the
        // hydrate switch_session fails and the fallible API preserves the
        // storage error instead of turning it into "session not found".
        std::fs::create_dir_all(&state.session_manager.dir).unwrap();
        std::fs::write(
            state.session_manager.dir.join("corrupt.jsonl"),
            "{not json\n",
        )
        .unwrap();
        assert!(state.try_get_session("corrupt").is_err());
        assert!(state.get_session("corrupt").is_none());
    }

    #[test]
    fn get_session_double_check_returns_the_race_winners_session() {
        let (_dir, state) = bare_app_state();
        let snapshot = crate::session::Session::snapshot(
            "racey".to_string(),
            "/tmp".to_string(),
            String::new(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::new_user(
                "user",
                serde_json::json!("hello"),
            )],
        );
        state.session_manager.save(&snapshot).unwrap();
        // Win the hydrate race: insert a prebuilt session between the load
        // and the final write-lock insertion.
        let winner = std::sync::Arc::new(parking_lot::RwLock::new(
            crate::rpc::ServerSession::new_with_queue_budget(
                "racey".to_string(),
                std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                    std::sync::Arc::new(crate::test_support::EmptyProvider),
                    "winner-model",
                ))),
                state.session_manager.clone(),
                "/tmp",
                std::sync::Arc::new(SseBroadcaster::new()),
                state.approval_gate.clone(),
                state.model_registry.clone(),
                state.queue_budget.clone(),
            ),
        ));
        let inserted = winner.clone();
        // Mark the winner with a distinguishable session name: ServerSession
        // starts with an empty model, so the name is the identity signal.
        winner.write().session_name = "race-winner".to_string();
        *GET_SESSION_PRE_INSERT_HOOK.lock() = Some((
            "racey".to_string(),
            Box::new(move |state| {
                state
                    .sessions
                    .write()
                    .insert("racey".to_string(), inserted.clone());
            }),
        ));
        let session = state.get_session("racey").unwrap();
        // The winner (not the freshly loaded one) came back.
        assert_eq!(session.read().session_name, "race-winner");
        assert!(GET_SESSION_PRE_INSERT_HOOK.lock().is_none());
    }

    #[test]
    fn create_session_logs_journal_configuration_failure() {
        let _sink = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .with_ansi(false)
                .finish(),
        );
        let (_dir, state) = bare_app_state();
        // A FILE where the run-data directory must be created.
        state.session_manager.test_execute("DROP TABLE run_events");
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "journal-fail".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "mock",
            ))),
            state.session_manager.clone(),
            "/tmp",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        // The journal failure is logged; session creation still succeeds.
        let id = state.create_session(session);
        assert_eq!(id, "journal-fail");
        assert!(state.get_session("journal-fail").is_some());
    }

    #[test]
    fn create_session_publishes_global_session_created() {
        let _sink = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .with_ansi(false)
                .finish(),
        );
        let (_dir, state) = bare_app_state();
        let mut rx = state.control_plane.global_events_broadcaster().subscribe();
        // Overflow the global ring before the announcement: the drain below must
        // tolerate a lag and unrelated events, not only the happy path.
        for index in 0..=BROADCAST_RING_CAPACITY {
            state
                .control_plane
                .global_events_broadcaster()
                .broadcast(SseEvent::new(
                    "text_chunk",
                    serde_json::json!({"text": index.to_string()}),
                ));
        }
        assert!(matches!(
            rx.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
        ));
        let mut session = crate::rpc::ServerSession::new_with_queue_budget(
            "announce-me".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "mock",
            ))),
            state.session_manager.clone(),
            "/tmp/project",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        session.created_by = "tui".to_string();
        session.creator_id = "tui-creator".to_string();
        state.create_session(session);

        // The instance owns this stream; inspect its session announcement.
        // drain until THIS session's announcement arrives.
        for _ in 0..(BROADCAST_RING_CAPACITY + 64) {
            match rx.try_recv() {
                Ok(event)
                    if event.event_type == "session_created"
                        && event.data.contains("announce-me") =>
                {
                    let data: serde_json::Value = serde_json::from_str(&event.data).unwrap();
                    assert_eq!(data["sessionId"], "announce-me");
                    assert_eq!(data["createdBy"], "tui");
                    assert_eq!(data["creatorId"], "tui-creator");
                    assert_eq!(data["cwd"], "/tmp/project");
                    return;
                }
                Ok(_) => continue,
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => panic!(
                    "session_created was not published: create_session must announce new sessions"
                ),
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                    panic!("global broadcaster channel closed before session_created arrived")
                }
            }
        }
        panic!("session_created for announce-me never arrived on the global stream");
    }

    #[test]
    fn publish_session_created_wrapper_announces_with_an_empty_creator() {
        // The three-argument wrapper is the legacy surface; it must keep
        // emitting the same event with an empty creator id.
        let state = ControlPlane::default();
        let mut rx = state.global_events_broadcaster().subscribe();
        state.publish_session_created("wrapper-session", "cli", "/tmp/wrapper");
        // One unrelated event and a lag before the announcement: both arms of
        // the drain are exercised, not just the happy path.
        state.global_events_broadcaster().broadcast(SseEvent::new(
            "text_chunk",
            serde_json::json!({"text": "other"}),
        ));
        for index in 0..BROADCAST_RING_CAPACITY {
            state.global_events_broadcaster().broadcast(SseEvent::new(
                "text_chunk",
                serde_json::json!({"text": index.to_string()}),
            ));
        }
        state.publish_session_created("wrapper-session", "cli", "/tmp/wrapper");
        for _ in 0..(BROADCAST_RING_CAPACITY + 64) {
            match rx.try_recv() {
                Ok(event)
                    if event.event_type == "session_created"
                        && event.data.contains("wrapper-session") =>
                {
                    let data: serde_json::Value = serde_json::from_str(&event.data).unwrap();
                    assert_eq!(data["sessionId"], "wrapper-session");
                    assert_eq!(data["createdBy"], "cli");
                    assert_eq!(data["creatorId"], "");
                    assert_eq!(data["cwd"], "/tmp/wrapper");
                    return;
                }
                Ok(_) => continue,
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => panic!(
                    "publish_session_created must announce on the global control-plane stream"
                ),
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                    panic!("global broadcaster channel closed before the announcement arrived")
                }
            }
        }
        panic!("session_created for wrapper-session never arrived on the global stream");
    }

    #[test]
    #[allow(deprecated)]
    fn global_config_broadcaster_is_the_global_events_broadcaster() {
        // The deprecated alias must resolve to the *same* broadcaster: a
        // second instance would silently split config-event consumers from
        // the ones on the session stream.
        let state = ControlPlane::default();
        assert!(std::sync::Arc::ptr_eq(
            &state.global_config_broadcaster(),
            &state.global_events_broadcaster()
        ));
    }

    #[test]
    fn reconcile_provider_references_reselects_invalid_model_installed_mid_check() {
        let _reload_lock = TEST_RELOAD_LOCK.lock();

        // Self-contained credentials: reload rebuilds the registry from the
        // auth file, so the reselection needs a real model to land on —
        // without this the test depends on the developer machine's own
        // ~/.future/agent/auth.json (CI has none and the assertion failed).
        let _home = crate::test_support::TestHome::new();
        let auth_path = _home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            r#"{"deepseek": {"type": "api_key", "key": "k"}}"#,
        )
        .unwrap();

        let (_dir, state) = bare_app_state();
        // Live session with NO model yet → the outer check takes the
        // set-default path; the hook then installs a stale/nonexistent model
        // before the inner re-check. It must still be reconciled rather than
        // preserving a model removed by a concurrent provider mutation.
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "modeless".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "",
            ))),
            state.session_manager.clone(),
            "/tmp",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        state.create_session(session);
        *RELOAD_RACE_HOOK.lock() = Some((
            "modeless".to_string(),
            Box::new(|sess: &mut ServerSession| {
                sess.model = "concurrent-model".to_string();
            }),
        ));
        state.reconcile_provider_references();
        assert!(RELOAD_RACE_HOOK.lock().is_none());
        let session = state.get_session("modeless").unwrap();
        let selected = session.read().model.clone();
        assert_ne!(selected, "concurrent-model");
        assert!(state.model_registry.read().resolve(&selected).is_some());
    }

    #[test]
    fn get_state_reports_api_cost_parent_and_terminal_ack() {
        let (_dir, state) = bare_app_state();
        // Persist a session file carrying a parent id (loaded for the state).
        // parent_session_id is recovered from the session_info entry, so the
        // snapshot must carry one.
        let snapshot = crate::session::Session::snapshot(
            "child".to_string(),
            "/tmp".to_string(),
            "mock".to_string(),
            String::new(),
            "parent-1".to_string(),
            vec![
                crate::session::SessionEntry::session_info(
                    serde_json::json!({"parent_session_id": "parent-1"}),
                    "mock".to_string(),
                    String::new(),
                ),
                crate::session::SessionEntry::new_user("user", serde_json::json!("hello")),
            ],
        );
        state.session_manager.save(&snapshot).unwrap();
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "child".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "mock",
            ))),
            state.session_manager.clone(),
            "/tmp",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        // API-reported cost wins over the token-estimate path.
        *session.cumulative_cost.lock() = 1.25;
        state.create_session(session);
        // Drive one scheduled run to terminal so recentTerminalAcks is
        // populated and its legacy aliases are injected.
        {
            let session = state.get_session("child").unwrap();
            let sess = session.read();
            sess.scheduler
                .accept(
                    "req-1",
                    Some("run-1"),
                    crate::runtime::BusyPolicy::EnqueueIfBusy,
                    serde_json::json!({"text": "x"}),
                )
                .unwrap();
            sess.scheduler.start_next(1).unwrap();
            sess.scheduler.finish_active("run-1").unwrap();
        }
        let payload = get_state_internal(&state, "child", None).unwrap();
        let text = payload.to_string();
        assert!(text.contains("\"parent-1\""), "{text}");
        assert!(text.contains("1.25"), "{text}");
        assert!(text.contains("\"runId\""), "{text}");
        assert!(!text.contains("\"run_id\""), "no legacy alias: {text}");
    }

    #[test]
    fn get_state_reports_parent_before_it_is_committed_to_disk() {
        let (_dir, state) = bare_app_state();
        // `new_session` with a parent (what `loop run` does) keeps the lineage
        // in memory; the parent only reaches disk at the first run boundary.
        // Nothing is persisted here, so the disk fallback cannot supply it.
        let mut session = crate::rpc::ServerSession::new_with_queue_budget(
            "fresh".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "mock",
            ))),
            state.session_manager.clone(),
            "/tmp",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        session.parent_session_id = "parent-1".to_string();
        state.create_session(session);
        let payload = get_state_internal(&state, "fresh", None).unwrap();
        let text = payload.to_string();
        assert!(
            text.contains("\"parentSessionId\":\"parent-1\""),
            "unprompted session must report its in-memory parent: {text}"
        );
    }

    #[test]
    fn get_state_reports_zero_percent_for_zero_context_window_model() {
        let (_dir, state) = bare_app_state();
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "zw".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "zero-window",
            ))),
            state.session_manager.clone(),
            "/tmp",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        state.create_session(session);
        // ServerSession starts model-less; pin the zero-window model so the
        // context-window resolution takes the zero branch.
        state.get_session("zw").unwrap().write().model = "zero-window".to_string();
        // The file loaders normalize context_window == 0 away, so inject the
        // zero-window model directly into the registry.
        state
            .model_registry
            .write()
            .test_insert(crate::models::Model {
                id: "zero-window".to_string(),
                provider: "testprov".to_string(),
                context_window: 0,
                ..Default::default()
            });
        let payload = get_state_internal(&state, "zw", None).unwrap();
        let text = payload.to_string();
        assert!(text.contains("\"contextWindow\":0"), "{text}");
        assert!(text.contains("\"contextPercent\":0"), "{text}");
    }

    #[test]
    fn get_state_reports_active_run_and_estimates_cost() {
        let (_dir, state) = bare_app_state();
        let priced_model = crate::models::Model {
            id: "deepseek-chat".to_string(),
            name: "DeepSeek Chat".to_string(),
            provider: "deepseek".to_string(),
            api: "chat".to_string(),
            base_url: "https://api.deepseek.com".to_string(),
            input: vec!["text".to_string()],
            output: vec!["text".to_string()],
            cost: crate::models::Cost {
                input: 1.0,
                ..Default::default()
            },
            ..Default::default()
        };
        *state.model_registry.write() = crate::models::Registry::from_models_and_auth(
            vec![priced_model],
            r#"{"deepseek":{"type":"api_key","key":"key"}}"#,
        );
        let snapshot = crate::session::Session::snapshot(
            "s-run".to_string(),
            "/tmp".to_string(),
            "deepseek/deepseek-chat".to_string(),
            String::new(),
            String::new(),
            vec![
                crate::session::SessionEntry::session_info(
                    serde_json::json!({"cwd": "/tmp", "model": "deepseek/deepseek-chat"}),
                    "deepseek/deepseek-chat".to_string(),
                    "low".to_string(),
                ),
                crate::session::SessionEntry::run_started("run-done", 1),
                crate::session::SessionEntry::run_terminal(
                    "run-done",
                    crate::session::RUN_STATE_COMPLETED,
                    5,
                    100,
                    None,
                ),
            ],
        );
        state.session_manager.save(&snapshot).unwrap();

        let session = state.get_session("s-run").unwrap();
        session
            .read()
            .runtime
            .begin(Some("run-live"), Some("request-live"))
            .unwrap();
        // Token counters drive the context figures and the total's estimate arm.
        session
            .read()
            .tokens_in
            .store(1_000_000, std::sync::atomic::Ordering::Relaxed);
        session
            .read()
            .tokens_cache_r
            .store(200_000, std::sync::atomic::Ordering::Relaxed);
        session
            .read()
            .tokens_out
            .store(100_000, std::sync::atomic::Ordering::Relaxed);
        // What the run loop charged this session, request by request.
        *session.read().cumulative_cost_split.lock() = crate::models::CostSplit {
            input: 0.8,
            output: 0.1,
            ..Default::default()
        };

        let value = get_state_internal(&state, "s-run", Some("run-done")).expect("state");
        assert_eq!(value["activeRun"]["runId"], "run-live");
        assert_eq!(value["requestedRun"]["runId"], "run-done");
        // deepseek-chat is in the catalog with a non-zero price, so the
        // estimate replaces the (zero) API cost.
        assert!(value["usage"]["costCny"].as_f64().unwrap() > 0.0);
        // The per-category split is what the session accumulated — never a
        // re-pricing of its token totals at the current model (a session that
        // switched models would have that figure wrong by orders of magnitude).
        let usage = &value["usage"];
        let price = |field: &str| usage[field].as_f64().unwrap();
        assert_eq!(price("costInputCny"), 0.8);
        assert_eq!(price("costOutputCny"), 0.1);
        assert_eq!(price("costCacheReadCny"), 0.0);
        assert_eq!(price("costCacheWriteCny"), 0.0);
    }

    /// A compaction zeroes the API-reported prompt count (the next request is a
    /// different prompt), and `get_state` used to report that zero as the
    /// session's context usage — so every client's gauge read `0 / 200k 0%`
    /// immediately after a compaction that had just reported
    /// `62,203 → 33,281 tokens`.
    ///
    /// The checkpoint's `tokens_after` is the agent's own estimate of the prompt
    /// that compaction left behind, which is what the gauge should show until
    /// the next request states its real size — and a real request still wins.
    #[test]
    fn get_state_reports_the_checkpoints_estimate_between_a_compaction_and_the_next_request() {
        let state = crate::rpc::commands::test_support::make_app_state();
        let session = state.get_session("default").expect("the default session");
        {
            let sess = session.read();
            sess.last_prompt_tokens
                .store(0, std::sync::atomic::Ordering::Release);
            *sess.active_checkpoint.lock() = Some(crate::compaction::ContextCheckpoint {
                entry_id: "cmp-entry".to_string(),
                checkpoint_id: "cmp-1".to_string(),
                covered_from_entry_id: None,
                cutoff_entry_id: None,
                summary: vec![],
                protected_entry_ids: vec![],
                tokens_before: 62_203,
                tokens_after: 33_281,
                trigger: crate::compaction::CompactionTrigger::Manual,
                phase: Some(crate::compaction::CompactionPhase::Standalone),
                algorithm_version: "test-v1".to_string(),
                summary_outcome: None,
                model: "test-model".to_string(),
                context_window: 200_000,
                created_at: chrono::Utc::now(),
            });
        }

        let value = get_state_internal(&state, "default", None).expect("a state");
        assert_eq!(
            value["contextTokens"], 33_281,
            "the checkpoint's estimate stands in for the un-sent prompt: {value}"
        );
        assert!(value["contextPercent"].as_f64().unwrap() > 0.0);

        // The next model call reports the real prompt size, and that is what the
        // gauge shows from then on — the estimate must never outrank it.
        session
            .read()
            .last_prompt_tokens
            .store(12_345, std::sync::atomic::Ordering::Release);
        let value = get_state_internal(&state, "default", None).expect("a state");
        assert_eq!(value["contextTokens"], 12_345, "{value}");
    }

    #[test]
    fn get_state_prefers_the_accumulated_split_over_re_pricing_the_totals() {
        // A session whose first request ran on a cheap model and whose second ran
        // on a model priced 100× higher. The accumulated split knows both; any
        // derivation from the session's totals can only apply the current model's
        // rate to everything, which would bill the cheap request 100× over.
        let (_dir, state) = bare_app_state();
        *state.model_registry.write() = crate::models::Registry::from_models_and_auth(
            vec![crate::models::Model {
                id: "pricey".to_string(),
                name: "Pricey".to_string(),
                provider: "test".to_string(),
                api: "chat".to_string(),
                base_url: "https://example.test".to_string(),
                input: vec!["text".to_string()],
                output: vec!["text".to_string()],
                cost: crate::models::Cost {
                    input: 100.0,
                    ..Default::default()
                },
                ..Default::default()
            }],
            r#"{"test":{"type":"api_key","key":"key"}}"#,
        );
        let snapshot = crate::session::Session::snapshot(
            "s-split".to_string(),
            "/tmp".to_string(),
            "test/pricey".to_string(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::session_info(
                serde_json::json!({"cwd": "/tmp", "model": "test/pricey"}),
                "test/pricey".to_string(),
                "low".to_string(),
            )],
        );
        state.session_manager.save(&snapshot).unwrap();

        let session = state.get_session("s-split").unwrap();
        session
            .read()
            .tokens_in
            .store(2_000_000, std::sync::atomic::Ordering::Relaxed);
        // 1M on the cheap model (1.0/M) + 1M on the pricey one (100.0/M).
        *session.read().cumulative_cost.lock() = 101.0;
        *session.read().cumulative_cost_split.lock() = crate::models::CostSplit {
            input: 101.0,
            ..Default::default()
        };

        let value = get_state_internal(&state, "s-split", None).expect("state");
        let usage = &value["usage"];
        assert_eq!(usage["costInputCny"].as_f64().unwrap(), 101.0);
        assert_eq!(usage["costCny"].as_f64().unwrap(), 101.0);
        // Re-pricing both million-token requests at the current model's rate.
        assert_ne!(usage["costInputCny"].as_f64().unwrap(), 200.0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn get_state_lists_recent_terminal_acks() {
        let (_dir, state) = bare_app_state();
        let snapshot = crate::session::Session::snapshot(
            "s-acks".to_string(),
            "/tmp".to_string(),
            "mock".to_string(),
            String::new(),
            String::new(),
            vec![
                crate::session::SessionEntry::session_info(
                    serde_json::json!({"cwd": "/tmp", "model": "mock"}),
                    "mock".to_string(),
                    "low".to_string(),
                ),
                crate::session::SessionEntry::new_user("user", serde_json::json!("hi")),
            ],
        );
        state.session_manager.save(&snapshot).unwrap();
        let session = state.get_session("s-acks").unwrap();
        // An active run forces the next prompt to queue; cancelling it then
        // records a terminal ack.
        session
            .read()
            .runtime
            .begin(Some("run-blocker"), Some("request-blocker"))
            .unwrap();
        {
            let mut sess = session.write();
            sess.enqueue_prompt(
                "queued",
                &[],
                &[],
                None,
                "req-ack",
                crate::runtime::BusyPolicy::EnqueueIfBusy,
            )
            .unwrap();
            let queued = sess.scheduler.queued();
            let run_id = queued[0].run_id.clone();
            sess.cancel_queued_run(&run_id, crate::runtime::QueuedCancellationReason::Cancelled)
                .unwrap();
        }

        let value = get_state_internal(&state, "s-acks", None).expect("state");
        let acks = value["recentTerminalAcks"].as_array().unwrap();
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0]["clientRequestId"], "req-ack");
        // Canonical camelCase only — no legacy snake_case alias.
        assert!(acks[0].get("client_request_id").is_none());
    }

    #[test]
    fn reconcile_provider_references_applies_default_to_model_less_sessions() {
        let _reload_lock = TEST_RELOAD_LOCK.lock();

        let _home = crate::test_support::TestHome::new();
        let auth_path = _home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            r#"{"deepseek": {"type": "api_key", "key": "k"}}"#,
        )
        .unwrap();

        let (_dir, state) = bare_app_state();
        // A live session with NO model — the reload resolves + applies one.
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "bare".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "test-model",
            ))),
            state.session_manager.clone(),
            "/tmp",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        state.create_session(session);

        state.reconcile_provider_references();
        let session = state.get_session("bare").unwrap();
        assert!(
            !session.read().model.is_empty(),
            "model-less session got the authoritative default model identity"
        );
    }

    #[test]
    fn generate_session_html_renders_every_text_block() {
        let messages = vec![crate::types::AgentMessage {
            role: "user".to_string(),
            content: vec![
                crate::types::ContentBlock::text("hi"),
                crate::types::ContentBlock::text("there"),
            ],
            ..Default::default()
        }];
        let html = generate_session_html("s1", "model", "/cwd", &messages);
        assert!(html.contains("hi"));
        assert!(html.contains("there"));
    }
    /// A stored model the registry does not know, with no default to replace it:
    /// hydration keeps the unresolved identity (so the next request fails
    /// cleanly instead of reusing the startup template's client) and logs the
    /// failed write instead of failing the hydrate.
    #[test]
    fn hydrating_a_session_whose_model_is_gone_keeps_an_unresolved_identity() {
        // Sink subscriber so the warn! region of the unresolved-identity arm is
        // actually evaluated (a disabled callsite does not run its arguments).
        let _sink = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .with_ansi(false)
                .finish(),
        );
        let _home = crate::test_support::TestHome::new();
        let (_dir, state) = bare_app_state(); // empty registry: no replacement
                                              // The record entry carries the model, so hydration loads it (a snapshot
                                              // without one hydrates to the empty template model and never asks the
                                              // registry for a replacement).
        let snapshot = crate::session::Session::snapshot(
            "hyd-gone".to_string(),
            "/tmp".to_string(),
            "gone/model".to_string(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::session_info(
                serde_json::json!({ "cwd": "/tmp", "model": "gone/model" }),
                "gone/model".to_string(),
                "low".to_string(),
            )],
        );
        state.session_manager.save(&snapshot).unwrap();
        // The unresolved identity must survive even when the persist step of
        // `set_model` cannot write: the closure logs and the hydrate continues.
        state.session_manager.test_execute("CREATE TRIGGER fail_entries BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;");

        let session = state.get_session("hyd-gone").expect("hydrated from disk");
        assert_eq!(
            session.read().model,
            "gone/model",
            "an unresolved identity is kept rather than silently emptied"
        );
        // Second fetch hits the live map, not the disk.
        assert!(state.get_session("hyd-gone").is_some());
    }
    /// The other half of the hydrate model fix-up: the stored model is gone but
    /// the registry *does* offer a replacement, so the session is moved onto it
    /// — and when that write cannot land, the hydrate still succeeds with the
    /// replacement in memory rather than failing the whole load.
    #[test]
    fn hydrating_onto_a_replacement_model_survives_a_failed_write() {
        let _sink = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .with_ansi(false)
                .finish(),
        );
        let (_dir, state) = bare_app_state();
        let replacement = crate::models::Model {
            id: "replacement".to_string(),
            name: "Replacement".to_string(),
            provider: "provider-a".to_string(),
            api: "chat".to_string(),
            base_url: "https://api.example".to_string(),
            input: vec!["text".to_string()],
            output: vec!["text".to_string()],
            ..Default::default()
        };
        *state.model_registry.write() = crate::models::Registry::from_models_and_auth(
            vec![replacement],
            r#"{"provider-a":{"type":"api_key","key":"key"}}"#,
        );
        let snapshot = crate::session::Session::snapshot(
            "hyd-replaced".to_string(),
            "/tmp".to_string(),
            "gone/model".to_string(),
            String::new(),
            String::new(),
            vec![crate::session::SessionEntry::session_info(
                serde_json::json!({ "cwd": "/tmp", "model": "gone/model" }),
                "gone/model".to_string(),
                "low".to_string(),
            )],
        );
        state.session_manager.save(&snapshot).unwrap();
        // The replacement write cannot land: logged, and the hydrate continues.
        state.session_manager.test_execute("CREATE TRIGGER fail_entries BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;");

        let session = state
            .get_session("hyd-replaced")
            .expect("a failed model write must not fail the hydrate");
        assert_eq!(
            session.read().model,
            "provider-a/replacement",
            "the replacement is applied in memory even when persisting it fails"
        );
    }

    // ─── presence: a fresh conversation belongs to this database ──────────

    /// End-to-end through the RPC surface the Desktop calls: build a session
    /// the way `new_session` does (its construction configures the event
    /// journal, which writes the `revision=-1` placeholder row), then ask
    /// `get_session_presence` about it.
    ///
    /// Regression: presence required `revision>=0`, so a brand-new conversation
    /// answered `missing`. The Desktop's source fence reads `missing` as "this
    /// id is not in your database" and refuses to prompt, so the first turn
    /// could never land and the revision could never advance — the thread was
    /// permanently unusable (measured: two new conversations, 386 failed runs,
    /// zero entries).
    #[test]
    fn a_just_created_session_is_present_before_its_first_turn() {
        let (_dir, state) = bare_app_state();
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "fresh-conversation".to_string(),
            std::sync::Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                std::sync::Arc::new(crate::test_support::EmptyProvider),
                "test-model",
            ))),
            state.session_manager.clone(),
            "/tmp",
            std::sync::Arc::new(SseBroadcaster::new()),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        let id = state.create_session(session);

        // Creation writes the placeholder, not a transcript: with no entry yet
        // the session must stay OUT of `list_sessions` (`revision=-1`), while
        // presence must still recognise the id as belonging to this database.
        let listed = state.session_manager.list_all().unwrap_or_default();
        assert!(
            listed.iter().all(|summary| summary.id != id),
            "an empty session must not be listed: {listed:?}"
        );

        let presence = |ids: Vec<String>| -> serde_json::Value {
            let command: RpcCommand = serde_json::from_value(serde_json::json!({
                "id": "presence",
                "type": "get_session_presence",
                "sessionIds": ids,
            }))
            .expect("presence command");
            serde_json::from_str(&crate::rpc::commands::handle_command_internal(
                &state, command,
            ))
            .expect("presence response is JSON")
        };

        let response = presence(vec![id.clone()]);
        assert_eq!(
            response["success"], true,
            "presence must not fail: {response}"
        );
        assert_eq!(
            response["data"]["sessions"][0]["status"], "present",
            "a freshly created conversation belongs to this database: {response}"
        );

        // The placeholder is what makes it present — not a broadened answer.
        let stranger = presence(vec!["never-created".to_string()]);
        assert_eq!(
            stranger["data"]["sessions"][0]["status"], "missing",
            "an id with no row at all must still read missing: {stranger}"
        );
    }
}

#[cfg(test)]
mod replay_payload_envelope_tests {
    use super::*;

    /// Every field of a replay event reaches the wire, and the host forwards the
    /// payload as the agent built it (`host/src/agent_bridge/queries.rs::
    /// get_run_snapshot` returns the reply unchanged). `eventId` and `timestamp`
    /// are read by the client (`packages/thread-projection/src/replay.ts:104-107`)
    /// and `epoch`/`idx`/`runSequence` are the run's identity, which is why a
    /// replay cache must keep them: dropping them is not a smaller reply, it is a
    /// reply that de-duplicates and orders wrongly.
    ///
    /// Destructured exhaustively on purpose — adding or removing a field here
    /// stops the test compiling, which is the moment to ask whether a replay
    /// reader needs it before a cache stops storing it.
    #[test]
    fn a_replay_payload_carries_the_whole_envelope() {
        let event = SseEvent {
            event_type: "tool_end".into(),
            data: "{\"ok\":true}".into(),
            run_id: "run-1".into(),
            epoch: 3,
            idx: 7,
            session_id: "session-1".into(),
            event_id: "session-1:run-1:3:7".into(),
            timestamp: "2026-11-04T00:00:00Z".into(),
            session_idx: -1,
            run_sequence: 42,
        };
        let payloads::ReplayEventPayload {
            event_type,
            data,
            run_id,
            idx,
            session_id,
            epoch,
            event_id,
            timestamp,
            session_idx,
            run_sequence,
        } = replay_event_payload(&event);
        assert_eq!(event_type, "tool_end");
        assert_eq!(data, "{\"ok\":true}");
        assert_eq!(run_id, "run-1");
        assert_eq!(idx, 7);
        assert_eq!(session_id, "session-1");
        assert_eq!(epoch, 3);
        assert_eq!(event_id, "session-1:run-1:3:7");
        assert_eq!(timestamp, "2026-11-04T00:00:00Z");
        assert_eq!(session_idx, -1);
        assert_eq!(run_sequence, 42);
    }
}
