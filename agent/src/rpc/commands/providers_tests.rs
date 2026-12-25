//! Tests for the auth / model / provider command handlers.

use crate::models::CliAdapterExt;
use crate::rpc::RpcCommand;

use crate::rpc::commands::test_support::*;
use crate::rpc::handle_command_internal;
use crate::test_support::TestHome;

#[test]
fn codex_is_opt_in_and_disable_invalidates_a_pending_check_without_losing_settings() {
    let _serial = crate::llm::codex::TEST_POOL.blocking_lock();
    let home = TestHome::new();
    let state = make_app_state();
    let action = |name: &str| {
        let mut cmd = make_cmd("codex_adapter");
        cmd.message = name.to_owned();
        parse_response(&handle_command_internal(&state, cmd))
    };
    let path = home.settings_path();
    assert_eq!(action("status")["data"]["enabled"], false);
    assert_eq!(action("recheck")["data"]["state"], "disabled");
    assert_eq!(action("toggle")["success"], false);
    assert!(!path.exists());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"{"extra":42,"defaultModel":"codex-cli/test"}"#).unwrap();
    crate::config::providers::patch_adapter_setting("codexAdapterEnabled", Some(true.into()))
        .unwrap();
    assert!(
        crate::config::load_settings(&path)
            .unwrap()
            .codex_adapter_enabled
    );
    {
        let mut status = state.control_plane.codex.lock();
        status.enabled = true;
        status.state = "checking";
        status.generation = 7;
    }
    assert_eq!(action("recheck")["data"]["state"], "checking");
    assert_eq!(action("disable")["data"]["state"], "disabled");
    assert_ne!(state.control_plane.codex.lock().generation, 7);
    assert_eq!(
        read_json(&path),
        serde_json::json!({"extra":42,"defaultModel":"codex-cli/test","codexAdapterEnabled":false})
    );
    std::fs::write(&path, "not valid JSON").unwrap();
    assert_eq!(action("enable")["success"], false);
    assert_eq!(action("status")["data"]["enabled"], false);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not valid JSON");
}

#[test]
fn codex_recheck_keeps_the_live_catalog_until_publication_and_disable_wins() {
    use super::providers::cli_adapter_with;
    use crate::llm::codex;
    let _serial = codex::TEST_POOL.blocking_lock();
    let epoch = codex::runtime_generation();
    let _home = TestHome::new();
    let state = make_app_state();
    let model = |id: &str| crate::models::Model {
        id: id.into(),
        provider: codex::PROVIDER.into(),
        base_url: codex::ENDPOINT.into(),
        context_window: 828_400,
        ..Default::default()
    };
    let ready = || {
        let mut status = codex::Status::default();
        status.enabled = true;
        status.state = "ready";
        status
    };
    let lookup = |id: &str| {
        state
            .model_registry
            .read()
            .resolve(&format!("codex-cli/{id}"))
    };
    *state.control_plane.codex.lock() = ready();
    state
        .model_registry
        .write()
        .replace_codex_models(vec![model("before")]);
    let mut recheck = make_cmd("codex_adapter");
    recheck.message = "recheck".into();
    let result = cli_adapter_with(&state, "1", &recheck, |_| {
        assert_eq!(lookup("before").unwrap().context_window, 828_400);
        assert!(lookup("after").is_none());
        let concurrent = cli_adapter_with(&state, "2", &recheck, |_| panic!("duplicate probe"));
        assert_eq!(parse_response(&concurrent)["data"]["state"], "checking");
        Ok((ready(), vec![model("after")]))
    });
    assert_eq!(parse_response(&result)["data"]["modelCount"], 1);
    assert!(lookup("before").is_none());
    assert!(lookup("after").is_some());
    assert_eq!(codex::runtime_generation(), epoch);
    let result = cli_adapter_with(&state, "3", &recheck, |_| {
        let mut disable = make_cmd("codex_adapter");
        disable.message = "disable".into();
        super::providers::cli_adapter(&state, "4", &disable);
        assert!(lookup("after").is_none());
        Ok((ready(), vec![model("late")]))
    });
    assert_eq!(parse_response(&result)["data"]["state"], "disabled");
    assert!(lookup("late").is_none());
    assert_ne!(codex::runtime_generation(), epoch);
}

fn adapter_cmd(command: &str, action: &str, ids: &[&str]) -> RpcCommand {
    let mut cmd = make_cmd(command);
    cmd.message = action.into();
    // The protobuf repeated field arrives as Some([]) even for other actions.
    cmd.enabled_models = Some(ids.iter().map(|id| (*id).to_owned()).collect());
    cmd
}

fn fake_discovery(
    adapter: crate::models::CliAdapter,
    ids: &[&str],
) -> (crate::llm::codex::Status, Vec<crate::models::Model>) {
    let models = ids
        .iter()
        .map(|&id| crate::models::Model {
            provider: adapter.provider().into(),
            base_url: adapter.endpoint().into(),
            api: "openai-responses".into(),
            id: id.into(),
            name: format!("Label: {id}"),
            compat: [(
                "openCodeFree".into(),
                serde_json::json!(id.ends_with("-free")),
            )]
            .into(),
            input: vec!["text".into(), "image".into()],
            cost: crate::models::Cost {
                input: if id == "zero" || id.ends_with("-free") {
                    0.0
                } else {
                    1.0
                },
                ..Default::default()
            },
            output: vec!["text".into()],
            context_window: 64_000,
            ..Default::default()
        })
        .collect();
    (
        crate::llm::codex::Status::checked("ready", Some("1.2.3".into())),
        models,
    )
}

