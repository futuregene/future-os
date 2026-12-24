//! Sessionless provider / auth / model-registry command handlers.

use crate::llm::codex;
use crate::models::{CliAdapter, CliAdapterExt, Model};
use crate::rpc::{AppState, RpcCommand, RpcResponse};
use future_rpc::payloads_ext::{SkillCandidatePayload, SuggestSkillPayload};

/// Keep status reads and disable responsive while a CLI is slow. Only the
/// generation which started a check may publish its models.
pub(crate) fn cli_adapter(state: &AppState, id: &str, cmd: &RpcCommand) -> String {
    cli_adapter_with(state, id, cmd, |adapter| {
        // This handler runs on a blocking RPC worker. No registry or provider
        // lock spans the compatibility probe.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map(|runtime| runtime.block_on(adapter.discover()))
    })
}

pub(super) fn cli_adapter_with(
    state: &AppState,
    id: &str,
    cmd: &RpcCommand,
    discover: impl FnOnce(CliAdapter) -> std::io::Result<(codex::Status, Vec<Model>)>,
) -> String {
    use crate::config::providers::patch_adapter_setting;
    let command = cmd.cmd_type.as_str();
    let (adapter, switch, models_key) = match command {
        "codex_adapter" => (
            CliAdapter::Codex,
            "codexAdapterEnabled",
            "codexAdapterModels",
        ),
        "agy_adapter" => (CliAdapter::Agy, "agyAdapterEnabled", "agyAdapterModels"),
        "opencode_adapter" => (
            CliAdapter::OpenCode,
            "opencodeAdapterEnabled",
            "opencodeAdapterModels",
        ),
        _ => return RpcResponse::build_fail(id, command, "invalid CLI adapter"),
    };
    let action = cmd.message.as_str();
    let control = &state.control_plane;
    let mut status = control.adapter(adapter).lock();
    let reply =
        |s: &codex::Status| RpcResponse::ok(id, command, s.payload(&state.model_registry.read()));
    let publish =
        || control.publish_provider_config_changed(adapter.provider(), command, false, true);
    // Proto repeated fields also arrive as Some([]) for actions without IDs.
    let ids = cmd
        .enabled_models
        .as_deref()
        .filter(|ids| action == "set_models" || !ids.is_empty());
    if let Err(error) = adapter.validate(action, ids) {
        return RpcResponse::build_fail(id, command, &error);
    }
    match action {
        "status" => return reply(&status),
        "recheck" if !status.enabled => return reply(&status),
        "enable" | "recheck" if status.state == "checking" => return reply(&status),
        "set_models" | "all_models" => {
            if let Err(error) =
                patch_adapter_setting(models_key, ids.map(|ids| serde_json::json!(ids)))
            {
                return RpcResponse::build_fail(id, command, &error);
            }
            if adapter == CliAdapter::Agy {
                crate::llm::agy::reset();
            }
            status.selection = ids.map(<[String]>::to_vec);
            status.apply_selection(adapter, &mut state.model_registry.write());
            publish();
            return reply(&status);
        }
        "enable" | "disable" => {
            if let Err(error) = patch_adapter_setting(switch, Some((action == "enable").into())) {
                return RpcResponse::build_fail(id, command, &error);
            }
        }
        "recheck" => (),
        _ => return RpcResponse::build_fail(id, command, "invalid CLI adapter action"),
    }
    let generation = status.generation.wrapping_add(1);
    if action == "disable" {
        let selection = status.selection.take();
        *status = codex::Status::default();
        status.generation = generation;
        status.selection = selection;
        state
            .model_registry
            .write()
            .replace_cli_models(adapter, vec![]);
        if adapter == CliAdapter::Codex {
            codex::reset_runtime();
        } else if adapter == CliAdapter::OpenCode {
            crate::llm::opencode::reset_runtime();
        } else if adapter == CliAdapter::Agy {
            crate::llm::agy::reset();
        }
        publish();
        return reply(&status);
    }
    // A catalogue refresh is not a runtime reset. Keep the previous snapshot
    // selectable until install swaps it under the registry write lock. Leases
    // still validate the CLI, configuration and account on every checkout.
    status.generation = generation;
    status.enabled = true;
    status.state = "checking";
    drop(status);
    let result = discover(adapter);
    let mut status = control.adapter(adapter).lock();
    if status.generation == generation {
        let (mut checked, models) =
            result.unwrap_or_else(|_| (codex::Status::checked("failed", None), vec![]));
        if adapter == CliAdapter::Agy {
            // Recheck can follow an account switch. Retire idle leases without
            // interrupting any inference that already owns a transport.
            crate::llm::agy::reset();
        }
        checked.generation = generation;
        // A selection made during this check applies to both snapshots.
        checked.selection = status.selection.take();
        checked.install(adapter, &mut state.model_registry.write(), models);
        *status = checked;
        publish();
    }
    reply(&status)
}

