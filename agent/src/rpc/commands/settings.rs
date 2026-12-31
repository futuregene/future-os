//! Session-scoped settings and configuration handlers: model/thinking level,
//! tools, prompt steering, sandbox/permission policy, cwd, and config reload.

use std::sync::Arc;

use crate::models::CliAdapterExt;
use crate::rpc::{AppState, RpcCommand, RpcResponse, ServerSession, SseEvent};

/// What a probe answers when its own result cannot be serialized. One line, so the
/// arm costs a single dead row instead of a `json!` block that rustfmt spreads
/// over five — a block that cannot run, because every probe result is a struct of
/// scalars.
fn probe_unavailable(backend: &str) -> serde_json::Value {
    serde_json::json!({"available": false, "code": "serialization_failed", "backend": backend})
}

/// The same for the Windows probe, whose payload carries no backend name.
fn windows_probe_unavailable() -> serde_json::Value {
    serde_json::json!({"available": false, "code": "serialization_failed"})
}

const COMPUTER_USE_STATUS: &str = "get_computer_use_status";
const SESSION_COMPUTER_USE_EVENT: &str = "session_computer_use_changed";

/// Effective session state. Both switches are reported separately so a client
/// can explain why the session control has no effect while the global master
/// switch is off.
fn session_computer_use_state(session: &ServerSession) -> serde_json::Value {
    let global = crate::computer_use::settings_enabled();
    let enabled = session.computer_use_enabled;
    let model_supports_images = session
        .model_registry
        .read()
        .request_model_accepts_images(&session.model);
    serde_json::json!({
        "enabled": enabled,
        "globalEnabled": global,
        "effective": global && enabled,
        "modelSupportsImages": model_supports_images,
    })
}

pub(crate) fn handle_session_multi_agent(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let mut guard = session.write();
    let available = guard.parent_session_id.is_empty();
    if cmd.cmd_type == "set_session_multi_agent" {
        if !available && cmd.enabled {
            return RpcResponse::build_fail(id, &cmd.cmd_type, "A worker cannot delegate further");
        }
        if !matches!(
            guard.session_manager.contains(&guard.session_id()),
            Ok(false)
        ) {
            if let Err(error) = guard
                .persistence
                .update_info("multi_agent_enabled", cmd.enabled.into())
            {
                return RpcResponse::build_fail(id, &cmd.cmd_type, &error.to_string());
            }
        }
        guard.multi_agent_enabled = cmd.enabled;
    }
    RpcResponse::ok(
        id,
        &cmd.cmd_type,
        serde_json::json!({"available":available,"enabled":available && guard.multi_agent_enabled}),
    )
}

pub(crate) fn handle_get_session_computer_use(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    id: &str,
) -> String {
    let value = session_computer_use_state(&session.read());
    RpcResponse::ok(id, "get_session_computer_use", value)
}

pub(crate) fn handle_set_session_computer_use(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let enabled = cmd.enabled;
    let mut guard = session.write();
    guard.set_computer_use_enabled(enabled);
    let value = session_computer_use_state(&guard);
    guard.broadcaster.broadcast(SseEvent {
        event_type: SESSION_COMPUTER_USE_EVENT.to_string(),
        data: serde_json::json!({
            "type": SESSION_COMPUTER_USE_EVENT,
            "sessionId": guard.session_id(),
            "enabled": value["enabled"],
            "globalEnabled": value["globalEnabled"],
            "effective": value["effective"],
            "modelSupportsImages": value["modelSupportsImages"],
        })
        .to_string(),
        ..Default::default()
    });
    RpcResponse::ok(id, "set_session_computer_use", value)
}

/// The machine-wide Computer Use switch, read from `settings.json` without
/// probing or launching the helper. The new-conversation composer needs this
/// before any Agent session exists so it can offer the per-conversation opt-in;
/// `get_computer_use_status` is the wrong call for that, because it starts the
/// helper and asks for OS permissions as soon as the switch is on.
pub(crate) fn handle_get_computer_use_setting(id: &str) -> String {
    let value = serde_json::json!({
        "enabled": crate::computer_use::settings_enabled(),
    });
    RpcResponse::ok(id, "get_computer_use_setting", value)
}

pub(crate) fn handle_get_computer_use_status(id: &str) -> String {
    // Reading a disabled switch must never spawn the helper or touch OS
    // permissions. Only an enabled switch probes the live helper.
    let value = if crate::computer_use::settings_enabled() {
        crate::computer_use::status_json()
    } else {
        crate::computer_use::passive_status_json()
    };
    RpcResponse::ok(id, COMPUTER_USE_STATUS, value)
}