#[test]
fn cli_selection_filters_requests_and_lists_without_losing_discovery_or_overrides() {
    use super::providers::cli_adapter_with;
    use serde_json::json;
    let home = TestHome::new();
    let path = home.models_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, json!({"providers": {
        "opencode-cli": {"models":[{"id":"opencode-go/bar-free","contextWindow":123456}, {"id":"opencode-go/foo","name":"Configured Go"}]},
        "other": {"models":[{"id":"opencode-cli/opencode-go/foo"}]}
    }}).to_string()).unwrap();
    let state = make_app_state();
    let oc = "opencode_adapter";
    let codex = "codex_adapter";
    let action = |provider, action, ids: &[&str]| {
        parse_response(&handle_command_internal(
            &state,
            adapter_cmd(provider, action, ids),
        ))
    };
    let enable = |provider, ids: &[&str]| {
        parse_response(&cli_adapter_with(
            &state,
            "1",
            &adapter_cmd(provider, "enable", &[]),
            |a| Ok(fake_discovery(a, ids)),
        ))
    };
    let free = "opencode-cli/opencode-go/bar-free";
    let paid = "opencode-cli/opencode-go/foo";
    assert_eq!(action(oc, "status", &[])["data"]["enabled"], false);
    assert_eq!(action(oc, "recheck", &[])["data"]["state"], "disabled");
    assert!(!home.settings_path().exists());
    assert!(!state.model_registry.read().is_model_available(paid));
    enable(codex, &["zero", "another"]);
    let initial = enable(oc, &["opencode-go/bar-free", "opencode-go/foo"]);
    assert_eq!(initial["data"]["version"], "1.2.3");
    assert_eq!(initial["data"]["allModels"], true);
    assert_eq!(initial["data"]["modelCount"], 2);
    assert_eq!(
        action(codex, "set_models", &["zero"])["data"]["models"][0]["free"],
        false,
        "a missing Codex price is not a free offer"
    );
    let selected = action(oc, "set_models", &["opencode-go/bar-free"]);
    assert_eq!(selected["data"]["modelCount"], 1);
    assert_eq!(selected["data"]["allModels"], false);
    assert_eq!(
        selected["data"]["models"],
        json!([
            {"id":"opencode-go/bar-free","label":"Label: opencode-go/bar-free","enabled":true,"free":true,"supportsImages":true,"supportsAudio":false,"supportsVideo":false,
             "contextWindow":123456,"inputLimit":null,"outputLimit":null,"outputReserve":16384},
            {"id":"opencode-go/foo","label":"Configured Go","enabled":false,"free":false,"supportsImages":true,"supportsAudio":false,"supportsVideo":false,
             "contextWindow":64000,"inputLimit":null,"outputLimit":null,"outputReserve":16000}
        ])
    );
    assert_eq!(action(oc, "set_models", &[paid])["success"], false);
    state.model_registry.write().reload();
    {
        let registry = state.model_registry.read();
        let (canonical, model, key) = registry.resolve_request_target(free).unwrap();
        assert_eq!(canonical, free);
        assert_eq!(model.context_window, 123456);
        assert_eq!(model.base_url, crate::llm::opencode::ENDPOINT);
        assert!(key.is_empty());
        for blocked in [paid, "codex-cli/another"] {
            assert!(!registry.reference_is_stale(blocked));
            assert!(registry.resolve_request_target(blocked).is_none());
            assert!(registry.replacement_model(blocked).is_none());
        }
        assert!(registry.is_model_available("codex-cli/zero"));
    }
    let list = parse_response(&handle_command_internal(&state, make_cmd("list_models")));
    let rows: Vec<_> = list["data"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["provider"] == "opencode-cli")
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "opencode-go/bar-free");
    for command in ["set_model", "set_default_model"] {
        let mut cmd = make_cmd(command);
        cmd.model_id = paid.into();
        assert_eq!(
            parse_response(&handle_command_internal(&state, cmd))["success"],
            false
        );
    }
    let none = action(oc, "set_models", &[]);
    assert_eq!(none["data"]["modelCount"], 0);
    assert_eq!(none["data"]["allModels"], false);
    assert_eq!(none["data"]["models"].as_array().unwrap().len(), 2);
    assert!(!state.model_registry.read().is_model_available(free));
    assert_eq!(action(oc, "disable", &[])["data"]["enabled"], false);
    let settings = crate::config::load_settings(&home.settings_path()).unwrap();
    assert!(settings.codex_adapter_enabled && !settings.opencode_adapter_enabled);
    assert_eq!(
        settings.codex_adapter_models,
        Some(vec!["zero".to_string()])
    );
    assert_eq!(settings.opencode_adapter_models, Some(vec![]));
    assert_eq!(
        enable(oc, &["opencode-go/bar-free"])["data"]["modelCount"],
        0
    );
    assert_eq!(action(oc, "all_models", &[])["data"]["modelCount"], 1);
    assert!(read_json(&home.settings_path())
        .get("opencodeAdapterModels")
        .is_none());
    let rechecked = cli_adapter_with(&state, "2", &adapter_cmd(oc, "recheck", &[]), |a| {
        Ok(fake_discovery(
            a,
            &["opencode-go/bar-free", "opencode-go/new"],
        ))
    });
    assert_eq!(parse_response(&rechecked)["data"]["modelCount"], 2);
    assert_eq!(action(codex, "status", &[])["data"]["modelCount"], 1);
}

#[test]
fn cli_selection_during_recheck_applies_immediately_and_to_new_discoveries() {
    use super::providers::cli_adapter_with;
    let home = TestHome::new();
    let state = make_app_state();
    let oc = "opencode_adapter";
    let cmd = |action| adapter_cmd(oc, action, &[]);
    cli_adapter_with(&state, "1", &cmd("enable"), |a| {
        Ok(fake_discovery(a, &["opencode-go/old"]))
    });
    let result = cli_adapter_with(&state, "2", &cmd("recheck"), |a| {
        let change = adapter_cmd(oc, "set_models", &["opencode-go/new"]);
        let reply = parse_response(&handle_command_internal(&state, change));
        assert_eq!(reply["data"]["state"], "checking");
        assert_eq!(reply["data"]["modelCount"], 0);
        assert!(!state
            .model_registry
            .read()
            .is_model_available("opencode-cli/opencode-go/old"));
        Ok(fake_discovery(
            a,
            &["opencode-go/new", "opencode-go/old", "opencode-go/later"],
        ))
    });
    assert_eq!(parse_response(&result)["data"]["modelCount"], 1);
    let settings = crate::config::load_settings(&home.settings_path()).unwrap();
    assert!(settings.opencode_adapter_enabled);
    assert_eq!(
        settings.opencode_adapter_models,
        Some(vec!["opencode-go/new".to_string()])
    );
    let fresh = crate::rpc::ControlPlane::default();
    let mut registry = crate::models::Registry::from_models_and_auth(vec![], "{}");
    let adapter = crate::models::CliAdapter::OpenCode;
    fresh.restore_adapter(
        adapter,
        &settings,
        &mut registry,
        fake_discovery(adapter, &["opencode-go/new", "opencode-go/later"]),
    );
    assert!(registry.is_model_available("opencode-cli/opencode-go/new"));
    assert!(!registry.is_model_available("opencode-cli/opencode-go/later"));
    std::fs::write(home.settings_path(), "invalid").unwrap();
    let failed = parse_response(&handle_command_internal(&state, cmd("all_models")));
    assert_eq!(failed["success"], false);
    assert!(state
        .model_registry
        .read()
        .is_model_available("opencode-cli/opencode-go/new"));
    assert!(!state
        .model_registry
        .read()
        .is_model_available("opencode-cli/opencode-go/later"));
}

#[test]
fn cli_thinking_probe_cannot_start_a_disabled_adapter() {
    let _home = TestHome::new();
    let state = make_app_state();
    for adapter in crate::models::CliAdapter::ALL {
        let mut cmd = make_cmd("probe_thinking_level");
        let mut spec = probe_spec(adapter.endpoint(), "ultra");
        spec.provider_id = adapter.provider().into();
        cmd.thinking_probe = Some(spec);
        let reply = parse_response(&handle_command_internal(&state, cmd));
        assert_eq!(reply["success"], false);
        assert!(reply["error"].as_str().unwrap().contains("not ready"));
    }
}