/// Serializes provider snapshots with config mutations through the registry
/// refresh. The lower config lock protects file RMWs; this command-level lock
/// additionally prevents readers from observing committed files before the
/// matching in-memory registry revision has landed.
pub(crate) fn handle_reload_auth(state: &AppState, id: &str) -> String {
    let _provider_guard = state
        .control_plane
        .provider_command_lock
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    // Rebuild the shared model registry FIRST so runtime-added/
    // removed providers and models.json edits become visible to every
    // session 鈥?set_model now resolves against this cache instead of
    // constructing a fresh Registry per call.
    refresh_authoritative_provider_state(state);
    let revision = state
        .control_plane
        .publish_provider_config_changed("*", "reload", true, true);
    RpcResponse::ok(
        id,
        "reload_auth",
        serde_json::json!({ "revision": revision }),
    )
}

pub(crate) fn handle_sync_future_models(state: &AppState, id: &str) -> String {
    let _provider_guard = state
        .control_plane
        .provider_command_lock
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    // Synchronously fetch the Future provider's models (warming the cache),
    // then rebuild the registry against that warm cache so the very next
    // `list_models` returns a complete list. Unlike `reload_auth`, this blocks
    // on the network fetch; the GUI uses it for onboarding, manual refresh, and
    // its low-frequency maintenance schedule, never on a hot request path.
    let synced = crate::models::sync_future_models_cache();
    refresh_authoritative_provider_state(state);
    // Report only the Future catalogue just synchronized. `all_models()` also
    // includes every built-in and configured third-party provider, which makes
    // the settings success message claim thousands of Future models.
    let model_count = crate::models::cached_model_count();
    let revision =
        state
            .control_plane
            .publish_provider_config_changed("future", "models_synced", false, true);
    RpcResponse::ok(
        id,
        "sync_future_models",
        serde_json::json!({ "synced": synced, "modelCount": model_count, "revision": revision }),
    )
}

pub(crate) fn handle_request_future_models_refresh(id: &str) -> String {
    // Non-blocking counterpart of `handle_sync_future_models`, for callers that
    // only want the catalogue to catch up (a model picker opening) and must not
    // wait on the platform: this asks the models layer to start the background
    // fetch the registry build uses 鈥?same backoff, same single-flight slot 鈥?    // and answers at once. When that fetch lands, the sync callback installed by
    // the service rebuilds the registry and publishes `provider_config_changed`,
    // so the picker refreshes from the event instead of from this response.
    let requested = crate::models::request_future_models_refresh();
    RpcResponse::ok(
        id,
        "request_future_models_refresh",
        serde_json::json!({ "requested": requested }),
    )
}

pub(crate) fn handle_set_default_model(state: &AppState, cmd: &RpcCommand, id: &str) -> String {
    // Persist the onboarding model-picker's choice as the global default model
    // (settings.json `defaultModel`). Sessionless: it's a process-wide setting,
    // not tied to any one session. Rebuild the registry afterwards so the next
    // `list_models` reflects the new `isDefault` immediately.
    let model_id = cmd.model_id.trim().to_string();
    if model_id.is_empty() {
        return RpcResponse::build_fail(id, "set_default_model", "model_id is empty");
    }
    let exists = state
        .model_registry
        .read()
        .all_models()
        .iter()
        .any(|m| m.matches_reference(&model_id));
    if !exists {
        return RpcResponse::build_fail(
            id,
            "set_default_model",
            &format!("model `{model_id}` is not in the catalog"),
        );
    }
    if let Err(error) =
        crate::config::providers::update_settings(|s| s.default_model.clone_from(&model_id))
    {
        return RpcResponse::build_fail(id, "set_default_model", &error);
    }
    state.model_registry.write().reload();
    RpcResponse::ok(
        id,
        "set_default_model",
        serde_json::json!({ "defaultModel": model_id }),
    )
}

