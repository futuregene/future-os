//! `future models serve`: a stateless Chat Completions endpoint. Only the
//! discovered CLI transports run here, never the Agent loop or a tool handler.
mod request;
mod response;
#[cfg(test)]
mod tests;

use crate::{flags::parse_flags, Output};
use axum::{
    extract::{DefaultBodyLimit, FromRequest, Request, State},
    http::{header, uri::Authority, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use future_agent::{
    models::{CliCatalog, Model},
    LLMClient, LLMProvider,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, sync::Semaphore};

const MAX_REQUEST: usize = 32 * 1024 * 1024;
const MAX_ACTIVE: usize = 4;

struct Options {
    address: SocketAddr,
    key: Option<[u8; 32]>,
    models: Vec<String>,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let flags = parse_flags(args, &["--host", "--port", "--key-file"], &["--model"], &[])?;
        if !flags.positional.is_empty() {
            return Err("Unexpected argument. See future models serve --help".into());
        }
        let host: IpAddr = flags
            .value("--host")
            .unwrap_or("127.0.0.1")
            .parse()
            .map_err(|_| "--host must be an IP address")?;
        let port = flags
            .value("--port")
            .unwrap_or("8787")
            .parse()
            .map_err(|_| "--port must be 0..65535")?;
        // Keep the secret out of argv and the environment inherited by CLIs.
        let key = if let Some(file) = flags.value("--key-file") {
            let token = std::fs::read_to_string(file)
                .map_err(|e| format!("Cannot read --key-file: {e}"))?;
            let token = token.trim_end_matches(['\r', '\n']);
            if !(16..=1024).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(
                    "--key-file must contain one 16..1024 character ASCII token without spaces"
                        .into(),
                );
            }
            Some(Sha256::digest(token).into())
        } else if !host.is_loopback() {
            return Err("Listening outside loopback requires --key-file".into());
        } else {
            None
        };
        Ok(Self {
            address: SocketAddr::new(host, port),
            key,
            models: flags.list("--model").to_vec(),
        })
    }
}

pub(super) async fn serve(args: &[String], out: &Output) -> Result<(), String> {
    let options = Options::parse(args)?;
    let catalog = CliCatalog::discover()
        .await
        .map_err(|e| format!("Cannot load CLI providers: {e}"))?;
    for (provider, state) in catalog.states {
        out.log(&format!("{provider}: {state}"));
    }
    let api = Api::new(catalog.models, &options)?;
    let listener = TcpListener::bind(options.address)
        .await
        .map_err(|e| format!("Cannot bind {}: {e}", options.address))?;
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    for id in api.models.keys() {
        out.log(&format!("  {id}"));
    }
    out.log(&format!(
        "Serving OpenAI Chat Completions at http://{address}/v1 ({}). Press Ctrl+C to stop.",
        if options.key.is_some() {
            "Bearer token required"
        } else {
            "loopback only, no key"
        }
    ));
    out.flush();
    tokio::select! {
        result = axum::serve(listener, api.router()) => result.map_err(|e|e.to_string()),
        result = tokio::signal::ctrl_c() => result.map_err(|e|e.to_string()),
    }
}

struct Api {
    models: BTreeMap<String, Model>,
    key: Option<[u8; 32]>,
    slots: Arc<Semaphore>,
}

impl Api {
    fn new(models: Vec<Model>, options: &Options) -> Result<Self, String> {
        let mut models: BTreeMap<_, _> = models
            .into_iter()
            .map(|m| (format!("{}/{}", m.provider, m.id), m))
            .collect();
        if !options.models.is_empty() {
            for id in &options.models {
                if !models.contains_key(id) {
                    return Err(format!("CLI model not available: {id}"));
                }
            }
            models.retain(|id, _| options.models.contains(id));
        }
        if models.is_empty() {
            return Err("No selected CLI models available. Check sign-in and run future models codex|opencode|agy enable on the host.".into());
        }
        Ok(Self {
            models,
            key: options.key,
            slots: Arc::new(Semaphore::new(MAX_ACTIVE)),
        })
    }

    fn router(self) -> Router {
        let state = Arc::new(self);
        Router::new()
            .route("/v1/models", get(list))
            .route("/v1/chat/completions", post(chat))
            .layer(DefaultBodyLimit::max(MAX_REQUEST))
            .layer(middleware::from_fn_with_state(state.clone(), authorize))
            .with_state(state)
    }
}