#[test]
fn set_auth_rejects_missing_payload_provider_and_noop() {
    let state = make_app_state();

    let resp = parse_response(&handle_command_internal(&state, make_cmd("set_auth")));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("auth_update"));

    let mut cmd = make_cmd("set_auth");
    cmd.auth_update = Some(crate::config::providers::AuthMutation {
        provider: "  ".to_string(),
        key: Some("k".to_string()),
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("provider"));

    let mut cmd = make_cmd("set_auth");
    cmd.auth_update = Some(crate::config::providers::AuthMutation {
        provider: "future".to_string(),
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("no change"));
}

#[test]
fn set_auth_writes_auth_json_and_reports_success() {
    let home = TestHome::new();
    let state = make_app_state();

    let mut cmd = make_cmd("set_auth");
    cmd.auth_update = Some(crate::config::providers::AuthMutation {
        provider: "future".to_string(),
        key: Some("k1".to_string()),
        base_url: Some("https://future-os.cn/api".to_string()),
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["provider"], "future");

    let stored = read_json(&home.auth_path());
    assert_eq!(stored["future"]["key"], "k1");
    assert_eq!(stored["future"]["base_url"], "https://future-os.cn/api");
    assert_eq!(stored["future"]["type"], "api_key");
}

#[test]
fn upsert_provider_writes_both_files_and_delete_removes_them() {
    let home = TestHome::new();
    let state = make_app_state();

    let mut cmd = make_cmd("upsert_provider");
    cmd.provider_config = Some(crate::config::providers::ProviderUpsertSpec {
        id: "myprov".to_string(),
        name: Some("My Provider".to_string()),
        api: Some("anthropic".to_string()),
        base_url: Some("https://api.example.com".to_string()),
        api_key: Some("sk-key".to_string()),
        models: vec![crate::config::providers::ProviderModelSpec {
            id: "m1".to_string(),
            name: "Model One".to_string(),
            modalities: vec!["text".to_string()],
            context_window: 128000,
            max_tokens: 16384,
            reasoning: false,
            thinking_levels: None,
            cost: crate::config::providers::ModelCostSpec {
                input: 1.5,
                output: 6.0,
                cache_read: 0.15,
                cache_write: 2.0,
            },
        }],
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);

    let models = read_json(&home.models_path());
    assert_eq!(models["providers"]["myprov"]["name"], "My Provider");
    assert_eq!(models["providers"]["myprov"]["models"][0]["id"], "m1");
    assert_eq!(
        models["providers"]["myprov"]["models"][0]["reasoning"],
        false
    );
    // Prices are persisted under the loader's snake_case `cost` object.
    assert_eq!(
        models["providers"]["myprov"]["models"][0]["cost"],
        serde_json::json!({"input": 1.5, "output": 6.0, "cache_read": 0.15, "cache_write": 2.0})
    );
    let view = parse_response(&handle_command_internal(&state, make_cmd("list_providers")));
    assert_eq!(view["data"]["custom"][0]["models"][0]["reasoning"], false);
    assert_eq!(view["data"]["custom"][0]["models"][0]["inputCost"], 1.5);
    assert_eq!(view["data"]["custom"][0]["models"][0]["outputCost"], 6.0);
    assert_eq!(
        view["data"]["custom"][0]["models"][0]["cacheReadCost"],
        0.15
    );
    assert_eq!(
        view["data"]["custom"][0]["models"][0]["cacheWriteCost"],
        2.0
    );
    // The registry prices a request with the stored rates (non-Future
    // providers report no authoritative credit_cost).
    let priced = state
        .model_registry
        .read()
        .resolve("myprov/m1")
        .expect("upserted provider is resolvable");
    assert_eq!(priced.cost.input, 1.5);
    assert_eq!(priced.cost.output, 6.0);
    assert_eq!(priced.cost.cache_read, 0.15);
    assert_eq!(priced.cost.cache_write, 2.0);
    assert!(
        (priced.cost.estimate(1_000_000, 1_000_000, 0, 0) - 7.5).abs() < 1e-9,
        "1M input + 1M output prices at 1.5 + 6.0"
    );
    let list = parse_response(&handle_command_internal(&state, make_cmd("list_models")));
    let model = list["data"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["provider"] == "myprov")
        .unwrap();
    assert_eq!(model["reasoning"], false);
    assert_eq!(model["thinkingLevel"], "default");
    let auth = read_json(&home.auth_path());
    assert_eq!(auth["myprov"]["key"], "sk-key");

    // create mode must reject the now-existing id
    let mut cmd = make_cmd("upsert_provider");
    cmd.provider_config = Some(crate::config::providers::ProviderUpsertSpec {
        id: "myprov".to_string(),
        name: Some("Other".to_string()),
        create_only: true,
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("already exists"));

    // delete removes the models.json entry and the auth entry
    let mut cmd = make_cmd("delete_provider");
    cmd.provider_config = Some(crate::config::providers::ProviderUpsertSpec {
        id: "myprov".to_string(),
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);

    let models = read_json(&home.models_path());
    assert!(models["providers"].get("myprov").is_none());
    let auth = read_json(&home.auth_path());
    assert!(auth.get("myprov").is_none());
}

#[test]
fn provider_commands_reject_missing_payload_and_empty_id() {
    let state = make_app_state();

    for cmd_type in ["upsert_provider", "delete_provider"] {
        let resp = parse_response(&handle_command_internal(&state, make_cmd(cmd_type)));
        assert_eq!(resp["success"], false, "{cmd_type} without payload");

        let mut cmd = make_cmd(cmd_type);
        cmd.provider_config = Some(crate::config::providers::ProviderUpsertSpec {
            id: " ".to_string(),
            name: Some("x".to_string()),
            ..Default::default()
        });
        let resp = parse_response(&handle_command_internal(&state, cmd));
        assert_eq!(resp["success"], false, "{cmd_type} with empty id");
    }
}

#[test]
fn get_agent_info_returns_version() {
    let state = make_app_state();
    let cmd = make_cmd("get_agent_info");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["version"], crate::utils::VERSION);
    assert_eq!(resp["data"]["agentInstanceId"], "agent-test-instance");
}

#[test]
fn readiness_does_not_wait_for_skill_discovery() {
    let state = make_app_state();
    let refresh_lock = crate::skills::hold_refresh_lock_for_test();
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        sender
            .send(handle_command_internal(
                &state,
                make_cmd("get_agent_readiness"),
            ))
            .unwrap();
    });
    let result = receiver.recv_timeout(std::time::Duration::from_secs(2));
    drop(refresh_lock);
    worker.join().unwrap();
    let response = parse_response(&result.expect("readiness blocked on skills refresh"));
    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["version"], crate::utils::VERSION);
    assert_eq!(response["data"]["agentInstanceId"], "agent-test-instance");
    assert!(response["data"].get("skillsCount").is_none());
}

#[test]
fn refresh_skills_returns_skill_list() {
    let state = make_app_state();
    let cmd = make_cmd("refresh_skills");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert!(resp["data"]["skills_count"].is_number());
    assert!(resp["data"]["skills"].is_array());
    assert_eq!(
        resp["data"]["skills_count"].as_u64().unwrap(),
        resp["data"]["skills"].as_array().unwrap().len() as u64
    );
    assert!(resp["data"]["refreshed"].is_boolean());
    // The get_state snapshot must follow the discovery cache: reload_config
    // needs a session, so refresh_skills is the only post-install path that
    // can update it. A stale welcome_skills made get_state keep reporting
    // the pre-install skill list.
    let welcomed = state.welcome_skills.read().clone();
    let returned: Vec<String> = resp["data"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    assert_eq!(welcomed, returned);
}

#[test]
fn refresh_skills_works_without_session_id() {
    // Regression: refresh_skills is sessionless. The GUI/CLI fire it right
    // after install/uninstall with NO session_id; when it lived in the
    // session-scoped branch this returned "session not found", the skills
    // cache was never invalidated, and the installed list stayed stale
    // until restart / TTL expiry. make_cmd() always injects a session id,
    // so it hid this — build the command by hand with an empty session.
    let state = make_app_state();
    let cmd: RpcCommand =
        serde_json::from_str(r#"{"id":"test_cmd","type":"refresh_skills","sessionId":""}"#)
            .unwrap();
    assert!(cmd.session_id.is_empty());
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["command"], "refresh_skills");
}

#[test]
fn set_enabled_models_accepted() {
    let state = make_app_state();
    let cmd = make_cmd("set_enabled_models");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
}

#[test]
fn reload_auth_works() {
    let state = make_app_state();
    let cmd = make_cmd("reload_auth");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
}

#[test]
fn set_default_model_reports_unsaveable_settings() {
    let home = TestHome::new();
    let state = make_app_state();
    // A valid but READ-ONLY settings.json: load succeeds, save fails.
    let settings_path = home.settings_path();
    std::fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
    std::fs::write(&settings_path, "{}").unwrap();
    let mut perms = std::fs::metadata(&settings_path).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&settings_path, perms).unwrap();
    let candidate = {
        let registry = state.model_registry.read();
        let model = registry.all_models().first().unwrap().clone();
        format!("{}/{}", model.provider, model.id)
    };
    let mut cmd = make_cmd("set_default_model");
    cmd.model_id = candidate;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    let mut perms = std::fs::metadata(&settings_path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&settings_path, perms).unwrap();
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("failed to save settings"));
}