pub(crate) fn handle_set_computer_use_enabled(cmd: &RpcCommand, id: &str) -> String {
    if let Err(error) = crate::config::providers::update_settings(|settings| {
        settings.computer_use = Some(crate::config::ComputerUseSettings {
            enabled: cmd.enabled,
        });
    }) {
        return RpcResponse::build_fail(id, "set_computer_use_enabled", &error);
    }
    let value = if cmd.enabled {
        crate::computer_use::status_json()
    } else {
        crate::computer_use::passive_status_json()
    };
    RpcResponse::ok(id, "set_computer_use_enabled", value)
}

pub(crate) fn handle_request_computer_use_permissions(id: &str) -> String {
    if !crate::computer_use::settings_enabled() {
        return RpcResponse::build_fail(
            id,
            "request_computer_use_permissions",
            "Computer Use is turned off; enable it before requesting system permissions.",
        );
    }
    if let Err(error) =
        crate::computer_use::request(&serde_json::json!({"command": "request_permissions"}))
    {
        return RpcResponse::build_fail(id, "request_computer_use_permissions", &error.to_string());
    }
    RpcResponse::ok(
        id,
        "request_computer_use_permissions",
        crate::computer_use::status_json(),
    )
}

pub(crate) fn handle_open_computer_use_settings(cmd: &RpcCommand, id: &str) -> String {
    if !crate::computer_use::settings_enabled() {
        return RpcResponse::build_fail(
            id,
            "open_computer_use_settings",
            "Computer Use is turned off; enable it before opening its system permission settings.",
        );
    }
    let pane = match cmd.mode.trim() {
        "accessibility" => "accessibility",
        _ => "screen_recording",
    };
    match crate::computer_use::call(&serde_json::json!({"command": "open_settings", "pane": pane}))
    {
        Ok(_) => RpcResponse::ok(
            id,
            "open_computer_use_settings",
            serde_json::json!({"pane": pane}),
        ),
        Err(error) => RpcResponse::build_fail(id, "open_computer_use_settings", &error.to_string()),
    }
}

pub(crate) fn handle_probe_sandbox(id: &str) -> String {
    match crate::sandbox::platform_sandbox_probe_product() {
        Ok(result) => RpcResponse::ok(
            id,
            "probe_sandbox",
            serde_json::to_value(result).unwrap_or_else(|_| probe_unavailable("none")),
        ),
        Err(error) => RpcResponse::build_fail(
            id,
            "probe_sandbox",
            &format!("Sandbox availability could not be determined: {error}"),
        ),
    }
}

pub(crate) fn handle_probe_windows_sandbox(id: &str) -> String {
    match crate::sandbox::probe_windows_sandbox_product() {
        Ok(result) => {
            if result.diagnostic().is_some() {
                tracing::warn!(code = result.code, "Windows sandbox host probe unavailable");
            }
            RpcResponse::ok(
                id,
                "probe_windows_sandbox",
                serde_json::to_value(result).unwrap_or_else(|_| windows_probe_unavailable()),
            )
        }
        Err(error) => RpcResponse::build_fail(
            id,
            "probe_windows_sandbox",
            &format!("Windows sandbox probe could not complete: {error}"),
        ),
    }
}

pub(crate) fn handle_reset_windows_sandbox(id: &str) -> String {
    match crate::sandbox::reset_windows_sandbox_capabilities() {
        Ok(removed) => RpcResponse::ok(
            id,
            "reset_windows_sandbox",
            serde_json::json!({"removedCapabilities": removed}),
        ),
        Err(error) => RpcResponse::build_fail(id, "reset_windows_sandbox", &error.to_string()),
    }
}