pub(crate) fn get_agent_info_response(state: &AppState, id: &str) -> String {
    let skills_count =
        crate::skills::discover_skills_cached(&crate::skills::global_skill_dirs()).len();
    let mut data = serde_json::json!({
        "version": crate::utils::VERSION,
        "agentInstanceId": state.agent_instance_id,
        "skillsCount": skills_count,
    });
    // The running binary's build identity, so a client can check whether this
    // process is the commit it is reading rather than trusting a version string
    // that may carry no commit at all.
    if let (Some(object), Some(identity)) = (
        data.as_object_mut(),
        crate::utils::build_identity_json().as_object().cloned(),
    ) {
        object.extend(identity);
    }
    RpcResponse::ok(id, "get_agent_info", data)
}

/// A business-RPC readiness check that cannot wait on skill discovery. Login
/// and process supervision only need the running Agent's identity and version.
pub(crate) fn get_agent_readiness_response(state: &AppState, id: &str) -> String {
    RpcResponse::ok(
        id,
        "get_agent_readiness",
        serde_json::json!({
            "version": crate::utils::VERSION,
            "agentInstanceId": state.agent_instance_id,
            "protocolVersion": future_rpc::connection::AGENT_PROTOCOL_VERSION,
            "dataRootId": state.data_root_id,
            "storageSchemaVersion": crate::session::database::CURRENT_SCHEMA_VERSION,
        }),
    )
}

/// The thinking level a conversation starts at on a model, given the levels a
/// client may offer (the implicit `default` first).
///
/// The Future catalogue may name a starting level (`xhigh` on kimi-k3.1-pro);
/// it wins when the model offers it. Anything else — no declaration, or a
/// level the model does not accept — is the implicit `default`, which sends no
/// thinking parameter at all.
pub(crate) fn starting_thinking_level(declared: Option<&str>, allowed: &[String]) -> String {
    crate::llm::schema::clamp_thinking_level(
        declared.unwrap_or(crate::rpc::session::DEFAULT_THINKING_LEVEL),
        allowed,
    )
}