#[test]
fn get_commands_returns_list() {
    let state = make_app_state();
    let cmd = make_cmd("get_commands");
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let commands = resp["data"]["commands"].as_array().unwrap();
    // Commands list may be empty in minimal environments (no skills installed)
    assert!(commands.iter().all(|c| c.is_object()));
}

#[test]
fn sync_future_models_without_credentials_reports_not_synced() {
    let _home = TestHome::new();
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("sync_future_models"),
    ));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["synced"], false);
    assert_eq!(
        resp["data"]["modelCount"],
        crate::models::cached_model_count()
    );
}

#[test]
fn request_future_models_refresh_without_credentials_is_a_no_op() {
    let _home = TestHome::new();
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("request_future_models_refresh"),
    ));
    // Dispatched and answered — the picker's call must never hang on a missing
    // credential, it just has nothing to refresh.
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["requested"], false);
}

#[test]
fn set_default_model_rejects_empty_and_unknown_ids() {
    let _home = TestHome::new();
    let state = make_app_state();

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("set_default_model"),
    ));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("model_id is empty"));

    let mut cmd = make_cmd("set_default_model");
    cmd.model_id = "no-such-provider/no-such-model".to_string();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("not in the catalog"));
}

#[test]
fn set_default_model_persists_catalog_entry() {
    let home = TestHome::new();
    let state = make_app_state();
    let candidate = {
        let registry = state.model_registry.read();
        let model = registry
            .all_models()
            .first()
            .expect("builtin catalog is never empty")
            .clone();
        format!("{}/{}", model.provider, model.id)
    };
    let mut cmd = make_cmd("set_default_model");
    cmd.model_id = candidate.clone();
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["defaultModel"], candidate);
    let settings = read_json(&home.settings_path());
    assert_eq!(settings["defaultModel"], candidate);
}

#[test]
fn set_default_model_reports_unloadable_settings() {
    let home = TestHome::new();
    let state = make_app_state();
    // Corrupt settings.json so load_settings fails.
    let settings_path = home.settings_path();
    std::fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
    std::fs::write(&settings_path, "{not json").unwrap();
    let candidate = {
        let registry = state.model_registry.read();
        let model = registry.all_models().first().unwrap().clone();
        format!("{}/{}", model.provider, model.id)
    };
    let mut cmd = make_cmd("set_default_model");
    cmd.model_id = candidate;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"]
        .as_str()
        .unwrap()
        .contains("failed to load settings"));
}

// ── coverage batch 1: prompt-adjacent dispatch arms ─────────────────────

#[test]
fn list_models_sorts_and_includes_builtin_providers() {
    let home = TestHome::new();
    let state = make_app_state();
    let providers: Vec<String> = {
        let registry = state.model_registry.read();
        let mut providers: Vec<String> = registry
            .all_models()
            .iter()
            .map(|m| m.provider.clone())
            .collect();
        providers.sort();
        providers.dedup();
        providers.truncate(2);
        providers
    };
    assert!(providers.len() >= 2, "catalog has multiple providers");
    let mut auth = serde_json::json!({});
    for provider in &providers {
        auth[provider] = serde_json::json!({"type": "api_key", "key": "k"});
    }
    let auth_path = home.auth_path();
    std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
    std::fs::write(&auth_path, serde_json::to_string_pretty(&auth).unwrap()).unwrap();
    // This test writes behind the Agent command boundary, so explicitly mimic
    // the atomic Registry swap that a real provider mutation performs.
    *state.model_registry.write() = crate::models::Registry::new();

    let mut cmd = make_cmd("list_models");
    cmd.include_builtin_providers = true;
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    let models = resp["data"]["models"].as_array().unwrap();
    assert!(models.len() >= 2);
    assert!(models.iter().all(|m| m["label"].is_string()));
    assert!(resp["data"]["builtinProviders"].is_object());
}

