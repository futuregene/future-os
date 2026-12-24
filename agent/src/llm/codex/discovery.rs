//! Capability checks deliberately stop before turn/start: no inference, no user history.
use super::{executable, thread_params, Model, ModelRequest, ResolvedModelTarget, Server};
use crate::models::{CliAdapter, CliAdapterExt, Registry};
use crate::types::{FunctionDef, ToolDef};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::io::AsyncReadExt;

#[derive(Clone)]
pub(crate) struct Status {
    pub enabled: bool,
    pub state: &'static str,
    version: Option<String>,
    checked_at_ms: Option<i64>,
    // A disable must invalidate a check in flight, even if followed by a new enable.
    pub generation: u64,
    // Never serialize raw discovery models (including their route and headers).
    discovered: Vec<Model>,
    pub(crate) selection: Option<Vec<String>>,
    pub(crate) login_suggested: bool,
    pub(crate) agy_quota: Option<Value>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            enabled: false,
            state: "disabled",
            version: None,
            discovered: Vec::new(),
            selection: None,
            login_suggested: false,
            agy_quota: None,
            checked_at_ms: None,
            generation: 0,
        }
    }
}

impl Status {
    pub(crate) fn checked(state: &'static str, version: Option<String>) -> Self {
        Self {
            enabled: true,
            state,
            version,
            checked_at_ms: Some(chrono::Utc::now().timestamp_millis()),
            ..Default::default()
        }
    }

    pub(crate) fn install(
        &mut self,
        adapter: CliAdapter,
        registry: &mut Registry,
        mut models: Vec<Model>,
    ) {
        let mut seen = std::collections::HashSet::new();
        models.retain(|m| {
            m.provider == adapter.provider()
                && m.base_url == adapter.endpoint()
                && seen.insert(m.id.clone())
        });
        self.discovered = models;
        self.apply_selection(adapter, registry);
    }

    pub(crate) fn apply_selection(&mut self, adapter: CliAdapter, registry: &mut Registry) {
        let selected = self
            .discovered
            .iter()
            .filter(|m| {
                self.selection
                    .as_ref()
                    .is_none_or(|ids| ids.contains(&m.id))
            })
            .cloned()
            .collect();
        let installed = registry.replace_cli_models(adapter, selected);
        // Selection can change during discovery; keep duplicate probes gated.
        if matches!(self.state, "ready" | "conflict") {
            self.state = if installed { "ready" } else { "conflict" };
        }
    }

    pub(crate) fn payload(&self, registry: &Registry) -> Value {
        let mut count = 0;
        let models: Vec<_> = self
            .discovered
            .iter()
            .map(|m| {
                let enabled = registry.live_cli_model(m).is_some();
                count += usize::from(enabled);
                // Never advertise unknown tariffs or a user's zero price override as free.
                let free = m.provider == super::super::opencode::PROVIDER
                    && m.compat.get("openCodeFree")==Some(&Value::Bool(true));
                let configured = registry.cli_override(m);
                let m = configured.as_ref().unwrap_or(m);
                let calibrated=super::super::agy::calibrated(m);
                let m=calibrated.as_ref().unwrap_or(m);
                let media = m.input_modalities();
                json!({
                    "id": m.id,
                    "label": if m.name.is_empty() { &m.id } else { &m.name },
                    "enabled": enabled,
                    "free": free,
                    "contextWindow":m.context_window,
                    "inputLimit":m.declared_input_limit,
                    "outputLimit":m.declared_output_limit,
                    "outputReserve":crate::models::effective_max_tokens(m),
                    "supportsImages": media.image, "supportsAudio": media.audio, "supportsVideo": media.video,
                })
            })
            .collect();
        let mut status = json!({
            "enabled": self.enabled, "state": self.state, "version": self.version,
            "checkedAtMs": self.checked_at_ms, "modelCount": count,
            "allModels": self.selection.is_none(), "models": models,
        });
        if self.login_suggested && self.state == "ready" {
            status["loginSuggested"] = json!(true);
        }
        if let Some(quota) = &self.agy_quota {
            status["agyQuota"] = quota.clone();
        }
        status
    }
}

