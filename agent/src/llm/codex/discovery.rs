//! Capability checks deliberately stop before turn/start: no inference, no user history.
use super::{executable, thread_params, Model, ModelRequest, ResolvedModelTarget, Server};
use crate::types::{FunctionDef, ToolDef};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::io::AsyncReadExt;

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub enabled: bool,
    pub state: &'static str,
    version: Option<String>,
    model_count: usize,
    checked_at_ms: Option<i64>,
    // A disable must invalidate a check in flight, even if followed by a new enable.
    #[serde(skip)]
    pub generation: u64,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            enabled: false,
            state: "disabled",
            version: None,
            model_count: 0,
            checked_at_ms: None,
            generation: 0,
        }
    }
}

impl Status {
    pub fn install(&mut self, registry: &mut crate::models::Registry, models: Vec<Model>) {
        self.model_count = models.len();
        if !registry.replace_codex_models(models) {
            self.model_count = 0;
            self.state = "conflict";
        }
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

// GPT threads explicitly request an extended window. Apply Codex's limit and
// effective percentage once; other models still use the default window.
pub(super) fn window(row: &Value, id: &str) -> Option<i32> {
    let default = row
        .get("contextWindow")
        .or_else(|| row.get("context_window"));
    let n = if id.starts_with("gpt-") {
        row.get("maxContextWindow")
            .or_else(|| row.get("max_context_window"))
            .filter(|v| !v.is_null())
            .or(default)?
            .as_i64()?
            .min(i64::from(super::GPT_THREAD_WINDOW))
    } else {
        default?.as_i64()?
    };
    let pct = match row
        .get("effectiveContextWindowPercent")
        .or_else(|| row.get("effective_context_window_percent"))
    {
        Some(p) => p.as_i64()?,
        None => 100,
    };
    if !(1..=100).contains(&pct) || !(1..=i64::from(i32::MAX)).contains(&n) {
        return None;
    }
    i32::try_from(n * pct / 100).ok().filter(|w| *w > 0)
}

fn windows(cache: &Value, version: &str) -> HashMap<String, i32> {
    if cache["client_version"] != version {
        return HashMap::new();
    }
    cache["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row["slug"].as_str()?;
            Some((id.to_owned(), window(row, id)?))
        })
        .collect()
}

pub(super) async fn cached_windows(version: &str) -> Option<HashMap<String, i32>> {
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
    let account = server
        .call("account/read", json!({"refreshToken":false}))
        .await?;
    if account["account"].is_null() && account["requiresOpenaiAuth"] != false {
        status.state = "login_required";
        return Ok(vec![]);
    }
    let models = server.models().await?;
    let Some(first) = models.first() else {
        status.state = "no_models";
        return Ok(vec![]);
    };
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
        Ok(Err(_)) => vec![], // Do not forward server errors containing local account details.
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
            &mut registry,
            vec![super::super::model(&json!({"model":"test"})).unwrap()],
        );
        assert_eq!(status.state, "conflict");
        assert_eq!(status.model_count, 0);
        assert!(registry.resolve("codex-cli/test").is_none());
    }

    #[test]
    fn uses_effective_default_not_extended_max_and_rejects_bad_metadata() {
        let cache = json!({"client_version":"0.179.0","models":[{"slug":"a","context_window":272000,"max_context_window":872000,"effective_context_window_percent":95}]});
        let v = version(&json!({"userAgent":"future_os/0.179.0 (Mac OS)"})).unwrap();
        assert_eq!(windows(&cache, &v)["a"], 258400);
        assert_eq!(window(&cache["models"][0], "gpt-6.3-astra"), Some(828400));
        assert_eq!(
            window(
                &json!({"maxContextWindow":2000000,"effectiveContextWindowPercent":95}),
                "gpt-test"
            ),
            Some(828400)
        );
        assert!(windows(&cache, "0.180.0").is_empty());
        assert_eq!(
            window(
                &json!({"contextWindow":500000,"effectiveContextWindowPercent":95}),
                "a"
            ),
            Some(475000)
        );
        for row in [
            json!({"max_context_window":900000}),
            json!({"context_window":-1}),
            json!({"contextWindow":i64::MAX}),
            json!({"context_window":1000,"effective_context_window_percent":101}),
        ] {
            assert_eq!(window(&row, "a"), None);
        }
    }
}
