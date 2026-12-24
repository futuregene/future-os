use future_remote_protocol::IncomingCmd;
use future_remote_server::services::ReplySink;
use serde_json::{json, Value};

use super::{missing_session, qualified_model_id, reply, reply_unit};

pub(super) async fn execute(cmd: &IncomingCmd, sink: &dyn ReplySink) {
    match cmd.cmd_type.as_str() {
        "get_fusion_settings" | "update_fusion_settings" => {
            let result = if cmd.cmd_type == "get_fusion_settings" {
                crate::fusion::settings().await
            } else {
                crate::fusion::update_settings(cmd.fusion_settings.clone()).await
            };
            match result {
                Ok(data) => reply(sink, true, data, None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "get_persistent" | "persistent_control" => {
            let result = if cmd.cmd_type == "get_persistent" {
                crate::persistent::get(&cmd.session_id).await
            } else {
                crate::persistent::control(&cmd.session_id, cmd.persistent.clone()).await
            };
            match result {
                Ok(data) => reply(sink, true, data, None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "get_session_computer_use" | "set_session_computer_use" => {
            let result = if cmd.cmd_type == "get_session_computer_use" {
                crate::computer_use::get_session_state(&cmd.session_id).await
            } else {
                crate::computer_use::set_session_enabled(&cmd.session_id, cmd.enabled).await
            };
            match result {
                Ok(data) => reply(sink, true, data, None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "get_computer_use_status" => {
            reply_result(sink, crate::agent_bridge::get_computer_use_status().await).await;
        }
        "set_computer_use_enabled" => {
            reply_result(
                sink,
                crate::agent_bridge::set_computer_use_enabled(cmd.enabled).await,
            )
            .await;
        }
        "request_computer_use_permissions" => {
            reply_result(
                sink,
                crate::agent_bridge::request_computer_use_permissions().await,
            )
            .await;
        }
        "open_computer_use_settings" => {
            reply_result(
                sink,
                crate::agent_bridge::open_computer_use_settings(cmd.mode.clone()).await,
            )
            .await;
        }
        "get_desktop_settings" => {
            reply_settings(sink, crate::store::get_app_settings()).await;
        }
        "update_desktop_settings" => {
            let result = parse_settings_patch(cmd.settings.clone())
                .and_then(crate::store::update_app_settings);
            reply_settings(sink, result).await;
        }
        "list_settings_models" => match crate::agent_bridge::get_available_models().await {
            Ok(data) => reply(sink, true, data, None).await,
            Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
        },
        "list_available_skills" => match crate::agent_bridge::list_available_skills().await {
            Ok(skills) => reply(sink, true, json!({ "skills": skills }), None).await,
            Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
        },
        "install_skill" => {
            let result =
                crate::agent_bridge::install_skill(cmd.skill_id.clone(), cmd.version.clone()).await;
            if result.is_ok() {
                crate::agent_events::publish_invalidation("skills_changed");
            }
            reply_unit(sink, result).await;
        }
        "uninstall_skill" => match crate::agent_bridge::uninstall_skill(cmd.skill_id.clone()).await
        {
            Ok(removed) => {
                if removed {
                    crate::agent_events::publish_invalidation("skills_changed");
                }
                reply(sink, true, json!({ "removed": removed }), None).await
            }
            Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
        },
        // The phone asks the desktop's agent for a recommendation. Best-effort
        // by contract (see `agent_bridge::suggest_skill`): a failure is reported
        // as "no recommendation" rather than an error, so a phone whose desktop
        // is mid-upgrade still sends its message.
        "suggest_skill" => {
            let candidates = parse_candidates(&cmd.candidates);
            match crate::agent_bridge::suggest_skill(&cmd.query, candidates).await {
                Ok(Some(skill)) => {
                    reply(
                        sink,
                        true,
                        json!({ "skill": { "name": skill.name, "description": skill.description } }),
                        None,
                    )
                    .await;
                }
                Ok(None) => reply(sink, true, json!({ "skill": Value::Null }), None).await,
                Err(error) => {
                    reply(
                        sink,
                        true,
                        json!({ "skill": Value::Null }),
                        Some(&error.to_string()),
                    )
                    .await
                }
            }
        }
        "skill_reco_today" => match crate::store::skill_reco_today() {
            Ok(today) => reply(sink, true, json!({ "today": today }), None).await,
            Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
        },
        "record_skill_reco" => {
            let result = if cmd.skill_id.is_empty() {
                Err("skill_id is required".into())
            } else {
                crate::store::record_skill_reco(&cmd.skill_id, &cmd.message_hash)
            };
            reply_unit(sink, result).await;
        }
        "get_state" => {
            // The state read comes first. Arming this conversation's observer is
            // what makes a remote state request an active view rather than a
            // background catalogue check — but an observer's first attach runs
            // its own command against the Agent, competing with this read for
            // that session's construction. Measured on a cold 14,531-entry
            // conversation: the read took 77 ms with the attach armed in front
            // of it and about 10 ms when it ran alone, so the arm goes after the
            // state the client is waiting for, not before it.
            let result = crate::agent_bridge::get_session_state(cmd.session_id.clone()).await;
            let _ = crate::agent_bridge::ensure_observer_for_session(&cmd.session_id);
            match result {
                Ok(data) => reply(sink, true, data, None).await,
                Err(error) if missing_session(&error) => reply(sink, true, json!({}), None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "list_models" | "get_available_models" => {
            match crate::agent_bridge::get_available_models().await {
                Ok(mut data) => match crate::store::get_app_settings() {
                    Ok(settings) => {
                        // The same rule the desktop's picker applies
                        // (`agentClient.isModelVisible`): a paired device must not
                        // be the one place that still offers every platform model
                        // the catalogue merely lists.
                        let entitled = entitled_model_ids().await;
                        if let Some(models) = data.get_mut("models").and_then(Value::as_array_mut) {
                            let had_models = !models.is_empty();
                            models.retain(|model| {
                                picker_visible(
                                    model,
                                    &settings.hidden_models,
                                    &settings.enabled_models,
                                    &entitled,
                                )
                            });
                            sort_picker_models(models, &entitled);
                            data["allModelsHidden"] = json!(had_models && models.is_empty());
                        }
                        reply(sink, true, data, None).await;
                    }
                    Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
                },
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "list_skills" => match crate::agent_bridge::list_installed_skills().await {
            Ok(skills) => reply(sink, true, json!({ "skills": skills }), None).await,
            Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
        },
        "set_model" => {
            reply_unit(
                sink,
                crate::agent_bridge::set_session_model(
                    cmd.session_id.clone(),
                    qualified_model_id(&cmd.model_id, &cmd.provider_id).unwrap_or_default(),
                )
                .await,
            )
            .await;
        }
        "set_thinking_level" => {
            reply_unit(
                sink,
                crate::agent_bridge::set_session_thinking_level(
                    cmd.session_id.clone(),
                    cmd.level.clone(),
                )
                .await,
            )
            .await;
        }
        "get_settings" => match crate::store::get_app_settings() {
            Ok(settings) => {
                let (sandbox_available, sandbox_code) = match product_sandbox_status().await {
                    Ok(status) => status,
                    Err(error) => {
                        reply(sink, false, Value::Null, Some(&error.to_string())).await;
                        return;
                    }
                };
                reply(
                    sink,
                    true,
                    json!({
                        "approvalTier": settings.approval_tier,
                        "sandboxAvailable": sandbox_available,
                        "sandboxCode": sandbox_code,
                    }),
                    None,
                )
                .await;
            }
            Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
        },
        "set_approval_tier" => {
            let requested_tier =
                if cmd.tier == "auto" && crate::future_login::future_api_key().is_err() {
                    "sandbox"
                } else {
                    &cmd.tier
                };
            let tier = if requested_tier == "sandbox" || requested_tier == "auto" {
                match product_sandbox_available().await {
                    Ok(true) => requested_tier.to_string(),
                    Ok(false) if requested_tier == "auto" => requested_tier.to_string(),
                    Ok(false) => "manual".to_string(),
                    Err(error) => {
                        reply(sink, false, Value::Null, Some(&error.to_string())).await;
                        return;
                    }
                }
            } else {
                requested_tier.to_string()
            };
            match crate::store::update_app_settings(crate::store::UpdateAppSettingsInput {
                approval_tier: Some(tier),
                ..Default::default()
            }) {
                Ok(settings) => {
                    // The conversation the phone is looking at may already be
                    // live. Updating the stored default alone leaves its Agent
                    // session on the previous policy until the next prompt —
                    // the phone shows the new tier now while Computer Use still
                    // asks for per-app consent under the old one. Push the
                    // choice the way the desktop tier switch does; without a
                    // session id (older phone / settings page), bring every
                    // active run onto the new tier. Best-effort: the stored
                    // preference still applies on the next prompt.
                    let session_ids: Vec<String> = {
                        let selected = cmd.session_id.trim();
                        if selected.is_empty() {
                            crate::store::active_run_sessions().unwrap_or_default()
                        } else {
                            vec![selected.to_string()]
                        }
                    };
                    if !session_ids.is_empty() {
                        if let Ok(mut client) = crate::agent_bridge::connect_agent().await {
                            for session_id in session_ids {
                                if crate::agent_bridge::verify_session_database(
                                    &mut client,
                                    &session_id,
                                )
                                .await
                                .is_ok()
                                {
                                    let _ = crate::agent_bridge::set_agent_sandbox_policy_tier(
                                        &mut client,
                                        &session_id,
                                        &settings.approval_tier,
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                    // Read back: the push may downgrade a tier this machine
                    // cannot enforce, and the answer must name the tier in force.
                    let approval_tier = crate::store::get_app_settings()
                        .map(|current| current.approval_tier)
                        .unwrap_or(settings.approval_tier);
                    reply(sink, true, json!({ "approvalTier": approval_tier }), None).await
                }
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        _ => unreachable!("settings handler received {}", cmd.cmd_type),
    }
}

/// A deliberately narrow write surface. A paired phone cannot change debug
/// environment, billing, language, credentials, or arbitrary stored keys here.
///
/// Provider credentials are the one exception, and they live in their own
/// module ([`super::providers`]) behind that module's own write-only contract
/// (`hasApiKey` is the only key state a phone ever sees).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SettingsPatch {
    auto_upgrade_skills: Option<bool>,
    auto_title_first_turn: Option<bool>,
    auto_connect_remote: Option<bool>,
    skill_recommend: Option<bool>,
    choice_cards: Option<bool>,
    hidden_models: Option<Vec<String>>,
    enabled_models: Option<Vec<String>>,
    archive_run_log_cleanup: Option<bool>,
    archive_run_log_notice_seen: Option<bool>,
    auto_archive_enabled: Option<bool>,
    auto_archive_idle_days: Option<u32>,
}

/// `provider/id` for a catalogue model, the key every visibility list stores.
///
/// A provider-less id stays bare, exactly as the desktop keys it, so a list
/// written by one client is read the same way by the other.
fn model_key(model: &Value) -> String {
    let id = model["id"].as_str().unwrap_or_default();
    let provider = model["provider"].as_str().unwrap_or_default();
    if provider.is_empty() {
        id.to_string()
    } else {
        format!("{provider}/{id}")
    }
}

/// The tier a platform model belongs to in the picker, mirroring the desktop's
/// `visibleModelOptions` rank: the account's default first, then what the
/// platform recommends, then what the plan pays for, then anything turned on by
/// hand. A model the reader configured themselves sorts after all of those.
fn picker_rank(model: &Value, entitled_models: &[String]) -> u8 {
    if model["isDefault"].as_bool().unwrap_or(false) {
        return 0;
    }
    if model["recommended"].as_bool().unwrap_or(false) {
        return 1;
    }
    let id = model["id"].as_str().unwrap_or_default();
    let key = model_key(model);
    if entitled_models
        .iter()
        .any(|entitled| entitled == id || entitled == &key)
    {
        return 2;
    }
    3
}

/// Sort a picker list on the device's behalf.
///
/// The phone has no visibility lists of its own to rank against, so the host
/// orders what it sends: platform models by [`picker_rank`], the reader's own
/// models after them. `sort_by` is stable, so the platform's catalogue order
/// survives inside a tier — operations can reorder without a client release.
fn sort_picker_models(models: &mut [Value], entitled_models: &[String]) {
    models.sort_by(|left, right| {
        let left_platform = left["provider"].as_str() == Some("future");
        let right_platform = right["provider"].as_str() == Some("future");
        right_platform.cmp(&left_platform).then_with(|| {
            if left_platform && right_platform {
                picker_rank(left, entitled_models).cmp(&picker_rank(right, entitled_models))
            } else {
                std::cmp::Ordering::Equal
            }
        })
    });
}

/// Whether a catalogue model belongs in the picker a paired device shows.
///
/// Like `isModelVisible`, respect host CLI selections; otherwise an explicit off wins. A model the
/// user configured themselves is listed unless turned off; a platform model is
/// listed when it is the account's default, when the catalogue recommends it,
/// when the user turned it on, or when their plan pays for it.
///
/// Without the platform branch a paired phone would be the one surface still
/// offering every model the catalogue merely lists — the case this rule exists
/// to end.
fn picker_visible(
    model: &Value,
    hidden_models: &[String],
    enabled_models: &[String],
    entitled_models: &[String],
) -> bool {
    // The Agent already filters these catalogues. Legacy visibility settings
    // must not hide a model just re-enabled on another client.
    if matches!(
        model["provider"].as_str(),
        Some("codex-cli" | "opencode-cli" | "agy-cli")
    ) {
        return true;
    }
    let key = model_key(model);
    if hidden_models.iter().any(|hidden| hidden == &key) {
        return false;
    }
    // Only the Future platform's catalogue is curated; a model the user
    // connected themselves is theirs to see.
    if model["provider"].as_str() != Some("future") {
        return true;
    }
    let id = model["id"].as_str().unwrap_or_default();
    model["isDefault"].as_bool().unwrap_or(false)
        || model["recommended"].as_bool().unwrap_or(false)
        || enabled_models.iter().any(|enabled| enabled == &key)
        // The platform sends bare ids (`future-free`); a qualified key is
        // accepted too, so a change on either side of that contract does not
        // silently hide a paid model.
        || entitled_models
            .iter()
            .any(|entitled| entitled == id || entitled == &key)
}

/// How long a token-plan answer is reused. The plan moves with billing, not
/// with a picker opening: re-reading it on every model list would put a platform
/// round trip in front of each refresh, and the desktop already treats this as
/// session-scoped data.
const ENTITLED_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// A cached plan answer: when it was read, and the models it paid for then.
type EntitledCache =
    std::sync::OnceLock<tokio::sync::Mutex<Option<(std::time::Instant, Vec<String>)>>>;

/// The models the signed-in account's plan pays for (bare ids).
///
/// Empty when signed out, when there is no active plan, or when the platform
/// cannot be asked — every one of those adds nothing to the picker, and none of
/// them may hide a model, so a failure is not an error here.
async fn entitled_model_ids() -> Vec<String> {
    static CACHE: EntitledCache = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
    let mut guard = cache.lock().await;
    if let Some((read_at, ids)) = guard.as_ref() {
        if read_at.elapsed() < ENTITLED_CACHE_TTL {
            return ids.clone();
        }
    }
    let ids = match crate::future_login::fetch_token_plan().await {
        Ok(plan) if plan.active => plan.eligible_models,
        _ => Vec::new(),
    };
    *guard = Some((std::time::Instant::now(), ids.clone()));
    ids
}

fn parse_settings_patch(
    value: Value,
) -> Result<crate::store::UpdateAppSettingsInput, crate::Error> {
    let patch: SettingsPatch = serde_json::from_value(value)?;
    let invalid_list = |models: &Vec<String>| {
        models.len() > 10_000 || models.iter().any(|id| id.is_empty() || id.len() > 1024)
    };
    if patch.hidden_models.as_ref().is_some_and(invalid_list)
        || patch.enabled_models.as_ref().is_some_and(invalid_list)
    {
        return Err("Invalid model visibility list".into());
    }
    // The desktop refuses an idle period outside 1-365 as well; rejecting it
    // here keeps the phone from believing a value the desktop silently ignored.
    if patch
        .auto_archive_idle_days
        .is_some_and(|days| !(1..=365).contains(&days))
    {
        return Err("Invalid automatic-archive idle period".into());
    }
    Ok(crate::store::UpdateAppSettingsInput {
        auto_upgrade_skills: patch.auto_upgrade_skills,
        auto_title_first_turn: patch.auto_title_first_turn,
        auto_connect_remote: patch.auto_connect_remote,
        skill_recommend: patch.skill_recommend,
        choice_cards: patch.choice_cards,
        hidden_models: patch.hidden_models,
        enabled_models: patch.enabled_models,
        archive_run_log_cleanup: patch.archive_run_log_cleanup,
        archive_run_log_notice_seen: patch.archive_run_log_notice_seen,
        auto_archive_enabled: patch.auto_archive_enabled,
        auto_archive_idle_days: patch.auto_archive_idle_days,
        ..Default::default()
    })
}

/// Skill candidates from an `suggest_skill` command.
///
/// A malformed entry is skipped rather than failing the command: the candidate
/// set is the phone's guess at the catalogue, and a recommendation made from
/// the entries that did parse is better than none. An entry without a name is
/// unusable (the name is what the agent matches on), but its description may be
/// empty.
fn parse_candidates(value: &Value) -> Vec<crate::agent_bridge::SkillCandidate> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            Some(crate::agent_bridge::SkillCandidate {
                name: name.to_string(),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        })
        .collect()
}

/// Reply with one Agent-backed status document or its error.
async fn reply_result(sink: &dyn ReplySink, result: Result<Value, crate::Error>) {
    match result {
        Ok(data) => reply(sink, true, data, None).await,
        Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
    }
}

async fn reply_settings(
    sink: &dyn ReplySink,
    result: Result<crate::store::AppSettings, crate::Error>,
) {
    match result {
        Ok(settings) => {
            // The plan's models belong in the picker whatever the catalogue
            // recommends, so the phone's switches have to read them as on. An
            // unknown or expired plan adds nothing (`entitled_model_ids` answers
            // empty rather than failing).
            let entitled = entitled_model_ids().await;
            // Every field `SettingsPatch` accepts must be echoed back here: the
            // phone renders the snapshot this reply returns, so a writable field
            // left out of the reply reads as absent and the phone's toggle
            // silently snaps back to its default (issue: skill recommendation
            // could not be turned off from the phone).
            reply(
                sink,
                true,
                json!({
                    "autoUpgradeSkills": settings.auto_upgrade_skills,
                    "autoTitleFirstTurn": settings.auto_title_first_turn,
                    "autoConnectRemote": settings.auto_connect_remote,
                    "skillRecommend": settings.skill_recommend,
                    "choiceCards": settings.choice_cards,
                    "hiddenModels": settings.hidden_models,
                    "enabledModels": settings.enabled_models,
                    // Account state, not a setting: the plan's models stay in the
                    // picker, so the phone's switches must read them as on.
                    "entitledModels": entitled,
                    "archiveRunLogCleanup": settings.archive_run_log_cleanup,
                    "archiveRunLogNoticeSeen": settings.archive_run_log_notice_seen,
                    "autoArchiveEnabled": settings.auto_archive_enabled,
                    "autoArchiveIdleDays": settings.auto_archive_idle_days,
                }),
                None,
            )
            .await
        }
        Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
    }
}

async fn product_sandbox_available() -> Result<bool, crate::Error> {
    product_sandbox_status()
        .await
        .map(|(available, _)| available)
}

async fn product_sandbox_status() -> Result<(bool, Option<String>), crate::Error> {
    #[cfg(target_os = "macos")]
    {
        Ok((true, None))
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        crate::agent_bridge::probe_sandbox()
            .await
            .map(|result| (result.available, Some(result.code)))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Ok((false, None))
    }
}

#[cfg(test)]
mod tests {
    // The mock agent is process-global: the tests that script it hold its lock
    // across the awaits that consume the script, exactly as the bridge tests do.
    #![allow(clippy::await_holding_lock)]
    use super::{parse_candidates, parse_settings_patch, picker_visible};
    use serde_json::json;

    /// The rule the picker applies, per model shape. A paired device used to see
    /// every platform model the catalogue listed; this is the matrix that keeps
    /// it in step with the desktop's `isModelVisible`.
    #[test]
    fn picker_visibility_matches_the_desktop_rule() {
        let hidden: Vec<String> = vec!["future/turned-off".into()];
        let enabled: Vec<String> = vec!["future/enabled-by-hand".into()];
        let entitled: Vec<String> = vec!["future-free".into()];
        let visible =
            |model: serde_json::Value| picker_visible(&model, &hidden, &enabled, &entitled);

        for (provider, id) in [
            ("codex-cli", "gpt"),
            ("opencode-cli", "opencode-go/demo"),
            ("agy-cli", "gemini"),
        ] {
            assert!(picker_visible(
                &json!({"provider":provider,"id":id}),
                &[format!("{provider}/{id}")],
                &[],
                &[]
            ));
        }
        // The account's default and a recommended model are listed as they are.
        assert!(visible(
            json!({ "id": "kimi-k3.1-pro", "provider": "future", "isDefault": true })
        ));
        assert!(visible(
            json!({ "id": "deepseek-flash", "provider": "future", "recommended": true })
        ));
        // A platform model nobody vouched for waits in Settings.
        assert!(!visible(json!({ "id": "qwen4-max", "provider": "future" })));
        // Turning it on is what lists it.
        assert!(visible(
            json!({ "id": "enabled-by-hand", "provider": "future" })
        ));
        // The plan's models stay listed under the bare id the platform sends.
        assert!(visible(
            json!({ "id": "future-free", "provider": "future" })
        ));
        // A model the reader connected themselves is theirs to see.
        assert!(visible(json!({ "id": "llama", "provider": "local-vllm" })));
        // An explicit off beats every reason to list a model.
        assert!(!visible(
            json!({ "id": "turned-off", "provider": "future", "recommended": true })
        ));
        assert!(!visible(
            json!({ "id": "turned-off", "provider": "future", "isDefault": true })
        ));
        // ... and the key is provider-qualified, so the same bare id on another
        // provider is a different model, not the hidden one.
        assert!(visible(
            json!({ "id": "turned-off", "provider": "local-vllm" })
        ));
        // A provider-less id is keyed bare and is not a platform model, so the
        // platform policy does not reach it — matching how the desktop keys and
        // classifies the same shape.
        assert!(visible(json!({ "id": "turned-off" })));
        assert!(!picker_visible(
            &json!({ "id": "turned-off" }),
            &["turned-off".to_string()],
            &[],
            &[],
        ));
    }

    /// The order the picker sends: platform tiers first (default, recommended,
    /// plan, turned on), then the reader's own models. Each tier keeps the
    /// catalogue's own order, which is what lets operations reorder without a
    /// client release.
    #[test]
    fn the_picker_orders_platform_tiers_then_the_readers_own_models() {
        let entitled: Vec<String> = vec!["future-free".into()];
        let mut models = vec![
            json!({ "id": "llama", "provider": "local-vllm" }),
            json!({ "id": "turned-on", "provider": "future" }),
            json!({ "id": "future-free", "provider": "future" }),
            json!({ "id": "deepseek-flash", "provider": "future", "recommended": true }),
            json!({ "id": "kimi-k3.1-pro", "provider": "future", "isDefault": true }),
            json!({ "id": "deepseek-v4", "provider": "future", "recommended": true }),
        ];
        super::sort_picker_models(&mut models, &entitled);
        let order: Vec<&str> = models
            .iter()
            .map(|model| model["id"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(
            order,
            vec![
                "kimi-k3.1-pro",
                "deepseek-flash",
                "deepseek-v4",
                "future-free",
                "turned-on",
                "llama",
            ]
        );
    }

    /// `enabledModels` is half of the write the settings page makes, so it must
    /// round-trip through the phone's narrow patch surface and come back in the
    /// snapshot the page renders.
    #[tokio::test]
    async fn the_enabled_model_list_round_trips_through_the_phone_patch() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard, RecordingSink,
        };
        use future_remote_protocol::IncomingCmd;
        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("business-settings-enabled-models");
        init_store();
        ensure_mock_agent();

        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "update_desktop_settings".into(),
                settings: json!({ "enabledModels": ["future/future-free"] }),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, data, error) = sink.last();
        assert!(success, "{error:?}");
        assert_eq!(data["enabledModels"], json!(["future/future-free"]));

        // A list the desktop would refuse is refused here too, rather than stored
        // and then silently dropped on the next read.
        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "update_desktop_settings".into(),
                settings: json!({ "enabledModels": [""] }),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert!(error
            .unwrap_or_default()
            .contains("Invalid model visibility list"));
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    #[tokio::test]
    async fn approval_settings_preserve_the_limited_sandbox_diagnostic() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard, RecordingSink,
        };
        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("business-settings-sandbox-code");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();
        agent.script("probe_sandbox", true,
            json!({"available": true, "code": "available_write_only", "backend": "linux_bubblewrap"}), "");
        let sink = RecordingSink::default();
        super::execute(
            &future_remote_protocol::IncomingCmd {
                cmd_type: "get_settings".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, data, error) = sink.last();
        assert!(success, "{error:?}");
        assert_eq!(data["sandboxAvailable"], true);
        assert_eq!(data["sandboxCode"], "available_write_only");
        agent.clear_scripts();
    }

    /// The phone's candidate set is a guess at the catalogue, so a malformed
    /// entry is skipped rather than failing the whole recommendation: the
    /// entries that parsed still describe what the user could install.
    #[test]
    fn candidates_skip_unusable_entries() {
        let parsed = parse_candidates(&json!([
            { "name": "future-web", "description": "search the web" },
            // No description is fine — the name is what the model matches on.
            { "name": "future-paper" },
            // No name is unusable.
            { "description": "anonymous" },
            // A blank name is the same as no name.
            { "name": "   ", "description": "blank" },
            "not an object",
        ]));
        assert_eq!(
            parsed.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            vec!["future-web", "future-paper"]
        );
        assert_eq!(parsed[0].description, "search the web");
        assert_eq!(parsed[1].description, "", "a missing description is empty");
    }

    #[test]
    fn candidates_tolerate_a_missing_or_wrong_typed_field() {
        // A client that never sends candidates, or sends the wrong shape, must
        // not blow up the command.
        assert!(parse_candidates(&serde_json::Value::Null).is_empty());
        assert!(parse_candidates(&json!("nope")).is_empty());
        assert!(parse_candidates(&json!({ "name": "x" })).is_empty());
    }

    /// The phone can flip the same settings the desktop UI can, including the
    /// skill-recommendation toggle.
    #[test]
    fn settings_patch_accepts_the_recommendation_toggle() {
        let patch = parse_settings_patch(json!({ "skillRecommend": false })).expect("parses");
        assert_eq!(patch.skill_recommend, Some(false));
        // Absent means "leave it alone", not "set it to false".
        let untouched = parse_settings_patch(json!({})).expect("parses");
        assert_eq!(untouched.skill_recommend, None);
    }

    /// The choice-card switch is the same setting on both surfaces: the phone can
    /// turn it off for the desktop it is driving, because the cards and their
    /// prompt section are one value in one store.
    #[test]
    fn settings_patch_accepts_the_choice_card_toggle() {
        let patch = parse_settings_patch(json!({ "choiceCards": true })).expect("parses");
        assert_eq!(patch.choice_cards, Some(true));
        let off = parse_settings_patch(json!({ "choiceCards": false })).expect("parses");
        assert_eq!(off.choice_cards, Some(false));
        let untouched = parse_settings_patch(json!({})).expect("parses");
        assert_eq!(untouched.choice_cards, None);
    }

    /// The archiving settings a phone now offers must round-trip: the patch
    /// accepts them, and the reply echoes what was stored. A writable field left
    /// out of the reply reads as absent on the phone and its control snaps back.
    #[tokio::test]
    async fn archiving_settings_are_writable_and_echoed_back() {
        use crate::remote::test_support::{
            ensure_mock_agent, mock_agent_lock, HomeGuard, RecordingSink,
        };
        use future_remote_protocol::IncomingCmd;

        let _agent = mock_agent_lock();
        let _home = HomeGuard::new("remote-settings-archiving");
        let _mock = ensure_mock_agent();
        crate::store::initialize_app_store().unwrap();

        let patch = parse_settings_patch(json!({
            "archiveRunLogCleanup": false,
            "archiveRunLogNoticeSeen": true,
            "autoArchiveEnabled": true,
            "autoArchiveIdleDays": 45,
        }))
        .expect("archiving settings parse");
        assert_eq!(patch.archive_run_log_cleanup, Some(false));
        assert_eq!(patch.auto_archive_idle_days, Some(45));

        // Absent means "leave it alone", like every other field here.
        let untouched = parse_settings_patch(json!({})).expect("parses");
        assert_eq!(untouched.auto_archive_enabled, None);

        // An idle period outside the desktop's own range is refused rather than
        // stored as a value the machine would have ignored.
        assert!(parse_settings_patch(json!({ "autoArchiveIdleDays": 0 })).is_err());
        assert!(parse_settings_patch(json!({ "autoArchiveIdleDays": 366 })).is_err());

        let cmd = IncomingCmd {
            cmd_type: "update_desktop_settings".into(),
            settings: json!({
                "archiveRunLogCleanup": false,
                "archiveRunLogNoticeSeen": true,
                "autoArchiveEnabled": true,
                "autoArchiveIdleDays": 45,
            }),
            ..Default::default()
        };
        let sink = RecordingSink::default();
        super::execute(&cmd, &sink).await;
        let (ok, data, error) = sink.only();
        assert!(ok, "{error:?}");
        assert_eq!(data["archiveRunLogCleanup"], json!(false));
        assert_eq!(data["archiveRunLogNoticeSeen"], json!(true));
        assert_eq!(data["autoArchiveEnabled"], json!(true));
        assert_eq!(data["autoArchiveIdleDays"], json!(45));

        // The desktop must see a phone's change without the reader touching it.
        // That works because this handler writes through `update_app_settings`,
        // which publishes `app_settings_changed`, and the desktop's settings
        // hook relistens to it. Reading the store back proves the write landed
        // where the desktop reads; the event itself is `app_settings`' contract.
        let stored = crate::store::get_app_settings().expect("settings read");
        assert!(!stored.archive_run_log_cleanup);
        assert!(stored.archive_run_log_notice_seen);
        assert!(stored.auto_archive_enabled);
        assert_eq!(stored.auto_archive_idle_days, 45);
    }

    /// A store that cannot be read is reported as a failure with the store's
    /// own reason. The phone's settings screen must not render defaults as if
    /// they were the user's saved settings: a silently-empty answer is how a
    /// toggle appears to flip itself back.
    #[tokio::test]
    async fn an_unreadable_store_is_reported_not_defaulted() {
        use crate::remote::test_support::{
            ensure_mock_agent, mock_agent_lock, HomeGuard, RecordingSink,
        };
        use future_remote_protocol::IncomingCmd;

        // Order matters, and this is the order: `mock_agent_lock()` before the
        // HOME guard. Both locks are process-global, and the reverse order is a
        // deadlock against every test that takes them the other way round
        // (`commands::bridge_tests::active_bridge` does) - see
        // `remote::test_support::tests::no_body_takes_the_home_guard_before_the_mock_lock`.
        let _lock = mock_agent_lock();
        // A fresh HOME with no store: every `crate::store::` read fails, which
        // is the state the phone can reach before the desktop's store is ready.
        let _home = HomeGuard::new("business-settings-unreadable");
        ensure_mock_agent();

        for cmd_type in ["skill_reco_today", "list_models"] {
            let sink = RecordingSink::default();
            let cmd = IncomingCmd {
                cmd_type: cmd_type.to_string(),
                ..Default::default()
            };
            super::execute(&cmd, &sink).await;
            let (success, _data, error) = sink.last();
            assert!(
                !success,
                "{cmd_type} must not answer from a store it could not read"
            );
            let error = error.expect("a failed reply carries the reason");
            assert!(
                error.contains("no such table"),
                "{cmd_type} must report the store fault, got {error:?}"
            );
        }
    }

    /// A catalogue without a `models` array is answered as it stands. The
    /// handler must not invent an `allModelsHidden` flag for a list it never saw
    /// — that flag drives a "everything is hidden, check Settings" notice on the
    /// phone, and reporting it for a missing list would be a lie about a setting
    /// the user never touched.
    #[tokio::test]
    async fn a_catalogue_without_a_models_array_is_not_reported_as_all_hidden() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard, RecordingSink,
        };
        use future_remote_protocol::IncomingCmd;
        // MOCK before HOME, as above and for the same reason.
        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("business-settings-no-models");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();
        agent.script("list_models", true, json!({ "builtinProviders": {} }), "");

        let sink = RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "list_models".to_string(),
            ..Default::default()
        };
        super::execute(&cmd, &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "got: {error:?}");
        assert!(
            data.get("models").is_none(),
            "the reply is what the agent said: {data}"
        );
        assert!(
            data.get("allModelsHidden").is_none(),
            "no model list, no visibility verdict: {data}"
        );
    }

    /// The handler serves a closed set of settings/skill commands. A name the
    /// dispatcher routes elsewhere reaching it is a routing bug and must panic
    /// rather than reply with a plausible-looking failure.
    #[tokio::test]
    #[should_panic(expected = "handler received")]
    async fn a_command_from_another_family_is_not_answered() {
        use future_remote_protocol::IncomingCmd;
        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "get_messages".into(),
            ..Default::default()
        };
        super::execute(&cmd, &sink).await;
    }

    /// The phone reads and writes the Fusion policy through the same two Agent
    /// verbs the desktop calls. The read is passed through unchanged, the write
    /// carries the patch verbatim, and an Agent refusal reaches the phone as the
    /// Agent's own words rather than as a generic failure.
    #[tokio::test]
    async fn the_fusion_settings_route_carries_the_read_and_the_patch() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard, RecordingSink,
        };
        use future_remote_protocol::IncomingCmd;
        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("business-settings-fusion");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();

        agent.script(
            "get_fusion_settings",
            true,
            json!({ "version": 3, "stepTimeoutSecs": 0 }),
            "",
        );
        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "get_fusion_settings".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, data, error) = sink.last();
        assert!(success, "{error:?}");
        assert_eq!(data["version"], 3, "the Agent's snapshot is passed through");

        // The write is the patch the phone's form built, and the Agent's answer
        // is what the phone renders afterwards.
        agent.script(
            "update_fusion_settings",
            true,
            json!({ "version": 4, "enabled": true }),
            "",
        );
        let sink = RecordingSink::default();
        let patch = json!({ "enabled": true, "expectedRevision": 3 });
        super::execute(
            &IncomingCmd {
                cmd_type: "update_fusion_settings".into(),
                fusion_settings: patch.clone(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, data, error) = sink.last();
        assert!(success, "{error:?}");
        assert_eq!(data["version"], 4);
        let sent = agent
            .last_full_request("update_fusion_settings")
            .expect("the patch reached the Agent");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&sent.fusion_settings_json)
                .expect("the patch is JSON"),
            patch,
            "the form's patch is forwarded verbatim"
        );

        // A refusal is the Agent's, not the route's: the phone shows it as-is.
        agent.script(
            "update_fusion_settings",
            false,
            json!(null),
            "Fusion policy revision is stale",
        );
        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "update_fusion_settings".into(),
                fusion_settings: patch,
                ..Default::default()
            },
            &sink,
        )
        .await;
        assert!(
            sink.error_text().contains("revision is stale"),
            "{}",
            sink.error_text()
        );
        agent.clear_scripts();
    }

    #[tokio::test]
    async fn the_persistent_route_forwards_reads_and_controls_to_the_agent() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard, RecordingSink,
        };
        use future_remote_protocol::IncomingCmd;
        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("business-settings-persistent");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();

        agent.script_for(
            "persistent_get",
            "s1",
            true,
            json!({ "enabled": true, "task": { "objective": "ship" } }),
            "",
        );
        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "get_persistent".into(),
                session_id: "s1".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, data, error) = sink.last();
        assert!(success, "{error:?}");
        assert_eq!(data["task"]["objective"], "ship");

        agent.script_for(
            "persistent_control",
            "s1",
            true,
            json!({ "enabled": false, "task": { "phase": "paused" } }),
            "",
        );
        let patch = json!({ "action": "off", "expectedRevision": 4 });
        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "persistent_control".into(),
                session_id: "s1".into(),
                persistent: patch.clone(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, data, error) = sink.last();
        assert!(success, "{error:?}");
        assert_eq!(data["task"]["phase"], "paused");
        let sent = agent
            .last_full_request("persistent_control")
            .expect("the control reached the Agent");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&sent.message).unwrap(),
            patch
        );
        agent.clear_scripts();
    }

    #[tokio::test]
    async fn the_computer_use_route_reads_and_updates_the_session_opt_in() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard, RecordingSink,
        };
        use future_remote_protocol::IncomingCmd;
        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("business-settings-computer-use");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();

        agent.script_for(
            "get_session_computer_use",
            "s1",
            true,
            json!({ "enabled": false, "globalEnabled": true, "effective": false }),
            "",
        );
        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "get_session_computer_use".into(),
                session_id: "s1".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, data, error) = sink.last();
        assert!(success, "{error:?}");
        assert_eq!(data["globalEnabled"], true);

        agent.script_for(
            "set_session_computer_use",
            "s1",
            true,
            json!({ "enabled": true, "globalEnabled": true, "effective": true }),
            "",
        );
        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "set_session_computer_use".into(),
                session_id: "s1".into(),
                enabled: true,
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, data, error) = sink.last();
        assert!(success, "{error:?}");
        assert_eq!(data["enabled"], true);
        let sent = agent
            .last_full_request("set_session_computer_use")
            .expect("the opt-in reached the Agent");
        assert!(sent.enabled);
        assert_eq!(sent.session_id, "s1");
        agent.clear_scripts();
    }

    #[tokio::test]
    async fn the_computer_use_settings_routes_forward_the_global_switch_status_and_permissions() {
        use crate::remote::test_support::{
            ensure_mock_agent, init_store, mock_agent_lock, HomeGuard, RecordingSink,
        };
        use future_remote_protocol::IncomingCmd;
        let _lock = mock_agent_lock();
        let _home = HomeGuard::new("business-settings-computer-use-global");
        init_store();
        let agent = ensure_mock_agent();
        agent.clear_scripts();

        agent.script_for(
            "get_computer_use_status",
            "",
            true,
            json!({ "enabled": true, "platformSupported": true, "helperInstalled": true }),
            "",
        );
        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "get_computer_use_status".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, data, error) = sink.last();
        assert!(success, "{error:?}");
        assert_eq!(data["enabled"], true);
        assert_eq!(data["platformSupported"], true);

        agent.script_for(
            "set_computer_use_enabled",
            "",
            true,
            json!({ "enabled": false, "platformSupported": true }),
            "",
        );
        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "set_computer_use_enabled".into(),
                enabled: false,
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, data, error) = sink.last();
        assert!(success, "{error:?}");
        assert_eq!(data["enabled"], false);
        let sent = agent
            .last_full_request("set_computer_use_enabled")
            .expect("the global switch reached the Agent");
        assert!(!sent.enabled);

        agent.script_for(
            "request_computer_use_permissions",
            "",
            true,
            json!({ "enabled": true, "platformSupported": true }),
            "",
        );
        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "request_computer_use_permissions".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _data, error) = sink.last();
        assert!(success, "{error:?}");

        agent.script_for(
            "open_computer_use_settings",
            "",
            true,
            json!({ "enabled": true, "platformSupported": true }),
            "",
        );
        let sink = RecordingSink::default();
        super::execute(
            &IncomingCmd {
                cmd_type: "open_computer_use_settings".into(),
                mode: "accessibility".into(),
                ..Default::default()
            },
            &sink,
        )
        .await;
        let (success, _data, error) = sink.last();
        assert!(success, "{error:?}");
        let sent = agent
            .last_full_request("open_computer_use_settings")
            .expect("the permission pane reached the Agent");
        assert_eq!(sent.mode, "accessibility");
        agent.clear_scripts();
    }
}