pub(crate) fn list_models_response(
    id: &str,
    registry: &crate::models::Registry,
    include_builtin_providers: bool,
) -> String {
    // Always return all available models.  Scoping / defaults are client-side.
    // Builtin catalog models are only listed when they are credential-reachable
    // (an API key inline or in auth.json) 鈥?otherwise the picker would drown
    // under ~900 unusable entries.  Models the user explicitly configured in
    // models.json are always listed: they are intentional even when keyless
    // (e.g. a local Ollama-style endpoint that needs no key at all).
    //
    // The text-output filter runs FIRST because the availability check is by
    // far the most expensive test here: it resolves one `provider/id` against
    // the whole catalog for every candidate, and only ~50 of the ~3.8k built-in
    // models declare `text` output. Filtering on `output` (a small Vec we
    // already own) first drops ~99% of those resolutions. Both predicates are
    // pure reads and the conjunction is order-independent, so this is the same
    // set, only cheaper.
    let mut models: Vec<crate::models::Model> = registry
        .all_models()
        .into_iter()
        .filter(|model| model.output.iter().any(|o| o == "text"))
        // A platform-withdrawn model (`hide`) is neither listed nor offered;
        // it stays resolvable so an open conversation can still finish.
        .filter(|model| !model.hide)
        .filter(|model| {
            registry.is_user_defined(model)
                || registry.is_model_available(&format!("{}/{}", model.provider, model.id))
        })
        .collect();

    models.sort_by(|left, right| {
        left.provider.cmp(&right.provider).then_with(|| {
            // The Future catalogue's order is the platform's own: it is the
            // order the account was configured with, so it must survive to the
            // clients (a catalogue that lists the flagship first reads that way
            // in the picker). Every other provider stays alphabetical — those
            // lists are merged from several builtin catalogues and their
            // arrival order is not something anyone chose.
            if left.provider == "future" {
                std::cmp::Ordering::Equal
            } else {
                left.name
                    .cmp(&right.name)
                    .then_with(|| left.id.cmp(&right.id))
            }
        })
    });
    models.dedup_by(|left, right| left.id == right.id && left.provider == right.provider);

    // Use the same default-model resolution as cmd_new_session so the list
    // and actual session creation agree on which model is the default.
    let effective_default = crate::models::get_default_model_with(registry)
        .or_else(|| models.first().map(|m| format!("{}/{}", m.provider, m.id)))
        .unwrap_or_default();

    // The model this account starts on leads the list. Clients render the rows
    // in the order they arrive, and "the default is the first row" is the one
    // place a backend setting becomes visible without opening anything else.
    if let Some(index) = models
        .iter()
        .position(|m| format!("{}/{}", m.provider, m.id) == effective_default)
    {
        let default_model = models.remove(index);
        models.insert(0, default_model);
    }

    // The default model as *the platform* declares it (explicit `default: true`,
    // else its first recommended entry). Distinct from `isDefault`, which is the
    // agent's effective default for this account (a saved user choice wins).
    let platform_default = crate::models::platform_default_model_id();

    let payload_models: Vec<serde_json::Value> = models
        .into_iter()
        .map(|model| {
            let id = model.id.clone();
            let qualified_id = format!("{}/{}", model.provider, id);
            let label = if model.name.is_empty() {
                id.clone()
            } else {
                model.name.clone()
            };
            // The effective list clients may offer: the implicit `default` first,
            // then the model's declared wire values. Always non-empty.
            let thinking_levels = model.allowed_thinking_levels();
            // The level a conversation starts at for this model, already clamped
            // to that list. A catalogue-declared starting level (`xhigh` on
            // kimi-k3.1-pro) wins over the implicit `default`; a value the model
            // does not offer clamps back to `default`, so the picker never offers
            // a level the request would be rejected for.
            let default_thinking_level =
                starting_thinking_level(model.default_thinking_level.as_deref(), &thinking_levels);
            // Mirrors the runtime gate: only models that receive audio/video as
            // inline blocks advertise support; every other catalogue model keeps
            // the attachment path manifest.
            let media = model.input_modalities();
            serde_json::json!({
                "id": id.clone(),
                "label": label,
                "provider": model.provider.clone(),
                "supportsImages": media.image,
                "supportsAudio": media.audio,
                "supportsVideo": media.video,
                "thinkingLevel": default_thinking_level.clone(),
                "thinkingLevels": thinking_levels,
                "defaultThinkingLevel": default_thinking_level,
                "reasoning": model.reasoning,
                "contextWindow": model.context_window,
                "maxTokens": crate::models::effective_max_tokens(&model),
                "isDefault": qualified_id == effective_default,
                "recommendedDefault": model.provider == "future"
                    && platform_default.as_deref() == Some(id.as_str()),
                "description": model.description,
                "descriptionEn": model.description_en,
                "recommended": model.recommended,
                "requiresSubscription": model.requires_subscription,
            })
        })
        .collect();

    let mut payload = serde_json::json!({
        "models": payload_models,
        "defaultModel": effective_default,
        "isScoped": false,
        "catalogueFetchedAt": crate::models::future_catalogue_fetched_at(),
    });
    if include_builtin_providers {
        // Catalog summaries so clients (GUI Providers page) can fetch the
        // built-in catalog at runtime instead of compiling agent source in.
        payload["builtinProviders"] = serde_json::to_value(registry.builtin_provider_summaries())
            .unwrap_or_else(|_| serde_json::json!({}));
    }
    RpcResponse::ok(id, "list_models", payload)
}

pub(crate) fn list_providers_response(state: &AppState, id: &str) -> String {
    let _provider_guard = state
        .control_plane
        .provider_command_lock
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    match provider_view(state) {
        Ok(view) => RpcResponse::ok(id, "list_providers", view),
        Err(error) => RpcResponse::build_fail(id, "list_providers", &error),
    }
}

