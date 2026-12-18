//! Remote app commands (phone / paired desktop → host).
//!
//! The app runtime is loopback-only, so a remote client cannot reach it
//! directly. `list_apps` answers the catalogue, `open_app` returns one app's
//! page as a self-contained bundle with the remote bridge installed, and
//! `app_http` proxies the page's API/static requests back to the loopback
//! runtime.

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

pub(super) async fn execute(cmd: &IncomingCmd, sink: &dyn ReplySink) {
    match cmd.cmd_type.as_str() {
        "list_apps" => {
            let result = crate::runtime::run_blocking(|| {
                serde_json::to_value(crate::apps::list()).map_err(|error| error.to_string())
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
}
