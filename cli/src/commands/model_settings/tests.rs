//! Tests for the `future models providers|provider|model|probe` commands.
//!
//! Every command talks to the Agent, so these drive a mock Agent and assert
//! both halves that matter: what the CLI sent (the write really carries every
//! setting the caller did not name) and what it printed (the caller can see
//! what landed).

use super::*;
use crate::test_server::{spawn_mock, MockAgent};
use std::ffi::OsString;

fn env_for(addr: &str) -> crate::test_env::EnvGuard {
    crate::test_env::EnvGuard::set(&[("FUTURE_AGENT_GRPC_ADDR", OsString::from(addr.to_string()))])
}

const VIEW: &str = r#"{
    "builtin": [
        {"id":"future","name":"Future","baseUrl":"https://api.example.test","hasApiKey":true,"modelCount":9,"requiresBaseUrl":false},
        {"id":"deepseek","name":"DeepSeek","baseUrl":"https://api.deepseek.test","hasApiKey":true,"modelCount":3,"requiresBaseUrl":false}
    ],
    "custom": [{
        "id":"acme","name":"Acme","api":"openai-completions","baseUrl":"https://gw.example.test","hasApiKey":false,
        "models":[{"id":"m1","name":"Model One","supportsImages":true,"reasoning":true,
                   "thinkingLevels":["low","high"],"contextWindow":200000,"maxTokens":8000,
                   "inputCost":1.5,"outputCost":6.0,"cacheReadCost":0.0,"cacheWriteCost":0.0}]
    }]
}"#;

fn stdout(cap: &crate::output::Captured) -> String {
    String::from_utf8(cap.out.lock().unwrap().clone()).unwrap()
}

#[tokio::test]
async fn providers_prints_every_setting_and_echoes_the_view_as_json() {
    let _guard = crate::test_env::lock_env().await;
    let addr = spawn_mock(MockAgent::respond("list_providers", VIEW)).await;
    let _env = env_for(&addr);

    let (out, cap) = Output::memory();
    providers(&[], &out).await.expect("providers");
    let printed = stdout(&cap);
    assert!(
        printed.contains("future  built-in  https://api.example.test  key=set  models=9"),
        "{printed}"
    );
    assert!(
        printed.contains(
            "acme  custom  openai-completions  https://gw.example.test  key=none  models=1"
        ),
        "{printed}"
    );
    // Every model setting is on the line: limits, modalities, levels, prices.
    assert!(
        printed
            .contains("  m1  Model One  ctx=200000  max=8000  input=text+image  thinking=low,high"),
        "{printed}"
    );
    assert!(printed.contains("price(in=1.5,out=6,"), "{printed}");
    assert!(
        printed.contains("2 built-in providers, 1 custom providers, 1 custom models."),
        "{printed}"
    );

    let (out, cap) = Output::memory();
    providers(&["--json".to_string()], &out)
        .await
        .expect("providers json");
    let parsed: Value = serde_json::from_str(&stdout(&cap)).expect("json");
    assert_eq!(parsed["custom"][0]["models"][0]["id"], "m1");
}

#[tokio::test]
async fn a_builtin_write_sends_key_and_address_in_one_command() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, _cap) = Output::memory();
    provider(
        &[
            "set".to_string(),
            "deepseek".to_string(),
            "--key".to_string(),
            "sk-live".to_string(),
            "--base-url".to_string(),
            "https://proxy.example.test".to_string(),
        ],
        &out,
    )
    .await
    .expect("provider set");

    let sent = agent.seen_of("upsert_provider");
    assert_eq!(sent.len(), 1, "{sent:?}");
    let config = sent[0].provider_config.as_ref().expect("provider_config");
    assert_eq!(config.id, "deepseek");
    assert_eq!(config.api_key, "sk-live");
    assert_eq!(config.base_url, "https://proxy.example.test");
    assert!(!config.create_only);
    // A built-in write never redefines the provider.
    assert!(config.name.is_empty() && config.api.is_empty());
    assert!(config.models.is_empty());
}