fn provider_view(state: &AppState) -> Result<serde_json::Value, String> {
    let (models, auth) = crate::config::providers::read_provider_documents()?;
    let models = serde_json::Value::Object(models);
    let auth = serde_json::Value::Object(auth);
    let provider_entries = models
        .get("providers")
        .and_then(serde_json::Value::as_object);
    let has_key = |provider: &str| {
        auth.get(provider)
            .and_then(|entry| entry.get("key"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|key| !key.trim().is_empty())
    };
    let is_override_only = |config: &serde_json::Value| {
        let has_text = |field: &str| {
            config
                .get(field)
                .and_then(serde_json::Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        };
        let has_models = config
            .get("models")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| !items.is_empty());
        !has_text("name") && !has_text("api") && !has_models
    };

    let custom_ids: std::collections::HashSet<&str> = provider_entries
        .into_iter()
        .flat_map(|providers| providers.iter())
        .filter(|(_, config)| !is_override_only(config))
        .map(|(provider_id, _)| provider_id.as_str())
        .collect();

    let registry = state.model_registry.read();
    let mut builtin = vec![serde_json::json!({
        "id": "future",
        "name": "Future",
        "baseUrl": crate::models::display_base_url_from_auth(&auth),
        "hasApiKey": has_key("future"),
        "modelCount": crate::models::cached_model_count(),
        "requiresBaseUrl": false,
    })];
    for (provider_id, summary) in registry.builtin_provider_summaries() {
        if custom_ids.contains(provider_id.as_str()) {
            continue;
        }
        let override_url = provider_entries
            .and_then(|providers| providers.get(&provider_id))
            .and_then(|config| config.get("baseUrl"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        builtin.push(serde_json::json!({
            "id": provider_id,
            "name": summary.name,
            "baseUrl": override_url.unwrap_or(&summary.base_url),
            "hasApiKey": has_key(&provider_id),
            "modelCount": summary.model_count,
            "requiresBaseUrl": summary.base_url.contains("YOUR_RESOURCE"),
        }));
    }

    let mut custom = provider_entries
        .into_iter()
        .flat_map(|providers| providers.iter())
        .filter(|(provider_id, config)| provider_id.as_str() != "future" && !is_override_only(config))
        .map(|(provider_id, config)| {
            let name = config
                .get("name")
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(provider_id);
            let provider_models = config
                .get("models")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|model| {
                    let model_id = model.get("id")?.as_str()?;
                    let model_name = model
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or(model_id);
                    let supports_images = model
                        .get("modalities")
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("image")));
                    let supports_audio = model
                        .get("modalities")
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("audio")));
                    let supports_video = model
                        .get("modalities")
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("video")));
                    let cost = model.get("cost").and_then(serde_json::Value::as_object);
                    let price = |field: &str| {
                        cost.and_then(|cost| cost.get(field))
                            .and_then(serde_json::Value::as_f64)
                            .unwrap_or(0.0)
                    };
                    // The declaration the editor should show: the model-level
                    // list when it has one, else the provider-level list it
                    // inherits. Raw wire values (never default-prefixed); the
                    // key is omitted when neither level declares anything.
                    let thinking_levels = model
                        .get("thinkingLevels")
                        .or_else(|| config.get("thinkingLevels"))
                        .and_then(serde_json::Value::as_array)
                        .map(|levels| {
                            levels
                                .iter()
                                .filter_map(serde_json::Value::as_str)
                                .map(str::to_string)
                                .collect::<Vec<_>>()
                        });
                    let mut entry = serde_json::json!({
                        "id": model_id,
                        "name": model_name,
                        "supportsImages": supports_images,
                        "supportsAudio": supports_audio,
                        "supportsVideo": supports_video,
                        "reasoning": model.get("reasoning").and_then(serde_json::Value::as_bool).unwrap_or(true),
                        "contextWindow": model.get("contextWindow").and_then(serde_json::Value::as_i64).unwrap_or(128_000),
                        "maxTokens": model.get("maxTokens").and_then(serde_json::Value::as_i64).unwrap_or(16_384),
                        "inputCost": price("input"),
                        "outputCost": price("output"),
                        "cacheReadCost": price("cache_read"),
                        "cacheWriteCost": price("cache_write"),
                    });
                    if let Some(levels) = thinking_levels {
                        if let Some(object) = entry.as_object_mut() {
                            object.insert("thinkingLevels".into(), serde_json::json!(levels));
                        }
                    }
                    Some(entry)
                })
                .collect::<Vec<_>>();
            serde_json::json!({
                "id": provider_id,
                "name": name,
                "api": config.get("api").and_then(serde_json::Value::as_str).unwrap_or_default(),
                "baseUrl": config.get("baseUrl").and_then(serde_json::Value::as_str).unwrap_or_default(),
                // The stored opt-out, so an editor opening this provider shows
                // the switch in the state the agent will actually use.
                "skipTlsVerify": config
                    .get("skipTlsVerify")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
                "hasApiKey": has_key(provider_id),
                "models": provider_models,
            })
        })
        .collect::<Vec<_>>();
    custom.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    Ok(serde_json::json!({ "builtin": builtin, "custom": custom }))
}