fn local_host(headers: &HeaderMap) -> bool {
    headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok()?.parse::<Authority>().ok())
        .is_some_and(|a| {
            let host = a.host();
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        })
}

async fn authorize(
    State(api): State<Arc<Api>>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let headers = request.headers();
    if let Some(key) = api.key {
        let valid = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok()?.split_once(' '))
            .is_some_and(|(scheme, value)| {
                scheme.eq_ignore_ascii_case("bearer")
                    && <[u8; 32]>::from(Sha256::digest(value)) == key
            });
        if !valid {
            return Err(ApiError(
                StatusCode::UNAUTHORIZED,
                "invalid_api_key",
                "A valid Bearer token is required",
            ));
        }
    } else if headers.contains_key(header::ORIGIN) || !local_host(headers) {
        // A keyless loopback listener isn't a browser API, even after a DNS rebind.
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Only local non-browser clients are allowed without a key",
        ));
    }
    Ok(next.run(request).await)
}

async fn list(State(api): State<Arc<Api>>) -> Json<Value> {
    let rows: Vec<_> = api
        .models
        .iter()
        .map(|(id, m)| {
            json!({
                "id": id, "object": "model", "created": 0, "owned_by": m.provider,
                "context_window": m.context_window,
                "max_tokens": future_agent::models::effective_max_tokens(m),
                "thinking_levels": m.allowed_thinking_levels(),
                "supports_images": m.input.iter().any(|v| v == "image")
            })
        })
        .collect();
    Json(json!({"object":"list","data":rows}))
}

async fn chat(State(api): State<Arc<Api>>, request: Request) -> Result<Response, ApiError> {
    let slot = api.slots.clone().try_acquire_owned().map_err(|_| {
        ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_exceeded",
            "All CLI workers are busy",
        )
    })?;
    // A slow upload must not reserve an inference slot indefinitely.
    let read = Json::<request::Chat>::from_request(request, &());
    let Json(body) = tokio::time::timeout(Duration::from_secs(60), read)
        .await
        .map_err(|_| {
            ApiError(
                StatusCode::REQUEST_TIMEOUT,
                "request_timeout",
                "Request body timed out",
            )
        })?
        .map_err(|e| {
            if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                ApiError(e.status(), "request_too_large", "Request exceeds 32 MiB")
            } else {
                ApiError::bad("Expected a JSON Chat Completions request")
            }
        })?;
    let model = api.models.get(&body.model).ok_or(ApiError(
        StatusCode::NOT_FOUND,
        "model_not_found",
        "Unknown model; use an exact ID from /v1/models",
    ))?;
    let reply = response::Reply::new(&body);
    let (target, request) = body.prepare(model)?;
    let events = LLMClient::from_target(target)
        .stream_model(request)
        .await
        .map_err(|error| ApiError::upstream(&error.to_string()))?;
    reply.respond(events, slot).await
}

#[derive(Debug)]
struct ApiError(StatusCode, &'static str, &'static str);
impl ApiError {
    // Upstream diagnostics can contain private account, host and prompt data.
    const UPSTREAM: Self = Self(
        StatusCode::BAD_GATEWAY,
        "upstream_error",
        "CLI inference failed or ended prematurely; check the provider on the host",
    );
    fn upstream(message: &str) -> Self {
        // Classify known signals without reflecting provider text or issuing a
        // second, potentially billable request.
        if message.contains("[RESPONSE_TIMEOUT]") || message.contains("timed out") {
            Self(
                StatusCode::GATEWAY_TIMEOUT,
                "upstream_timeout",
                "The CLI provider timed out",
            )
        } else if message.contains("provider.rate-limit")
            || message.contains("provider.go-limit")
            || message.contains("quota or rate limit reached")
        {
            Self(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limit_exceeded",
                "The CLI provider reported a rate or quota limit",
            )
        } else if message.contains("model unavailable")
            || message.contains("authentication required")
        {
            Self(
                StatusCode::SERVICE_UNAVAILABLE,
                "model_unavailable",
                "Check model access and CLI sign-in on the host",
            )
        } else {
            Self::UPSTREAM
        }
    }

    fn bad(message: &'static str) -> Self {
        Self(StatusCode::BAD_REQUEST, "invalid_request_error", message)
    }
    fn json(&self) -> Value {
        let kind = if self.0.is_server_error() {
            "server_error"
        } else {
            "invalid_request_error"
        };
        json!({"error":{"type":kind,"code":self.1,"message":self.2,"param":null}})
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(self.json())).into_response()
    }
}
