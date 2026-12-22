//! Remote app commands (phone / paired desktop → host).
//!
//! The app runtime is loopback-only, so a remote client cannot reach it
//! directly. `list_apps` answers the catalogue, `open_app` returns one app's
//! page as a self-contained bundle with the remote bridge installed,
//! `app_http` proxies the page's API/static requests back to the loopback
//! runtime, `app_action` invokes a manifest-declared action with the same
//! result shape as the local desktop command, and `app_status` reports the
//! same live diagnostics as the local `apps_status` command without starting
//! the service.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use future_remote_protocol::IncomingCmd;
use future_remote_server::services::ReplySink;
use serde_json::{json, Map, Value};

use super::reply;

/// The largest app response one `app_http` reply may carry. The command reply
/// travels as one NATS message and must stay under its 1 MiB budget; base64
/// adds a third on top of the raw bytes.
const MAX_APP_HTTP_BODY: usize = 512 * 1024;

/// Upper bound on one `app_widget_summaries` batch. The app list only asks for
/// the widget apps on screen, so this is far above a normal view and keeps one
/// remote reply bounded.
const MAX_WIDGET_IDS: usize = 32;

/// Upper bound on one `app_status` selection. Omitting `ids` reports every
/// app; an explicit selection is capped so one remote reply stays bounded.
const MAX_STATUS_IDS: usize = 64;