#[tokio::test]
async fn builtin_writes_refuse_to_redefine_the_provider() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, _cap) = Output::memory();
    let error = provider(
        &[
            "set".to_string(),
            "deepseek".to_string(),
            "--api".to_string(),
            "anthropic".to_string(),
        ],
        &out,
    )
    .await
    .expect_err("refused");
    assert!(error.contains("built-in provider"), "{error}");
    assert!(agent.seen_of("upsert_provider").is_empty());

    let (out, _cap) = Output::memory();
    let error = provider(
        &[
            "set".to_string(),
            "future".to_string(),
            "--key".to_string(),
            "k".to_string(),
        ],
        &out,
    )
    .await
    .expect_err("refused");
    assert!(error.contains("future auth login"), "{error}");
}

#[tokio::test]
async fn creating_a_custom_provider_needs_its_name_api_and_address() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, _cap) = Output::memory();
    let error = provider(
        &[
            "set".to_string(),
            "newco".to_string(),
            "--key".to_string(),
            "k".to_string(),
        ],
        &out,
    )
    .await
    .expect_err("refused");
    assert!(error.contains("--name, --api and --base-url"), "{error}");

    let (out, _cap) = Output::memory();
    provider(
        &[
            "set".to_string(),
            "newco".to_string(),
            "--name".to_string(),
            "New Co".to_string(),
            "--api".to_string(),
            "anthropic".to_string(),
            "--base-url".to_string(),
            "https://newco.example.test".to_string(),
        ],
        &out,
    )
    .await
    .expect("created");
    let sent = agent.seen_of("upsert_provider");
    assert_eq!(sent.len(), 1);
    let config = sent[0].provider_config.as_ref().expect("provider_config");
    assert!(config.create_only, "a create must not silently overwrite");
    assert_eq!(config.name, "New Co");
    assert_eq!(config.api, "anthropic");
}

#[tokio::test]
async fn editing_a_custom_provider_keeps_what_was_not_named() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, _cap) = Output::memory();
    provider(
        &[
            "set".to_string(),
            "acme".to_string(),
            "--name".to_string(),
            "Acme Renamed".to_string(),
        ],
        &out,
    )
    .await
    .expect("edited");
    let sent = agent.seen_of("upsert_provider");
    let config = sent[0].provider_config.as_ref().expect("provider_config");
    assert_eq!(config.name, "Acme Renamed");
    // api / base URL come from the stored provider, and an absent --key must
    // not clear the stored credential.
    assert_eq!(config.api, "openai-completions");
    assert_eq!(config.base_url, "https://gw.example.test");
    assert!(config.api_key.is_empty());
    assert!(!config.clear_api_key);
}

#[tokio::test]
async fn model_set_adds_a_model_and_keeps_every_other_one() {
    let _guard = crate::test_env::lock_env().await;
    let mut agent = MockAgent::respond("list_providers", VIEW);
    // The view after the write: the new model is there, and m1 is untouched.
    let after = VIEW.replace(
        r#""models":[{"id":"m1""#,
        r#""models":[{"id":"gpt-4o","name":"GPT-4o","supportsImages":true,"reasoning":true,"contextWindow":128000,"maxTokens":4096,"thinkingLevels":["low","high"],"inputCost":0.0,"outputCost":0.0,"cacheReadCost":0.0,"cacheWriteCost":0.0},{"id":"m1""#,
    );
    agent
        .sequences
        .insert("list_providers".to_string(), vec![VIEW.to_string(), after]);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, cap) = Output::memory();
    model(
        &[
            "set".to_string(),
            "acme/gpt-4o".to_string(),
            "--name".to_string(),
            "GPT-4o".to_string(),
            "--context-window".to_string(),
            "128000".to_string(),
            "--max-tokens".to_string(),
            "4096".to_string(),
            "--images".to_string(),
            "--thinking-levels".to_string(),
            "low,high".to_string(),
        ],
        &out,
    )
    .await
    .expect("model set");

    let sent = agent.seen_of("upsert_provider");
    assert_eq!(sent.len(), 1);
    let config = sent[0].provider_config.as_ref().expect("provider_config");
    assert!(config.replace_models);
    assert_eq!(config.id, "acme");
    assert_eq!(config.models.len(), 2);
    let added = config
        .models
        .iter()
        .find(|model| model.id == "gpt-4o")
        .expect("added model");
    assert_eq!(added.modalities, ["text", "image"]);
    assert_eq!(added.context_window, 128_000);
    assert_eq!(added.max_tokens, 4096);
    assert_eq!(added.thinking_levels, ["low", "high"]);
    assert_eq!(added.replace_thinking_levels, Some(true));
    let kept = config
        .models
        .iter()
        .find(|model| model.id == "m1")
        .expect("kept model");
    assert_eq!(kept.context_window, 200_000);
    assert_eq!(kept.max_tokens, 8000);
    assert_eq!(kept.cost_input, 1.5);
    // An untouched model's level list is left to the Agent, so an inherited
    // provider-level list is not frozen into a model-level one.
    assert!(kept.thinking_levels.is_empty());
    assert_eq!(kept.replace_thinking_levels, None);

    let printed = stdout(&cap);
    assert!(printed.contains("Added model acme/gpt-4o"), "{printed}");
    assert!(printed.contains("thinking=low,high"), "{printed}");
}