pub(crate) fn handle_set_model(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let (result, model_id, level_before) = {
        let mut sess = session.write();
        let model_id = cmd.model_id.clone();
        // Reject explicit switches, but still let a restored session retain its
        // recorded identity while the adapter is disabled or checking.
        if crate::models::CliAdapter::for_reference(&model_id).is_some()
            && !sess.model_registry.read().is_model_available(&model_id)
        {
            return RpcResponse::build_fail(
                id,
                "set_model",
                "CLI adapter is not ready for this model",
            );
        }
        let level_before = sess.thinking_level.clone();
        let changed = sess.model != model_id;
        let result = sess.set_model(&model_id);
        if changed && result.is_ok() {
            crate::llm::agy::forget(&sess.session_id);
        }
        (result, model_id, level_before)
    };
    match result {
        Ok(()) => {
            crate::llm::opencode::on_model_selected(&model_id);
            let thinking_level = {
                let sess = session.read();
                sess.broadcaster.broadcast(SseEvent::new(
                    "model_changed",
                    serde_json::json!({"model": model_id}),
                ));
                // A model whose `thinkingLevels` excludes the running level is
                // clamped by `set_model`. Announce it: the picker on every
                // client shows the session's level, and a silent change would
                // leave it displaying an effort the model never runs at.
                let level = sess.thinking_level.clone();
                if level != level_before {
                    sess.broadcaster.broadcast(SseEvent::new(
                        "thinking_level_changed",
                        serde_json::json!({"level": level}),
                    ));
                }
                level
            };
            RpcResponse::ok(
                id,
                "set_model",
                serde_json::json!({"model": model_id, "thinkingLevel": thinking_level}),
            )
        }
        Err(e) => RpcResponse::build_fail(id, "set_model", &e.to_string()),
    }
}

pub(crate) fn handle_set_thinking_level(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let level = cmd.level.clone();
    session.write().set_thinking_level(&level);
    // Report what the session actually took: a level the model does not offer is
    // snapped to the nearest one it does, and echoing the requested value would
    // leave the picker showing an effort that is not running.
    let sess = session.read();
    let level = sess.thinking_level.clone();
    sess.broadcaster.broadcast(SseEvent::new(
        "thinking_level_changed",
        serde_json::json!({"level": level}),
    ));
    RpcResponse::ok(
        id,
        "set_thinking_level",
        serde_json::json!({"level": level}),
    )
}

pub(crate) fn handle_cycle_model(
    state: &AppState,
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    id: &str,
) -> String {
    // Cycle to next available model.  Scoping is client-side (TUI/GUI).
    // Use the cached registry — Registry::new() re-parses the 1.9 MB
    // catalog AND may do blocking network I/O (future provider
    // refresh) on every call.
    let registry = state.model_registry.read();
    let models: Vec<String> = registry
        .all_models()
        .into_iter()
        .filter(|m| m.output.iter().any(|kind| kind == "text"))
        .filter(|m| registry.is_model_available(&format!("{}/{}", m.provider, m.id)))
        .map(|m| format!("{}/{}", m.provider, m.id))
        .collect();
    drop(registry);

    if models.is_empty() {
        return RpcResponse::ok(
            id,
            "cycle_model",
            serde_json::json!({"model": "", "thinkingLevel": ""}),
        );
    }

    let current = session.read().model.clone();
    let idx = models.iter().position(|m| m == &current).unwrap_or(0);
    let next_idx = (idx + 1) % models.len();
    let next_model = &models[next_idx];

    // Use set_model to update session, agent_loop, compat, and endpoint
    if let Err(e) = session.write().set_model(next_model) {
        return RpcResponse::build_fail(id, "cycle_model", &e.to_string());
    }
    crate::llm::agy::forget(&session.read().session_id);
    crate::llm::opencode::on_model_selected(next_model);
    let sess = session.read();
    sess.broadcaster.broadcast(SseEvent::new(
        "model_changed",
        serde_json::json!({"model": next_model}),
    ));

    RpcResponse::ok(
        id,
        "cycle_model",
        serde_json::json!({
            "model": next_model,
            "thinkingLevel": sess.thinking_level.clone(),
            "isScoped": false
        }),
    )
}

pub(crate) fn handle_cycle_thinking_level(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    id: &str,
) -> String {
    // Cycle over the levels this model offers, not the full six: a model that
    // declares a subset would otherwise spend most steps on levels the session
    // immediately snaps away from, looking like the key is stuck.
    let levels = session.read().cycling_thinking_levels();
    let current = session.read().thinking_level.clone();
    let next_level = match levels.iter().position(|level| *level == current) {
        Some(index) => levels[(index + 1) % levels.len()].clone(),
        // A level outside the list (stored before the vocabulary narrowed) is
        // snapped instead of stepped: there is no "next" from a level the model
        // does not have.
        _ => crate::llm::schema::clamp_thinking_level(&current, &levels),
    };

    // Update session thinking level and propagate to provider. `set_thinking_level`
    // clamps as well, so a list that changed under us still leaves a valid level.
    session.write().set_thinking_level(&next_level);
    let sess = session.read();
    let next_level = sess.thinking_level.clone();
    sess.broadcaster.broadcast(SseEvent::new(
        "thinking_level_changed",
        serde_json::json!({"level": next_level}),
    ));

    RpcResponse::ok(
        id,
        "cycle_thinking_level",
        serde_json::json!({"level": next_level}),
    )
}