pub(super) fn version(hello: &Value) -> Option<String> {
    let (_, version) = hello["userAgent"]
        .as_str()?
        .split_whitespace()
        .next()?
        .split_once('/')?;
    (!version.is_empty()
        && version.len() <= 64
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b)))
    .then(|| version.to_owned())
}

// Keep partial rows: e.g. model/list may provide only a default window while
// the version-matched cache also advertises a maximum and a usable percentage.
#[derive(Clone, Copy, Default)]
pub(super) struct WindowFields {
    default: Option<i32>,
    max: Option<i32>,
    percent: Option<i32>,
    pub(super) original_image: Option<bool>,
}

impl WindowFields {
    fn parse(row: &Value, id: &str) -> Self {
        let positive = |camel: &str, snake: &str| {
            [&row[camel], &row[snake]]
                .into_iter()
                .find_map(|v| i32::try_from(v.as_i64()?).ok().filter(|n| *n > 0))
        };
        let percent = row
            .get("effectiveContextWindowPercent")
            .or_else(|| row.get("effective_context_window_percent"));
        let valid_percent = percent
            .and_then(Value::as_i64)
            .filter(|n| (1..=100).contains(n));
        // Non-GPT rows are used as-is, not combined with extended GPT settings.
        if !id.starts_with("gpt-") && percent.is_some() && valid_percent.is_none() {
            return Self::default();
        }
        Self {
            original_image: row
                .get("supportsImageDetailOriginal")
                .or_else(|| row.get("supports_image_detail_original"))
                .and_then(Value::as_bool),
            default: positive("contextWindow", "context_window"),
            max: positive("maxContextWindow", "max_context_window"),
            percent: valid_percent.map(|n| n as i32),
        }
    }
}

pub(super) type Windows = HashMap<String, WindowFields>;

pub(super) fn window(row: &Value, id: &str, cached: WindowFields) -> Option<super::CodexWindow> {
    let live = WindowFields::parse(row, id);
    let (raw, percent) = if id.starts_with("gpt-") {
        (
            live.max
                .or(cached.max)
                .or(live.default)
                .or(cached.default)
                .unwrap_or(super::GPT_FALLBACK.raw),
            live.percent
                .or(cached.percent)
                .unwrap_or(super::GPT_FALLBACK.percent),
        )
    } else {
        // Non-GPT threads do not request an extended window.
        let fields = if live.default.is_some() { live } else { cached };
        (fields.default?, fields.percent.unwrap_or(100))
    };
    let window = super::CodexWindow {
        raw,
        percent,
        explicit: false,
    };
    (window.effective() > 0).then_some(window)
}

pub(super) fn windows(cache: &Value, version: &str) -> Windows {
    if cache["client_version"] != version {
        return HashMap::new();
    }
    cache["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row["slug"].as_str()?;
            Some((id.to_owned(), WindowFields::parse(row, id)))
        })
        .collect()
}

pub(super) async fn cached_windows(version: &str) -> Option<Windows> {
    let dir = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| crate::utils::home_dir().join(".codex"));
    let path = dir.join("models_cache.json");
    let meta = tokio::fs::metadata(&path).await.ok()?;
    const LIMIT: u64 = 8 * 1024 * 1024;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut data = Vec::new();
    tokio::fs::File::open(path)
        .await
        .ok()?
        .take(LIMIT)
        .read_to_end(&mut data)
        .await
        .ok()?;
    Some(windows(&serde_json::from_slice(&data).ok()?, version))
}