#[tokio::test]
async fn model_edits_and_removals_name_the_model_they_could_not_find() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, _cap) = Output::memory();
    let error = model_remove(&["acme/missing".to_string()], &out)
        .await
        .expect_err("refused");
    assert!(error.contains("no model `missing`"), "{error}");
    assert!(agent.seen_of("upsert_provider").is_empty());

    // A built-in provider's models come from the catalog.
    let (out, _cap) = Output::memory();
    let error = model(&["set".to_string(), "deepseek/m1".to_string()], &out)
        .await
        .expect_err("refused");
    assert!(error.contains("built-in provider"), "{error}");
}

#[tokio::test]
async fn a_single_level_probe_reports_a_refusal_as_an_answer() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond(
        "probe_thinking_level",
        r#"{"level":"high","ok":false,"error":"unsupported value"}"#,
    );
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, cap) = Output::memory();
    probe(
        &[
            "acme/m1".to_string(),
            "--level".to_string(),
            "high".to_string(),
        ],
        &out,
    )
    .await
    .expect("a verdict, not a failure");
    let printed = stdout(&cap);
    assert!(printed.contains("rejected  unsupported value"), "{printed}");
    assert!(printed.contains("Accepted: none"), "{printed}");

    let sent = agent.seen_of("probe_thinking_level");
    let probe = sent[0].thinking_probe.as_ref().expect("thinking_probe");
    assert_eq!(probe.provider_id, "acme");
    assert_eq!(probe.model_id, "m1");
    assert_eq!(probe.level, "high");
    // Nothing is restated: the Agent resolves the configured model's wire
    // details, and the stored key is used.
    assert!(probe.api.is_empty() && probe.base_url.is_empty() && probe.api_key.is_empty());
}

#[tokio::test]
async fn a_failed_calibration_is_a_command_failure() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond(
        "probe_thinking_level",
        r#"{"level":"default","ok":false,"error":"invalid api key"}"#,
    );
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, cap) = Output::memory();
    let error = probe(&["acme/m1".to_string()], &out)
        .await
        .expect_err("calibration failure is not a level verdict");
    assert!(error.contains("calibration request"), "{error}");
    assert!(error.contains("invalid api key"), "{error}");
    // The report still names what was tried, and the calibration came first.
    let printed = stdout(&cap);
    assert!(printed.contains("default   rejected"), "{printed}");
    let sent = agent.seen_of("probe_thinking_level");
    // One call only: with a broken endpoint no later verdict would mean
    // anything, so the run stops instead of spending one call per level.
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(
        sent[0].thinking_probe.as_ref().expect("probe").level,
        "default"
    );
}

#[tokio::test]
async fn an_explicit_probe_target_travels_verbatim() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond("probe_thinking_level", r#"{"level":"low","ok":true}"#);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, _cap) = Output::memory();
    probe(
        &[
            "newco/qwen".to_string(),
            "--level".to_string(),
            "low".to_string(),
            "--api".to_string(),
            "openai-completions".to_string(),
            "--base-url".to_string(),
            "https://newco.example.test".to_string(),
            "--key".to_string(),
            "sk-probe".to_string(),
        ],
        &out,
    )
    .await
    .expect("probed");
    let sent = agent.seen_of("probe_thinking_level");
    let probe = sent[0].thinking_probe.as_ref().expect("probe");
    assert_eq!(probe.api, "openai-completions");
    assert_eq!(probe.base_url, "https://newco.example.test");
    assert_eq!(probe.api_key, "sk-probe");
}

