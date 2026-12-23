//! App actions: agent/CLI-callable operations an app declares in `app.json`.
//!
//! Each action names one of the app's own `/api/...` routes, so invoking it
//! goes through the same loopback service, app session token and route
//! handling as the page itself. The manifest validation in [`manifest`] keeps
//! action paths inside the app, and the call keeps the service's auth boundary:
//! only a freshly minted token for that app is used.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::manifest::{self, AppAction};
use super::server;

/// Default budget for one action call. An action is a single app route; a route
/// that needs minutes of work belongs in the app's background refresh, not in
/// an action request.
pub const DEFAULT_TIMEOUT_MS: u64 = 15_000;

/// `FUTURE_APP_ACTION_TIMEOUT_MS` overrides the action timeout (tests use a
/// short budget to exercise timeout propagation).
fn action_timeout() -> Duration {
    let ms = std::env::var("FUTURE_APP_ACTION_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_TIMEOUT_MS);
    Duration::from_millis(ms)
}

fn resolve_action<'a>(
    app: &str,
    actions: &'a [AppAction],
    action_id: &str,
) -> Result<&'a AppAction, String> {
    if actions.is_empty() {
        return Err(format!("app {app} declares no actions in app.json"));
    }
    actions
        .iter()
        .find(|action| action.id == action_id)
        .ok_or_else(|| {
            let known: Vec<&str> = actions.iter().map(|action| action.id.as_str()).collect();
            format!(
                "unknown action {action_id:?} for app {app} (available: {})",
                known.join(", ")
            )
        })
}

/// List the actions one app declares, validating its manifest.
pub fn actions(id: &str) -> Result<Vec<AppAction>, String> {
    if !manifest::valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let root = manifest::root();
    let app = manifest::load(&root, id).map_err(|error| format!("{id}: {error}"))?;
    Ok(app.actions)
}

/// One action call's outcome: the declared action, HTTP status and raw body.
/// A non-2xx status is returned to the caller (the CLI turns it into a
/// failure); transport and timeout errors are `Err`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionCall {
    pub app: String,
    pub action: AppAction,
    pub status: u16,
    #[serde(skip)]
    pub body: Vec<u8>,
}

impl ActionCall {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn result(&self) -> ActionCallResult {
        ActionCallResult {
            app: self.app.clone(),
            action: self.action.clone(),
            status: self.status,
            ok: self.ok(),
            body: self.text(),
        }
    }
}

/// Serializable action outcome for the desktop palette and other UI callers.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionCallResult {
    pub app: String,
    pub action: AppAction,
    pub status: u16,
    pub ok: bool,
    pub body: String,
}

/// Invoke one declared action and return its JSON-friendly result.
pub fn call_result(
    id: &str,
    action_id: &str,
    body: Option<&str>,
) -> Result<ActionCallResult, String> {
    call(id, action_id, body).map(|outcome| outcome.result())
}

/// Invoke one declared action through the app's local route.
pub fn call(id: &str, action_id: &str, body: Option<&str>) -> Result<ActionCall, String> {
    if !manifest::valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let root = manifest::root();
    let app = manifest::load(&root, id).map_err(|error| format!("{id}: {error}"))?;
    let action = resolve_action(id, &app.actions, action_id)?.clone();
    if let Some(raw) = body {
        serde_json::from_str::<serde_json::Value>(raw).map_err(|error| {
            format!("action {action_id} body must be valid JSON (--json-body): {error}")
        })?;
    }
    let method = action.method.trim().to_ascii_uppercase();
    let (base, session) = server::session(id)?;
    let url = format!("{base}/a/{id}{}", action.path);
    let auth = format!("Bearer {session}");
    let mut headers = vec![("authorization", auth.as_str())];
    if body.is_some() {
        headers.push(("content-type", "application/json"));
    }
    let response = server::request_with_timeout(
        &method,
        &url,
        &headers,
        body.map(str::as_bytes),
        action_timeout(),
    )
    .map_err(|error| format!("action {action_id} on app {id} failed: {error}"))?;
    Ok(ActionCall {
        app: id.to_string(),
        action,
        status: response.status,
        body: response.body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(id: &str, method: &str, path: &str) -> AppAction {
        AppAction {
            id: id.to_string(),
            title: None,
            description: None,
            method: method.to_string(),
            path: path.to_string(),
        }
    }

    #[test]
    fn action_lookup_names_what_exists() {
        let actions = vec![
            action("refresh", "POST", "/api/refresh"),
            action("status", "GET", "/api/status"),
        ];
        assert_eq!(
            resolve_action("demo", &actions, "refresh").unwrap().id,
            "refresh"
        );
        let missing = resolve_action("demo", &actions, "nope").unwrap_err();
        assert!(missing.contains("unknown action"), "{missing}");
        assert!(missing.contains("refresh, status"), "{missing}");
        let none = resolve_action("demo", &[], "nope").unwrap_err();
        assert!(none.contains("declares no actions"), "{none}");
    }

    #[test]
    fn unknown_apps_and_actions_fail_before_any_host_starts() {
        let error = actions("../x").unwrap_err();
        assert!(error.contains("invalid app id"), "{error}");
        let error = actions("futureos-actions-missing").unwrap_err();
        assert!(error.contains("futureos-actions-missing"), "{error}");

        let root = manifest::root();
        let id = "futureos-actions-missing";
        let _ = std::fs::remove_dir_all(manifest::app_dir(&root, id));
        let error = call(id, "status", None).unwrap_err();
        assert!(error.contains(id), "{error}");
    }
}