pub(crate) fn handle_compact(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    use std::sync::atomic::Ordering;

    let work = session.read().service_work.clone();
    let background = match work.background() {
        Ok(guard) => guard,
        Err(error) => return RpcResponse::build_fail(id, "compact", &error.to_string()),
    };
    let in_progress = session.read().compaction_in_progress.clone();
    // A lost acknowledgement must not start a second compaction. Keep the
    // accepted request id usable after the worker's terminal event so an
    // exact retry always resolves to the same operation.
    if let Some((_, operation_id)) = session
        .read()
        .compaction_request
        .lock()
        .as_ref()
        .filter(|(request_id, _)| request_id == &cmd.id)
    {
        return RpcResponse::ok(
            id,
            "compact",
            serde_json::json!({
                "accepted": true,
                "operationId": operation_id,
            }),
        );
    }
    {
        let sess = session.read();
        if sess.runtime.snapshot().is_some() || sess.is_streaming.load(Ordering::Acquire) {
            return RpcResponse::build_fail_code(
                id,
                "compact",
                "session_busy",
                "finish or stop the active run before manual compaction",
                serde_json::json!({"busy_reason":"run"}),
            );
        }
        // Publish the fence before dropping the same guard that observed an
        // idle runtime. Otherwise a prompt can take the write lock and start
        // (or check for immediate admission) in between these two steps.
        if in_progress
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return RpcResponse::build_fail(id, "compact", "context compaction is already running");
        }
    }

    let operation_id = crate::utils::generate_entry_id();
    *session.read().compaction_request.lock() = Some((cmd.id.clone(), operation_id.clone()));
    let worker_operation_id = operation_id.clone();
    let instructions = cmd.custom_instructions.clone();
    let worker_session = session.clone();
    let broadcaster = session.read().broadcaster.clone();
    // Take the summary's inputs under one short guard, then release it: the
    // worker below must not hold the session while it summarises. Both the
    // queue and every command handler need that lock, and the summary can take
    // minutes on a long conversation.
    let job = session.read().compaction_job();
    let spawn = std::thread::Builder::new()
        .name("manual-compaction".to_string())
        .spawn(move || {
            let _background = background;
            struct ResetOnDrop(Arc<std::sync::atomic::AtomicBool>);
            impl Drop for ResetOnDrop {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _reset = ResetOnDrop(in_progress.clone());
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                job.run(&instructions, worker_operation_id.clone())
            }));
            match result {
                Ok(Ok(result))
                    if result.get("checkpointId").is_none()
                        || result.get("reused").and_then(serde_json::Value::as_bool)
                            == Some(true) =>
                {
                    in_progress.store(false, Ordering::Release);
                    // Session scope, like every other manual-compaction frame
                    // (`ServerSession::broadcast_compaction_event`): a manual
                    // compaction only ever starts between runs, and the
                    // broadcaster still holds the settled run whose journal
                    // compaction already retired. Stamping this terminal with
                    // that run made the append permanently impossible, and the
                    // refusal drops the frame before any subscriber sees it —
                    // the client's "compacting" divider then never settles.
                    broadcaster.broadcast_session(SseEvent::new(
                        "compaction_unchanged",
                        serde_json::json!({
                            "operation_id": worker_operation_id,
                            "trigger": "manual",
                            "phase": "standalone",
                            "already_compacted": result
                                .get("alreadyCompacted")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false),
                            "reused": result.get("reused").and_then(serde_json::Value::as_bool).unwrap_or(false),
                            "checkpoint_id": result.get("checkpointId"),
                            "source_operation_id": result.get("sourceOperationId"),
                            "summary_outcome": result.get("summaryOutcome"),
                            "algorithm_version": result.get("algorithmVersion"),
                            "tokens_before": result
                                .get("tokensBefore")
                                .and_then(serde_json::Value::as_i64)
                                .unwrap_or(0),
                        }),
                    ));
                }
                Ok(Ok(_)) | Ok(Err(_)) => {}
                Err(_) => {
                    in_progress.store(false, Ordering::Release);
                    // Session scope for the same reason as the unchanged
                    // terminal above: a run-stamped append to the retired run
                    // would be refused and the frame dropped.
                    broadcaster.broadcast_session(SseEvent::new(
                        "compaction_failed",
                        serde_json::json!({
                            "operation_id": worker_operation_id,
                            "trigger": "manual",
                            "phase": "standalone",
                            "error": "context compaction worker panicked",
                        }),
                    ));
                }
            }
            // The fence is open: whatever was written into the queue while the
            // summary owned the transcript has been waiting exactly for this
            // moment. Nothing can start it here — this is a plain thread with
            // no tokio context — so hand the session's scheduler a turn.
            drop(_reset);
            worker_session.read().wake_scheduler_after_compaction();
        });
    if let Err(error) = spawn {
        let sess = session.read();
        sess.compaction_in_progress.store(false, Ordering::Release);
        *sess.compaction_request.lock() = None;
        // A prompt written in the microseconds this took may have queued itself
        // behind the fence that never closed around any work. Opening it is the
        // same hand-off the worker's own end does.
        sess.wake_scheduler_after_compaction();
        return RpcResponse::build_fail(
            id,
            "compact",
            &format!("failed to start context compaction: {error}"),
        );
    }

    RpcResponse::ok(
        id,
        "compact",
        serde_json::json!({
            "accepted": true,
            "operationId": operation_id,
        }),
    )
}