#[tokio::test]
async fn removals_report_what_the_agent_did() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, _cap) = Output::memory();
    let error = provider_remove(&["deepseek".to_string()], &out)
        .await
        .expect_err("refused");
    assert!(error.contains("cannot be removed"), "{error}");

    let (out, cap) = Output::memory();
    model_remove(&["acme/m1".to_string()], &out)
        .await
        .expect("removed");
    assert!(stdout(&cap).contains("Removed model acme/m1."));
    let sent = agent.seen_of("upsert_provider");
    assert_eq!(sent.len(), 1);
    assert!(sent[0]
        .provider_config
        .as_ref()
        .expect("provider_config")
        .models
        .is_empty());
}

#[tokio::test]
async fn provider_removal_distinguishes_an_unknown_id_a_refusal_and_a_success() {
    let _guard = crate::test_env::lock_env().await;

    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);
    let (out, _cap) = Output::memory();
    let error = provider_remove(&["nosuch".to_string()], &out)
        .await
        .expect_err("an unknown provider is not removed");
    assert_eq!(error, "provider `nosuch` is not configured.");
    assert!(agent.seen_of("delete_provider").is_empty());
    drop(_env);

    let mut refused = MockAgent::respond("list_providers", VIEW);
    refused.fail_types.insert("delete_provider".to_string());
    let addr = spawn_mock(refused).await;
    let _env = env_for(&addr);
    let (out, _cap) = Output::memory();
    let error = provider_remove(&["acme".to_string()], &out)
        .await
        .expect_err("the Agent refused the delete");
    assert_eq!(error, "failed to remove `acme`: boom");
    drop(_env);

    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);
    let (out, cap) = Output::memory();
    provider_remove(&["acme".to_string()], &out)
        .await
        .expect("the configured provider is removed");
    let deleted = agent.seen_of("delete_provider");
    assert_eq!(deleted.len(), 1, "{deleted:?}");
    assert!(stdout(&cap).contains("acme"), "{}", stdout(&cap));
}

#[test]
fn model_defaults_and_numeric_refusals_are_explicit() {
    let bare = provider_model_from_view(&json!({"id": "bare"}));
    assert_eq!(bare.modalities, ["text"]);
    assert_eq!(bare.reasoning, Some(true));

    let error = parse_positive_int("--context-window", "0").unwrap_err();
    assert_eq!(error, "--context-window must be positive, got 0");
    let error = parse_price("--input-cost", "-1").unwrap_err();
    assert_eq!(
        error,
        "--input-cost must be a non-negative number, got `-1`"
    );
}

/// An invented flag must fail loudly, never be dropped: the whole point of the
/// shared parser is that a typo cannot look like a successful write.
#[tokio::test]
async fn an_unknown_option_is_refused() {
    let (out, _cap) = Output::memory();
    let error = model_set(&["acme/m1".to_string(), "--jsno".to_string()], &out)
        .await
        .expect_err("refused");
    assert!(error.contains("unknown option"), "{error}");
}

/// A view the Agent refuses is reported the way every command in this group
/// reports it: the sentence as the command's error, and one document carrying
/// `error` under `--json` (the caller is a script, so it must parse either way).
#[tokio::test]
async fn a_view_the_agent_refuses_is_reported_in_both_renderings() {
    let _guard = crate::test_env::lock_env().await;
    let mut agent = MockAgent::default();
    agent.fail_types.insert("list_providers".to_string());
    let addr = spawn_mock(agent).await;
    let _env = env_for(&addr);

    let (out, _cap) = Output::memory();
    let error = providers(&[], &out).await.expect_err("refused");
    assert!(
        error.contains("failed to read the provider configuration: boom"),
        "{error}"
    );

    let (out, cap) = Output::memory();
    let error = providers(&["--json".to_string()], &out)
        .await
        .expect_err("refused");
    assert_eq!(error, crate::HANDLED_EXIT);
    let document: Value = serde_json::from_str(&stdout(&cap)).expect("one document");
    assert_eq!(
        document["error"], "failed to read the provider configuration: boom",
        "{document}"
    );
}