pub(super) async fn execute(cmd: &IncomingCmd, sink: &dyn ReplySink) {
    match cmd.cmd_type.as_str() {
        "list_apps" => {
            let result = crate::runtime::run_blocking(|| {
                let mut data =
                    serde_json::to_value(crate::apps::list()).map_err(|error| error.to_string())?;
                // Creation has no app id yet. Resolve the shared repository on
                // this host, even for an empty catalogue or a renamed workspace.
                let root = crate::apps::manifest::root();
                let workspace = crate::store::find_workspace_by_path(&root)
                    .ok()
                    .flatten()
                    .or_else(|| crate::apps::workspace::ensure_workspace_root(&root).ok());
                data["workspaceId"] = json!(workspace.map(|row| row.id));
                Ok::<_, String>(data)
            })
            .await;
            match result {
                Ok(Ok(data)) => reply(sink, true, data, None).await,
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "open_app" => {
            let id = cmd.app_id.clone();
            let theme = cmd.app_theme.clone();
            let result = crate::runtime::run_blocking(move || {
                crate::apps::remote_bundle(
                    &id,
                    Some(theme.as_str()).filter(|theme| !theme.is_empty()),
                )
                .and_then(|bundle| serde_json::to_value(bundle).map_err(|error| error.to_string()))
            })
            .await;
            match result {
                Ok(Ok(data)) => reply(sink, true, data, None).await,
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "app_manifest" => {
            let have = match parse_app_have(cmd) {
                Ok(have) => have,
                Err(error) => {
                    reply(sink, false, Value::Null, Some(&error)).await;
                    return;
                }
            };
            let id = cmd.app_id.clone();
            let theme = cmd.app_theme.clone();
            let result = crate::runtime::run_blocking(move || {
                crate::apps::remote_manifest(
                    &id,
                    Some(theme.as_str()).filter(|theme| !theme.is_empty()),
                    &have,
                )
                .and_then(|manifest| {
                    serde_json::to_value(manifest).map_err(|error| error.to_string())
                })
            })
            .await;
            match result {
                Ok(Ok(data)) => reply(sink, true, data, None).await,
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "app_resource" => {
            let hash = match parse_app_hash(cmd) {
                Ok(hash) => hash,
                Err(error) => {
                    reply(sink, false, Value::Null, Some(&error)).await;
                    return;
                }
            };
            let id = cmd.app_id.clone();
            let response_id = cmd.app_id.clone();
            let response_hash = hash.clone();
            let result =
                crate::runtime::run_blocking(move || crate::apps::remote_resource(&id, &hash))
                    .await;
            match result {
                Ok(Ok(body)) => {
                    if body.len() > MAX_APP_HTTP_BODY {
                        reply(
                            sink,
                            false,
                            Value::Null,
                            Some(&format!(
                                "app resource is {} bytes, above the {}-byte remote limit",
                                body.len(),
                                MAX_APP_HTTP_BODY
                            )),
                        )
                        .await;
                        return;
                    }
                    reply(
                        sink,
                        true,
                        json!({
                            "appId": response_id,
                            "hash": response_hash,
                            "size": body.len(),
                            "body": URL_SAFE_NO_PAD.encode(&body),
                        }),
                        None,
                    )
                    .await
                }
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "app_bridge" => {
            let id = cmd.app_id.clone();
            let response_id = cmd.app_id.clone();
            let token = cmd.app_token.clone();
            if token.trim().is_empty() {
                reply(
                    sink,
                    false,
                    Value::Null,
                    Some("app session token is required"),
                )
                .await;
                return;
            }
            let theme = cmd.app_theme.clone();
            let result = crate::runtime::run_blocking(move || {
                crate::apps::remote_bridge(
                    &id,
                    &token,
                    Some(theme.as_str()).filter(|theme| !theme.is_empty()),
                )
            })
            .await;
            match result {
                Ok(Ok(script)) => {
                    reply(
                        sink,
                        true,
                        json!({"appId": response_id, "script": script}),
                        None,
                    )
                    .await
                }
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "renew_app_token" => {
            let id = cmd.app_id.clone();
            let result = crate::runtime::run_blocking(move || {
                crate::apps::remote_token(&id).map(|token| json!({"appId": &id, "token": token}))
            })
            .await;
            match result {
                Ok(Ok(data)) => reply(sink, true, data, None).await,
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "app_action" => {
            let id = cmd.app_id.clone();
            let action_id = cmd.app_action_id.clone();
            let body = if cmd.app_action_body.is_empty() {
                None
            } else {
                Some(cmd.app_action_body.clone())
            };
            let result = crate::runtime::run_blocking(move || {
                let outcome = crate::apps::actions::call_result(&id, &action_id, body.as_deref())?;
                if outcome.body.len() > MAX_APP_HTTP_BODY {
                    return Err(format!(
                        "app action response is {} bytes, above the {MAX_APP_HTTP_BODY}-byte remote limit",
                        outcome.body.len()
                    ));
                }
                serde_json::to_value(outcome).map_err(|error| error.to_string())
            })
            .await;
            match result {
                Ok(Ok(data)) => reply(sink, true, data, None).await,
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "app_http" => {
            let parsed = match parse_http_request(cmd) {
                Ok(parsed) => parsed,
                Err(error) => {
                    reply(sink, false, Value::Null, Some(&error)).await;
                    return;
                }
            };
            let id = cmd.app_id.clone();
            let token = cmd.app_token.clone();
            let result = crate::runtime::run_blocking(move || {
                crate::apps::remote_http(
                    &id,
                    &token,
                    &parsed.method,
                    &parsed.path,
                    &parsed.headers,
                    parsed.body.as_deref(),
                )
            })
            .await;
            match result {
                Ok(Ok((status, headers, body))) => {
                    if body.len() > MAX_APP_HTTP_BODY {
                        reply(
                            sink,
                            false,
                            Value::Null,
                            Some(&format!(
                                "app response is {} bytes, above the {}-byte remote limit",
                                body.len(),
                                MAX_APP_HTTP_BODY
                            )),
                        )
                        .await;
                        return;
                    }
                    let mut header_map = Map::new();
                    for (name, value) in headers {
                        header_map.insert(name, Value::String(value));
                    }
                    reply(
                        sink,
                        true,
                        json!({
                            "status": status,
                            "headers": header_map,
                            "body": URL_SAFE_NO_PAD.encode(body),
                        }),
                        None,
                    )
                    .await
                }
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "app_status" => {
            let ids = match parse_status_ids(cmd) {
                Ok(ids) => ids,
                Err(error) => {
                    reply(sink, false, Value::Null, Some(&error)).await;
                    return;
                }
            };
            let result = crate::runtime::run_blocking(move || {
                crate::apps::status::status(&ids).and_then(|status| {
                    serde_json::to_value(status).map_err(|error| error.to_string())
                })
            })
            .await;
            match result {
                Ok(Ok(data)) => reply(sink, true, data, None).await,
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "app_widget_summaries" => {
            let ids = match parse_widget_ids(cmd) {
                Ok(ids) => ids,
                Err(error) => {
                    reply(sink, false, Value::Null, Some(&error)).await;
                    return;
                }
            };
            let result = crate::runtime::run_blocking(move || {
                serde_json::to_value(crate::apps::widget::summaries(&ids))
                    .map_err(|error| error.to_string())
            })
            .await;
            match result {
                Ok(Ok(data)) => reply(sink, true, data, None).await,
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "update_app_meta" => {
            let parsed = match parse_app_meta(cmd) {
                Ok(parsed) => parsed,
                Err(error) => {
                    reply(sink, false, Value::Null, Some(&error)).await;
                    return;
                }
            };
            let id = cmd.app_id.clone();
            let result = crate::runtime::run_blocking(move || {
                crate::apps::update_meta(&id, &parsed.title, parsed.description.as_deref())
                    .and_then(|manifest| {
                        serde_json::to_value(manifest).map_err(|error| error.to_string())
                    })
            })
            .await;
            match result {
                Ok(Ok(data)) => reply(sink, true, data, None).await,
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "prepare_app_modify" => {
            let id = cmd.app_id.clone();
            let result = crate::apps::modify_target(&id).await;
            match result {
                Ok(target) => match serde_json::to_value(target) {
                    Ok(data) => reply(sink, true, data, None).await,
                    Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
                },
                Err(error) => reply(sink, false, Value::Null, Some(&error)).await,
            }
        }
        "set_app_pinned" => {
            let id = cmd.app_id.clone();
            let pinned = cmd.app_pinned;
            let result =
                crate::runtime::run_blocking(move || crate::apps::set_pinned(&id, pinned)).await;
            match result {
                Ok(Ok(())) => reply(sink, true, Value::Null, None).await,
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "move_app" => {
            let id = cmd.app_id.clone();
            let pinned = cmd.app_pinned;
            let index = cmd.app_index as usize;
            let result =
                crate::runtime::run_blocking(move || crate::apps::move_app(&id, pinned, index))
                    .await;
            match result {
                Ok(Ok(())) => reply(sink, true, Value::Null, None).await,
                Ok(Err(error)) => reply(sink, false, Value::Null, Some(&error)).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "delete_app" => {
            let id = cmd.app_id.clone();
            let result = crate::apps::remove(&id).await;
            match result {
                Ok(report) => match serde_json::to_value(report) {
                    Ok(data) => reply(sink, true, data, None).await,
                    Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
                },
                Err(error) => reply(sink, false, Value::Null, Some(&error)).await,
            }
        }
        other => {
            reply(
                sink,
                false,
                Value::Null,
                Some(&format!("Unsupported app command: {other}")),
            )
            .await
        }
    }
}

struct ParsedAppMeta {
    title: String,
    description: Option<String>,
}

fn parse_status_ids(cmd: &IncomingCmd) -> Result<Vec<String>, String> {
    let request = match &cmd.app_request {
        Value::Null => return Ok(Vec::new()),
        Value::Object(request) => request,
        _ => return Err("appRequest must be an object".to_string()),
    };
    let raw = match request.get("ids") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(raw) => raw,
    };
    let items = raw
        .as_array()
        .ok_or_else(|| "appRequest.ids must be an array of strings".to_string())?;
    if items.len() > MAX_STATUS_IDS {
        return Err(format!(
            "appRequest.ids may hold at most {MAX_STATUS_IDS} ids"
        ));
    }
    items
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|id| !id.trim().is_empty())
                .map(str::to_string)
                .ok_or_else(|| "appRequest.ids must be an array of non-empty strings".to_string())
        })
        .collect()
}

fn parse_widget_ids(cmd: &IncomingCmd) -> Result<Vec<String>, String> {
    let request = cmd
        .app_request
        .as_object()
        .ok_or_else(|| "appRequest must be an object".to_string())?;
    let raw = request
        .get("ids")
        .ok_or_else(|| "appRequest.ids is required".to_string())?;
    let items = raw
        .as_array()
        .ok_or_else(|| "appRequest.ids must be an array of strings".to_string())?;
    if items.len() > MAX_WIDGET_IDS {
        return Err(format!(
            "appRequest.ids may hold at most {MAX_WIDGET_IDS} ids"
        ));
    }
    items
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|id| !id.trim().is_empty())
                .map(str::to_string)
                .ok_or_else(|| "appRequest.ids must be an array of non-empty strings".to_string())
        })
        .collect()
}

fn parse_app_have(cmd: &IncomingCmd) -> Result<Vec<String>, String> {
    match &cmd.app_request {
        Value::Null => Ok(Vec::new()),
        Value::Object(request) => match request.get("have") {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "appRequest.have must be an array of strings".to_string())
                })
                .collect(),
            Some(_) => Err("appRequest.have must be an array of strings".to_string()),
        },
        _ => Err("appRequest must be an object".to_string()),
    }
}

fn parse_app_hash(cmd: &IncomingCmd) -> Result<String, String> {
    let request = cmd
        .app_request
        .as_object()
        .ok_or_else(|| "appRequest must be an object".to_string())?;
    request
        .get("hash")
        .and_then(Value::as_str)
        .filter(|hash| !hash.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "appRequest.hash is required".to_string())
}

fn parse_app_meta(cmd: &IncomingCmd) -> Result<ParsedAppMeta, String> {
    let meta = cmd
        .app_meta
        .as_object()
        .ok_or_else(|| "appMeta must be an object".to_string())?;
    let title = meta
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .ok_or_else(|| "appMeta.title is required".to_string())?
        .to_string();
    let description = match meta.get("description") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err("appMeta.description must be a string".to_string()),
    };
    Ok(ParsedAppMeta { title, description })
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
}

fn parse_http_request(cmd: &IncomingCmd) -> Result<ParsedHttpRequest, String> {
    let request = cmd
        .app_request
        .as_object()
        .ok_or_else(|| "appRequest must be an object".to_string())?;
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .trim()
        .to_ascii_uppercase();
    let method = if method.is_empty() {
        "GET".to_string()
    } else {
        method
    };
    let path = request
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "appRequest.path is required".to_string())?
        .to_string();
    let mut headers = Vec::new();
    if let Some(map) = request.get("headers").and_then(Value::as_object) {
        for (name, value) in map {
            if let Some(value) = value.as_str() {
                headers.push((name.clone(), value.to_string()));
            }
        }
    }
    let body = match request.get("body") {
        None | Some(Value::Null) => None,
        Some(Value::String(encoded)) if encoded.is_empty() => None,
        Some(Value::String(encoded)) => {
            let bytes = URL_SAFE_NO_PAD
                .decode(encoded)
                .map_err(|error| format!("appRequest.body is not base64url: {error}"))?;
            if bytes.len() > MAX_APP_HTTP_BODY {
                return Err(format!(
                    "app request body is {} bytes, above the {}-byte remote limit",
                    bytes.len(),
                    MAX_APP_HTTP_BODY
                ));
            }
            Some(bytes)
        }
        Some(_) => return Err("appRequest.body must be a base64url string".to_string()),
    };
    Ok(ParsedHttpRequest {
        method,
        path,
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::test_support::{HomeGuard, RecordingSink};
    use future_remote_protocol::IncomingCmd;

    fn command(cmd_type: &str) -> IncomingCmd {
        IncomingCmd {
            cmd_type: cmd_type.to_string(),
            ..Default::default()
        }
    }

    fn write_widget_app(id: &str, ttl_seconds: u32) {
        let root = crate::apps::manifest::root();
        let dir = crate::apps::manifest::app_dir(&root, id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "ok").unwrap();
        std::fs::write(dir.join("server.ts"), "export default {};").unwrap();
        let manifest = json!({
            "id": id,
            "title": "Widget demo",
            "entry": "index.html",
            "backend": "server.ts",
            "widget": {
                "path": "/api/summary",
                "ttlSeconds": ttl_seconds,
                "fields": [{ "label": "CPU", "key": "cpu", "suffix": "%" }]
            }
        });
        std::fs::write(
            dir.join("app.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn app_status_ids_are_validated_before_querying_the_service() {
        assert_eq!(
            parse_status_ids(&command("app_status")).expect("absent means all"),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_status_ids(&IncomingCmd {
                app_request: json!({"ids": null}),
                ..Default::default()
            })
            .expect("null means all"),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_status_ids(&IncomingCmd {
                app_request: json!({"ids": ["system-monitor", "trade-os"]}),
                ..Default::default()
            })
            .expect("parses"),
            vec!["system-monitor".to_string(), "trade-os".to_string()]
        );
        assert!(parse_status_ids(&IncomingCmd {
            app_request: json!({"ids": "system-monitor"}),
            ..Default::default()
        })
        .is_err());
        assert!(parse_status_ids(&IncomingCmd {
            app_request: json!({"ids": ["system-monitor", 4]}),
            ..Default::default()
        })
        .is_err());
        assert!(parse_status_ids(&IncomingCmd {
            app_request: json!({"ids": ["system-monitor", "  "]}),
            ..Default::default()
        })
        .is_err());
        assert!(parse_status_ids(&IncomingCmd {
            app_request: json!(["system-monitor"]),
            ..Default::default()
        })
        .is_err());

        let at_limit: Vec<String> = (0..MAX_STATUS_IDS)
            .map(|index| format!("app-{index}"))
            .collect();
        assert_eq!(
            parse_status_ids(&IncomingCmd {
                app_request: json!({"ids": at_limit}),
                ..Default::default()
            })
            .expect("at limit")
            .len(),
            MAX_STATUS_IDS
        );
        let over_limit: Vec<String> = (0..=MAX_STATUS_IDS)
            .map(|index| format!("app-{index}"))
            .collect();
        let error = parse_status_ids(&IncomingCmd {
            app_request: json!({"ids": over_limit}),
            ..Default::default()
        })
        .unwrap_err();
        assert!(error.contains("at most 64"), "{error}");
    }

    #[tokio::test]
    async fn app_status_reports_the_same_errors_as_the_local_status_command() {
        let _home = HomeGuard::new("business-apps-status-errors");
        crate::apps::server::stop();
        crate::apps::create("demo-app", "Demo app", None).expect("create app");

        let mut invalid = command("app_status");
        invalid.app_request = json!({"ids": ["../bad"]});
        let sink = RecordingSink::default();
        execute(&invalid, &sink).await;
        let (success, data, error) = sink.last();
        assert!(!success);
        assert!(data.is_null());
        let local_invalid = crate::apps::status::status(&["../bad".to_string()]).unwrap_err();
        assert_eq!(error.as_deref(), Some(local_invalid.as_str()));
        assert!(error.unwrap_or_default().contains("invalid app id"));

        let mut unknown = command("app_status");
        unknown.app_request = json!({"ids": ["missing-app"]});
        let sink = RecordingSink::default();
        execute(&unknown, &sink).await;
        let (success, data, error) = sink.last();
        assert!(!success);
        assert!(data.is_null());
        let local_unknown = crate::apps::status::status(&["missing-app".to_string()]).unwrap_err();
        assert_eq!(error.as_deref(), Some(local_unknown.as_str()));
        assert!(error.unwrap_or_default().contains("does not exist"));

        let sink = RecordingSink::default();
        execute(&command("app_status"), &sink).await;
        let (success, data, error) = sink.last();
        assert!(!success);
        assert!(data.is_null());
        assert_eq!(
            error.as_deref(),
            Some(crate::apps::status::SERVICE_NOT_RUNNING)
        );

        let mut malformed = command("app_status");
        malformed.app_request = json!({"ids": "demo-app"});
        let sink = RecordingSink::default();
        execute(&malformed, &sink).await;
        let (success, data, error) = sink.last();
        assert!(!success);
        assert!(data.is_null());
        assert!(error.unwrap_or_default().contains("array of strings"));
    }

    #[tokio::test]
    async fn app_status_returns_live_diagnostics_for_all_or_selected_ids_without_starting_the_service(
    ) {
        let _home = HomeGuard::new("business-apps-status-live");
        crate::apps::server::stop();
        crate::apps::create("demo-app", "Demo app", None).expect("create demo");
        crate::apps::create("other-app", "Other app", None).expect("create other");
        let root = crate::apps::manifest::root();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fake health server");
        let port = listener.local_addr().expect("addr").port();
        let body = json!({
            "ok": true,
            "pid": 4242,
            "port": 5555,
            "startedAt": 1_700_000_000_u64,
            "apps": [
                {"id": "demo-app", "title": "Demo app", "backend": false, "ok": true, "error": null},
                {"id": "other-app", "title": "Other app", "backend": false, "ok": true, "error": null}
            ],
            "caches": {
                "routeEntries": 3,
                "routeBytes": 1024,
                "htmlEntries": 2,
                "htmlBytes": 2048,
                "remoteResourceEntries": 1,
                "remoteResourceBytes": 4096,
                "budgets": {
                    "routeEntries": 64,
                    "routeAppBytes": 4 * 1024 * 1024,
                    "routeTotalBytes": 32 * 1024 * 1024,
                    "htmlEntries": 32,
                    "htmlBytes": 8 * 1024 * 1024,
                    "remoteResourceEntries": 16,
                    "remoteResourceBytes": 16 * 1024 * 1024
                }
            },
            "idle": {
                "thresholdMs": 900000,
                "unloaded": 2,
                "dbsClosed": 1,
                "loadedApps": ["demo-app"]
            },
            "isolation": {
                "enabled": true,
                "idleMs": 60000,
                "workers": ["demo-app"],
                "spawns": 3,
                "requests": 7,
                "crashes": 0,
                "idleExits": 1,
                "fallbacks": 0
            }
        })
        .to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buffer = [0_u8; 4096];
                let _ = std::io::Read::read(&mut stream, &mut buffer);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
            }
        });
        std::fs::create_dir_all(root.join(".state")).expect("state dir");
        let state_path = root.join(".state/server.json");
        std::fs::write(
            &state_path,
            json!({"port": port, "token": "recorded-test-token"}).to_string(),
        )
        .expect("write recorded state");

        let sink = RecordingSink::default();
        execute(&command("app_status"), &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "app_status failed: {error:?}");
        assert_eq!(data["server"]["running"], json!(true));
        assert_eq!(data["server"]["pid"], json!(4242));
        assert_eq!(data["server"]["port"], json!(5555));
        assert_eq!(data["server"]["startedAt"], json!(1_700_000_000_u64));
        assert_eq!(data["caches"]["route"]["entries"], json!(3));
        assert_eq!(data["caches"]["route"]["budgetEntries"], json!(64));
        assert_eq!(data["caches"]["remoteResource"]["bytes"], json!(4096));
        assert_eq!(data["idle"]["thresholdMs"], json!(900000));
        assert_eq!(data["idle"]["loadedApps"], json!(["demo-app"]));
        assert_eq!(data["isolation"]["enabled"], json!(true));
        assert_eq!(data["isolation"]["workers"], json!(["demo-app"]));
        let apps = data["apps"].as_array().expect("apps array");
        assert!(
            apps.iter().any(|app| app["id"] == json!("other-app")),
            "all apps include other-app: {apps:?}"
        );
        let demo = apps
            .iter()
            .find(|app| app["id"] == json!("demo-app"))
            .expect("demo row");
        assert_eq!(demo["title"], json!("Demo app"));
        assert_eq!(demo["loaded"], json!(true));
        assert_eq!(demo["ok"], json!(true));
        let demo_data_path = demo["data"]["path"].as_str().unwrap_or_default();
        assert!(
            std::path::Path::new(demo_data_path)
                .ends_with(std::path::Path::new("demo-app").join("data")),
            "{demo_data_path}"
        );

        let mut selected = command("app_status");
        selected.app_request = json!({"ids": ["other-app"]});
        let sink = RecordingSink::default();
        execute(&selected, &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "selected app_status failed: {error:?}");
        let apps = data["apps"].as_array().expect("apps array");
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0]["id"], json!("other-app"));

        let recorded = std::fs::read_to_string(&state_path).expect("state file kept");
        assert!(
            recorded.contains("recorded-test-token"),
            "app_status must not start the app service and rewrite the state file: {recorded}"
        );
    }

    #[test]
    fn app_widget_ids_are_validated_before_reading_widgets() {
        let parsed = parse_widget_ids(&IncomingCmd {
            app_request: json!({"ids": ["system-monitor", "trade-os"]}),
            ..Default::default()
        })
        .expect("parses");
        assert_eq!(parsed, vec!["system-monitor", "trade-os"]);
        assert_eq!(
            parse_widget_ids(&IncomingCmd {
                app_request: json!({"ids": []}),
                ..Default::default()
            })
            .expect("empty batch"),
            Vec::<String>::new()
        );
        assert!(parse_widget_ids(&command("app_widget_summaries")).is_err());
        assert!(parse_widget_ids(&IncomingCmd {
            app_request: json!({"ids": "system-monitor"}),
            ..Default::default()
        })
        .is_err());
        assert!(parse_widget_ids(&IncomingCmd {
            app_request: json!({"ids": ["system-monitor", 4]}),
            ..Default::default()
        })
        .is_err());
        assert!(parse_widget_ids(&IncomingCmd {
            app_request: json!({"ids": ["system-monitor", "  "]}),
            ..Default::default()
        })
        .is_err());

        let at_limit: Vec<String> = (0..MAX_WIDGET_IDS)
            .map(|index| format!("app-{index}"))
            .collect();
        assert_eq!(
            parse_widget_ids(&IncomingCmd {
                app_request: json!({"ids": at_limit}),
                ..Default::default()
            })
            .expect("at limit")
            .len(),
            MAX_WIDGET_IDS
        );
        let over_limit: Vec<String> = (0..=MAX_WIDGET_IDS)
            .map(|index| format!("app-{index}"))
            .collect();
        let error = parse_widget_ids(&IncomingCmd {
            app_request: json!({"ids": over_limit}),
            ..Default::default()
        })
        .unwrap_err();
        assert!(error.contains("at most 32"), "{error}");
    }

    #[tokio::test]
    async fn app_widget_summaries_reports_per_entry_errors() {
        let _home = HomeGuard::new("business-apps-widget-errors");
        let mut cmd = command("app_widget_summaries");
        cmd.app_request = json!({"ids": ["../bad", "missing-app", "../bad"]});
        let sink = RecordingSink::default();
        execute(&cmd, &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "batch failed: {error:?}");
        assert!(error.is_none());
        let entries = data.as_array().expect("entries array");
        assert_eq!(entries.len(), 2, "duplicate ids collapse: {entries:?}");
        assert_eq!(entries[0]["appId"], json!("../bad"));
        assert!(entries[0]["summary"].is_null());
        assert!(entries[0]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("invalid app id"));
        assert_eq!(entries[1]["appId"], json!("missing-app"));
        assert!(entries[1]["summary"].is_null());
        assert!(entries[1]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("missing-app"));
    }

    #[tokio::test]
    async fn app_widget_summaries_serves_a_cached_summary_without_starting_a_backend() {
        let _home = HomeGuard::new("business-apps-widget-cache");
        write_widget_app("cached-widget", 60);
        let root = crate::apps::manifest::root();
        let manifest = crate::apps::manifest::load(&root, "cached-widget").expect("manifest");
        let widget = manifest.widget.clone().expect("widget");
        crate::apps::widget::invalidate("cached-widget");
        crate::apps::widget::seed_cache_for_test(
            "cached-widget",
            &widget,
            crate::apps::AppWidgetSummary {
                app_id: "cached-widget".to_string(),
                metrics: vec![crate::apps::WidgetMetric {
                    label: "CPU".to_string(),
                    value: "7%".to_string(),
                }],
                text: Some("Warm".to_string()),
                updated_at: None,
                series: Vec::new(),
                fetched_at: 1_000,
            },
        );
        crate::apps::server::stop();
        assert!(crate::apps::server::server_info().is_none());

        let mut cmd = command("app_widget_summaries");
        cmd.app_request = json!({"ids": ["cached-widget"]});
        let sink = RecordingSink::default();
        execute(&cmd, &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "batch failed: {error:?}");
        let entries = data.as_array().expect("entries array");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["appId"], json!("cached-widget"));
        assert_eq!(entries[0]["summary"]["metrics"][0]["label"], json!("CPU"));
        assert_eq!(entries[0]["summary"]["metrics"][0]["value"], json!("7%"));
        assert_eq!(entries[0]["summary"]["text"], json!("Warm"));
        assert!(entries[0]["error"].is_null());
        assert!(
            crate::apps::server::server_info().is_none(),
            "a cache hit must not start the app runtime"
        );
        crate::apps::widget::invalidate("cached-widget");
    }

    #[test]
    fn an_app_http_request_parses_its_body_and_headers() {
        let cmd = IncomingCmd {
            cmd_type: "app_http".into(),
            app_request: json!({
                "method": "post",
                "path": "/api/increment",
                "headers": {"content-type": "application/json"},
                "body": URL_SAFE_NO_PAD.encode(b"{}"),
            }),
            ..Default::default()
        };
        let parsed = parse_http_request(&cmd).expect("parses");
        assert_eq!(parsed.method, "POST");
        assert_eq!(parsed.path, "/api/increment");
        assert_eq!(
            parsed.headers,
            vec![("content-type".to_string(), "application/json".to_string())]
        );
        assert_eq!(parsed.body.as_deref(), Some(b"{}".as_slice()));
    }

    #[test]
    fn a_malformed_app_http_request_is_refused() {
        assert!(parse_http_request(&command("app_http")).is_err());
        assert!(parse_http_request(&IncomingCmd {
            app_request: json!({"path": "/api/x", "body": "not base64!"}),
            ..Default::default()
        })
        .is_err());
    }

    #[tokio::test]
    async fn opening_an_unknown_app_is_named_as_an_error() {
        let _home = HomeGuard::new("business-apps-unknown");
        let mut cmd = command("open_app");
        cmd.app_id = "futureos-missing-app".into();
        let sink = RecordingSink::default();
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert!(error.unwrap_or_default().contains("futureos-missing-app"));
    }

    #[test]
    fn an_app_meta_patch_parses_its_title_and_description() {
        let cmd = IncomingCmd {
            cmd_type: "update_app_meta".into(),
            app_meta: json!({"title": "  Watchlist  ", "description": "Stocks"}),
            ..Default::default()
        };
        let parsed = parse_app_meta(&cmd).expect("parses");
        assert_eq!(parsed.title, "Watchlist");
        assert_eq!(parsed.description.as_deref(), Some("Stocks"));

        let no_description = IncomingCmd {
            app_meta: json!({"title": "Watchlist"}),
            ..Default::default()
        };
        assert_eq!(
            parse_app_meta(&no_description).expect("parses").description,
            None
        );
        assert!(parse_app_meta(&command("update_app_meta")).is_err());
        assert!(parse_app_meta(&IncomingCmd {
            app_meta: json!({"title": "", "description": "x"}),
            ..Default::default()
        })
        .is_err());
        assert!(parse_app_meta(&IncomingCmd {
            app_meta: json!({"title": "ok", "description": 4}),
            ..Default::default()
        })
        .is_err());
    }

    #[tokio::test]
    async fn update_app_meta_writes_the_manifest() {
        let _home = HomeGuard::new("business-apps-update-meta");
        crate::apps::create("demo-app", "Demo", Some("Old description")).expect("create app");
        let mut cmd = command("update_app_meta");
        cmd.app_id = "demo-app".into();
        cmd.app_meta = json!({"title": "New name", "description": "New description"});
        let sink = RecordingSink::default();
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(success, "update failed: {error:?}");

        let manifest = crate::apps::manifest::load(&crate::apps::manifest::root(), "demo-app")
            .expect("reload manifest");
        assert_eq!(manifest.title, "New name");
        assert_eq!(manifest.description.as_deref(), Some("New description"));
    }

    #[tokio::test]
    async fn prepare_app_modify_returns_the_app_workspace() {
        let _home = HomeGuard::new("business-apps-prepare-modify");
        crate::remote::test_support::init_store();
        crate::apps::create("demo-app", "Demo", None).expect("create app");
        let mut cmd = command("prepare_app_modify");
        cmd.app_id = "demo-app".into();
        let sink = RecordingSink::default();
        execute(&cmd, &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "prepare failed: {error:?}");
        assert_eq!(data["workspace"]["name"], json!("应用"));
        let root = crate::apps::manifest::root();
        let expected = std::fs::canonicalize(&root).unwrap_or(root);
        let actual = std::path::PathBuf::from(data["workspace"]["path"].as_str().unwrap());
        assert_eq!(std::fs::canonicalize(&actual).unwrap_or(actual), expected);
        assert!(data["sessionId"].is_null());
    }

    #[tokio::test]
    async fn set_app_pinned_and_move_app_update_the_app_list_state() {
        let _home = HomeGuard::new("business-apps-manage-list");
        crate::apps::create("first", "First", None).expect("create first app");
        crate::apps::create("second", "Second", None).expect("create second app");

        let mut pin = command("set_app_pinned");
        pin.app_id = "second".into();
        pin.app_pinned = true;
        let sink = RecordingSink::default();
        execute(&pin, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(success, "pin failed: {error:?}");

        let root = crate::apps::manifest::root();
        let state = crate::apps::state::read(&root);
        assert_eq!(state.pinned, vec!["second".to_string()]);

        let mut move_cmd = command("move_app");
        move_cmd.app_id = "first".into();
        move_cmd.app_pinned = false;
        move_cmd.app_index = 0;
        let sink = RecordingSink::default();
        execute(&move_cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(success, "move failed: {error:?}");

        let state = crate::apps::state::read(&root);
        assert_eq!(state.order, vec!["first".to_string()]);
    }

    #[tokio::test]
    async fn delete_app_removes_the_app_directory() {
        let _home = HomeGuard::new("business-apps-delete");
        crate::remote::test_support::init_store();
        crate::apps::create("demo-app", "Demo", None).expect("create app");
        let root = crate::apps::manifest::root();
        let dir = crate::apps::manifest::app_dir(&root, "demo-app");
        assert!(dir.is_dir());

        let mut delete = command("delete_app");
        delete.app_id = "demo-app".into();
        let sink = RecordingSink::default();
        execute(&delete, &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "delete failed: {error:?}");
        assert_eq!(data["id"], json!("demo-app"));
        assert!(!dir.exists());
    }

    #[tokio::test]
    async fn renewing_an_unknown_app_token_is_named_as_an_error() {
        let _home = HomeGuard::new("business-apps-renew-unknown");
        let mut cmd = command("renew_app_token");
        cmd.app_id = "futureos-missing-app".into();
        let sink = RecordingSink::default();
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert!(error.unwrap_or_default().contains("futureos-missing-app"));
    }

    #[test]
    fn app_resource_arguments_parse_their_shape() {
        assert_eq!(
            parse_app_have(&command("app_manifest")).expect("empty"),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_app_have(&IncomingCmd {
                app_request: json!({"have": ["a", "b"]}),
                ..Default::default()
            })
            .expect("parses"),
            vec!["a".to_string(), "b".to_string()]
        );
        assert!(parse_app_have(&IncomingCmd {
            app_request: json!({"have": "a"}),
            ..Default::default()
        })
        .is_err());
        assert!(parse_app_have(&IncomingCmd {
            app_request: json!({"have": [1]}),
            ..Default::default()
        })
        .is_err());
        assert_eq!(
            parse_app_hash(&IncomingCmd {
                app_request: json!({"hash": "abc"}),
                ..Default::default()
            })
            .expect("parses"),
            "abc"
        );
        assert!(parse_app_hash(&command("app_resource")).is_err());
        assert!(parse_app_hash(&IncomingCmd {
            app_request: json!({"hash": ""}),
            ..Default::default()
        })
        .is_err());
    }

    #[tokio::test]
    async fn manifest_resource_and_bridge_commands_serve_an_app() {
        let _home = HomeGuard::new("business-apps-resources");
        crate::apps::server::stop();
        crate::apps::create("resource-app", "Resource App", None).expect("create app");

        let mut manifest_cmd = command("app_manifest");
        manifest_cmd.app_id = "resource-app".into();
        manifest_cmd.app_theme = "dark".into();
        manifest_cmd.app_request = json!({"have": []});
        let sink = RecordingSink::default();
        execute(&manifest_cmd, &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "app_manifest failed: {error:?}");
        assert_eq!(data["appId"], json!("resource-app"));
        assert_eq!(data["theme"], json!("dark"));
        assert_eq!(data["entry"], json!("index.html"));
        let resources = data["resources"].as_array().expect("resources array");
        let entry = resources
            .iter()
            .find(|resource| resource["path"] == "index.html")
            .expect("entry resource");
        let entry_hash = entry["hash"].as_str().expect("hash").to_string();
        assert_eq!(entry_hash.len(), 64);
        let expected_bytes = std::fs::read(
            crate::apps::manifest::app_dir(&crate::apps::manifest::root(), "resource-app")
                .join("index.html"),
        )
        .expect("read entry");

        let mut have_cmd = command("app_manifest");
        have_cmd.app_id = "resource-app".into();
        have_cmd.app_request = json!({"have": [entry_hash]});
        let sink = RecordingSink::default();
        execute(&have_cmd, &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "app_manifest with have failed: {error:?}");
        let missing: Vec<&str> = data["missing"]
            .as_array()
            .expect("missing array")
            .iter()
            .map(|value| value.as_str().expect("hash"))
            .collect();
        assert!(!missing.contains(&entry_hash.as_str()));

        let mut resource_cmd = command("app_resource");
        resource_cmd.app_id = "resource-app".into();
        resource_cmd.app_request = json!({"hash": entry_hash});
        let sink = RecordingSink::default();
        execute(&resource_cmd, &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "app_resource failed: {error:?}");
        let body = data["body"].as_str().expect("body");
        let bytes = URL_SAFE_NO_PAD.decode(body).expect("body base64url");
        assert_eq!(bytes, expected_bytes);
        assert_eq!(data["size"], json!(expected_bytes.len()));

        let mut bridge_cmd = command("app_bridge");
        bridge_cmd.app_id = "resource-app".into();
        bridge_cmd.app_token = "bridge-token".into();
        bridge_cmd.app_theme = "light".into();
        let sink = RecordingSink::default();
        execute(&bridge_cmd, &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "app_bridge failed: {error:?}");
        let script = data["script"].as_str().expect("script");
        assert!(script.contains("\"token\":\"bridge-token\""), "{script}");
        assert!(script.contains("\"theme\":\"light\""), "{script}");

        let mut missing_token = command("app_bridge");
        missing_token.app_id = "resource-app".into();
        let sink = RecordingSink::default();
        execute(&missing_token, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert!(error.unwrap_or_default().contains("token"));

        crate::apps::server::stop();
    }

    #[tokio::test]
    async fn app_action_validates_app_action_and_body_before_starting_the_runtime() {
        let _home = HomeGuard::new("business-apps-action");
        crate::remote::test_support::init_store();
        execute(&command("list_apps"), &RecordingSink::default()).await;

        let mut no_app = command("app_action");
        no_app.app_id = "futureos-missing-app".into();
        no_app.app_action_id = "summary".into();
        let sink = RecordingSink::default();
        execute(&no_app, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert!(error.unwrap_or_default().contains("futureos-missing-app"));

        let mut unknown = command("app_action");
        unknown.app_id = "system-monitor".into();
        unknown.app_action_id = "missing-action".into();
        let sink = RecordingSink::default();
        execute(&unknown, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert!(error.unwrap_or_default().contains("unknown action"));

        let mut bad_body = command("app_action");
        bad_body.app_id = "system-monitor".into();
        bad_body.app_action_id = "summary".into();
        bad_body.app_action_body = "{not json".into();
        let sink = RecordingSink::default();
        execute(&bad_body, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert!(error.unwrap_or_default().contains("valid JSON"));
        crate::apps::server::stop();
    }

    #[tokio::test]
    async fn app_http_requires_a_token() {
        let _home = HomeGuard::new("business-apps-token");
        let mut cmd = command("app_http");
        cmd.app_id = "demo".into();
        cmd.app_request = json!({"method": "GET", "path": "/api/x"});
        let sink = RecordingSink::default();
        execute(&cmd, &sink).await;
        let (success, _data, error) = sink.last();
        assert!(!success);
        assert!(error.unwrap_or_default().contains("token"));
    }

    /// A headless host has no window running the Apps setup screen. Its first
    /// `list_apps` (the phone opening the Apps page) must therefore seed the
    /// skill and the four starter apps, and a second list must keep the user's
    /// edits instead of overwriting the directories.
    #[tokio::test]
    async fn listing_apps_seeds_the_starter_apps_and_skill_in_a_headless_home() {
        let _home = HomeGuard::new("business-apps-headless-seed");
        crate::remote::test_support::init_store();
        let sink = RecordingSink::default();
        execute(&command("list_apps"), &sink).await;
        let (success, data, error) = sink.last();
        assert!(success, "list_apps failed: {error:?}");
        let ids: Vec<&str> = data["apps"]
            .as_array()
            .expect("apps array")
            .iter()
            .filter_map(|app| app["id"].as_str())
            .collect();
        for app in crate::apps::defaults::DEFAULT_APPS {
            assert!(
                ids.contains(&app.id),
                "missing starter app {} in {ids:?}",
                app.id
            );
        }
        assert!(
            crate::apps::skill::is_installed(),
            "future-app skill missing"
        );

        let root = crate::apps::manifest::root();
        let workspace = crate::store::find_workspace_by_path(&root)
            .unwrap()
            .unwrap();
        assert_eq!(data["workspaceId"], workspace.id);
        let edited =
            crate::apps::manifest::app_dir(&root, crate::apps::defaults::DEFAULT_APPS[0].id)
                .join("index.html");
        std::fs::write(&edited, "edited by the user").unwrap();
        let second = RecordingSink::default();
        execute(&command("list_apps"), &second).await;
        assert!(second.last().0, "second list_apps failed");
        assert_eq!(
            std::fs::read_to_string(&edited).unwrap(),
            "edited by the user"
        );
    }

    /// With the switch off the same headless path removes the skill but never
    /// deletes the app directories the user may still have files in.
    #[tokio::test]
    async fn listing_apps_with_apps_disabled_removes_only_the_skill() {
        let _home = HomeGuard::new("business-apps-headless-off");
        crate::remote::test_support::init_store();
        crate::apps::setup::apply_enabled(true).expect("seed starter apps");
        assert!(crate::apps::skill::is_installed());
        crate::store::update_app_settings(crate::store::UpdateAppSettingsInput {
            apps_enabled: Some(false),
            ..Default::default()
        })
        .expect("turn apps off");

        let sink = RecordingSink::default();
        execute(&command("list_apps"), &sink).await;
        let (success, _data, error) = sink.last();
        assert!(success, "list_apps failed: {error:?}");
        assert!(
            !crate::apps::skill::is_installed(),
            "skill should be removed"
        );
        let root = crate::apps::manifest::root();
        assert_eq!(
            crate::apps::defaults::installed(&root).len(),
            crate::apps::defaults::DEFAULT_APPS.len()
        );
    }
}