/// Rebuild the shared model registry so provider/models.json changes become
/// visible to every request, then reconcile only invalid session model
/// references. Provider settings themselves are request-time authority and are
/// never copied into sessions. Shared by `reload_auth` and config-write commands.
/// Callers hold the instance provider command lock and invoke this only after the durable
/// mutation succeeds; they publish `provider_config_changed` only after this
/// complete Registry revision is installed.
fn refresh_authoritative_provider_state(state: &AppState) {
    state.model_registry.write().reload();
    state.reconcile_provider_references();
}

/// Apply one auth.json mutation and refresh live state (see dispatch comment).
pub(crate) fn cmd_set_auth(state: &AppState, id: &str, cmd: &RpcCommand) -> String {
    let _provider_guard = state
        .control_plane
        .provider_command_lock
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let Some(mutation) = cmd.auth_update.as_ref() else {
        return RpcResponse::build_fail(id, "set_auth", "missing auth_update payload");
    };
    if mutation.provider.trim().is_empty() {
        return RpcResponse::build_fail(id, "set_auth", "auth_update.provider is empty");
    }
    let carries_change = mutation.key.is_some()
        || mutation.base_url.is_some()
        || mutation.clear_key
        || mutation.clear_base_url
        || mutation.remove_entry
        || mutation.remove_platform_base_url;
    if !carries_change {
        return RpcResponse::build_fail(id, "set_auth", "auth_update carries no change");
    }
    if let Err(error) = crate::config::providers::mutate_auth(mutation) {
        return RpcResponse::build_fail(id, "set_auth", &error);
    }
    refresh_authoritative_provider_state(state);
    let revision = state.control_plane.publish_provider_config_changed(
        &mutation.provider,
        "auth_updated",
        true,
        false,
    );
    RpcResponse::ok(
        id,
        "set_auth",
        serde_json::json!({ "provider": mutation.provider, "revision": revision }),
    )
}

/// Create/update a models.json provider (plus optional auth.json key) and
/// refresh live state (see dispatch comment).
pub(crate) fn cmd_upsert_provider(state: &AppState, id: &str, cmd: &RpcCommand) -> String {
    let _provider_guard = state
        .control_plane
        .provider_command_lock
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let Some(spec) = cmd.provider_config.as_ref() else {
        return RpcResponse::build_fail(id, "upsert_provider", "missing provider_config payload");
    };
    if spec.id.trim().is_empty() {
        return RpcResponse::build_fail(id, "upsert_provider", "provider_config.id is empty");
    }
    let carries_change = spec.name.is_some()
        || spec.api.is_some()
        || spec.base_url.is_some()
        || spec.clear_base_url
        || spec.replace_models
        || !spec.models.is_empty()
        || spec.api_key.is_some()
        || spec.clear_api_key;
    if !carries_change {
        return RpcResponse::build_fail(id, "upsert_provider", "provider_config carries no change");
    }
    // The agent is the authority on its own built-in catalog: reject any write
    // that would *define* a custom provider (name/api/models/key) under an id
    // that belongs to a built-in provider or the Future platform. Pure base-URL
    // overrides (no name/api/models/key) are still allowed 鈥?that is how clients
    // legitimately point a built-in provider at a different endpoint. Guarding
    // here (not only in the GUI) keeps the invariant correct no matter which
    // client issues the write and whether any client-side catalog is stale or
    // temporarily unavailable.
    let defines_custom_provider =
        spec.name.is_some() || spec.api.is_some() || spec.replace_models || !spec.models.is_empty();
    if defines_custom_provider
        && state
            .model_registry
            .read()
            .builtin_provider_ids()
            .contains(spec.id.trim())
    {
        return RpcResponse::build_fail(
            id,
            "upsert_provider",
            &format!(
                "Provider ID `{}` is reserved for a built-in provider.",
                spec.id.trim()
            ),
        );
    }
    if let Err(error) = crate::config::providers::upsert_provider(spec) {
        return RpcResponse::build_fail(id, "upsert_provider", &error);
    }
    refresh_authoritative_provider_state(state);
    let revision = state.control_plane.publish_provider_config_changed(
        &spec.id,
        if spec.create_only {
            "created"
        } else {
            "updated"
        },
        spec.api_key.is_some() || spec.clear_api_key,
        true,
    );
    RpcResponse::ok(
        id,
        "upsert_provider",
        serde_json::json!({ "id": spec.id, "revision": revision }),
    )
}