/// Every shape the four commands cannot read is refused before the Agent is
/// touched, and each refusal names the part that was wrong rather than the
/// usage line the caller already read.
#[tokio::test]
async fn every_unreadable_shape_is_refused_before_any_agent_call() {
    let (out, _cap) = Output::memory();

    // No subcommand, an unknown one, and a `set` with no provider id.
    assert_eq!(provider(&[], &out).await.unwrap_err(), PROVIDER_USAGE);
    assert_eq!(
        provider(&["nope".to_string()], &out).await.unwrap_err(),
        PROVIDER_USAGE
    );
    assert_eq!(
        provider(&["set".to_string()], &out).await.unwrap_err(),
        PROVIDER_USAGE
    );
    assert_eq!(
        provider_remove(&[], &out).await.unwrap_err(),
        PROVIDER_USAGE
    );

    // Setting and clearing one field at once: the caller meant one of them.
    assert_eq!(
        provider(
            &[
                "set".to_string(),
                "deepseek".to_string(),
                "--key".to_string(),
                "k".to_string(),
                "--clear-key".to_string(),
            ],
            &out,
        )
        .await
        .unwrap_err(),
        "use --key or --clear-key, not both"
    );
    assert_eq!(
        provider(
            &[
                "set".to_string(),
                "deepseek".to_string(),
                "--base-url".to_string(),
                "https://x.test".to_string(),
                "--clear-base-url".to_string(),
            ],
            &out,
        )
        .await
        .unwrap_err(),
        "use --base-url or --clear-base-url, not both"
    );

    // The same three shapes on the model side, plus a reference that is not
    // `provider/model` and the two conflicting pairs.
    assert_eq!(model(&[], &out).await.unwrap_err(), MODEL_USAGE);
    assert_eq!(
        model(&["nope".to_string()], &out).await.unwrap_err(),
        MODEL_USAGE
    );
    assert_eq!(
        model(&["set".to_string()], &out).await.unwrap_err(),
        MODEL_USAGE
    );
    assert_eq!(model_remove(&[], &out).await.unwrap_err(), MODEL_USAGE);
    for bad in ["acme", "/m1", "acme/"] {
        let error = model(&["set".to_string(), bad.to_string()], &out)
            .await
            .unwrap_err();
        assert!(
            error.starts_with(&format!("expected <provider>/<model>, got `{bad}`")),
            "{error}"
        );
        assert!(error.ends_with(MODEL_USAGE), "{error}");
    }
    let error = model_remove(&["acme".to_string()], &out).await.unwrap_err();
    assert!(
        error.starts_with("expected <provider>/<model>, got `acme`"),
        "{error}"
    );
    assert_eq!(
        model(
            &[
                "set".to_string(),
                "acme/m1".to_string(),
                "--images".to_string(),
                "--text-only".to_string(),
            ],
            &out,
        )
        .await
        .unwrap_err(),
        "use --images or --text-only, not both"
    );
    assert_eq!(
        model(
            &[
                "set".to_string(),
                "acme/m1".to_string(),
                "--thinking-levels".to_string(),
                "low".to_string(),
                "--clear-thinking-levels".to_string(),
            ],
            &out,
        )
        .await
        .unwrap_err(),
        "use --thinking-levels or --clear-thinking-levels, not both"
    );

    // And on the probe side: no reference, a bad one, both level flags, an
    // empty level, and a level list that names nothing.
    assert_eq!(probe(&[], &out).await.unwrap_err(), PROBE_USAGE);
    for bad in ["acme", "acme/"] {
        let error = probe(&[bad.to_string()], &out).await.unwrap_err();
        assert!(
            error.starts_with(&format!("expected <provider>/<model>, got `{bad}`")),
            "{error}"
        );
        assert!(error.ends_with(PROBE_USAGE), "{error}");
    }
    assert_eq!(
        probe(
            &[
                "acme/m1".to_string(),
                "--level".to_string(),
                "low".to_string(),
                "--levels".to_string(),
                "high".to_string(),
            ],
            &out,
        )
        .await
        .unwrap_err(),
        "use --level or --levels, not both"
    );
    assert_eq!(
        probe(
            &["acme/m1".to_string(), "--level".to_string(), String::new(),],
            &out,
        )
        .await
        .unwrap_err(),
        "--level needs a level name"
    );
    assert_eq!(
        probe(
            &[
                "acme/m1".to_string(),
                "--levels".to_string(),
                " , ".to_string(),
            ],
            &out,
        )
        .await
        .unwrap_err(),
        "--levels named no level: pass off,low,high,..."
    );
}