#[test]
fn set_auth_reports_mutation_error() {
    let home = TestHome::new();
    let state = make_app_state();
    let auth_path = home.auth_path();
    std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
    std::fs::write(&auth_path, "{corrupt").unwrap();

    let mut cmd = make_cmd("set_auth");
    cmd.auth_update = Some(crate::config::providers::AuthMutation {
        provider: "custom".to_string(),
        key: Some("k".to_string()),
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
}

#[test]
fn list_models_uses_id_label_for_unnamed_model() {
    let _home = TestHome::new();
    let state = make_app_state();
    // The file loaders normalize an absent name to the model id, so a
    // genuinely empty name only exists via the verbatim test seam.
    state
        .model_registry
        .write()
        .test_insert(crate::models::Model {
            id: "unnamed-model".to_string(),
            name: String::new(),
            provider: "custom".to_string(),
            api_key: "k".to_string(),
            output: vec!["text".to_string()],
            ..Default::default()
        });
    let resp = parse_response(&handle_command_internal(&state, make_cmd("list_models")));
    let models = resp["data"]["models"].as_array().unwrap();
    let model = models
        .iter()
        .find(|m| m["id"] == "unnamed-model")
        .expect("unnamed model listed");
    assert_eq!(model["label"], "unnamed-model");
}

/// Each catalogue row carries the model's own level list and the level a
/// conversation starts at on it — resolved here, so no client re-derives either
/// rule and none can disagree with the clamp.
#[test]
fn list_models_sends_the_subscriber_only_flag() {
    let _home = TestHome::new();
    let state = make_app_state();
    let model = |id: &str, requires_subscription: bool| crate::models::Model {
        id: id.to_string(),
        name: id.to_string(),
        provider: "future".to_string(),
        api_key: "k".to_string(),
        output: vec!["text".to_string()],
        requires_subscription,
        ..Default::default()
    };
    state
        .model_registry
        .write()
        .test_insert(model("future-free", true));
    state
        .model_registry
        .write()
        .test_insert(model("deepseek-flash", false));
    let resp = parse_response(&handle_command_internal(&state, make_cmd("list_models")));
    let models = resp["data"]["models"].as_array().unwrap();
    let flag = |id: &str| {
        models
            .iter()
            .find(|m| m["id"] == id)
            .unwrap_or_else(|| panic!("{id} listed"))["requiresSubscription"]
            .as_bool()
    };
    assert_eq!(flag("future-free"), Some(true));
    // In the plan's whitelist is not the same as reserved for it: the balance
    // pays for `deepseek-flash` too, so it must stay offered to everyone.
    assert_eq!(flag("deepseek-flash"), Some(false));
}

#[test]
fn list_models_sends_each_models_thinking_levels_and_starting_level() {
    let home = TestHome::new();
    let path = home.models_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        serde_json::json!({"providers": {
            "levels-test": {
                "api": "openai-completions",
                "baseUrl": "https://example.test/v1",
                "apiKey": "k",
                "models": [
                    {"id": "narrow", "thinkingLevels": ["low", "high"]},
                    {"id": "undeclared"},
                    {"id": "plain", "reasoning": false}
                ]
            }
        }})
        .to_string(),
    )
    .unwrap();
    let state = make_app_state();
    *state.model_registry.write() = crate::models::Registry::new();

    let resp = parse_response(&handle_command_internal(&state, make_cmd("list_models")));
    let models = resp["data"]["models"].as_array().unwrap();
    let row = |id: &str| {
        models
            .iter()
            .find(|model| model["provider"] == "levels-test" && model["id"] == id)
            .unwrap_or_else(|| panic!("{id} listed"))
    };

    assert_eq!(
        row("narrow")["thinkingLevels"],
        serde_json::json!(["default", "low", "high"])
    );
    // Every model starts on the implicit `default` (send no parameter).
    assert_eq!(row("narrow")["defaultThinkingLevel"], "default");

    // A model that declares nothing offers only the implicit `default`.
    assert_eq!(
        row("undeclared")["thinkingLevels"],
        serde_json::json!(["default"])
    );
    assert_eq!(row("undeclared")["defaultThinkingLevel"], "default");

    // `reasoning: false` no longer narrows anything: levels are the only input.
    assert_eq!(
        row("plain")["thinkingLevels"],
        serde_json::json!(["default"])
    );
    assert_eq!(row("plain")["defaultThinkingLevel"], "default");
}

/// A catalogue-declared starting level wins when the model offers it; anything
/// the model does not offer falls back to the implicit `default` instead of
/// sending a level the upstream would reject.
#[test]
fn starting_thinking_level_prefers_the_declared_level_when_offered() {
    let allowed = [
        "default", "off", "minimal", "low", "medium", "high", "xhigh",
    ]
    .iter()
    .map(|level| (*level).to_string())
    .collect::<Vec<_>>();

    // kimi-k3.1-pro: the catalogue names `xhigh`.
    assert_eq!(
        crate::rpc::commands::providers::starting_thinking_level(Some("xhigh"), &allowed),
        "xhigh"
    );
    // No declaration: the implicit `default`, which sends no parameter at all.
    assert_eq!(
        crate::rpc::commands::providers::starting_thinking_level(None, &allowed),
        "default"
    );
    // A level this model does not offer (deepseek-flash stops at `max`).
    assert_eq!(
        crate::rpc::commands::providers::starting_thinking_level(Some("max"), &allowed),
        "default"
    );
    // The literal `default` is always legal and stays `default`.
    assert_eq!(
        crate::rpc::commands::providers::starting_thinking_level(Some("default"), &allowed),
        "default"
    );
}

/// The two `list_models` filters are a conjunction, and the cheap one
/// (`output` contains text) runs first purely for cost. A reorder must not
/// change the set — in particular, "user-defined" does not exempt a model from
/// the text-output requirement.
#[test]
fn list_models_applies_the_text_output_filter_to_user_models() {
    let _home = TestHome::new();
    let state = make_app_state();
    {
        let mut registry = state.model_registry.write();
        registry.test_insert(crate::models::Model {
            id: "user-text".to_string(),
            provider: "custom".to_string(),
            output: vec!["text".to_string()],
            ..Default::default()
        });
        registry.test_insert(crate::models::Model {
            id: "user-image-only".to_string(),
            provider: "custom".to_string(),
            output: vec!["image".to_string()],
            ..Default::default()
        });
    }
    let resp = parse_response(&handle_command_internal(&state, make_cmd("list_models")));
    let models = resp["data"]["models"].as_array().unwrap();
    assert!(
        models.iter().any(|m| m["id"] == "user-text"),
        "a keyless user model with text output is listed"
    );
    assert!(
        !models.iter().any(|m| m["id"] == "user-image-only"),
        "a user model without text output is still excluded"
    );
}

#[test]
fn list_models_lists_keyless_user_models() {
    // A user model from models.json with no apiKey (e.g. a local endpoint)
    // must still appear in list_models — the credential filter only
    // applies to builtin catalog entries.
    let home = TestHome::new();
    std::fs::create_dir_all(home.models_path().parent().unwrap()).unwrap();
    std::fs::write(
        home.models_path(),
        r#"{
              "providers": {
                "local": {
                  "api": "openai-completions",
                  "baseUrl": "http://127.0.0.1:8000/v1",
                  "models": [
                    {"id": "local-model", "modalities": ["text"]}
                  ]
                }
              }
            }"#,
    )
    .unwrap();
    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("list_models")));
    let models = resp["data"]["models"].as_array().unwrap();
    let model = models
        .iter()
        .find(|m| m["id"] == "local-model")
        .expect("keyless user model listed");
    assert_eq!(model["provider"], "local");
    assert_eq!(model["label"], "local-model");
}