async fn check(status: &mut Status) -> Result<Vec<Model>> {
    status.state = "not_installed";
    let binary = executable().context("missing CLI")?;
    status.state = "incompatible";
    let mut server = Server::connect(binary).await?;
    status.version.clone_from(&server.version);
    status.state = "failed";
    let account = server
        .call("account/read", json!({"refreshToken":false}))
        .await?;
    if !super::account_available(&account) {
        status.state = "login_required";
        return Ok(vec![]);
    }
    let models = server.models().await?;
    let Some(first) = models.first() else {
        status.state = "no_models";
        return Ok(vec![]);
    };
    status.state = "incompatible";
    let target = ResolvedModelTarget::from_model(first, String::new(), None, None)?;
    let request = ModelRequest {
        model: first.id.clone(),
        system_prompt: String::new(),
        messages: vec![],
        tools: vec![ToolDef {
            tool_type: "function".into(),
            function: FunctionDef {
                name: "future_health_check".into(),
                description: "Compatibility check".into(),
                parameters: json!({"type":"object"}),
            },
        }],
    };
    let start = server
        .call("thread/start", thread_params(&target, &request)?)
        .await?;
    ensure!(
        start["isolatedDynamicTools"] == true
            && start["thread"]["ephemeral"] == true
            && start["model"] == first.id,
        "unsupported isolated thread"
    );
    let thread = start["thread"]["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("missing thread")?;
    server.call("thread/inject_items", json!({"threadId":thread, "items":[{"type":"message","role":"user","content":[{"type":"input_text","text":"Compatibility check"}]}]})).await?;
    status.state = "ready";
    Ok(models)
}

pub(crate) async fn discover() -> (Status, Vec<Model>) {
    let mut status = Status {
        enabled: true,
        ..Default::default()
    };
    let models = match tokio::time::timeout(Duration::from_secs(10), check(&mut status)).await {
        Ok(Ok(models)) => models,
        Ok(Err(e)) => {
            if e.is::<super::LoginRequired>() {
                status.state = "login_required";
            }
            vec![] // Never expose account diagnostics.
        }
        Err(_) => {
            status.state = "timeout";
            vec![]
        }
    };
    status.checked_at_ms = Some(chrono::Utc::now().timestamp_millis());
    (status, models)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conflicts_leave_user_providers_alone() {
        let mut registry = crate::models::Registry::from_models_and_auth(
            vec![],
            r#"{"codex-cli":{"type":"api_key","key":"existing"}}"#,
        );
        let mut status = Status {
            enabled: true,
            state: "ready",
            ..Default::default()
        };
        status.install(
            CliAdapter::Codex,
            &mut registry,
            vec![super::super::model(&json!({"model":"test"})).unwrap()],
        );
        assert_eq!(status.state, "conflict");
        assert_eq!(status.payload(&registry)["modelCount"], 0);
        assert!(registry.resolve("codex-cli/test").is_none());
    }

    #[test]
    fn cache_merges_per_field_and_requires_a_matching_version() {
        let cache = json!({"client_version":"0.179.0","models":[{
            "slug":"gpt-test","context_window":272000,"max_context_window":2000000,
            "effective_context_window_percent":90
        }]});
        let v = version(&json!({"userAgent":"future_os/0.179.0 (Mac OS)"})).unwrap();
        let cached = windows(&cache, &v);
        assert!(windows(&cache, "0.180.0").is_empty());
        for (row, expected) in [
            (
                json!({"model":"gpt-test","contextWindow":500000}),
                1_800_000,
            ),
            (
                json!({"model":"gpt-test","maxContextWindow":1500000}),
                1_350_000,
            ),
            (
                json!({"model":"gpt-test","effectiveContextWindowPercent":80}),
                1_600_000,
            ),
            (
                json!({"model":"gpt-test","maxContextWindow":-1,"effectiveContextWindowPercent":101}),
                1_800_000,
            ),
            (json!({"model":"gpt-other","contextWindow":500000}), 475_000),
        ] {
            let model = super::super::model_with_cache(&row, &cached).unwrap();
            assert_eq!(model.context_window, expected);
        }
    }

    #[test]
    fn non_gpt_uses_default_and_rejects_invalid_windows() {
        let effective = |row: Value| {
            window(&row, "a", WindowFields::default()).map(super::super::CodexWindow::effective)
        };
        assert_eq!(
            effective(
                json!({"context_window":272000,"max_context_window":872000,"effective_context_window_percent":95})
            ),
            Some(258400)
        );
        assert_eq!(effective(json!({"contextWindow":500000})), Some(500000));
        for row in [
            json!({"max_context_window":900000}),
            json!({"context_window":-1}),
            json!({"contextWindow":i64::MAX}),
            json!({"context_window":1000,"effective_context_window_percent":101}),
        ] {
            assert_eq!(effective(row), None);
        }
    }
}