/// A built-in provider's only writable fields are its key and address, so a
/// write that names neither is refused instead of sending an empty update.
#[tokio::test]
async fn a_builtin_write_that_changes_nothing_is_refused() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, _cap) = Output::memory();
    let error = provider(&["set".to_string(), "deepseek".to_string()], &out)
        .await
        .expect_err("refused");
    assert!(
        error.contains("no provider changes were supplied"),
        "{error}"
    );
    assert!(agent.seen_of("upsert_provider").is_empty());
}

/// A write the Agent refuses is reported with the verb the caller was doing —
/// update, create, save, remove — because the Agent's own sentence says what
/// was wrong, not which of the four commands sent it.
#[tokio::test]
async fn a_write_the_agent_refuses_names_the_operation_it_was_doing() {
    let _guard = crate::test_env::lock_env().await;
    let mut agent = MockAgent::respond("list_providers", VIEW);
    agent.fail_types.insert("upsert_provider".to_string());
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, _cap) = Output::memory();
    assert_eq!(
        provider(
            &[
                "set".to_string(),
                "deepseek".to_string(),
                "--key".to_string(),
                "sk-live".to_string(),
            ],
            &out,
        )
        .await
        .unwrap_err(),
        "failed to update `deepseek`: boom"
    );

    let (out, _cap) = Output::memory();
    assert_eq!(
        provider(
            &[
                "set".to_string(),
                "acme".to_string(),
                "--name".to_string(),
                "Acme Renamed".to_string(),
            ],
            &out,
        )
        .await
        .unwrap_err(),
        "failed to update `acme`: boom"
    );

    let (out, _cap) = Output::memory();
    assert_eq!(
        provider(
            &[
                "set".to_string(),
                "newco".to_string(),
                "--name".to_string(),
                "New Co".to_string(),
                "--api".to_string(),
                "anthropic".to_string(),
                "--base-url".to_string(),
                "https://newco.example.test".to_string(),
            ],
            &out,
        )
        .await
        .unwrap_err(),
        "failed to create `newco`: boom"
    );

    let (out, _cap) = Output::memory();
    assert_eq!(
        model(
            &[
                "set".to_string(),
                "acme/m1".to_string(),
                "--name".to_string(),
                "Model One".to_string(),
            ],
            &out,
        )
        .await
        .unwrap_err(),
        "failed to save `acme/m1`: boom"
    );

    let (out, _cap) = Output::memory();
    assert_eq!(
        model_remove(&["acme/m1".to_string()], &out)
            .await
            .unwrap_err(),
        "failed to remove `acme/m1`: boom"
    );
}

/// Under `--json` a write prints the view the Agent answered *after* it, not a
/// summary of the request: that document is what the next command reads.
#[tokio::test]
async fn a_write_as_json_prints_the_whole_view_after_it() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, cap) = Output::memory();
    provider(
        &[
            "set".to_string(),
            "acme".to_string(),
            "--name".to_string(),
            "Acme Renamed".to_string(),
            "--json".to_string(),
        ],
        &out,
    )
    .await
    .expect("edited");
    let document: Value = serde_json::from_str(&stdout(&cap)).expect("one document");
    assert_eq!(document["custom"][0]["id"], "acme");

    let (out, cap) = Output::memory();
    model(
        &[
            "set".to_string(),
            "acme/m1".to_string(),
            "--name".to_string(),
            "Model One".to_string(),
            "--json".to_string(),
        ],
        &out,
    )
    .await
    .expect("saved");
    let document: Value = serde_json::from_str(&stdout(&cap)).expect("one document");
    assert_eq!(document["custom"][0]["models"][0]["id"], "m1");

    let (out, cap) = Output::memory();
    model_remove(&["acme/m1".to_string(), "--json".to_string()], &out)
        .await
        .expect("removed");
    let document: Value = serde_json::from_str(&stdout(&cap)).expect("one document");
    assert!(document["custom"].is_array(), "{document}");
}