/// One ad-hoc probe of a thinking level against the provider the caller is
/// editing (see [`crate::llm::probe`]). Sessionless: it writes nothing and
/// touches no conversation.
pub(crate) fn cmd_probe_thinking_level(state: &AppState, id: &str, cmd: &RpcCommand) -> String {
    let Some(probe) = cmd.thinking_probe.as_ref() else {
        return RpcResponse::build_fail(
            id,
            "probe_thinking_level",
            "missing thinking_probe payload",
        );
    };
    if probe.model_id.trim().is_empty() {
        return RpcResponse::build_fail(
            id,
            "probe_thinking_level",
            "thinking_probe needs a model_id",
        );
    }
    // Inherit an already-saved model's wire settings when the editor is editing
    // one: `compat`/`headers` cannot be expressed in the GUI, a save keeps them,
    // and a probe without them would test a different request than the one the
    // agent makes right after the save.
    let inherited = {
        let provider = probe.provider_id.trim();
        let model_id = probe.model_id.trim();
        if provider.is_empty() {
            None
        } else {
            state
                .model_registry
                .read()
                .resolve(&format!("{provider}/{model_id}"))
        }
    };
    let mut spec = probe.clone();
    // A probe of a configured model may leave the wire details out: the
    // registered model already knows how it is addressed (its catalog base URL
    // with any user override), and a client probing `provider/model` 鈥?the CLI
    // does exactly that 鈥?should not have to restate them. The caller still
    // supplies them for a provider it is only editing.
    if let Some(model) = inherited.as_ref() {
        if spec.api.trim().is_empty() {
            spec.api = model.api.clone();
        }
        if spec.base_url.trim().is_empty() {
            spec.base_url = model.base_url.clone();
        }
    }
    if spec.api.trim().is_empty() || spec.base_url.trim().is_empty() {
        return RpcResponse::build_fail(
            id,
            "probe_thinking_level",
            "thinking_probe needs api and base_url for a model that is not configured yet",
        );
    }
    if let Some(adapter) = CliAdapter::ALL
        .into_iter()
        .find(|a| a.endpoint() == spec.base_url.trim() || a.provider() == spec.provider_id.trim())
    {
        if spec.provider_id.trim() != adapter.provider()
            || spec.base_url.trim() != adapter.endpoint()
            || !state.model_registry.read().is_model_available(&format!(
                "{}/{}",
                adapter.provider(),
                spec.model_id.trim()
            ))
        {
            return RpcResponse::build_fail(
                id,
                "probe_thinking_level",
                "CLI adapter is not ready for this model",
            );
        }
    }
    let model = crate::llm::probe::probe_model(&spec, inherited.as_ref());
    // An empty key means "the key this provider already has": the editor's key
    // field is blank when the user is keeping the stored one, and the agent 鈥?    // not the client 鈥?owns auth.json.
    let api_key = if spec.api_key.trim().is_empty() {
        crate::AuthStore::load()
            .get(spec.provider_id.trim())
            .unwrap_or_default()
    } else {
        spec.api_key.trim().to_string()
    };
    let result = crate::llm::probe::probe_thinking_level(&model, &api_key, &spec.level);
    // A level the endpoint refuses is an *answer* about the level, not a failed
    // command: the caller keeps the ones that came back accepted.
    RpcResponse::ok(id, "probe_thinking_level", serde_json::json!(result))
}