pub(crate) fn handle_set_auto_compaction(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let enabled = cmd.enabled;
    session.write().set_auto_compaction(enabled);
    let sess = session.read();
    sess.broadcaster.broadcast(SseEvent::new(
        "auto_compaction_changed",
        serde_json::json!({"enabled": enabled}),
    ));
    RpcResponse::ok(id, "set_auto_compaction", serde_json::json!({}))
}

pub(crate) fn handle_set_auto_retry(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    session.write().set_auto_retry(cmd.enabled);
    RpcResponse::ok(id, "set_auto_retry", serde_json::json!({}))
}

pub(crate) fn handle_set_context_files(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    session.write().no_context_files = !cmd.enabled;
    RpcResponse::ok(id, "set_context_files", serde_json::json!({}))
}

/// Whether the reader's client draws `futureos-choice` cards.
///
/// A client preference, not a session one: the host reads it from `app.db` and
/// pushes it before every run, so a toggle reaches the next turn of every
/// conversation without a restart. Off by default — a session whose client never
/// says anything gets no choice-card section in its prompt.
pub(crate) fn handle_set_choice_cards(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let enabled = cmd.enabled;
    session.write().choice_cards = enabled;
    // Rebuilding here would cost a context/memory reload for a flag that only
    // feeds the prompt; the run boundary rebuilds it before the request anyway
    // (`build_prompt` reads the session value). `reload_config` remains the
    // explicit way to read the new value in the live loop.
    RpcResponse::ok(
        id,
        "set_choice_cards",
        serde_json::json!({ "enabled": enabled }),
    )
}

pub(crate) fn handle_set_system_prompt(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    session.write().set_system_prompt(&cmd.system_prompt);
    RpcResponse::ok(id, "set_system_prompt", serde_json::json!({}))
}

pub(crate) fn handle_set_tools(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let tools = cmd.tools.clone();
    session.write().set_tools(&tools);
    let sess = session.read();
    sess.broadcaster.broadcast(SseEvent::new(
        "tools_changed",
        serde_json::json!({"tools": tools}),
    ));
    RpcResponse::ok(id, "set_tools", serde_json::json!({"tools": tools}))
}

pub(crate) fn handle_disable_tools(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    id: &str,
) -> String {
    session.write().disable_tools();
    let sess = session.read();
    sess.broadcaster.broadcast(SseEvent::new(
        "tools_changed",
        serde_json::json!({"tools": serde_json::Value::Array(vec![])}),
    ));
    RpcResponse::ok(id, "disable_tools", serde_json::json!({}))
}

pub(crate) fn handle_disable_builtin_tools(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    id: &str,
) -> String {
    session.write().disable_builtin_tools();
    RpcResponse::ok(id, "disable_builtin_tools", serde_json::json!({}))
}