/// The view is read twice (before the write and after it), and the second read
/// is the one that proves the write landed. A refusal there is still the
/// command's own sentence, not a success.
#[tokio::test]
async fn a_read_after_the_write_that_fails_is_still_a_failure() {
    let _guard = crate::test_env::lock_env().await;

    for command in [
        "provider set",
        "provider remove",
        "model set",
        "model remove",
    ] {
        let mut agent = MockAgent::respond("list_providers", VIEW);
        agent.fail_after.insert("list_providers".to_string(), 1);
        let addr = spawn_mock(agent).await;
        let _env = env_for(&addr);
        let (out, _cap) = Output::memory();
        let error = match command {
            "provider set" => provider(
                &[
                    "set".to_string(),
                    "acme".to_string(),
                    "--name".to_string(),
                    "Acme Renamed".to_string(),
                ],
                &out,
            )
            .await
            .unwrap_err(),
            "provider remove" => provider_remove(&["acme".to_string()], &out)
                .await
                .unwrap_err(),
            "model set" => model(
                &[
                    "set".to_string(),
                    "acme/m1".to_string(),
                    "--name".to_string(),
                    "Model One".to_string(),
                ],
                &out,
            )
            .await
            .unwrap_err(),
            _ => model_remove(&["acme/m1".to_string()], &out)
                .await
                .unwrap_err(),
        };
        assert_eq!(
            error, "failed to read the provider configuration: boom",
            "{command}"
        );
    }
}

/// A model write on a provider that does not exist names the command that
/// creates it, because "not configured" and "not found" are different fixes.
#[tokio::test]
async fn a_model_write_names_the_command_that_creates_its_provider() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, _cap) = Output::memory();
    let error = model(&["set".to_string(), "nosuch/m1".to_string()], &out)
        .await
        .expect_err("refused");
    assert!(
        error.starts_with("provider `nosuch` is not configured; create it with"),
        "{error}"
    );
    assert!(
        error.contains(
            "future models provider set nosuch --name <name> --api <api> --base-url <url>"
        ),
        "{error}"
    );
}

/// A model the editors never filled in still prints one complete line: an
/// absent name, level list and modality are defaults, not omissions.
#[tokio::test]
async fn a_model_line_without_optional_settings_prints_its_defaults() {
    let _guard = crate::test_env::lock_env().await;
    const BARE: &str = r#"{"builtin":[],"custom":[
        {"id":"bare","name":"Bare","api":"openai-completions","baseUrl":"","hasApiKey":false,
         "models":[{"id":"x1"}]}]}"#;
    let agent = MockAgent::respond("list_providers", BARE);
    let addr = spawn_mock(agent).await;
    let _env = env_for(&addr);

    let (out, cap) = Output::memory();
    providers(&[], &out).await.expect("providers");
    let printed = stdout(&cap);
    assert!(
        printed.contains("\n  x1  ctx=0  max=0  input=text  thinking=none  price("),
        "{printed}"
    );
    assert!(
        printed.contains("0 built-in providers, 1 custom providers"),
        "{printed}"
    );
}