/// Remove a provider's models.json entry AND auth.json entry, then refresh
/// live state (see dispatch comment).
pub(crate) fn cmd_delete_provider(state: &AppState, id: &str, cmd: &RpcCommand) -> String {
    let _provider_guard = state
        .control_plane
        .provider_command_lock
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let Some(spec) = cmd.provider_config.as_ref() else {
        return RpcResponse::build_fail(id, "delete_provider", "missing provider_config payload");
    };
    let provider_id = spec.id.trim();
    if provider_id.is_empty() {
        return RpcResponse::build_fail(id, "delete_provider", "provider_config.id is empty");
    }
    // The agent is the authority on its own catalog: refuse to delete a
    // built-in provider or the Future platform entry via this command. Clients
    // legitimately remove built-in overrides / the Future login through the
    // dedicated set_auth / upsert paths 鈥?a direct `delete_provider` must never
    // be able to wipe the Future sign-in credentials or a built-in's key/URL
    // override. The GUI already guards this; guarding here closes the bypass
    // for any other gRPC client.
    if state
        .model_registry
        .read()
        .builtin_provider_ids()
        .contains(provider_id)
    {
        return RpcResponse::build_fail(
            id,
            "delete_provider",
            &format!(
                "Provider ID `{provider_id}` is reserved for a built-in provider and cannot be deleted."
            ),
        );
    }
    if let Err(error) = crate::config::providers::delete_provider(provider_id) {
        return RpcResponse::build_fail(id, "delete_provider", &error);
    }
    refresh_authoritative_provider_state(state);
    let revision =
        state
            .control_plane
            .publish_provider_config_changed(provider_id, "deleted", true, true);
    RpcResponse::ok(
        id,
        "delete_provider",
        serde_json::json!({ "id": provider_id, "revision": revision }),
    )
}

pub(crate) fn cmd_refresh_skills(state: &AppState, id: &str) -> String {
    // Always invalidate the cache. install/uninstall write to disk *after* the
    // previous scan, so the cache is stale for them no matter how recently it
    // was refreshed; invalidation is O(1) and the rescan below repopulates it
    // (and warms the cache so the GUI's follow-up get_commands hits the fast
    // path with the new state).
    //
    // This used to be gated behind a 5 s minimum-interval rate limit, but that
    // limit was process-global and kept getting consumed by the harmless scan
    // the GUI fires on startup / page open / agent (re)connect. The invalidation
    // that actually matters 鈥?the one right after a write 鈥?then landed inside
    // the window and was silently skipped, so get_commands kept returning the
    // pre-install cache and the Skills view showed the old installed/uninstalled
    // state until the app was restarted (which resets the limit and forces a
    // scan). Burst protection is not needed here: invalidation has no I/O cost,
    // and a rescan is a cheap local walk of two directories.
    crate::skills::invalidate_skills_cache();
    let skills = crate::skills::discover_skills_cached(&crate::skills::global_skill_dirs());
    let skill_names: Vec<String> = skills.iter().map(|s| s.name.clone()).collect();
    // Keep the get_state snapshot in step with the discovery cache 鈥?reload_config
    // updates it too, but that path needs a session, and refresh_skills is the
    // sessionless post-install/uninstall entry point. Without this, get_state
    // kept reporting the pre-install skill list until the next reload_config.
    *state.welcome_skills.write() = skill_names.clone();
    RpcResponse::ok(
        id,
        "refresh_skills",
        serde_json::json!({
            "skills_count": skill_names.len(),
            "skills": skill_names,
            "refreshed": true,
        }),
    )
}

/// `suggest_skill`: recommend at most one UNINSTALLED skill for the user's
/// message via the decider route. The caller decides when to invoke (which turns, length
/// bounds, login/balance, daily budget) and supplies the candidate set
/// (catalog 鈭?installed); this handler only performs the decider call and the
/// refusal gate. `skill` is null on refusal, timeout, error, or when the
/// account is not signed in 鈥?recommendation is best-effort, so every failure
/// collapses to "no recommendation" and the client submits normally.
pub(crate) fn cmd_suggest_skill(id: &str, cmd: &RpcCommand) -> String {
    let skill = crate::skill_reco::suggest_skill(&cmd.suggest_query, &cmd.suggest_candidates);
    // Serialize the shared payload type rather than hand-written JSON. The field
    // name is the whole wire contract here: `future_rpc::encode` reads this JSON
    // back into the same struct, and a mismatch makes it return `None`, which
    // means no typed payload, which the desktop turns into "no recommendation"
    // via its `.catch(() => null)`. The agent would still log a successful
    // recommendation, so that drift would look like the feature quietly not
    // working.
    //
    // Building the type makes the field name the compiler's business on both
    // sides instead of a string that only matches by convention.
    let payload = SuggestSkillPayload {
        skill: skill.map(|candidate| SkillCandidatePayload {
            name: candidate.name,
            description: candidate.description,
        }),
    };
    match serde_json::to_value(payload) {
        Ok(value) => RpcResponse::ok(id, "suggest_skill", value),
        // Unreachable for this shape (two strings), but a handler must answer.
        Err(error) => RpcResponse::build_fail(id, "suggest_skill", &error.to_string()),
    }
}