#[test]
fn upsert_provider_rejects_no_change_and_builtin_ids() {
    let _home = TestHome::new();
    let state = make_app_state();

    // id only, no change fields.
    let mut cmd = make_cmd("upsert_provider");
    cmd.provider_config = Some(crate::config::providers::ProviderUpsertSpec {
        id: "custom".to_string(),
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("no change"));

    // A pure base-URL override defines no custom provider (name/api/models/
    // key all absent), so it is legitimately allowed even under a custom
    // id. This also exercises every short-circuit arm of the
    // defines-custom-provider guard (all four operands evaluate false).
    let mut cmd = make_cmd("upsert_provider");
    cmd.provider_config = Some(crate::config::providers::ProviderUpsertSpec {
        id: "custom".to_string(),
        base_url: Some("https://override.example.com".to_string()),
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);

    // A built-in id cannot be redefined with a name.
    let builtin = {
        let registry = state.model_registry.read();
        let mut ids: Vec<String> = registry.builtin_provider_ids().into_iter().collect();
        ids.sort();
        ids.first().expect("builtin catalog").clone()
    };
    let mut cmd = make_cmd("upsert_provider");
    cmd.provider_config = Some(crate::config::providers::ProviderUpsertSpec {
        id: builtin.clone(),
        name: Some("Hijacked".to_string()),
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("reserved"));
}

#[test]
fn delete_provider_rejects_builtin_and_reports_storage_errors() {
    let home = TestHome::new();
    let state = make_app_state();

    let builtin = {
        let registry = state.model_registry.read();
        let mut ids: Vec<String> = registry.builtin_provider_ids().into_iter().collect();
        ids.sort();
        ids.first().expect("builtin catalog").clone()
    };
    let mut cmd = make_cmd("delete_provider");
    cmd.provider_config = Some(crate::config::providers::ProviderUpsertSpec {
        id: builtin,
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("reserved"));

    // Corrupt models.json → the delete write path reports an error.
    let models_path = home.models_path();
    std::fs::create_dir_all(models_path.parent().unwrap()).unwrap();
    std::fs::write(&models_path, "{corrupt").unwrap();
    let mut cmd = make_cmd("delete_provider");
    cmd.provider_config = Some(crate::config::providers::ProviderUpsertSpec {
        id: "custom-provider".to_string(),
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
}

#[test]
fn list_providers_reports_builtin_and_custom_providers() {
    let home = TestHome::new();
    let state = make_app_state();

    // Pick a real builtin provider id so the baseUrl-override branch of the
    // builtin loop (and its `override_url.unwrap_or(...)` fallback) is hit.
    let builtin_id = {
        let registry = state.model_registry.read();
        registry
            .builtin_provider_summaries()
            .keys()
            .next()
            .expect("builtin catalog is never empty")
            .clone()
    };
    // A second builtin id, this time shadowed by a full custom config (name +
    // api) so the builtin loop hits the `custom_ids.contains(..) => continue`
    // arm and the entry shows up in the custom list instead.
    let shadow_id = {
        let registry = state.model_registry.read();
        let mut ids: Vec<String> = registry
            .builtin_provider_summaries()
            .keys()
            .cloned()
            .collect();
        ids.sort();
        ids.into_iter()
            .find(|id| *id != builtin_id)
            .expect("catalog has multiple builtin providers")
    };

    // models.json: a full custom provider (name/api/models), an api-only
    // provider (name falls back to id), an override-only provider (baseUrl
    // only — filtered out of both custom_ids and the custom list), a
    // baseUrl override for a builtin id, and a full custom config that
    // shadows a second builtin id.
    std::fs::create_dir_all(home.models_path().parent().unwrap()).unwrap();
    std::fs::write(
        home.models_path(),
        serde_json::json!({
            "providers": {
                "myprov": {
                    "name": "My Provider",
                    "api": "anthropic",
                    "baseUrl": "https://api.example.com",
                    "models": [
                        {"id": "m1", "name": "Model One", "modalities": ["text"], "contextWindow": 128001, "maxTokens": 16001,
                         "cost": {"input": 2.5, "output": 10, "cache_read": 0.25, "cache_write": 3}},
                        {"id": "m2", "modalities": ["text", "image"]}
                    ]
                },
                "noname": {
                    "api": "openai-completions",
                    "models": [{"id": "n1", "modalities": ["text"]}]
                },
                "override-only": {
                    "baseUrl": "https://override.example.com"
                },
                (builtin_id.clone()): {
                    "baseUrl": "https://custom-builtin.example.com"
                },
                (shadow_id.clone()): {
                    "name": "Shadowed Builtin",
                    "api": "openai-completions"
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    // auth.json: a key for myprov (has_key true) and a keyless entry for
    // noname (has_key false).
    std::fs::create_dir_all(home.auth_path().parent().unwrap()).unwrap();
    std::fs::write(
        home.auth_path(),
        serde_json::json!({
            "myprov": {"type": "api_key", "key": "sk-key"},
            "noname": {"type": "api_key"}
        })
        .to_string(),
    )
    .unwrap();

    let resp = parse_response(&handle_command_internal(&state, make_cmd("list_providers")));
    assert_eq!(resp["success"], true);

    let builtin = resp["data"]["builtin"].as_array().unwrap();
    let custom = resp["data"]["custom"].as_array().unwrap();

    // builtin: future first, then the overridden builtin provider.
    assert_eq!(builtin[0]["id"], "future");
    let overridden = builtin
        .iter()
        .find(|p| p["id"] == builtin_id)
        .expect("overridden builtin present");
    assert_eq!(overridden["baseUrl"], "https://custom-builtin.example.com");
    assert_eq!(overridden["hasApiKey"], false);
    // The shadowed builtin id is skipped from the builtin list (custom_ids
    // collision) and surfaces as a custom provider instead.
    assert!(builtin.iter().all(|p| p["id"] != shadow_id));

    // custom: myprov, noname and the shadowed builtin (sorted by id);
    // override-only filtered out.
    let ids: Vec<&str> = custom.iter().map(|p| p["id"].as_str().unwrap()).collect();
    let mut expected = vec!["myprov", "noname", shadow_id.as_str()];
    expected.sort();
    assert_eq!(ids, expected);
    let shadowed = custom
        .iter()
        .find(|p| p["id"] == shadow_id)
        .expect("shadowed builtin present in custom list");
    assert_eq!(shadowed["name"], "Shadowed Builtin");

    let myprov = custom.iter().find(|p| p["id"] == "myprov").unwrap();
    assert_eq!(myprov["name"], "My Provider");
    assert_eq!(myprov["hasApiKey"], true);
    let myprov_models = myprov["models"].as_array().unwrap();
    assert_eq!(myprov_models.len(), 2);
    let m1 = myprov_models.iter().find(|m| m["id"] == "m1").unwrap();
    assert_eq!(m1["name"], "Model One");
    assert_eq!(m1["supportsImages"], false);
    assert_eq!(m1["contextWindow"], 128001);
    assert_eq!(m1["maxTokens"], 16001);
    assert_eq!(m1["inputCost"], 2.5);
    assert_eq!(m1["outputCost"], 10.0);
    assert_eq!(m1["cacheReadCost"], 0.25);
    assert_eq!(m1["cacheWriteCost"], 3.0);
    let m2 = myprov_models.iter().find(|m| m["id"] == "m2").unwrap();
    assert_eq!(m2["name"], "m2");
    assert_eq!(m2["supportsImages"], true);
    // A model without a `cost` object reports zero prices, not null.
    assert_eq!(m2["inputCost"], 0.0);
    assert_eq!(m2["cacheWriteCost"], 0.0);

    let noname = custom.iter().find(|p| p["id"] == "noname").unwrap();
    assert_eq!(noname["name"], "noname");
    assert_eq!(noname["hasApiKey"], false);
}

#[test]
fn list_providers_reports_error_on_corrupt_documents() {
    let home = TestHome::new();
    let state = make_app_state();
    std::fs::create_dir_all(home.models_path().parent().unwrap()).unwrap();
    std::fs::write(home.models_path(), "{corrupt").unwrap();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("list_providers")));
    assert_eq!(resp["success"], false);
}

#[test]
fn upsert_provider_create_only_reports_created() {
    let _home = TestHome::new();
    let state = make_app_state();
    let mut cmd = make_cmd("upsert_provider");
    cmd.provider_config = Some(crate::config::providers::ProviderUpsertSpec {
        id: "brand-new-prov".to_string(),
        name: Some("Brand New".to_string()),
        api: Some("openai-completions".to_string()),
        create_only: true,
        ..Default::default()
    });
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true);
    assert_eq!(resp["data"]["id"], "brand-new-prov");
}

#[test]
fn get_commands_lists_discovered_skills() {
    let home = TestHome::new();
    let skill_dir = home.path().join(".future/agent/skills/cov-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: cov-skill\ndescription: coverage fixture\n---\n# body\n",
    )
    .unwrap();
    // A second skill guarantees the sort_by comparator runs (it is
    // skipped for a 0/1-element list).
    let skill_dir_b = home.path().join(".future/agent/skills/aaa-skill");
    std::fs::create_dir_all(&skill_dir_b).unwrap();
    std::fs::write(
        skill_dir_b.join("SKILL.md"),
        "---\nname: aaa-skill\ndescription: sorts before cov-skill\n---\n# body\n",
    )
    .unwrap();
    crate::skills::invalidate_skills_cache();

    let state = make_app_state();
    let resp = parse_response(&handle_command_internal(&state, make_cmd("get_commands")));
    assert_eq!(resp["success"], true);
    let commands = resp["data"]["commands"].as_array().unwrap();
    assert!(commands.iter().any(|c| c["name"] == "cov-skill"));
    // aaa-skill sorts before cov-skill, proving the comparator ran.
    let names: Vec<&str> = commands
        .iter()
        .filter_map(|c| c["name"].as_str())
        .filter(|n| n.ends_with("-skill"))
        .collect();
    assert!(
        names.windows(2).all(|w| w[0] <= w[1]),
        "{names:?} not sorted"
    );
    crate::skills::invalidate_skills_cache();
}

/// The handler's JSON is read back by `future_rpc::encode` into
/// `SuggestSkillPayload`. If the two disagree, the encoder returns `None`
/// (`serde_json::from_value(...).ok()?`), the response carries no typed payload,
/// and the desktop's `.catch(() => null)` turns that into "no recommendation" —
/// while the agent still logs a successful recommendation. A silent wire
/// regression, which is why the handler now serializes the shared type (the
/// compiler catches a rename) and why this checks the boundary anyway.
#[test]
fn suggest_skill_response_encodes_into_the_typed_payload() {
    let _home = TestHome::new();
    let mut cmd = make_cmd("suggest_skill");
    cmd.suggest_query = "帮我上网查一下今天的新闻".to_string();
    cmd.suggest_candidates = vec![crate::skill_reco::SkillCandidate {
        name: "future-web".to_string(),
        description: "Search the public web".to_string(),
    }];
    // No credential in a test home, so this takes the "signed out" path and
    // answers without touching the network: `skill` must still be present, as
    // null. The field name is what the encoder reads, and it is the same on
    // both paths.
    let resp = parse_response(&handle_command_internal(&make_app_state(), cmd));
    assert_eq!(resp["success"], true, "{resp}");
    // `handle_command_internal` returns the handler's JSON with `data` as an
    // object; the gRPC layer's encoder is what turns it into the typed payload
    // and leaves `data` empty on the wire.
    let data = resp["data"].clone();
    assert!(data.is_object(), "the handler must write an object: {data}");
    assert!(
        data.get("skill").is_some(),
        "skill key must be present: {data}"
    );
    assert!(
        data["skill"].is_null(),
        "an unanswered call is null: {data}"
    );

    let payload = future_rpc::encode::response_payload("suggest_skill", &data)
        .expect("the handler's JSON must encode into the typed payload");
    match payload.kind {
        Some(future_rpc::proto::response_payload::Kind::SuggestSkill(result)) => {
            assert!(
                result.skill.is_none(),
                "no recommendation decodes as no skill"
            );
        }
        other => panic!("expected a SuggestSkill payload, got {other:?}"),
    }
}

/// Declared thinking levels and effective output capacity must survive the typed
/// wire form, not only the JSON
/// envelope: clients read `payload.listModels` and the JSON `data` string is
/// empty for a typed command.
#[test]
fn declared_thinking_levels_and_output_capacity_survive_the_typed_wire_payload() {
    let home = TestHome::new();
    let path = home.models_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        serde_json::json!({"providers": {
            "wire-test": {
                "api": "openai-completions",
                "baseUrl": "https://example.test/v1",
                "apiKey": "k",
                "thinkingLevels": ["off", "low", "high"],
                "models": [{ "id": "m" }]
            }
        }})
        .to_string(),
    )
    .unwrap();
    let state = make_app_state();
    *state.model_registry.write() = crate::models::Registry::new();

    let resp = parse_response(&handle_command_internal(&state, make_cmd("list_models")));
    let payload = future_rpc::encode::response_payload("list_models", &resp["data"])
        .expect("list_models encodes into its typed payload");
    let response = future_rpc::proto::RpcResponse {
        command: "list_models".into(),
        success: true,
        payload: Some(payload),
        ..Default::default()
    };
    let bytes = prost::Message::encode_to_vec(&response);
    let response: future_rpc::proto::RpcResponse =
        prost::Message::decode(bytes.as_slice()).unwrap();
    assert!(response.data.is_empty());
    let decoded = future_rpc::decode::response_data(&response);
    let original = resp["data"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["provider"] == "wire-test")
        .unwrap();
    let model = decoded["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["provider"] == "wire-test")
        .unwrap();
    assert!(original["maxTokens"].as_i64().unwrap() > 0);
    assert_eq!(model["maxTokens"], original["maxTokens"]);
    let future_rpc::proto::response_payload::Kind::ListModels(models) =
        response.payload.unwrap().kind.unwrap()
    else {
        panic!("list_models payload kind");
    };
    let row = models
        .models
        .iter()
        .find(|model| model.provider == "wire-test")
        .expect("model listed");
    assert_eq!(row.thinking_levels, ["default", "off", "low", "high"]);
    assert_eq!(row.default_thinking_level.as_deref(), Some("default"));
}

// ─── probe_thinking_level ──────────────────────────────────────────────────

fn probe_spec(base_url: &str, level: &str) -> crate::llm::probe::ThinkingLevelProbeSpec {
    crate::llm::probe::ThinkingLevelProbeSpec {
        api: "openai-completions".to_string(),
        base_url: base_url.to_string(),
        api_key: "sk-test".to_string(),
        provider_id: "acme".to_string(),
        model_id: "qwen".to_string(),
        level: level.to_string(),
        skip_tls_verify: None,
    }
}

/// An address nothing listens on, so the probe fails at connect without any
/// server: the point here is the command's contract, not the wire shape (that
/// lives in `llm::probe`'s own tests).
fn closed_endpoint() -> String {
    crate::test_support::ensure_fd_headroom();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{addr}")
}

#[test]
fn probe_thinking_level_rejects_a_missing_or_incomplete_payload() {
    let state = make_app_state();

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("probe_thinking_level"),
    ));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("thinking_probe"));

    // No model id: there is nothing to ask about, whatever else the form said.
    let mut cmd = make_cmd("probe_thinking_level");
    let mut spec = probe_spec("", "high");
    spec.model_id = "  ".to_string();
    cmd.thinking_probe = Some(spec);
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    assert!(resp["error"].as_str().unwrap().contains("model_id"));

    // A model that is not configured has no wire details to inherit, so the
    // caller has to carry them.
    let mut cmd = make_cmd("probe_thinking_level");
    let mut spec = probe_spec("", "high");
    spec.provider_id = "not-configured".to_string();
    cmd.thinking_probe = Some(spec);
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], false);
    let error = resp["error"].as_str().unwrap();
    assert!(error.contains("api and base_url"), "{error}");
}

/// A probe of a *configured* model may leave the wire details out: the
/// registered model already knows its API type and base URL, which is what lets
/// a client probe `provider/model` without restating them (the CLI does exactly
/// that). The endpoint here is closed, so what the test proves is that the
/// filled-in Base URL was really used.
#[test]
fn probe_thinking_level_infers_a_configured_models_wire_details() {
    let home = TestHome::new();
    let endpoint = closed_endpoint();
    std::fs::create_dir_all(home.models_path().parent().unwrap()).unwrap();
    std::fs::write(
        home.models_path(),
        serde_json::json!({
            "providers": {
                "acme": {
                    "name": "Acme",
                    "api": "openai-completions",
                    "baseUrl": endpoint,
                    "models": [{
                        "id": "m1",
                        "name": "Model One",
                        "modalities": ["text"],
                        "contextWindow": 1000,
                        "maxTokens": 100
                    }]
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let state = make_app_state();

    let mut cmd = make_cmd("probe_thinking_level");
    let mut spec = probe_spec("", "high");
    spec.api = String::new();
    spec.model_id = "m1".to_string();
    cmd.thinking_probe = Some(spec);
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["ok"], false);
    let error = resp["data"]["error"].as_str().unwrap();
    assert!(
        error.contains(&endpoint) || error.contains("connect"),
        "the stored Base URL has to be the one that was dialled: {error}"
    );
}

/// A level the endpoint does not accept is an answer, not a command failure:
/// the caller keeps the levels that came back accepted.
#[test]
fn probe_thinking_level_reports_a_verdict_instead_of_failing_the_command() {
    let _home = TestHome::new();
    let state = make_app_state();

    let mut cmd = make_cmd("probe_thinking_level");
    cmd.thinking_probe = Some(probe_spec(&closed_endpoint(), "high"));
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["level"], "high");
    assert_eq!(resp["data"]["ok"], false);
    assert!(
        !resp["data"]["error"].as_str().unwrap().is_empty(),
        "the provider's failure is what the GUI shows: {resp}"
    );
}

/// The empty level is the calibration call and is reported as `default`, so the
/// GUI can tell "the endpoint is misconfigured" from "this level is refused".
#[test]
fn probe_thinking_level_normalizes_the_empty_level_to_default() {
    let _home = TestHome::new();
    let state = make_app_state();

    let mut cmd = make_cmd("probe_thinking_level");
    cmd.thinking_probe = Some(probe_spec(&closed_endpoint(), ""));
    let resp = parse_response(&handle_command_internal(&state, cmd));
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["level"], "default");
}

#[test]
fn agy_selection_survives_disable_without_affecting_other_adapters() {
    let home = TestHome::new();
    let state = make_app_state();
    let command = "agy_adapter";
    let enable = |name, ids: &[&str]| {
        parse_response(&super::providers::cli_adapter_with(
            &state,
            "1",
            &adapter_cmd(name, "enable", &[]),
            |a| Ok(fake_discovery(a, ids)),
        ))
    };
    let action = |name, ids: &[&str]| {
        parse_response(&handle_command_internal(
            &state,
            adapter_cmd(command, name, ids),
        ))
    };
    assert_eq!(action("status", &[])["data"]["state"], "disabled");
    enable("opencode_adapter", &["opencode-go/demo"]);
    enable("codex_adapter", &["demo"]);
    assert_eq!(
        enable(command, &["demo-low", "demo-high"])["data"]["modelCount"],
        2
    );
    assert_eq!(action("set_models", &["demo-low"])["data"]["modelCount"], 1);
    let available = |id| {
        state
            .model_registry
            .read()
            .resolve_request_target(id)
            .is_some()
    };
    assert!(available("agy-cli/demo-low"));
    assert!(!available("agy-cli/demo-high"));
    action("disable", &[]);
    assert!(!available("agy-cli/demo-low"));
    assert!(available("opencode-cli/opencode-go/demo") && available("codex-cli/demo"));
    let settings = crate::config::load_settings(&home.settings_path()).unwrap();
    assert!(
        !settings.agy_adapter_enabled
            && settings.opencode_adapter_enabled
            && settings.codex_adapter_enabled
    );
    assert_eq!(settings.agy_adapter_models, Some(vec!["demo-low".into()]));
    assert_eq!(
        enable(command, &["demo-low", "new"])["data"]["modelCount"],
        1
    );
    assert!(!available("agy-cli/new"));
    assert_eq!(action("all_models", &[])["data"]["modelCount"], 2);
}