pub(crate) fn handle_append_system_prompt(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    session.write().set_append_system_prompt(&cmd.system_prompt);
    let sess = session.read();
    // Echo the stored value back so a caller can confirm what took effect
    // without a second round trip.
    RpcResponse::ok(
        id,
        "append_system_prompt",
        serde_json::json!({"appendSystemPrompt": sess.append_system_prompt}),
    )
}

pub(crate) fn handle_set_ephemeral(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    if let Err(error) = session.write().set_ephemeral(cmd.ephemeral) {
        return RpcResponse::build_fail(id, "set_ephemeral", &error.to_string());
    }
    RpcResponse::ok(
        id,
        "set_ephemeral",
        serde_json::json!({"ephemeral": cmd.ephemeral}),
    )
}

pub(crate) fn handle_shell(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let timeout = if cmd.shell_timeout_ms == 0 {
        future_rpc::command_policy::SHELL_EXECUTION_TIMEOUT
    } else {
        std::time::Duration::from_millis(cmd.shell_timeout_ms).clamp(
            std::time::Duration::from_secs(5),
            std::time::Duration::from_secs(30 * 60),
        )
    };
    // The generation is read *before* this command asks admission, and that
    // order is the whole point: a stop advances the generation once and then
    // waits for admitted work to settle, so a shell that read it afterwards
    // would run to its own timeout with nothing left to cancel it. That is a
    // stop that fails with "deadline exceeded during admitted commands" while a
    // 30-second shell is still running (measured on a loaded macOS runner:
    // admission is counted when the RPC is accepted, `spawn_blocking` and this
    // handler then run some time later).
    let (cwd, cancellation, generation, work) = {
        let sess = session.read();
        (
            sess.cwd.clone(),
            sess.shell_cancel_generation.clone(),
            sess.shell_cancel_generation
                .load(std::sync::atomic::Ordering::SeqCst),
            sess.service_work.clone(),
        )
    };
    // Registering here, rather than relying on the admission the dispatcher
    // already took, is what covers that window: a shell that got through
    // admission before the stop is refused before a process exists, while one
    // that read the generation before the stop is cancelled by the advance. No
    // ordering of the two leaves a shell running with nothing to stop it.
    let _admitted = match work.enter() {
        Ok(guard) => guard,
        Err(error) => {
            return RpcResponse::build_fail_code(
                id,
                "shell",
                "agent_stopping",
                &error.to_string(),
                serde_json::json!({"retryable": false}),
            )
        }
    };
    let result =
        ServerSession::execute_shell_at(&cwd, &cmd.command, timeout, &cancellation, generation);
    match result {
        Ok(r) => RpcResponse::ok(id, "shell", r),
        Err(e) => RpcResponse::build_fail(id, "shell", &e.to_string()),
    }
}

pub(crate) fn handle_set_cwd(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    // Trim trailing whitespace / separators so the saved cwd is
    // always a clean directory path — "project/ " produces a
    // phantom workspace name (" ") on import.
    let cwd: String = crate::utils::normalize_cwd(&cmd.cwd);
    let (session_manager, session_id, persistence) = {
        let mut sess = session.write();
        sess.set_cwd(&cwd);
        (
            sess.session_manager.clone(),
            sess.session_id.clone(),
            sess.persistence.clone(),
        )
    };
    // Persist to session JSONL so the cwd survives restarts.
    if !matches!(session_manager.contains(&session_id), Ok(false)) {
        if let Err(error) = persistence.update_info("cwd", serde_json::Value::String(cwd.clone())) {
            tracing::error!("Failed to persist cwd: {error:#}");
        }
    }
    let broadcaster = {
        let sess = session.read();
        sess.broadcaster.clone()
    };
    broadcaster.broadcast(SseEvent::new(
        "cwd_changed",
        serde_json::json!({"cwd": cwd}),
    ));
    RpcResponse::ok(id, "set_cwd", serde_json::json!({"cwd": cwd}))
}

pub(crate) fn handle_add_session_rule(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    // Same-run "allow in this workspace/chat": message = path glob,
    // mode = access ("read"|"write"). The GUI calls this alongside
    // writing the rule file so the rule takes effect this run too.
    session.read().add_session_rule(&cmd.message, &cmd.mode);
    RpcResponse::ok(id, "add_session_rule", serde_json::json!({}))
}