/// Editing a stored model starts from what the Agent already has and changes
/// only the fields the caller named — the opposite of an accidental reset.
#[tokio::test]
async fn editing_a_stored_model_changes_only_the_named_fields() {
    let _guard = crate::test_env::lock_env().await;
    let agent = MockAgent::respond("list_providers", VIEW);
    let addr = spawn_mock(agent.clone()).await;
    let _env = env_for(&addr);

    let (out, cap) = Output::memory();
    model(
        &[
            "set".to_string(),
            "acme/m1".to_string(),
            "--text-only".to_string(),
            "--clear-thinking-levels".to_string(),
            "--input-cost".to_string(),
            "2.5".to_string(),
            "--cache-write-cost".to_string(),
            "0.5".to_string(),
        ],
        &out,
    )
    .await
    .expect("saved");

    let sent = agent.seen_of("upsert_provider");
    assert_eq!(sent.len(), 1);
    let config = sent[0].provider_config.as_ref().expect("provider_config");
    // An edit is still a whole-list replace, so the stored model must come back
    // once, carrying the fields the caller did not name.
    assert_eq!(config.models.len(), 1, "{:?}", config.models);
    let saved = &config.models[0];
    assert_eq!(saved.id, "m1");
    assert_eq!(saved.name, "Model One");
    assert_eq!(saved.context_window, 200_000);
    assert_eq!(saved.max_tokens, 8000);
    assert_eq!(saved.modalities, ["text"]);
    // Clearing the list is an explicit "the Agent should store none".
    assert!(saved.thinking_levels.is_empty());
    assert_eq!(saved.replace_thinking_levels, Some(true));
    assert_eq!(saved.cost_input, 2.5);
    assert_eq!(saved.cost_output, 6.0);
    assert_eq!(saved.cost_cache_write, 0.5);

    // What is printed is the Agent's saved view, not the request: the test
    // above already asserted the request, so these two lines are the report.
    let printed = stdout(&cap);
    assert!(printed.contains("Saved model acme/m1"), "{printed}");
    assert!(printed.contains("  m1  Model One  ctx=200000"), "{printed}");
}

/// The Agent accepting the write and then not reporting the model is the one
/// state a caller cannot see for themselves, so it is refused rather than
/// printed as if it had landed.
#[tokio::test]
async fn a_write_the_saved_view_does_not_show_is_reported() {
    let _guard = crate::test_env::lock_env().await;
    let mut agent = MockAgent::respond("list_providers", VIEW);
    // Both reads answer the *old* view: the write is accepted, the model never
    // appears.
    agent
        .sequences
        .insert("list_providers".to_string(), vec![VIEW.to_string()]);
    let addr = spawn_mock(agent).await;
    let _env = env_for(&addr);

    let (out, cap) = Output::memory();
    let error = model(
        &[
            "set".to_string(),
            "acme/brand-new".to_string(),
            "--name".to_string(),
            "Brand New".to_string(),
        ],
        &out,
    )
    .await
    .expect_err("the model is not in the view");
    assert!(
        error.contains("the Agent accepted the write but `brand-new` is not in the saved view"),
        "{error}"
    );
    // Nothing was printed as if it had landed.
    assert!(stdout(&cap).is_empty(), "{}", stdout(&cap));
}

/// A probe report as one JSON document, and a probe that never ran reported as
/// the missing configuration it is.
#[tokio::test]
async fn a_probe_report_is_one_document_and_a_refused_probe_says_what_to_supply() {
    let _guard = crate::test_env::lock_env().await;

    let agent = MockAgent::respond("probe_thinking_level", r#"{"level":"low","ok":true}"#);
    let addr = spawn_mock(agent).await;
    let _env = env_for(&addr);
    let (out, cap) = Output::memory();
    probe(
        &[
            "acme/m1".to_string(),
            "--levels".to_string(),
            "low,high".to_string(),
            "--json".to_string(),
        ],
        &out,
    )
    .await
    .expect("probed");
    let document: Value = serde_json::from_str(&stdout(&cap)).expect("one document");
    assert_eq!(document["model"], "acme/m1");
    assert_eq!(document["probes"].as_array().map(Vec::len), Some(2));
    assert_eq!(document["accepted"], json!(["low", "low"]));

    let mut broken = MockAgent::default();
    broken.fail_types.insert("probe_thinking_level".to_string());
    let addr = spawn_mock(broken).await;
    let _env = env_for(&addr);
    let (out, _cap) = Output::memory();
    let error = probe(&["acme/m1".to_string()], &out)
        .await
        .expect_err("the probe did not complete");
    assert!(
        error.contains("the thinking-level probe did not complete: boom"),
        "{error}"
    );
    assert!(
        error.contains("A model that is not configured yet needs --api and --base-url."),
        "{error}"
    );
}