pub(crate) fn handle_set_sandbox_policy(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let Some(mut policy) = cmd.sandbox_policy.clone() else {
        return RpcResponse::build_fail(id, "set_sandbox_policy", "missing sandbox_policy payload");
    };
    let probe = match crate::sandbox::platform_sandbox_probe_product() {
        Ok(probe) => probe,
        Err(error) if policy.tier.as_str() == "sandbox" => {
            return RpcResponse::build_fail(
                id,
                "set_sandbox_policy",
                &format!("Sandbox availability could not be determined: {error}"),
            );
        }
        Err(_) => crate::sandbox::SandboxProbeResult {
            available: false,
            code: "probe_failed".to_string(),
            backend: "none".to_string(),
            path: None,
            version: None,
            capabilities: None,
        },
    };
    let configured_mode = policy.mode().to_string();
    let account_fallback = policy.model_reviewer && crate::system_one::endpoint().is_none();
    policy = crate::approval_review::account_sandbox_policy(policy, !account_fallback);
    let requested_tier = policy.tier.as_str().to_string();
    let fallback = requested_tier == "sandbox" && !probe.available;
    if fallback {
        policy.tier = crate::sandbox::SandboxTier::Manual;
        policy.model_reviewer = false;
    }
    let tier = policy.tier.as_str().to_string();
    let effective_mode = policy.mode().to_string();
    let reviewer = policy.model_reviewer;
    let summary = serde_json::json!({
        "tier": tier,
        "configuredMode": configured_mode,
        "effectiveMode": effective_mode,
        "reviewer": if reviewer { "model" } else { "user" },
        "requestedTier": requested_tier,
        "sandboxAvailable": probe.available,
        "sandboxCode": probe.code,
        "sandboxBackend": probe.backend,
        "fallback": if fallback { Some("manual") } else if account_fallback { Some("sandbox") } else { None },
    });
    let mut sess = session.write();
    if let Err(e) = crate::rpc::council::save_access(&sess, &sess.permission_level, Some(&policy)) {
        return RpcResponse::build_fail(id, "set_sandbox_policy", &e.to_string());
    }
    sess.set_sandbox_policy(policy);
    let sess = parking_lot::RwLockWriteGuard::downgrade(sess);
    sess.broadcaster.broadcast(SseEvent::new(
        "sandbox_policy_changed",
        serde_json::json!({
            "tier": tier,
            "mode": effective_mode,
            "configuredMode": configured_mode,
            "reviewer": if reviewer { "model" } else { "user" }
        }),
    ));
    RpcResponse::ok(id, "set_sandbox_policy", summary)
}

pub(crate) fn handle_set_permission_level(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let valid = ["all", "workspace", "none"];
    if !valid.contains(&cmd.level.as_str()) {
        return RpcResponse::build_fail(
            id,
            "set_permission_level",
            &format!("invalid level: {}. valid: all, workspace, none", cmd.level),
        );
    }
    let mut sess = session.write();
    if let Err(e) =
        crate::rpc::council::save_access(&sess, &cmd.level, sess.sandbox_policy.as_ref())
    {
        return RpcResponse::build_fail(id, "set_permission_level", &e.to_string());
    }
    sess.set_permission_level(&cmd.level);
    let sess = parking_lot::RwLockWriteGuard::downgrade(sess);
    sess.broadcaster.broadcast(SseEvent::new(
        "permission_level_changed",
        serde_json::json!({"level": cmd.level}),
    ));
    RpcResponse::ok(
        id,
        "set_permission_level",
        serde_json::json!({"permissionLevel": cmd.level}),
    )
}

pub(crate) fn handle_set_session_name(
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let (session_manager, session_id, persistence, previous_name) = {
        let mut sess = session.write();
        let previous_name = sess.session_name.clone();
        sess.set_session_name(&cmd.name);
        (
            sess.session_manager.clone(),
            sess.session_id.clone(),
            sess.persistence.clone(),
            previous_name,
        )
    };
    // Update session_info in the same order as run persistence. A session with
    // no persisted row carries its name in memory alone (the Agent titles it
    // from its first message), so there is nothing to write and nothing that
    // can fail.
    if !matches!(session_manager.contains(&session_id), Ok(false)) {
        if let Err(error) =
            persistence.update_info("session_name", serde_json::Value::String(cmd.name.clone()))
        {
            tracing::error!("Failed to persist session name: {error:#}");
            // The name lives in two places: this process's memory and the
            // on-disk session_info. Reporting success when only the memory took
            // the write is what let a rename revert minutes later — every other
            // reader (a cold load after the session is evicted, `get_state`,
            // the host's discovery pass) reads the disk, so the new name
            // survived only until something re-read it, and then the old one
            // came back. Put memory back to what the disk holds and report the
            // failure, so the caller keeps the name it already had instead of
            // publishing one that cannot last.
            session.write().set_session_name(&previous_name);
            return RpcResponse::build_fail(
                id,
                "set_session_name",
                &format!("session name could not be persisted: {error:#}"),
            );
        }
    }
    let broadcaster = {
        let sess = session.read();
        sess.broadcaster.clone()
    };
    broadcaster.broadcast(SseEvent::new(
        "session_name_changed",
        serde_json::json!({"name": cmd.name}),
    ));
    RpcResponse::ok(id, "set_session_name", serde_json::json!({}))
}

/// `set_parent_session` — record (or clear, with an empty id) the session's
/// parent for lineage. The parent is metadata only: unlike `fork`, the parent's
/// history is never copied into this session.
pub(crate) fn handle_set_parent_session(
    state: &AppState,
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    cmd: &RpcCommand,
    id: &str,
) -> String {
    let parent = cmd.parent_session.trim().to_string();
    let session_id = session.read().session_id.clone();
    if !parent.is_empty() && parent == session_id {
        return RpcResponse::build_fail(
            id,
            "set_parent_session",
            "a session cannot be its own parent",
        );
    }
    // An empty id detaches, which is how a user deliberately moves a session out
    // of a lineage, so it is never refused.
    if !parent.is_empty() {
        // A parent may be a live session that has no entries yet, so check the
        // in-memory map before the session store.
        let known = state.sessions.read().contains_key(&parent)
            || state.session_manager.contains(&parent).unwrap_or(false);
        if !known {
            return RpcResponse::build_fail(
                id,
                "set_parent_session",
                &format!("parent session not found: {parent}"),
            );
        }
        // Same lineage limit as `new_session`: the parent must be a root. This
        // is the check that makes an agent-spawned chain stop after one jump.
        if let Some(error) = super::session_lifecycle::reject_deep_parent(state, &parent) {
            return RpcResponse::build_fail(id, "set_parent_session", &error);
        }
    }
    let (session_manager, persistence) = {
        let sess = session.read();
        (sess.session_manager.clone(), sess.persistence.clone())
    };
    session.write().parent_session_id = parent.clone();
    // Persist to the session record so both `list_sessions` and the next run's
    // session_info rewrite (which re-reads the parent from disk) see it.
    if !matches!(session_manager.contains(&session_id), Ok(false)) {
        if let Err(error) = persistence.update_info(
            "parent_session_id",
            serde_json::Value::String(parent.clone()),
        ) {
            tracing::error!("Failed to persist parent session: {error:#}");
        }
    }
    RpcResponse::ok(
        id,
        "set_parent_session",
        serde_json::json!({"parentSessionId": parent}),
    )
}

pub(crate) fn cmd_reload_config(
    state: &AppState,
    session: &Arc<parking_lot::RwLock<ServerSession>>,
    id: &str,
) -> String {
    let sess = session.read();
    let mut r#loop = match sess.agent_loop.try_write() {
        Ok(loop_) => loop_,
        Err(_) => {
            return RpcResponse::build_fail(
                id,
                "reload_config",
                "agent is busy, retry in a moment",
            );
        }
    };
    // An explicit reload bypasses the skills cache and uses the same prompt
    // builder as a run, preserving memory, model and environment guidelines.
    crate::skills::invalidate_skills_cache();
    let skills = crate::skills::discover_skills_cached(&crate::skills::global_skill_dirs());
    let skill_names: Vec<String> = skills.iter().map(|s| s.name.clone()).collect();
    let (new_prompt, context_files) = sess.build_system_prompt(
        &sess.cwd,
        r#loop.tools.clone(),
        &sess.model,
        &sess.thinking_level,
        sess.no_context_files,
    );
    *state.welcome_skills.write() = skill_names.clone();
    r#loop.system_prompt = new_prompt.clone();
    r#loop.config.system_prompt = new_prompt;
    drop(r#loop);

    // Broadcast the actual selected names, never the file contents.
    sess.broadcaster.broadcast(SseEvent::new(
        "config_reloaded",
        serde_json::json!({
            "skills": skill_names,
            "contextFiles": context_files,
        }),
    ));

    RpcResponse::ok(
        id,
        "reload_config",
        serde_json::json!({
            "skills": skill_names,
            "contextFiles": context_files,
        }),
    )
}
