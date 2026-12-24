//! LLM Client — 1:1 compatible with internal/llm/
//!
//! Uses reqwest for HTTP + SSE streaming, matching Go's OpenAI SDK behavior.

pub(crate) mod adapters;
pub(crate) mod agy;
pub(crate) mod codex;
pub(crate) mod opencode;
pub mod probe;
#[cfg(test)]
mod route_headers_tests;
pub mod schema;
mod sse;
#[cfg(test)]
mod stream_wait_tests;
#[cfg(test)]
mod tls_verify_tests;
use crate::types::LLMProvider;
use adapters::{AdapterRegistry, ProtocolAdapter};
use anyhow::{anyhow, Result};
use futures::StreamExt;
use parking_lot::RwLock;
use reqwest::Client as HttpClient;
use serde_json::Value;
use std::time::Instant;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

#[derive(Debug, thiserror::Error)]
#[error("CLI model `{0}` is no longer available. Check the provider and model selection in Settings or choose another model.")]
pub(crate) struct InactiveCliModel(String);

/// Release only this conversation's idle transports. Active requests own
/// their leases exclusively; another session must never be interrupted.
pub(crate) fn forget_cli_session(session: &str) {
    codex::forget(session);
    opencode::forget(session);
    agy::forget(session);
}

const DEFAULT_CONTENT_IDLE_SECS: u64 = 300;
pub(crate) const UPSTREAM_DISCONNECTED: &str = "[UPSTREAM_DISCONNECTED]";
const MODEL_RESPONSE_ERROR: &str = "[MODEL_RESPONSE_ERROR]";

/// The classifier's decision table, in priority order.
///
/// Pure so the fallback and the ordering can be exercised with *constructed*
/// inputs: [`reqwest::Error`] has no public constructor, and the kinds outside
/// these five predicates (`Builder`, `Redirect`, `Status`) are produced only
/// inside reqwest. Getting one of those from a real exchange needs a live
/// handshake, which is exactly the construction that races under load.
fn transport_kind_from_predicates(
    is_timeout: bool,
    is_connect: bool,
    is_body: bool,
    is_decode: bool,
    is_request: bool,
) -> &'static str {
    if is_timeout {
        "timeout"
    } else if is_connect {
        "connect"
    } else if is_body {
        "body"
    } else if is_decode {
        "decode"
    } else if is_request {
        "request"
    } else {
        "unknown"
    }
}

fn reqwest_stream_error_kind(error: &reqwest::Error) -> &'static str {
    transport_kind_from_predicates(
        error.is_timeout(),
        error.is_connect(),
        error.is_body(),
        error.is_decode(),
        error.is_request(),
    )
}

fn error_source_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut causes = Vec::new();
    let mut source = error.source();
    while let Some(cause) = source {
        causes.push(cause.to_string());
        source = cause.source();
    }
    if causes.is_empty() {
        "none".to_string()
    } else {
        causes.join(" <- ")
    }
}

fn stream_progress(
    kind: &str,
    chunks: u64,
    bytes: u64,
    frames: u64,
    started_at: Instant,
) -> String {
    format!(
        "kind={kind}, chunks={chunks}, bytes={bytes}, frames={frames}, elapsed_ms={}",
        started_at.elapsed().as_millis()
    )
}

/// No new reasoning, text or tool-call argument for this interval ends an
/// unfinished response. Transport heartbeats, usage and empty deltas do not
/// count as progress.
fn llm_idle_timeout_secs() -> u64 {
    std::env::var("FUTURE_LLM_IDLE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v >= 60)
        .unwrap_or(DEFAULT_CONTENT_IDLE_SECS)
}

// ─── LLM Client ────────────────────────────────────────────────────────────

pub struct Client {
    http: HttpClientPair,
    /// Static targets are used by standalone/test clients. Session clients set
    /// this to `None`: they retain only a provider/model identity plus
    /// session-local generation choices, never a copied provider/model config.
    target: RwLock<Option<schema::ResolvedModelTarget>>,
    generation: RwLock<schema::GenerationConfig>,
    live_model: Option<LiveModelSource>,
    adapters: AdapterRegistry,
}

/// The HTTP clients one route may need.
///
/// Whether to verify the peer's certificate is per-provider state: a custom
/// provider may be a self-hosted gateway on a self-signed certificate, while
/// everything else must stay verified. The same session client also sees that
/// decision change between requests (another client edits `models.json`) and,
/// for a `future`/built-in override, can be re-pointed at a different provider
/// each turn — so the choice cannot be frozen into one client at construction.
/// Building a client per request instead would drop connection pooling on every
/// streaming call, so both variants are built once with identical settings and
/// selected by the resolved route.
#[derive(Clone)]
struct HttpClientPair {
    verified: HttpClient,
    /// Identical to `verified` except that certificate-chain and host-name
    /// checks are off: TLS then encrypts the connection without authenticating
    /// the peer. Only ever used for a provider that asked for it.
    unverified: HttpClient,
}

impl HttpClientPair {
    fn new(builder: impl Fn() -> reqwest::ClientBuilder) -> reqwest::Result<Self> {
        Ok(Self {
            verified: builder().build()?,
            unverified: builder().tls_danger_accept_invalid_certs(true).build()?,
        })
    }

    /// The client for a route, by its `skip_tls_verify` decision.
    fn select(&self, skip_tls_verify: bool) -> &HttpClient {
        if skip_tls_verify {
            &self.unverified
        } else {
            &self.verified
        }
    }
}

#[derive(Clone)]
struct LiveModelSource {
    canonical_model: String,
    registry: std::sync::Arc<parking_lot::RwLock<crate::models::Registry>>,
}

impl Client {
    pub fn from_target(target: schema::ResolvedModelTarget) -> Self {
        Self::from_target_with_registry(target, AdapterRegistry::default())
    }

    /// Construct a client with an explicit adapter registry. This is the
    /// extension seam for embedding additional protocol implementations
    /// without adding provider-specific branches to the agent loop.
    pub fn from_target_with_registry(
        target: schema::ResolvedModelTarget,
        adapters: AdapterRegistry,
    ) -> Self {
        let http = HttpClientPair::new(|| {
            crate::http::client_builder().connect_timeout(std::time::Duration::from_secs(30))
        })
        .unwrap_or_else(|_| {
            HttpClientPair {
                verified: crate::http::client(),
                // `client()` cannot fail; if the pair did, still honour the
                // route's decision rather than silently verifying.
                unverified: crate::http::client_builder()
                    .tls_danger_accept_invalid_certs(true)
                    .build()
                    .unwrap_or_else(|_| crate::http::client()),
            }
        });
        Self {
            http,
            generation: RwLock::new(target.generation.clone()),
            target: RwLock::new(Some(target)),
            live_model: None,
            adapters,
        }
    }

    /// Build a session client that owns no provider or model configuration.
    /// Every `stream_model` call re-resolves the canonical reference from the
    /// Agent's authoritative Registry snapshot. Even an unresolved historical
    /// identity gets this client, so it can never fall back to a stale template
    /// provider while waiting for a configured replacement.
    pub fn from_live_model(
        canonical_model: String,
        registry: std::sync::Arc<parking_lot::RwLock<crate::models::Registry>>,
    ) -> Self {
        let http = HttpClientPair::new(|| {
            crate::http::client_builder().connect_timeout(std::time::Duration::from_secs(30))
        })
        .unwrap_or_else(|_| HttpClientPair {
            verified: crate::http::client(),
            unverified: crate::http::client_builder()
                .tls_danger_accept_invalid_certs(true)
                .build()
                .unwrap_or_else(|_| crate::http::client()),
        });
        Self {
            http,
            target: RwLock::new(None),
            generation: RwLock::new(schema::GenerationConfig::default()),
            live_model: Some(LiveModelSource {
                canonical_model,
                registry,
            }),
            adapters: AdapterRegistry::default(),
        }
    }

    fn target_for_request(&self) -> Result<schema::ResolvedModelTarget> {
        let Some(source) = &self.live_model else {
            let mut target = self
                .target
                .read()
                .clone()
                .ok_or_else(|| anyhow::anyhow!("static model target is unavailable"))?;
            target.generation = self.generation.read().clone();
            return Ok(target);
        };

        // One Registry read produces one coherent provider/model snapshot. A
        // concurrent config commit swaps the whole Registry before publishing
        // its revision, so this request sees either the complete old revision
        // or the complete new one, never mixed key/base-url/model metadata.
        let (_resolved_identity, model, api_key) = source
            .registry
            .read()
            .resolve_request_target(&source.canonical_model)
            .ok_or_else(|| {
                use crate::models::{CliAdapter, CliAdapterExt};
                if CliAdapter::for_reference(&source.canonical_model).is_some() {
                    return InactiveCliModel(source.canonical_model.clone()).into();
                }
                anyhow::anyhow!(
                    "model `{}` is no longer available and no configured replacement exists",
                    source.canonical_model
                )
            })?;
        let generation = self.generation.read().clone();
        let mut target = schema::ResolvedModelTarget::from_model(
            &model,
            api_key,
            generation.temperature,
            Some(crate::models::effective_max_tokens(&model)),
        )?;
        target.generation.thinking_level = generation.thinking_level;
        target.generation.thinking_budget = generation.thinking_budget;
        Ok(target)
    }

    fn with_request_target(&self, target: schema::ResolvedModelTarget) -> Self {
        Self {
            http: self.http.clone(),
            generation: RwLock::new(target.generation.clone()),
            target: RwLock::new(Some(target)),
            live_model: None,
            adapters: self.adapters.clone(),
        }
    }

    async fn stream_model_with_token_budget(
        &self,
        request: schema::ModelRequest,
        max_output_tokens: i32,
        fusion_child: bool,
    ) -> Result<ReceiverStream<schema::ModelStreamEvent>> {
        let mut target = self.target_for_request()?;
        let verified_fusion_limit = if fusion_child {
            future_fusion::output_limit_override(&target.route.provider_id, &target.model_id)
        } else {
            None
        };
        let model_limit = verified_fusion_limit.unwrap_or(target.capabilities.max_output_tokens);
        let capped = if model_limit > 0 {
            max_output_tokens.min(model_limit)
        } else {
            max_output_tokens
        };
        target.generation.max_output_tokens = Some(capped);
        self.with_request_target(target).stream_model(request).await
    }

    pub fn with_thinking_level(self, level: &str) -> Self {
        self.generation.write().thinking_level = level.to_string();
        self
    }

    pub fn with_thinking_budget(self, budget: i32) -> Self {
        self.generation.write().thinking_budget = budget;
        self
    }

    pub fn with_temperature(self, temperature: f32) -> Self {
        self.generation.write().temperature = Some(temperature);
        self
    }

    pub fn with_max_tokens(self, max_tokens: i32) -> Self {
        self.generation.write().max_output_tokens = Some(max_tokens);
        self
    }

    /// POST one built request body, retrying once without the reasoning effort
    /// when the provider says it refuses the effort value we sent.
    ///
    /// A provider that enumerates what it accepts (`… reasoning_effort must be
    /// low, high, xhigh, max, or an integer within [1, 100] …`) answered 400 for
    /// a level spelled on our scale but not on theirs, which fails the whole
    /// turn. The same request with the effort left out is legal by construction
    /// — that is the shape the level `default` sends, and what the
    /// custom-provider probe calibrates on — so one request degrades to the
    /// provider's own default depth and says so in the log. A second failure is
    /// the caller's error to report: nothing is swallowed, and a 400 that does
    /// not name the effort is never retried.
    async fn send_model_request(
        &self,
        target: &schema::ResolvedModelTarget,
        adapter: &dyn ProtocolAdapter,
        request: &schema::ModelRequest,
        body: &Value,
    ) -> Result<reqwest::Response> {
        let body_bytes = serde_json::to_vec(body)?;
        let body_len = body_bytes.len();
        // Serialize once. `RequestBuilder::json` would serialize the body again
        // just so the diagnostics below could report its length, which costs a
        // full pass and an extra copy on every model step.
        tracing::debug!(
            protocol = target.protocol.protocol().canonical_name(),
            model = %request.model,
            body_kb = body_len / 1024,
            "LLM request"
        );
        let resp = self.post_model_body(target, adapter, body_bytes).await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let text = resp.text().await.unwrap_or_default();
        let error = normalize_http_error(status.as_u16(), &text, &request.model, body_len);
        if !names_a_rejected_reasoning_effort(status.as_u16(), &text) {
            return Err(error);
        }
        let level = target.generation.thinking_level.trim().to_string();
        if schema::effort_value(&level).is_none() {
            // No effort was on the wire, so the 400 cannot be about our level.
            return Err(error);
        }
        let mut degraded = target.clone();
        degraded.generation.thinking_level = schema::DEFAULT_THINKING_LEVEL.to_string();
        let retry_body = adapter.build_body(&degraded, request)?;
        if retry_body == *body {
            // Nothing was dropped: the provider objects to something else.
            return Err(error);
        }
        tracing::warn!(
            provider = %target.route.provider_id,
            model = %request.model,
            level = %level,
            status = status.as_u16(),
            response = %text,
            "[llm] the provider refused this reasoning_effort; retrying this request once without it, at the provider's default depth"
        );
        let retry_bytes = serde_json::to_vec(&retry_body)?;
        let retry_len = retry_bytes.len();
        let retry = self.post_model_body(target, adapter, retry_bytes).await?;
        let retry_status = retry.status();
        if retry_status.is_success() {
            tracing::warn!(
                provider = %target.route.provider_id,
                model = %request.model,
                level = %level,
                degraded_level = schema::DEFAULT_THINKING_LEVEL,
                "[llm] the retried request was accepted; this request ran degraded"
            );
            return Ok(retry);
        }
        let retry_text = retry.text().await.unwrap_or_default();
        Err(anyhow!(
            "[DEGRADED] the provider refused our reasoning_effort ({}); this is the retry it was \
             given without that parameter, which also failed. {}",
            text,
            normalize_http_error(
                retry_status.as_u16(),
                &retry_text,
                &request.model,
                retry_len
            )
        ))
    }

    /// One HTTP POST to the model's access path, with the target's route.
    async fn post_model_body(
        &self,
        target: &schema::ResolvedModelTarget,
        adapter: &dyn ProtocolAdapter,
        body_bytes: Vec<u8>,
    ) -> Result<reqwest::Response> {
        let url = format!(
            "{}{}",
            target.route.base_url.trim_end_matches('/'),
            adapter.endpoint_path()
        );
        let mut builder = self
            .http
            .select(target.route.skip_tls_verify)
            .post(&url)
            .header("Content-Type", "application/json")
            .header(
                "User-Agent",
                concat!("future-agent/", env!("FUTURE_VERSION")),
            );
        for (name, value) in &target.route.headers {
            let lower = name.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "authorization" | "x-api-key" | "content-type" | "anthropic-version"
            ) {
                continue;
            }
            builder = builder.header(name, value);
        }
        builder = match target.route.auth {
            schema::AuthScheme::Bearer => {
                builder.header("Authorization", format!("Bearer {}", target.route.api_key))
            }
            schema::AuthScheme::AnthropicApiKey => {
                let version = match &target.protocol {
                    schema::ProtocolConfig::AnthropicMessages(config) => config.version.as_str(),
                    _ => "2023-06-01",
                };
                builder
                    .header("x-api-key", &target.route.api_key)
                    .header("anthropic-version", version)
            }
        };
        let req = builder.body(body_bytes).build()?;
        self.http
            .select(target.route.skip_tls_verify)
            .execute(req)
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    anyhow!("[RESPONSE_TIMEOUT] {error}")
                } else {
                    anyhow!(error)
                }
            })
    }
}

/// Project attachment-backed media (image/audio/video) into the request for the
/// target model's declared input modalities:
/// - supported: only legacy path-backed inputs may hydrate missing blocks;
/// - unsupported: strip any block of that modality so a model switch never
///   sends media the upstream rejects.
fn project_media_inputs(request: &mut schema::ModelRequest, caps: &schema::ModelCapabilities) {
    use crate::types::ContentBlock;
    for message in &mut request.messages {
        let attachments: Vec<(String, String)> = message
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get("attachments"))
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|attachment| {
                let path = attachment.get("path").and_then(serde_json::Value::as_str)?;
                let kind = attachment
                    .get("kind")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("file");
                let kind = crate::utils::attachment_media_kind(kind, path);
                Some((kind.to_string(), path.to_string()))
            })
            .collect();

        if caps.supports_image_input {
            if !message
                .metadata
                .as_ref()
                .is_some_and(|m| m.contains_key(crate::types::AgentMessage::FROZEN_IMAGES_KEY))
                && !message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::Image { .. }))
            {
                for (kind, path) in &attachments {
                    if kind != "image" {
                        continue;
                    }
                    if let Some(url) = crate::utils::attachment_image_url(path, caps.original_image)
                    {
                        message.content.push(ContentBlock::image(url));
                    }
                }
            }
        } else {
            message
                .content
                .retain(|block| !matches!(block, ContentBlock::Image { .. }));
        }

        let frozen_av = message
            .metadata
            .as_ref()
            .is_some_and(|m| m.contains_key(crate::types::AgentMessage::FROZEN_AV_KEY));
        if caps.supports_audio_input {
            if !frozen_av
                && !message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::Audio { .. }))
            {
                for (kind, path) in &attachments {
                    if kind != "audio" {
                        continue;
                    }
                    if let Some(url) = crate::utils::audio_data_url_for_model(path) {
                        message.content.push(ContentBlock::audio(url));
                    }
                }
            }
        } else {
            message
                .content
                .retain(|block| !matches!(block, ContentBlock::Audio { .. }));
        }

        if caps.supports_video_input {
            if !frozen_av
                && !message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::Video { .. }))
            {
                for (kind, path) in &attachments {
                    if kind != "video" {
                        continue;
                    }
                    if let Some(url) = crate::utils::video_data_url_for_model(path) {
                        message.content.push(ContentBlock::video(url));
                    }
                }
            }
        } else {
            message
                .content
                .retain(|block| !matches!(block, ContentBlock::Video { .. }));
        }
    }
}

/// Bounded in-memory cache of uploaded video file ids, keyed by a hash of
/// base URL + model + inline data URL. History reloads re-encode the same
/// attachment, so without this every follow-up turn would re-upload the video.
const VIDEO_UPLOAD_CACHE_ENTRIES: usize = 16;
static VIDEO_UPLOAD_CACHE: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::VecDeque<(String, String)>>,
> = std::sync::LazyLock::new(|| parking_lot::Mutex::new(std::collections::VecDeque::new()));

fn video_upload_cache_key(base_url: &str, model: &str, data_url: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    base_url.hash(&mut hasher);
    model.hash(&mut hasher);
    data_url.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

fn cached_video_file_id(key: &str) -> Option<String> {
    let mut cache = VIDEO_UPLOAD_CACHE.lock();
    let index = cache.iter().position(|(candidate, _)| candidate == key)?;
    let entry = cache.remove(index)?;
    let id = entry.1.clone();
    cache.push_back(entry);
    Some(id)
}

fn remember_video_file_id(key: String, file_id: &str) {
    let mut cache = VIDEO_UPLOAD_CACHE.lock();
    if let Some(index) = cache.iter().position(|(candidate, _)| candidate == &key) {
        cache.remove(index);
    }
    while cache.len() >= VIDEO_UPLOAD_CACHE_ENTRIES {
        cache.pop_front();
    }
    cache.push_back((key, file_id.to_string()));
}

/// Future's `gpt-6.3-astra` takes video through a Files API `file_id`
/// (`input_video_reference`), not an inline data URL. Upload inline video
/// blocks to the Future `/files` proxy once and swap them for their `file_id`;
/// if the upload fails the block keeps its inline URL so bridges that accept a
/// data URL still get a chance instead of the whole turn failing.
async fn upload_inline_videos(
    http: &reqwest::Client,
    target: &schema::ResolvedModelTarget,
    request: &mut schema::ModelRequest,
) {
    use base64::Engine as _;
    if target.route.provider_id != "future" || !target.capabilities.supports_video_input {
        return;
    }
    let mut uploads: Vec<(usize, usize, String, String, String)> = Vec::new();
    for (message_index, message) in request.messages.iter().enumerate() {
        for (block_index, block) in message.content.iter().enumerate() {
            if let crate::types::ContentBlock::Video { video_url } = block {
                if video_url.file_id.is_none() {
                    if let Some(url) = video_url.url.as_deref() {
                        if let Some((mime, data)) = crate::utils::split_base64_data_url(url) {
                            uploads.push((message_index, block_index, url.to_string(), mime, data));
                        }
                    }
                }
            }
        }
    }
    if uploads.is_empty() {
        return;
    }
    let files_url = format!("{}/files", target.route.base_url.trim_end_matches('/'));
    for (message_index, block_index, data_url, mime, data) in uploads {
        let cache_key = video_upload_cache_key(&target.route.base_url, &target.model_id, &data_url);
        if let Some(file_id) = cached_video_file_id(&cache_key) {
            if let crate::types::ContentBlock::Video { video_url } =
                &mut request.messages[message_index].content[block_index]
            {
                video_url.url = None;
                video_url.file_id = Some(file_id);
            }
            continue;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
            continue;
        };
        let extension = match mime.as_str() {
            "video/mp4" => "mp4",
            "video/quicktime" => "mov",
            "video/webm" => "webm",
            "video/x-matroska" => "mkv",
            "video/x-msvideo" => "avi",
            "video/mpeg" => "mpeg",
            "video/3gpp" => "3gp",
            _ => "mp4",
        };
        let part = match reqwest::multipart::Part::bytes(bytes)
            .file_name(format!("video.{extension}"))
            .mime_str(&mime)
        {
            Ok(part) => part,
            Err(error) => {
                tracing::warn!(%error, "failed to build video upload part");
                continue;
            }
        };
        let form = reqwest::multipart::Form::new()
            .text("purpose", "user_data")
            .part("file", part);
        let response = match http
            .post(&files_url)
            .query(&[("model", target.model_id.as_str())])
            .header("Authorization", format!("Bearer {}", target.route.api_key))
            .header(
                "User-Agent",
                concat!("future-agent/", env!("FUTURE_VERSION")),
            )
            .multipart(form)
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(%error, url = %files_url, "video upload failed; keeping inline video");
                continue;
            }
        };
        let status = response.status();
        let body = response
            .json::<serde_json::Value>()
            .await
            .unwrap_or(serde_json::Value::Null);
        let Some(file_id) = body
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
        else {
            tracing::warn!(%status, url = %files_url, "video upload returned no file id");
            continue;
        };
        if !status.is_success() {
            tracing::warn!(%status, url = %files_url, "video upload failed; keeping inline video");
            continue;
        }
        remember_video_file_id(cache_key, &file_id);
        if let crate::types::ContentBlock::Video { video_url } =
            &mut request.messages[message_index].content[block_index]
        {
            video_url.url = None;
            video_url.file_id = Some(file_id);
        }
    }
}

#[async_trait::async_trait]
impl LLMProvider for Client {
    async fn stream_model(
        &self,
        mut request: schema::ModelRequest,
    ) -> Result<ReceiverStream<schema::ModelStreamEvent>> {
        let target = self.target_for_request()?;
        // The session stores a canonical provider/model reference, while the
        // upstream request always uses the latest resolved provider model id.
        request.model = target.model_id.clone();
        // Modality changes are also request-time provider state. Never mutate
        // the durable conversation when a model temporarily loses media input;
        // adapt only this outbound projection.
        let media_caps = target.capabilities.clone();
        if media_caps.supports_image_input
            || media_caps.supports_audio_input
            || media_caps.supports_video_input
        {
            let child_work = crate::service::work::process_child_work();
            request = tokio::task::spawn_blocking(move || {
                let _child_work = child_work;
                project_media_inputs(&mut request, &media_caps);
                request
            })
            .await
            .map_err(|error| anyhow::anyhow!("media preparation worker failed: {error}"))?;
        } else {
            for message in &mut request.messages {
                message.content.retain(|block| {
                    !matches!(
                        block,
                        crate::types::ContentBlock::Image { .. }
                            | crate::types::ContentBlock::Audio { .. }
                            | crate::types::ContentBlock::Video { .. }
                    )
                });
            }
        }
        if target.route.provider_id == codex::PROVIDER && target.route.base_url == codex::ENDPOINT {
            return Ok(codex::stream(target, request));
        }
        if target.route.provider_id == agy::PROVIDER && target.route.base_url == agy::ENDPOINT {
            return agy::stream(target, request).await;
        }
        if target.route.provider_id == opencode::PROVIDER
            && target.route.base_url == opencode::ENDPOINT
        {
            return opencode::stream(target, request).await;
        }
        let http_client = self.http.select(target.route.skip_tls_verify);
        upload_inline_videos(http_client, &target, &mut request).await;
        let adapter = self.adapters.get(target.protocol.protocol())?;
        let body = adapter.build_body(&target, &request)?;
        // Start before awaiting headers: a server that never starts its body
        // must obey the same content deadline as a silent streaming response.
        let content_idle = std::time::Duration::from_secs(llm_idle_timeout_secs());
        let mut content_deadline = tokio::time::Instant::now() + content_idle;
        let resp = tokio::time::timeout_at(
            content_deadline,
            self.send_model_request(&target, adapter.as_ref(), &request, &body),
        )
        .await
        .map_err(|_| anyhow!("[RESPONSE_TIMEOUT] idle_timeout: no reasoning or text for {} seconds before response headers", content_idle.as_secs()))??;
        let status = resp.status();

        let (tx, rx) = mpsc::channel(32);
        let response_status = status.as_u16();
        let protocol = target.protocol.protocol().canonical_name().to_string();
        let model = request.model.clone();
        let mut stream = resp.bytes_stream();
        let background = crate::service::work::process_background()?;
        tokio::spawn(async move {
            let _background = background;
            let started_at = Instant::now();
            let mut chunks_received = 0_u64;
            let mut bytes_received = 0_u64;
            let mut frames_decoded = 0_u64;
            let mut decoder = sse::SseDecoder::default();
            let mut state = adapter.new_stream_state();
            // The model's protocol-level Finish only ends its text/tool stream.
            // OpenAI-compatible providers can legally send a usage-only frame
            // after that finish_reason, and token accounting would be lost if
            // the byte-stream pump stopped at Finish instead of `[DONE]`.
            let mut protocol_terminal = false;
            let mut transport_error = None;
            loop {
                let next = tokio::select! {
                    _ = tx.closed() => return,
                    _ = tokio::time::sleep_until(content_deadline) => {
                        // A completed response must never be replayed merely
                        // because its optional accounting tail did not arrive.
                        if protocol_terminal {
                            tracing::warn!(protocol = %protocol, model = %model,
                                "LLM accounting tail exceeded content idle deadline");
                            return;
                        }
                        transport_error = Some(format!(
                            "[RESPONSE_TIMEOUT] idle_timeout: no reasoning or text for {} seconds; {}",
                            content_idle.as_secs(),
                            stream_progress("content_idle", chunks_received,
                                bytes_received, frames_decoded, started_at),
                        ));
                        break;
                    }
                    next = stream.next() => next,
                };
                let bytes = match next {
                    Some(Ok(bytes)) => {
                        chunks_received = chunks_received.saturating_add(1);
                        bytes_received = bytes_received.saturating_add(bytes.len() as u64);
                        bytes
                    }
                    Some(Err(error)) => {
                        // Chat may still be waiting for usage after finish_reason.
                        // Losing that accounting tail must not replay a response
                        // the provider already completed (and its tool calls).
                        if protocol_terminal {
                            tracing::warn!(protocol = %protocol, model = %model, error = %error,
                                "LLM stream disconnected after terminal event");
                            return;
                        }
                        let kind = reqwest_stream_error_kind(&error);
                        let causes = error_source_chain(&error);
                        let progress = stream_progress(
                            kind,
                            chunks_received,
                            bytes_received,
                            frames_decoded,
                            started_at,
                        );
                        tracing::error!(
                            protocol = %protocol,
                            model = %model,
                            status = response_status,
                            error_kind = kind,
                            chunks_received,
                            bytes_received,
                            frames_decoded,
                            elapsed_ms = started_at.elapsed().as_millis() as u64,
                            error = %error,
                            error_debug = ?error,
                            cause_chain = %causes,
                            "LLM response stream disconnected"
                        );
                        let category = if error.is_timeout() {
                            "[RESPONSE_TIMEOUT]"
                        } else {
                            UPSTREAM_DISCONNECTED
                        };
                        // Use the same adapter cleanup as clean EOF before
                        // reporting the disconnect. Otherwise unfinished tool
                        // item ids leak into the retry's request history.
                        transport_error =
                            Some(format!("{category} {error}; {progress}, causes={causes}"));
                        break;
                    }
                    None => break,
                };
                if tx.is_closed() {
                    return;
                }
                let frames = match decoder.push(&bytes) {
                    Ok(frames) => frames,
                    Err(error) => {
                        let _ = tx
                            .send(schema::ModelStreamEvent::Error {
                                message: format!("{MODEL_RESPONSE_ERROR} {error:#}"),
                            })
                            .await;
                        return;
                    }
                };
                frames_decoded = frames_decoded.saturating_add(frames.len() as u64);
                for frame in frames {
                    let events = match adapter.decode_frame(&frame, state.as_mut()) {
                        Ok(events) => events,
                        Err(error) => {
                            let _ = tx
                                .send(schema::ModelStreamEvent::Error {
                                    message: format!(
                                        "{MODEL_RESPONSE_ERROR} invalid provider stream event: {error:#}"
                                    ),
                                })
                                .await;
                            return;
                        }
                    };
                    for event in events {
                        let is_progress = match &event {
                            schema::ModelStreamEvent::TextDelta { text, .. }
                            | schema::ModelStreamEvent::ReasoningDelta { text, .. } => {
                                !text.is_empty()
                            }
                            // A long tool-call argument (writing a large file)
                            // streams as ToolInputDelta with no new reasoning
                            // or text; that is real progress and must keep the
                            // stream alive instead of tripping the idle watchdog.
                            schema::ModelStreamEvent::ToolInputDelta { delta, .. } => {
                                !delta.is_empty()
                            }
                            _ => false,
                        };
                        if is_progress {
                            content_deadline = tokio::time::Instant::now() + content_idle;
                        }
                        protocol_terminal |= matches!(
                            event,
                            schema::ModelStreamEvent::Finish { .. }
                                | schema::ModelStreamEvent::Error { .. }
                        );
                        if tx.send(event).await.is_err() {
                            return;
                        }
                    }
                    // A logical Finish is not always the wire terminator:
                    // Chat Completions may still owe us a usage-only frame.
                    // Let the adapter decide when no more data is required.
                    if adapter.is_stream_complete(state.as_ref()) {
                        tracing::debug!(protocol = %protocol, model = %model,
                            frames_decoded, bytes_received, "LLM protocol stream terminator received");
                        return;
                    }
                }
            }

            // Only clean EOF can flush an unterminated SSE frame. After a
            // transport error the buffered tail may be cut mid-JSON/UTF-8; do
            // not decode it or turn a retryable disconnect into a parse error.
            let frames = if transport_error.is_some() {
                Vec::new()
            } else {
                match decoder.finish() {
                    Ok(frames) => frames,
                    Err(error) => {
                        let _ = tx
                            .send(schema::ModelStreamEvent::Error {
                                message: format!("{MODEL_RESPONSE_ERROR} {error:#}"),
                            })
                            .await;
                        return;
                    }
                }
            };
            frames_decoded = frames_decoded.saturating_add(frames.len() as u64);
            for frame in frames {
                let events = match adapter.decode_frame(&frame, state.as_mut()) {
                    Ok(events) => events,
                    Err(error) => {
                        let _ = tx
                            .send(schema::ModelStreamEvent::Error {
                                message: format!(
                                    "{MODEL_RESPONSE_ERROR} invalid provider stream event: {error:#}"
                                ),
                            })
                            .await;
                        return;
                    }
                };
                for event in events {
                    protocol_terminal |= matches!(
                        event,
                        schema::ModelStreamEvent::Finish { .. }
                            | schema::ModelStreamEvent::Error { .. }
                    );
                    if tx.send(event).await.is_err() {
                        return;
                    }
                }
            }
            tracing::debug!(protocol = %protocol, model = %model, protocol_terminal,
                frames_decoded, bytes_received, "LLM transport reached EOF");
            if !protocol_terminal {
                if transport_error.is_none() {
                    tracing::warn!(
                        protocol = %protocol,
                        model = %model,
                        status = response_status,
                        chunks_received,
                        bytes_received,
                        frames_decoded,
                        elapsed_ms = started_at.elapsed().as_millis() as u64,
                        "LLM response stream reached EOF before a terminal event"
                    );
                }
                match adapter.finish_stream(state.as_mut()) {
                    Ok(events) => {
                        for event in events {
                            // EOF/errors are transport interruptions, not provider-declared
                            // incomplete responses (e.g. an exhausted output budget).
                            // Keep the adapter's closing blocks, but make the missing
                            // terminal frame distinguishable for stream retries.
                            let event = if let schema::ModelStreamEvent::Finish { usage, .. } =
                                event
                            {
                                if let Some(usage) = usage {
                                    if tx
                                        .send(schema::ModelStreamEvent::Usage(usage))
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                                schema::ModelStreamEvent::Error {
                                    message: transport_error.clone().unwrap_or_else(|| format!(
                                        "{UPSTREAM_DISCONNECTED} stream ended before a terminal event; {}",
                                        stream_progress("eof", chunks_received, bytes_received, frames_decoded, started_at),
                                    )),
                                }
                            } else {
                                event
                            };
                            if tx.send(event).await.is_err() {
                                return;
                            }
                        }
                    }
                    Err(error) => {
                        let _ = tx
                            .send(schema::ModelStreamEvent::Error {
                                message: format!("{MODEL_RESPONSE_ERROR} {error:#}"),
                            })
                            .await;
                    }
                }
            }
        });
        Ok(ReceiverStream::new(rx))
    }

    async fn stream_model_with_output_limit(
        &self,
        request: schema::ModelRequest,
        max_output_tokens: i32,
    ) -> Result<ReceiverStream<schema::ModelStreamEvent>> {
        anyhow::ensure!(
            max_output_tokens > 0,
            "summary output limit must be positive"
        );
        self.stream_model_with_token_budget(request, max_output_tokens, false)
            .await
    }

    async fn stream_model_with_fusion_output_limit(
        &self,
        request: schema::ModelRequest,
        max_output_tokens: i32,
    ) -> Result<ReceiverStream<schema::ModelStreamEvent>> {
        anyhow::ensure!(
            max_output_tokens > 0,
            "Fusion output limit must be positive"
        );
        self.stream_model_with_token_budget(request, max_output_tokens, true)
            .await
    }

    async fn stream_model_with_controls(
        &self,
        request: schema::ModelRequest,
        controls: schema::RequestControls,
    ) -> Result<ReceiverStream<schema::ModelStreamEvent>> {
        let mut target = self.target_for_request()?;
        if let Some(limit) = controls.max_output_tokens {
            anyhow::ensure!(limit > 0, "request output budget must be positive");
            let configured = target.generation.max_output_tokens.unwrap_or(limit);
            let model_cap = if target.capabilities.max_output_tokens > 0 {
                target.capabilities.max_output_tokens
            } else {
                limit
            };
            target.generation.max_output_tokens = Some(limit.min(configured).min(model_cap));
        }
        if let Some(level) = controls.thinking_level {
            target.generation.thinking_level = level;
            target.generation.thinking_budget = 0;
        }
        target.generation.required_tool = controls.required_tool;
        // A private target freezes one coherent route/config snapshot; neither
        // the live registry nor the session's selected generation is mutated.
        self.with_request_target(target).stream_model(request).await
    }

    fn snapshot(&self) -> Option<std::sync::Arc<dyn crate::types::LLMProvider>> {
        Some(std::sync::Arc::new(Self {
            http: self.http.clone(),
            target: RwLock::new(self.target.read().clone()),
            generation: RwLock::new(self.generation.read().clone()),
            live_model: self.live_model.clone(),
            adapters: self.adapters.clone(),
        }))
    }

    fn snapshot_without_request_deadline(
        &self,
    ) -> Result<Option<std::sync::Arc<dyn crate::types::LLMProvider>>> {
        Ok(Some(std::sync::Arc::new(Self {
            http: HttpClientPair::new(crate::http::client_builder)?,
            target: RwLock::new(self.target.read().clone()),
            generation: RwLock::new(self.generation.read().clone()),
            live_model: self.live_model.clone(),
            adapters: self.adapters.clone(),
        })))
    }

    fn update_thinking(&self, level: &str, budget: i32) {
        let mut generation = self.generation.write();
        generation.thinking_level = level.to_string();
        generation.thinking_budget = budget;
    }
}

/// The phrase a provider uses when it rejects a `reasoning_effort` value it does
/// not spell.
///
/// Matched as a phrase rather than as a whole sentence on purpose: the accepted
/// list, the integer range and the required parameter path differ per
/// deployment (`DeepSeek V4.1 reasoning_effort must be low, high, xhigh, max, or
/// an integer within [1, 100] in chat_template_kwargs` is one), while "…
/// reasoning_effort must be …" is the part that says *our value* is what was
/// refused.
fn names_a_rejected_reasoning_effort(status: u16, text: &str) -> bool {
    status == 400
        && text
            .to_ascii_lowercase()
            .contains("reasoning_effort must be")
}

fn normalize_http_error(status: u16, text: &str, model: &str, body_bytes: usize) -> anyhow::Error {
    let parsed = serde_json::from_str::<Value>(text).ok();
    let error = parsed
        .as_ref()
        .and_then(|value| value.get("error"))
        .unwrap_or(&Value::Null);
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| parsed.as_ref()?.get("message")?.as_str())
        .unwrap_or(text);
    let code = error.get("code").and_then(Value::as_str).unwrap_or("");
    if status == 400
        && (code == "context_length_exceeded"
            || message.contains("maximum context")
            || message.contains("context_length")
            || message.contains("too long")
            || message.contains("exceeds the configured maximum input length")
            || message.contains("VLLM_MAX_INPUT_TOKENS"))
    {
        return anyhow!(
            "[CTX_LIMIT] Request exceeds the model context limit for `{model}` ({} KB). {}",
            body_bytes / 1024,
            message
        );
    }
    if status == 402
        || matches!(
            code,
            "insufficient_quota" | "quota_exceeded" | "billing_hard_limit_reached"
        )
        || matches!(
            error.get("type").and_then(Value::as_str),
            Some("insufficient_quota")
        )
    {
        return anyhow!("[PROVIDER_QUOTA] Provider quota unavailable (HTTP {status}): {message}");
    }
    match status {
        401 | 403 => anyhow!("Authentication failed (HTTP {status}): {message}"),
        429 => anyhow!("Rate limited (HTTP 429): {message}"),
        _ => anyhow!("LLM API request failed (HTTP {status}): {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::LLMProvider;

    // ─── Client construction and single target state ─────────────────────────

    fn chat_target(
        base_url: &str,
        api_key: &str,
        temperature: Option<f32>,
        max_tokens: Option<i32>,
    ) -> schema::ResolvedModelTarget {
        schema::ResolvedModelTarget::openai_chat_compatible(
            "mock",
            base_url,
            api_key,
            temperature,
            max_tokens,
        )
    }

    #[test]
    fn client_from_target_preserves_openai_chat_configuration() {
        let client = Client::from_target(chat_target(
            "https://api.openai.com",
            "sk-test",
            Some(0.7),
            Some(4096),
        ));
        let target = client.target_for_request().unwrap();
        assert_eq!(target.route.base_url, "https://api.openai.com");
        assert_eq!(target.route.api_key, "sk-test");
        assert_eq!(target.generation.temperature, Some(0.7));
        assert_eq!(target.generation.max_output_tokens, Some(4096));
        assert!(matches!(
            target.protocol,
            schema::ProtocolConfig::OpenAiChat(_)
        ));
    }

    #[test]
    fn builders_update_only_the_resolved_target() {
        let client = Client::from_target(chat_target("https://api.test", "key", None, None))
            .with_thinking_level("medium")
            .with_thinking_budget(8000)
            .with_temperature(0.3)
            .with_max_tokens(2048);
        let target = client.target_for_request().unwrap();
        assert_eq!(target.generation.thinking_level, "medium");
        assert_eq!(target.generation.thinking_budget, 8000);
        assert_eq!(target.generation.temperature, Some(0.3));
        assert_eq!(target.generation.max_output_tokens, Some(2048));
    }

    #[tokio::test]
    async fn provider_snapshot_sends_frozen_thinking_on_the_real_http_path() {
        let server = mock_server(|_| {
            (
                200,
                "text/event-stream",
                "data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n".into(),
            )
        });
        let mut target = chat_target(&server.base_url, "test-only-key", None, None);
        target.protocol = schema::ProtocolConfig::OpenAiResponses(Default::default());
        target.capabilities.reasoning.supported = true;
        target.generation.thinking_level = "medium".into();
        let client = Client::from_target(target);
        let snapshot = crate::types::LLMProvider::snapshot(&client).unwrap();
        crate::types::LLMProvider::update_thinking(&client, "high", 16000);
        let _events: Vec<_> = snapshot
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        let requests = server.requests.lock().unwrap();
        let body: Value = serde_json::from_str(&requests[0]).unwrap();
        assert_eq!(body["reasoning"]["effort"], "medium");
    }

    #[test]
    fn runtime_thinking_setter_updates_generation_controls() {
        let client = Client::from_target(chat_target("https://api.test", "old-key", None, None));
        crate::types::LLMProvider::update_thinking(&client, "high", 16000);
        let target = client.target_for_request().unwrap();
        assert_eq!(target.route.api_key, "old-key");
        assert_eq!(target.route.base_url, "https://api.test");
        assert_eq!(target.generation.thinking_level, "high");
        assert_eq!(target.generation.thinking_budget, 16000);
        let snapshot = crate::types::LLMProvider::snapshot(&client).unwrap();
        snapshot.update_thinking("low", 4000);
        let original = client.target_for_request().unwrap();
        assert_eq!(original.generation.thinking_level, "high");
        assert_eq!(original.generation.thinking_budget, 16000);
    }

    #[test]
    fn live_client_resolves_the_latest_complete_provider_model_snapshot_per_request() {
        fn model(base_url: &str, context_window: i32, max_tokens: i32) -> crate::models::Model {
            crate::models::Model {
                id: "m".into(),
                name: "M".into(),
                provider: "provider-a".into(),
                api: "chat".into(),
                base_url: base_url.into(),
                input: vec!["text".into()],
                output: vec!["text".into()],
                context_window,
                max_tokens,
                ..Default::default()
            }
        }

        let first_model = model("https://old.example", 8_000, 1_000);
        let first_registry = crate::models::Registry::from_models_and_auth(
            vec![first_model.clone()],
            r#"{"provider-a":{"type":"api_key","key":"old-key","base_url":"https://old-auth.example"}}"#,
        );
        let registry = std::sync::Arc::new(parking_lot::RwLock::new(first_registry));
        let client = Client::from_live_model("provider-a/m".into(), registry.clone());
        assert!(
            client.target.read().is_none(),
            "session client caches no target"
        );

        let first = client.target_for_request().unwrap();
        assert_eq!(first.route.api_key, "old-key");
        assert_eq!(first.route.base_url, "https://old-auth.example");
        assert_eq!(first.capabilities.context_window, 8_000);
        assert_eq!(first.generation.max_output_tokens, Some(1_000));

        let mut changed = model("https://new.example", 32_000, 4_000);
        changed.input.push("image".into());
        *registry.write() = crate::models::Registry::from_models_and_auth(
            vec![changed],
            r#"{"provider-a":{"type":"api_key","key":"new-key","base_url":"https://new-auth.example"}}"#,
        );

        let latest = client.target_for_request().unwrap();
        assert_eq!(latest.route.api_key, "new-key");
        assert_eq!(latest.route.base_url, "https://new-auth.example");
        assert_eq!(latest.capabilities.context_window, 32_000);
        assert!(latest.capabilities.supports_image_input);
        assert_eq!(latest.generation.max_output_tokens, Some(4_000));
    }

    #[test]
    fn deselected_cli_models_are_not_transient_transport_errors() {
        let registry = std::sync::Arc::new(parking_lot::RwLock::new(
            crate::models::Registry::from_models_and_auth(vec![], "{}"),
        ));
        for id in [
            "agy-cli/model",
            "codex-cli/model",
            "opencode-cli/opencode-go/model",
        ] {
            let client = Client::from_live_model(id.into(), registry.clone());
            let error = client.target_for_request().unwrap_err();
            assert!(error.is::<super::InactiveCliModel>());
            assert!(error.to_string().contains(id));
        }
    }

    #[test]
    fn live_client_never_borrows_another_providers_key() {
        let model = crate::models::Model {
            id: "m".into(),
            name: "M".into(),
            provider: "deepseek".into(),
            api: "chat".into(),
            base_url: "https://api.deepseek.com".into(),
            input: vec!["text".into()],
            output: vec!["text".into()],
            context_window: 8_000,
            max_tokens: 1_000,
            ..Default::default()
        };
        let registry = std::sync::Arc::new(parking_lot::RwLock::new(
            crate::models::Registry::from_models_and_auth(
                vec![model.clone()],
                r#"{"future":{"type":"api_key","key":"future-key"}}"#,
            ),
        ));
        let client = Client::from_live_model("deepseek/m".into(), registry);
        let error = client.target_for_request().unwrap_err();
        assert!(error.to_string().contains("no longer available"));
        assert!(!error.to_string().contains("future-key"));
    }

    #[test]
    fn live_client_replaces_a_removed_historical_model_at_request_time() {
        let old = crate::models::Model {
            id: "old".into(),
            name: "Old".into(),
            provider: "provider-a".into(),
            api: "chat".into(),
            base_url: "https://api.example".into(),
            input: vec!["text".into()],
            output: vec!["text".into()],
            context_window: 8_000,
            max_tokens: 1_000,
            ..Default::default()
        };
        let registry = std::sync::Arc::new(parking_lot::RwLock::new(
            crate::models::Registry::from_models_and_auth(
                vec![old.clone()],
                r#"{"provider-a":{"type":"api_key","key":"old-key"}}"#,
            ),
        ));
        let client = Client::from_live_model("provider-a/old".into(), registry.clone());

        let mut replacement = old;
        replacement.id = "new".into();
        replacement.name = "New".into();
        replacement.context_window = 64_000;
        *registry.write() = crate::models::Registry::from_models_and_auth(
            vec![replacement],
            r#"{"provider-a":{"type":"api_key","key":"new-key"}}"#,
        );

        let target = client.target_for_request().unwrap();
        assert_eq!(target.model_id, "new");
        assert_eq!(target.route.api_key, "new-key");
        assert_eq!(target.capabilities.context_window, 64_000);
    }

    #[test]
    fn future_platform_api_root_does_not_override_the_model_v1_route() {
        let model = crate::models::Model {
            id: "deepseek-v4-pro".into(),
            name: "DeepSeek V4 Pro".into(),
            provider: "future".into(),
            api: "openai-completions".into(),
            base_url: "https://test.future-os.cn/api/v1".into(),
            input: vec!["text".into()],
            output: vec!["text".into()],
            context_window: 128_000,
            max_tokens: 16_384,
            ..Default::default()
        };
        let registry = std::sync::Arc::new(parking_lot::RwLock::new(
            crate::models::Registry::from_models_and_auth(
                vec![model],
                r#"{"future":{"type":"api_key","key":"future-key","base_url":"https://test.future-os.cn/api"}}"#,
            ),
        ));
        let client = Client::from_live_model("future/deepseek-v4-pro".into(), registry);

        let target = client.target_for_request().unwrap();
        assert_eq!(target.route.base_url, "https://test.future-os.cn/api/v1");
        assert_eq!(target.route.api_key, "future-key");
    }

    // ─── a refused reasoning_effort degrades instead of failing the turn ────

    /// The reported hard failure: the provider enumerates the effort values it
    /// accepts, so the level we sent is the whole problem. One retry without the
    /// parameter turns a failed run into a degraded one — and the second request
    /// really has no effort on the wire.
    #[tokio::test]
    async fn a_refused_reasoning_effort_is_retried_once_without_it() {
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = attempts.clone();
        let server = mock_server(move |_| {
            if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                (
                    400,
                    "application/json",
                    r#"{"error":{"message":"DeepSeek V4.1 reasoning_effort must be low, high, xhigh, max, or an integer within [1, 100] in chat_template_kwargs"}}"#.to_string(),
                )
            } else {
                (
                    200,
                    "text/event-stream",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string(),
                )
            }
        });
        let mut target = chat_target(&server.base_url, "test-only-key", None, None);
        target.generation.thinking_level = "medium".into();
        let client = Client::from_target(target);
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .expect("the degraded retry must keep the turn alive")
            .collect()
            .await;
        assert!(
            events
                .iter()
                .any(|event| matches!(event, schema::ModelStreamEvent::Finish { .. })),
            "the retried request must stream normally: {events:?}"
        );
        let requests = server.requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "exactly one retry");
        let refused: Value = serde_json::from_str(&requests[0]).unwrap();
        assert_eq!(refused["reasoning_effort"], "medium");
        let retried: Value = serde_json::from_str(&requests[1]).unwrap();
        assert!(
            retried.get("reasoning_effort").is_none(),
            "the retry must carry no effort at all: {retried}"
        );
    }

    /// The gate is the phrase, not the status: an unrelated 400 is reported to
    /// the caller as before, with no second request behind the user's back.
    #[tokio::test]
    async fn a_400_that_does_not_name_the_effort_is_not_retried() {
        let server = mock_server(|_| {
            (
                400,
                "application/json",
                r#"{"error":{"code":"invalid_request_error","message":"Unsupported parameter: stream_options"}}"#
                    .to_string(),
            )
        });
        let mut target = chat_target(&server.base_url, "test-only-key", None, None);
        target.generation.thinking_level = "medium".into();
        let client = Client::from_target(target);
        let error = client
            .stream_model(canonical_request())
            .await
            .expect_err("a 400 about another parameter is the caller's error");
        assert!(error.to_string().contains("HTTP 400"), "{error}");
        assert!(
            !error.to_string().contains("[DEGRADED]"),
            "nothing was degraded: {error}"
        );
        assert_eq!(server.requests.lock().unwrap().len(), 1);
    }

    /// When the degraded retry fails too, the caller gets *that* failure and is
    /// told the request had already been degraded — never a silent success.
    #[tokio::test]
    async fn a_degraded_retry_that_also_fails_is_reported_as_degraded() {
        let server = mock_server(|_| {
            (
                400,
                "application/json",
                r#"{"error":{"message":"DeepSeek V4.1 reasoning_effort must be low, high, xhigh, max, or an integer within [1, 100] in chat_template_kwargs"}}"#
                    .to_string(),
            )
        });
        let mut target = chat_target(&server.base_url, "test-only-key", None, None);
        target.generation.thinking_level = "medium".into();
        let client = Client::from_target(target);
        let error = client
            .stream_model(canonical_request())
            .await
            .expect_err("the retry failed too");
        let text = error.to_string();
        assert!(text.contains("[DEGRADED]"), "{text}");
        assert!(text.contains("reasoning_effort must be"), "{text}");
        assert_eq!(
            server.requests.lock().unwrap().len(),
            2,
            "one retry, no loop"
        );
    }

    #[test]
    fn normalize_http_error_preserves_retry_and_auth_semantics() {
        assert!(normalize_http_error(
            400,
            r#"{"error":{"code":"context_length_exceeded","message":"too long"}}"#,
            "m",
            1024,
        )
        .to_string()
        .starts_with("[CTX_LIMIT]"));
        assert!(normalize_http_error(401, "nope", "m", 0)
            .to_string()
            .contains("Authentication failed"));
        assert!(normalize_http_error(403, "nope", "m", 0)
            .to_string()
            .contains("Authentication failed"));
        assert!(normalize_http_error(429, "slow down", "m", 0)
            .to_string()
            .contains("Rate limited"));
        for (status, body) in [
            (
                429,
                r#"{"error":{"code":"insufficient_quota","message":"budget exhausted"}}"#,
            ),
            (
                429,
                r#"{"error":{"type":"insufficient_quota","message":"budget exhausted"}}"#,
            ),
            (402, "payment required"),
        ] {
            assert!(normalize_http_error(status, body, "m", 0)
                .to_string()
                .starts_with("[PROVIDER_QUOTA]"));
        }
    }

    // ─── transport error classification and the image projection ─────────────

    /// Each arm of `reqwest_stream_error_kind` that a response *body* can reach is
    /// exercised from a real socket, and the classification is what an operator
    /// reads to tell "the network went away" from "the provider sent garbage".
    /// Each expectation is paired with the independent `reqwest` predicate so the
    /// test fails if either side drifts.
    ///
    /// `is_body` and `is_request` are **not** reachable through this function, and
    /// that is a property of the pinned upstream crate rather than of this test: the
    /// pump reads the response through `reqwest::Response::bytes_stream`, which wraps
    /// every body error with `crate::error::decode` (reqwest 0.12.28,
    /// `src/async_impl/response.rs`). `Kind::Body` and `Kind::Request` are produced on
    /// the *request* side (`error::body` in the request-body path, `error::request`
    /// while sending), which never reaches a stream error. The three framing
    /// fixtures below — declared-length short body, invalid chunk header, and a body
    /// truncated mid-transfer — all confirm the decode mapping.
    #[tokio::test]
    async fn a_transport_error_is_classified_by_the_kind_that_caused_it() {
        use std::io::{Read, Write};

        // Nothing listening: a connect error.
        let closed = {
            crate::test_support::ensure_fd_headroom();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap()
        };
        let error = crate::http::client()
            .get(format!("http://{closed}/"))
            .send()
            .await
            .unwrap_err();
        assert!(error.is_connect(), "{error}");
        assert_eq!(reqwest_stream_error_kind(&error), "connect");
        assert!(
            !error_source_chain(&error).is_empty(),
            "a connect error has a source chain to report"
        );

        // A body that stops short of its declared length. `hyper` surfaces this as
        // a *decode* failure (the message is incomplete), which the classifier must
        // report as such rather than claiming the peer closed the connection.
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\n\r\nshort");
            let _ = stream.flush();
        });
        let error = crate::http::client()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap_err();
        assert!(error.is_decode(), "expected a decode error: {error:?}");
        assert_eq!(reqwest_stream_error_kind(&error), "decode");

        // A chunked body whose chunk header is not a number is *also* surfaced as
        // a decode failure by this hyper/reqwest pair (`Invalid chunk size line`),
        // not as `is_body`. Pin both facts: the mapping follows the predicate, and
        // this toolchain never reports a framing failure as a body error.
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let _ =
                stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nZZZ\r\n");
            let _ = stream.flush();
        });
        let chunked = crate::http::client()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap_err();
        assert!(chunked.is_decode(), "expected a decode error: {chunked:?}");
        assert!(!chunked.is_body());
        assert_eq!(reqwest_stream_error_kind(&chunked), "decode");

        // A transfer truncated *mid-body* — one complete chunk, then the peer
        // closes without the terminating chunk — is the same story. This is the
        // fixture that looked like it should surface as `is_body`, and it does not:
        // this crate streams through `reqwest::Response::bytes_stream`, which wraps
        // **every** body error with `crate::error::decode` (reqwest 0.12.28,
        // `src/async_impl/response.rs`, the `utf8`-independent
        // `BodyDataStream::new(self.res.into_body().map_err(crate::error::decode))`),
        // so no framing failure can arrive here as `is_body` or `is_request`.
        // Pinned as a measurement, not an assumption.
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            // One well-formed chunk, then FIN instead of `0\r\n\r\n`.
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n");
            let _ = stream.flush();
        });
        let mut truncated_stream = crate::http::client()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap()
            .bytes_stream();
        let mut items = Vec::new();
        while let Some(item) = truncated_stream.next().await {
            items.push(item);
        }
        // The complete chunk is delivered first; the error is what the pump reads on
        // the poll after it — i.e. exactly the shape the byte pump turns into a
        // disconnect diagnostic. (`expect`, not a `panic!` arm: the arm where no error
        // arrives is a real assertion, and it runs.)
        let delivered = items.iter().filter(|item| item.is_ok()).count();
        let truncated = items
            .into_iter()
            .find_map(Result::err)
            .expect("a truncated transfer must surface an error, not a clean EOF");
        assert_eq!(delivered, 1, "the complete chunk precedes the failure");
        assert!(
            truncated.is_decode(),
            "a body truncated mid-transfer reaches the pump as a decode error: {truncated:?}"
        );
        assert_eq!(reqwest_stream_error_kind(&truncated), "decode");
        assert!(!truncated.is_body() && !truncated.is_request());

        // A URL the client cannot build a request from is a `Builder` error, which
        // is *outside* every named transport kind — so the catch-all must take it
        // too, and the kind must stay the classifier's own fallback rather than a
        // guess at what the peer did.
        let error = crate::http::client()
            .get("http://this host name has spaces/")
            .send()
            .await
            .unwrap_err();
        assert!(
            !error.is_timeout()
                && !error.is_connect()
                && !error.is_body()
                && !error.is_decode()
                && !error.is_request(),
            "an unbuildable request must not be reported as a transport kind: {error:?}"
        );
        assert_eq!(reqwest_stream_error_kind(&error), "unknown");

        // The table is total and ordered: for any error this crate can hand it, the
        // result is exactly the first matching predicate. Data-driven so the check
        // itself introduces no untested arm.
        for candidate in [&error, &chunked] {
            let expected = [
                (candidate.is_timeout(), "timeout"),
                (candidate.is_connect(), "connect"),
                (candidate.is_body(), "body"),
                (candidate.is_decode(), "decode"),
                (candidate.is_request(), "request"),
            ]
            .into_iter()
            .find_map(|(matches, name)| matches.then_some(name))
            .unwrap_or("unknown");
            assert_eq!(reqwest_stream_error_kind(candidate), expected);
        }

        // The table is total and ordered, and its fallback is pinned with a
        // *constructed* input instead of an error a live handshake happens to
        // produce. This block used to build the out-of-kind error from a
        // loopback socket answering `302`; under load that handshake could be
        // reset, the error arrived as `is_request()`, and the expectation below
        // flipped to "request" (the documented CI flake). `reqwest::Error` has
        // no public constructor and its `Builder`/`Redirect`/`Status` kinds are
        // produced only inside reqwest, so the five predicates are the seam:
        // every row, including the all-false catch-all, is checked directly.
        assert_eq!(
            transport_kind_from_predicates(false, false, false, false, false),
            "unknown",
            "an error outside every named kind must take the catch-all"
        );
        assert_eq!(
            transport_kind_from_predicates(true, true, true, true, true),
            "timeout",
            "the first matching predicate wins"
        );
        for ((timeout, connect, body, decode, request), expected) in [
            ((true, false, false, false, false), "timeout"),
            ((false, true, false, false, false), "connect"),
            ((false, false, true, false, false), "body"),
            ((false, false, false, true, false), "decode"),
            ((false, false, false, false, true), "request"),
            ((false, true, true, true, true), "connect"),
            ((false, false, true, true, true), "body"),
            ((false, false, false, true, true), "decode"),
            ((false, false, false, false, false), "unknown"),
        ] {
            assert_eq!(
                transport_kind_from_predicates(timeout, connect, body, decode, request),
                expected,
                "flags timeout={timeout} connect={connect} body={body} decode={decode} request={request}"
            );
        }
        // And the real-error route agrees without any socket: an unbuildable
        // URL is a `Builder` error, outside every named kind.
        assert!(error.is_builder(), "expected a builder error: {error:?}");
        assert_eq!(reqwest_stream_error_kind(&error), "unknown");
    }

    /// `error_source_chain` reports `none` rather than an empty string when an
    /// error has no source, because the value is embedded in a diagnostic line
    /// where an empty field would read as "the chain was not collected".
    #[test]
    fn an_error_without_a_source_chain_says_none() {
        #[derive(Debug)]
        struct Bare;
        impl std::fmt::Display for Bare {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "bare")
            }
        }
        impl std::error::Error for Bare {}

        assert_eq!(error_source_chain(&Bare), "none");
        let chained = anyhow::Error::new(Bare).context("outer");
        assert_eq!(error_source_chain(chained.as_ref()), "bare");
    }

    /// Providers choose modalities per request: a model that accepts images gets
    /// the session's image attachments, and one that does not must have the image
    /// blocks *stripped* rather than sent (which the provider rejects). A message
    /// that already carries an image block is left alone instead of being
    /// duplicated by its own attachment metadata.
    #[tokio::test]
    async fn the_image_projection_attaches_attachments_strips_for_text_only_and_never_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        image::RgbImage::from_pixel(2, 2, image::Rgb([255, 0, 0]))
            .save(&path)
            .unwrap();
        let path = path.to_string_lossy().to_string();

        let attachment = || {
            let mut metadata = serde_json::Map::new();
            metadata.insert(
                "attachments".to_string(),
                serde_json::json!([
                    {"kind": "image", "path": path},
                    {"kind": "file", "path": path}
                ]),
            );
            metadata
        };
        let request = || schema::ModelRequest {
            model: "mock".to_string(),
            system_prompt: "sys".to_string(),
            messages: vec![
                crate::types::AgentMessage {
                    role: "user".to_string(),
                    content: vec![crate::types::ContentBlock::text("look")],
                    metadata: Some(attachment()),
                    ..Default::default()
                },
                // Already has an image, and metadata that would add a second one.
                crate::types::AgentMessage {
                    role: "user".to_string(),
                    content: vec![crate::types::ContentBlock::image(
                        "data:image/png;base64,AAAA",
                    )],
                    metadata: Some(attachment()),
                    ..Default::default()
                },
            ],
            tools: vec![],
        };

        // A vision model sees both attachments (and the text stays first).
        let server = mock_server(|_| {
            (
                200,
                "text/event-stream",
                "data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n".into(),
            )
        });
        let mut target = chat_target(&server.base_url, "k", None, None);
        target.capabilities.supports_image_input = true;
        let client = Client::from_target(target);
        let _events: Vec<_> = client
            .stream_model(request())
            .await
            .unwrap()
            .collect()
            .await;
        let body: Value = {
            let requests = server.requests.lock().unwrap();
            serde_json::from_str(&requests[0]).unwrap()
        };
        let images = |body: &Value| body.to_string().matches("data:image/png;base64,").count();
        // Message 1 keeps exactly the image it already carried: the attachment
        // metadata must not add a second one, and the non-image attachment must
        // not become an image either (three would mean a duplicate).
        assert_eq!(
            images(&body),
            2,
            "one image per message, no duplicates: {body}"
        );
        assert!(body.to_string().contains("look"), "text survives: {body}");

        // A text-only model gets no image block at all, not even the one the
        // conversation already carried.
        let server = mock_server(|_| {
            (
                200,
                "text/event-stream",
                "data: {\"type\":\"response.completed\",\"response\":{\"output\":[]}}\n\n".into(),
            )
        });
        let mut target = chat_target(&server.base_url, "k", None, None);
        target.capabilities.supports_image_input = false;
        let client = Client::from_target(target);
        let _events: Vec<_> = client
            .stream_model(request())
            .await
            .unwrap()
            .collect()
            .await;
        let body: Value = {
            let requests = server.requests.lock().unwrap();
            serde_json::from_str(&requests[0]).unwrap()
        };
        let serialized = body.to_string();
        assert!(
            !serialized.contains("base64"),
            "a text-only model must be sent no image payload: {body}"
        );
        assert!(serialized.contains("look"), "the text survives: {body}");
    }

    /// A request that exceeds its HTTP deadline is reported as a *timeout*, not as
    /// a generic request failure: the run loop turns that code into
    /// `request_timeout` so an orchestrator can decide whether to resume.
    #[tokio::test]
    async fn a_request_deadline_is_reported_as_a_response_timeout() {
        // A server that accepts and then says nothing: only the client deadline
        // can end this request, and it must end it as a timeout.
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for _ in 0..4 {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                held.push(stream); // keep the connection open, write nothing
            }
        });
        let target = chat_target(&format!("http://{addr}"), "k", None, None);
        let mut client = Client::from_target(target);
        client.http = HttpClientPair::new(|| {
            crate::http::client_builder().timeout(std::time::Duration::from_millis(120))
        })
        .unwrap();

        let error = client.stream_model(canonical_request()).await.unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("[RESPONSE_TIMEOUT]"),
            "a deadline must be labelled as a timeout, not as a generic failure: {message}"
        );

        // The same code path for a request that fails *without* timing out: the
        // error is forwarded verbatim, because inventing a timeout label there
        // would make a dead provider look like a slow one.
        let closed = {
            crate::test_support::ensure_fd_headroom();
            let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            probe.local_addr().unwrap()
        };
        let client = Client::from_target(chat_target(&format!("http://{closed}"), "k", None, None));
        let message = client
            .stream_model(canonical_request())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            !message.contains("[RESPONSE_TIMEOUT]"),
            "a refused connection is not a timeout: {message}"
        );
        assert!(
            message.contains("error sending request"),
            "a non-timeout transport failure is forwarded verbatim: {message}"
        );
    }

    /// An SSE frame whose bytes are not valid UTF-8 — a multi-byte character cut
    /// in the middle, which is exactly what a peer- or proxy-truncated stream
    /// produces — must be reported as a model-response error and must not be
    /// silently dropped or decoded into a panic.
    #[tokio::test]
    async fn a_frame_with_a_truncated_utf8_sequence_is_a_model_response_error() {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let mut body: Vec<u8> = br#"data: {"choices":[{"delta":{"content":""#.to_vec();
            // 0xE6 starts a three-byte CJK character; only the first byte is sent.
            body.extend_from_slice(&[0xE6, 0x0A, 0x0A]);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        });

        let client = Client::from_target(chat_target(&format!("http://{addr}"), "k", None, None));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        let mut message = None;
        for event in &events {
            if let schema::ModelStreamEvent::Error { message: text } = event {
                message = Some(text.as_str());
                break;
            }
        }
        let message = message.expect("an undecodable frame must surface a terminal error event");
        assert!(
            message.contains(MODEL_RESPONSE_ERROR),
            "an undecodable frame is a model-response error: {message}"
        );
    }

    /// A stream that stalls long enough to hit the request deadline is a *timeout*
    /// disconnect — the one category that tells an orchestrator the request was
    /// cut short by us rather than by the peer.
    #[tokio::test]
    async fn a_stalled_stream_body_is_reported_as_a_timeout() {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let mut held = Vec::new();
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                // Headers and one complete frame, then nothing at all.
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
                let frame = "data: {\"choices\":[{\"delta\":{\"content\":\"cut\"}}]}\n\n";
                let chunk = format!("{:x}\r\n{frame}\r\n", frame.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(chunk.as_bytes());
                let _ = stream.flush();
                held.push(stream);
            }
        });

        let mut client =
            Client::from_target(chat_target(&format!("http://{addr}"), "k", None, None));
        client.http = HttpClientPair::new(|| {
            crate::http::client_builder().timeout(std::time::Duration::from_millis(150))
        })
        .unwrap();
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;

        let message = events
            .iter()
            .find_map(|event| match event {
                schema::ModelStreamEvent::Error { message } => Some(message.as_str()),
                _ => None,
            })
            .expect("a stalled body must surface a terminal error event");
        assert!(
            message.contains("[RESPONSE_TIMEOUT]"),
            "a stalled body is a timeout, not a bare disconnect: {message}"
        );
    }

    /// A stream that dies mid-body is reported as an upstream disconnect carrying
    /// the progress it had made, and the buffered tail is *not* decoded: after a
    /// transport error the tail can be cut mid-JSON or mid-UTF-8, and reporting a
    /// parse error there would turn a retryable disconnect into a hard failure.
    #[tokio::test]
    async fn a_truncated_stream_body_is_an_upstream_disconnect_not_a_parse_error() {
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"par\"}}]}\n\n";
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            use std::io::{Read, Write};
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            // Declare far more than we send, then close: the body is cut.
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
                sse.len() + 5000
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(sse.as_bytes());
            let _ = stream.flush();
            drop(stream);
        });

        let target = chat_target(&format!("http://{addr}"), "k", None, None);
        let client = Client::from_target(target);
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;

        let error = events
            .iter()
            .find_map(|event| match event {
                schema::ModelStreamEvent::Error { message } => Some(message.as_str()),
                _ => None,
            })
            .expect("a cut body must surface a terminal error event");
        assert!(
            error.contains(UPSTREAM_DISCONNECTED),
            "a cut body is an upstream disconnect: {error}"
        );
        assert!(
            error.contains("kind=") && error.contains("causes="),
            "the diagnostic must carry the classified kind and the cause chain: {error}"
        );
        assert!(
            !error.contains(MODEL_RESPONSE_ERROR),
            "the cut tail must not be decoded into a parse error: {error}"
        );
        // The partial text the provider did deliver is preserved.
        assert!(events.iter().any(|event| matches!(
            event,
            schema::ModelStreamEvent::TextDelta { text, .. } if text == "par"
        )));
    }

    /// A frame that is valid SSE but not a valid provider payload must be
    /// reported as a model-response error rather than ending the stream quietly:
    /// a gateway that injects an HTML error page or a truncated JSON object into
    /// the event stream would otherwise look like a clean completion.
    #[tokio::test]
    async fn a_frame_whose_payload_is_not_valid_json_is_a_model_response_error() {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let body = "data: {\"choices\": [truncated\n\n";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                let _ = stream.flush();
            }
        });

        let client = Client::from_target(chat_target(&format!("http://{addr}"), "k", None, None));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        let mut message = None;
        for event in &events {
            if let schema::ModelStreamEvent::Error { message: text } = event {
                message = Some(text.as_str());
                break;
            }
        }
        let message = message.expect("an undecodable payload must surface a terminal error event");
        assert!(
            message.contains(MODEL_RESPONSE_ERROR),
            "a malformed payload is a model-response error: {message}"
        );
        assert!(
            message.contains("invalid provider stream event"),
            "the diagnostic must say the provider event was invalid: {message}"
        );
    }

    /// The client accepts an injected adapter registry, which is the seam the
    /// protocol-level failure arms need: an adapter that refuses to close a
    /// stream must surface as a model-response error at EOF, and one that
    /// declares the stream complete must end the pump early (its trailing bytes
    /// are intentionally dropped, which is what a logical terminator means).
    #[tokio::test]
    async fn an_adapter_that_fails_or_terminates_controls_the_end_of_the_pump() {
        struct RefusingAdapter;
        impl crate::llm::adapters::ProtocolAdapter for RefusingAdapter {
            fn protocol(&self) -> schema::ApiProtocol {
                schema::ApiProtocol::OpenAiChatCompletions
            }
            fn endpoint_path(&self) -> &'static str {
                "/v1/chat/completions"
            }
            fn build_body(
                &self,
                _: &schema::ResolvedModelTarget,
                request: &schema::ModelRequest,
            ) -> Result<Value> {
                Ok(serde_json::json!({"model": request.model, "stream": true}))
            }
            fn new_stream_state(&self) -> Box<dyn std::any::Any + Send> {
                Box::new(())
            }
            fn decode_frame(
                &self,
                _: &crate::llm::sse::SseFrame,
                _: &mut (dyn std::any::Any + Send),
            ) -> Result<Vec<schema::ModelStreamEvent>> {
                Ok(Vec::new())
            }
            fn finish_stream(
                &self,
                _: &mut (dyn std::any::Any + Send),
            ) -> Result<Vec<schema::ModelStreamEvent>> {
                Err(anyhow::anyhow!("refusing to close this stream"))
            }
        }

        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let body = "data: {}\n\n";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                let _ = stream.flush();
            }
        });

        let mut registry = crate::llm::adapters::AdapterRegistry::default();
        registry.register(RefusingAdapter);
        let client = Client::from_target_with_registry(
            chat_target(&format!("http://{addr}"), "k", None, None),
            registry,
        );
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        let mut message = None;
        for event in &events {
            if let schema::ModelStreamEvent::Error { message: text } = event {
                message = Some(text.as_str());
                break;
            }
        }
        let message = message.expect("a failed close must surface a terminal error event");
        assert!(
            message.contains(MODEL_RESPONSE_ERROR) && message.contains("refusing to close"),
            "the adapter's close failure must be reported: {message}"
        );
    }

    // ─── mock HTTP server ───────────────────────────────────────────────────
    /// One-shot HTTP server: accepts a single request, records its body, and
    /// replies with a canned (status, content_type, body). Loops so aborted
    /// probe connections don't consume the one real response.
    struct MockServer {
        base_url: String,
        requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        raw_requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    fn mock_server(
        respond: impl Fn(&str) -> (u16, &'static str, String) + Send + 'static,
    ) -> MockServer {
        mock_server_with_timeout(respond, std::time::Duration::from_secs(10))
    }

    /// `mock_server` with a tunable read timeout, so tests can drive the
    /// read-failure arms with silent connections in milliseconds.
    fn mock_server_with_timeout(
        respond: impl Fn(&str) -> (u16, &'static str, String) + Send + 'static,
        read_timeout: std::time::Duration,
    ) -> MockServer {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = requests.clone();
        let raw_requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured_raw = raw_requests.clone();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for _ in 0..16 {
                // Blocking accept on a live listener does not error; surplus
                // iterations park here until process exit reaps the thread.
                let (mut stream, _) = listener.accept().expect("mock server accept");
                let _ = stream.set_read_timeout(Some(read_timeout));
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 8192];
                // Read until end of headers.
                let mut header_end: Option<usize> = None;
                while header_end.is_none() && buf.len() <= 1_000_000 {
                    match stream.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            header_end =
                                buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                        }
                        Err(_) => break,
                    }
                }
                let Some(header_end) = header_end else {
                    continue; // aborted probe connection
                };
                let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let content_length: usize = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse().ok())
                    })
                    .unwrap_or(0);
                // Read the remaining body bytes.
                while buf.len() < header_end + content_length {
                    match stream.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        Err(_) => break,
                    }
                }
                let body = String::from_utf8_lossy(&buf[header_end..]).to_string();
                captured.lock().unwrap().push(body.clone());
                captured_raw
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf).to_string());
                let (status, content_type, response_body) = respond(&body);
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                    response_body.len()
                );
                // Best effort: a client that went away mid-request doesn't
                // consume further accepts (aborted probes are expected).
                let _ = stream
                    .write_all(response.as_bytes())
                    .and_then(|_| stream.flush());
            }
        });
        MockServer {
            base_url: format!("http://127.0.0.1:{port}"),
            requests,
            raw_requests,
        }
    }

    pub(super) fn protocol_target(
        base_url: &str,
        protocol: schema::ProtocolConfig,
    ) -> schema::ResolvedModelTarget {
        schema::ResolvedModelTarget {
            model_id: "mock".into(),
            route: schema::ProviderRoute {
                provider_id: "fixture".into(),
                base_url: base_url.into(),
                api_key: "secret".into(),
                auth: if matches!(protocol, schema::ProtocolConfig::AnthropicMessages(_)) {
                    schema::AuthScheme::AnthropicApiKey
                } else {
                    schema::AuthScheme::Bearer
                },
                headers: Default::default(),
                skip_tls_verify: false,
            },
            protocol,
            capabilities: schema::ModelCapabilities::default(),
            generation: schema::GenerationConfig {
                max_output_tokens: Some(256),
                ..Default::default()
            },
        }
    }

    pub(super) fn canonical_request() -> schema::ModelRequest {
        schema::ModelRequest {
            model: "mock".into(),
            system_prompt: "system".into(),
            messages: vec![crate::types::AgentMessage::new_user(
                "user",
                serde_json::json!("hello"),
            )],
            tools: Vec::new(),
        }
    }

    #[tokio::test]
    async fn fusion_profiles_reach_chat_protocols_without_mutating_live_settings() {
        let config = future_fusion::Configuration::default();
        for (profile, reasoning) in config.panel.iter().chain([&config.moderator]).zip([
            schema::ChatReasoningFormat::DeepSeek,
            schema::ChatReasoningFormat::Zai,
            schema::ChatReasoningFormat::Qwen {
                chat_template: false,
            },
            schema::ChatReasoningFormat::DeepSeek,
        ]) {
            let server = mock_server(|_| {
                (200, "text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into())
            });
            let mut target = protocol_target(
                &server.base_url,
                schema::ProtocolConfig::OpenAiChat(schema::OpenAiChatConfig {
                    reasoning,
                    ..Default::default()
                }),
            );
            target.generation.thinking_level = profile.thinking_level.clone();
            target.capabilities.max_output_tokens = 65_536;
            target.capabilities.reasoning.supported = true;
            let client = Client::from_target(target);
            let frozen = client.snapshot().unwrap();
            client.update_thinking("low", 2_000);
            for _ in 0..2 {
                let _: Vec<_> = frozen
                    .stream_model(canonical_request())
                    .await
                    .unwrap()
                    .collect()
                    .await;
            }
            let _: Vec<_> = client
                .stream_model(canonical_request())
                .await
                .unwrap()
                .collect()
                .await;
            let requests = server.requests.lock().unwrap();
            // Initial and retry attempts retain ordinary provider generation settings.
            for index in 0..2 {
                let body: Value = serde_json::from_str(&requests[index]).unwrap();
                assert_eq!(body["max_tokens"], 256);
                assert_eq!(body["reasoning_effort"], profile.thinking_level);
                assert!(body["enable_thinking"] == true || body["thinking"]["type"] == "enabled");
            }
            let ordinary: Value = serde_json::from_str(&requests[2]).unwrap();
            assert_eq!(ordinary["max_tokens"], 256);
            assert_eq!(ordinary["reasoning_effort"], "low");
        }
    }

    #[tokio::test]
    async fn fusion_request_controls_do_not_mutate_the_next_model_step() {
        let server = mock_server(|_| {
            (200, "text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into())
        });
        let mut target = protocol_target(
            &server.base_url,
            schema::ProtocolConfig::OpenAiChat(schema::OpenAiChatConfig {
                reasoning: schema::ChatReasoningFormat::DeepSeek,
                ..Default::default()
            }),
        );
        target.generation.max_output_tokens = Some(16_384);
        target.generation.thinking_level = "max".into();
        target.capabilities.max_output_tokens = 32_768;
        let client = Client::from_target(target);
        let mut request = canonical_request();
        request.tools = vec![crate::fusion::main_tool().def];
        let _: Vec<_> = client
            .stream_model_with_controls(
                request.clone(),
                schema::RequestControls {
                    required_tool: Some("fusion".into()),
                    max_output_tokens: Some(4_096),
                    thinking_level: Some("off".into()),
                },
            )
            .await
            .unwrap()
            .collect()
            .await;
        let _: Vec<_> = client
            .stream_model(request.clone())
            .await
            .unwrap()
            .collect()
            .await;
        let _: Vec<_> = client
            .stream_model_with_controls(
                request,
                schema::RequestControls {
                    max_output_tokens: Some(65_536),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
            .collect()
            .await;
        let requests = server.requests.lock().unwrap();
        let scoped: Value = serde_json::from_str(&requests[0]).unwrap();
        assert_eq!(scoped["tool_choice"]["function"]["name"], "fusion");
        assert_eq!(scoped["max_tokens"], 4_096);
        assert_eq!(scoped["thinking"]["type"], "disabled");
        let ordinary: Value = serde_json::from_str(&requests[1]).unwrap();
        assert!(ordinary.get("tool_choice").is_none());
        assert_eq!(ordinary["max_tokens"], 16_384);
        assert_eq!(ordinary["reasoning_effort"], "max");
        let capped: Value = serde_json::from_str(&requests[2]).unwrap();
        assert_eq!(capped["max_tokens"], 16_384);
        assert!(capped.get("tool_choice").is_none());
    }

    #[tokio::test]
    async fn summary_output_cap_is_request_local_and_sent_on_the_wire() {
        let server = mock_server(|_| {
            (200, "text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into())
        });
        let mut target = protocol_target(
            &server.base_url,
            schema::ProtocolConfig::OpenAiChat(schema::OpenAiChatConfig::default()),
        );
        target.generation.max_output_tokens = Some(32_000);
        target.capabilities.max_output_tokens = 64_000;
        let client = Client::from_target(target);
        let _: Vec<_> = client
            .stream_model_with_output_limit(canonical_request(), 8192)
            .await
            .unwrap()
            .collect()
            .await;
        let _: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        let requests = server.requests.lock().unwrap();
        let first: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
        let second: serde_json::Value = serde_json::from_str(&requests[1]).unwrap();
        assert_eq!(first["max_tokens"], 8192);
        assert_eq!(second["max_tokens"], 32_000);
    }

    #[tokio::test]
    async fn fusion_output_budget_is_bounded_on_the_wire_and_leaves_chat_unchanged() {
        for (provider, expected) in [("future", 131_072), ("fixture", 128_000)] {
            let server = mock_server(|_| {
                (200, "text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into())
            });
            let mut target = protocol_target(
                &server.base_url,
                schema::ProtocolConfig::OpenAiChat(schema::OpenAiChatConfig::default()),
            );
            target.model_id = "glm-5.3-flash".into();
            target.route.provider_id = provider.into();
            target.generation.max_output_tokens = Some(65_536);
            target.capabilities.max_output_tokens = 128_000;
            let client = Client::from_target(target);
            for output_limit in [131_072, 96_000] {
                let _: Vec<_> = client
                    .stream_model_with_fusion_output_limit(canonical_request(), output_limit)
                    .await
                    .unwrap()
                    .collect()
                    .await;
            }
            let _: Vec<_> = client
                .stream_model(canonical_request())
                .await
                .unwrap()
                .collect()
                .await;
            let requests = server.requests.lock().unwrap();
            assert_eq!(requests.len(), 3);
            for (body, limit) in requests.iter().zip([expected, 96_000, 65_536]) {
                let body: Value = serde_json::from_str(body).unwrap();
                assert_eq!(body["max_tokens"], limit);
            }
        }
    }

    /// DeepSeek's thinking mode refuses a follow-up whose assistant turn lost
    /// its `reasoning_content`: HTTP 400 "The `reasoning_content` in the
    /// thinking mode must be passed back to the API". The fixture enforces
    /// that contract on the wire, so the replay is proven through the same
    /// `stream_model` path a real turn takes, not on `build_body` alone.
    #[tokio::test]
    async fn deepseek_thinking_replays_reasoning_or_the_request_is_refused() {
        let server = mock_server(|body| {
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let dropped = parsed["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|message| {
                    message["role"] == "assistant"
                        && message.get("tool_calls").is_some()
                        && message["reasoning_content"]
                            .as_str()
                            .unwrap_or("")
                            .is_empty()
                });
            if dropped {
                (
                    400,
                    "application/json",
                    serde_json::json!({"error": {"message": "The `reasoning_content` in the thinking mode must be passed back to the API."}})
                        .to_string(),
                )
            } else {
                (
                    200,
                    "text/event-stream",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                        .to_string(),
                )
            }
        });
        // The registry shape the Future platform serves for `deepseek-flash`:
        // compat carries `thinkingFormat` and nothing else.
        let mut model = crate::models::Model {
            id: "deepseek-flash".into(),
            provider: "future".into(),
            api: "openai-completions".into(),
            base_url: server.base_url.clone(),
            reasoning: true,
            ..Default::default()
        };
        model
            .compat
            .insert("thinkingFormat".into(), serde_json::json!("deepseek"));
        let target =
            schema::ResolvedModelTarget::from_model(&model, "secret".into(), None, None).unwrap();
        let client = Client::from_target(target);
        let request = schema::ModelRequest {
            model: "deepseek-flash".into(),
            system_prompt: "system".into(),
            messages: vec![
                crate::types::AgentMessage {
                    role: "assistant".into(),
                    content: vec![
                        crate::types::ContentBlock::reasoning("the thought", Default::default()),
                        crate::types::ContentBlock::tool_call(
                            "call_1",
                            "shell",
                            serde_json::json!({"command": "ls"}),
                            Default::default(),
                        ),
                    ],
                    ..Default::default()
                },
                crate::types::AgentMessage {
                    role: "tool".into(),
                    content: vec![crate::types::ContentBlock::tool_result(
                        "call_1", "out", false,
                    )],
                    ..Default::default()
                },
            ],
            tools: Vec::new(),
        };
        let events: Vec<_> = client
            .stream_model(request.clone())
            .await
            .expect("a deepseek thinking follow-up must replay the assistant's reasoning_content")
            .collect()
            .await;
        assert!(events.iter().any(|event| matches!(
            event,
            schema::ModelStreamEvent::TextDelta { text, .. } if text == "ok"
        )));

        // The other half the fixture enforces, and the reason the replay matters:
        // the same turn with the reasoning block dropped is refused, and that
        // refusal reaches the caller as an error rather than an empty stream.
        let mut refused = request;
        refused.messages[0]
            .content
            .retain(|block| !matches!(block, crate::types::ContentBlock::Reasoning { .. }));
        let error = client
            .stream_model(refused)
            .await
            .expect_err("a follow-up without its reasoning_content is refused by the API");
        let text = error.to_string();
        assert!(text.contains("HTTP 400"), "the status is surfaced: {text}");
        assert!(
            text.contains("reasoning_content"),
            "the refusal names the missing field: {text}"
        );
        assert_eq!(
            server.requests.lock().unwrap().len(),
            2,
            "one turn, one refusal"
        );
    }

    /// The 400 that broke a long `deepseek-flash` session came from the history
    /// this client rebuilds after compaction: protected assistant anchors were
    /// replayed as text only, and turns recorded without a trace carried no
    /// `reasoning_content` at all. With tools in the request, DeepSeek's
    /// thinking mode demands the field on every assistant turn, so the fixture
    /// enforces what the API enforces and the request comes from the same
    /// projection a real turn uses (`project_prompt_context`).
    #[tokio::test]
    async fn a_compacted_deepseek_history_replays_reasoning_on_every_assistant_turn() {
        let ok_sse = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        let server = mock_server(move |body| {
            let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
            let has_tools = parsed["tools"]
                .as_array()
                .is_some_and(|tools| !tools.is_empty());
            let assistant_turns = parsed["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|message| message["role"] == "assistant")
                .cloned()
                .collect::<Vec<_>>();
            if !has_tools {
                return (200, "text/event-stream", ok_sse.to_string());
            }
            let refusal = |detail: &str| {
                (
                    400,
                    "application/json",
                    serde_json::json!({"error": {"message": format!(
                        "The `reasoning_content` in the thinking mode must be passed back to the API. {detail}"
                    )}})
                    .to_string(),
                )
            };
            for turn in &assistant_turns {
                let Some(reasoning) = turn.get("reasoning_content").and_then(|v| v.as_str()) else {
                    return refusal("(an assistant turn carried no reasoning_content field)");
                };
                let text = turn["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|part| part["text"].as_str())
                    .collect::<String>();
                if text.contains("I will read the file") && reasoning.is_empty() {
                    return refusal("(a replayed anchor lost its reasoning_content)");
                }
            }
            (200, "text/event-stream", ok_sse.to_string())
        });

        let mut model = crate::models::Model {
            id: "deepseek-flash".into(),
            provider: "future".into(),
            api: "openai-completions".into(),
            base_url: server.base_url.clone(),
            reasoning: true,
            ..Default::default()
        };
        model
            .compat
            .insert("thinkingFormat".into(), serde_json::json!("deepseek"));
        let target =
            schema::ResolvedModelTarget::from_model(&model, "secret".into(), None, None).unwrap();
        let client = Client::from_target(target);

        let entry = |role: &str, id: &str, content: Vec<crate::types::ContentBlock>| {
            let mut metadata = serde_json::Map::new();
            metadata.insert(
                crate::types::AgentMessage::JOURNAL_ENTRY_ID_KEY.into(),
                serde_json::json!(id),
            );
            crate::types::AgentMessage {
                role: role.into(),
                content,
                metadata: Some(metadata),
                ..Default::default()
            }
        };
        let use_text = |text: &str| vec![crate::types::ContentBlock::text(text)];
        // A real long session in miniature: the checkpoint covers the first
        // exchange and anchors the assistant turn, then the tail holds a turn
        // the model answered without a trace (thinking was off, or the entry
        // predates the trace) — the two shapes that lost the field.
        let history = vec![
            entry("user", "u1", use_text("start")),
            entry(
                "assistant",
                "a1",
                vec![
                    crate::types::ContentBlock::reasoning(
                        "read first, then answer",
                        Default::default(),
                    ),
                    crate::types::ContentBlock::text("I will read the file"),
                ],
            ),
            entry("user", "u2", use_text("and then?")),
            entry("assistant", "a2", use_text("stopped")),
            entry("user", "u3", use_text("continue")),
        ];
        let checkpoint = crate::compaction::ContextCheckpoint {
            entry_id: "checkpoint-entry".into(),
            checkpoint_id: "cp-1".into(),
            covered_from_entry_id: Some("u1".into()),
            cutoff_entry_id: Some("a1".into()),
            summary: vec![crate::types::ContentBlock::text("summary")],
            protected_entry_ids: vec!["a1".into()],
            tokens_before: 100,
            tokens_after: 10,
            trigger: crate::compaction::CompactionTrigger::Automatic,
            phase: None,
            algorithm_version: "v2".into(),
            summary_outcome: None,
            model: "deepseek-flash".into(),
            context_window: 1_000_000,
            created_at: chrono::Utc::now(),
        };
        let projected =
            crate::compaction::project_prompt_context(&history, Some(&checkpoint), None, 1_000_000);
        let request = schema::ModelRequest {
            model: "deepseek-flash".into(),
            system_prompt: "system".into(),
            messages: projected
                .messages
                .into_iter()
                .map(|projected| projected.message)
                .collect(),
            tools: vec![crate::types::ToolDef {
                tool_type: "function".into(),
                function: crate::types::FunctionDef {
                    name: "shell".into(),
                    description: "run a command".into(),
                    parameters: serde_json::json!({"type": "object", "properties": {}}),
                },
            }],
        };

        let events: Vec<_> = client
            .stream_model(request)
            .await
            .expect("a compacted thinking-mode history must pass its reasoning back")
            .collect()
            .await;
        assert!(events.iter().any(|event| matches!(
            event,
            schema::ModelStreamEvent::TextDelta { text, .. } if text == "ok"
        )));

        let requests = server.requests.lock().unwrap();
        let body: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
        let assistant = |marker: &str| {
            body["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|message| {
                    message["role"] == "assistant"
                        && message["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|part| part["text"].as_str() == Some(marker))
                })
                .unwrap_or_else(|| panic!("`{marker}` must be on the wire"))
        };
        assert_eq!(
            assistant("I will read the file")["reasoning_content"],
            serde_json::json!("read first, then answer"),
            "the anchored turn replays the trace it was written with"
        );
        assert_eq!(
            assistant("stopped")["reasoning_content"],
            serde_json::json!(""),
            "a turn recorded without a trace still carries the field"
        );
    }

    #[tokio::test]
    async fn responses_transport_uses_native_endpoint_and_events() {
        let sse = concat!(
            "event: response.output_text.delta\r\n",
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"delta\":\"hello\"}\r\n\r\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":2,\"output_tokens\":1,\"total_tokens\":3}}}\n\n"
        );
        let server = mock_server(move |_| (200, "text/event-stream", sse.to_string()));
        let client = Client::from_target(protocol_target(
            &server.base_url,
            schema::ProtocolConfig::OpenAiResponses(schema::OpenAiResponsesConfig::default()),
        ));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        assert!(events.iter().any(|event| matches!(
            event,
            schema::ModelStreamEvent::TextDelta { text, .. } if text == "hello"
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            schema::ModelStreamEvent::Finish {
                reason: schema::FinishReason::Stop,
                ..
            }
        )));
        let requests = server.requests.lock().unwrap();
        assert!(requests[0].contains("\"store\":false"));
        let raw_requests = server.raw_requests.lock().unwrap();
        let raw = raw_requests[0].to_ascii_lowercase();
        assert!(raw.starts_with("post /responses "), "{}", raw_requests[0]);
        assert!(raw.contains("authorization: bearer secret"));
    }

    #[tokio::test]
    async fn anthropic_transport_uses_native_headers_and_events() {
        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":2,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let server = mock_server(move |_| (200, "text/event-stream", sse.to_string()));
        let client = Client::from_target(protocol_target(
            &server.base_url,
            schema::ProtocolConfig::AnthropicMessages(schema::AnthropicMessagesConfig::default()),
        ));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        assert!(events.iter().any(|event| matches!(
            event,
            schema::ModelStreamEvent::TextDelta { text, .. } if text == "hello"
        )));
        let raw_requests = server.raw_requests.lock().unwrap();
        let raw = raw_requests[0].to_ascii_lowercase();
        assert!(raw.starts_with("post /messages "), "{}", raw_requests[0]);
        assert!(raw.contains("x-api-key: secret"));
        assert!(raw.contains("anthropic-version: 2023-06-01"));
        assert!(!raw.contains("authorization:"));
    }

    #[tokio::test]
    async fn canonical_chat_stream_uses_chat_completions_transport() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let server = mock_server(move |_| (200, "text/event-stream", sse.to_string()));
        let client = Client::from_target(chat_target(&server.base_url, "secret", None, None));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        assert!(events
            .iter()
            .any(|event| matches!(event, schema::ModelStreamEvent::TextDelta { text, .. } if text == "hello")));
        assert!(events.iter().any(|event| matches!(
            event,
            schema::ModelStreamEvent::Finish {
                reason: schema::FinishReason::Stop,
                ..
            }
        )));
        let raw_requests = server.raw_requests.lock().unwrap();
        assert!(raw_requests[0]
            .to_ascii_lowercase()
            .starts_with("post /chat/completions "));
    }

    #[tokio::test]
    async fn stream_model_reports_invalid_provider_json_as_an_error_event() {
        let server = mock_server(|_| (200, "text/event-stream", "data: {not json}\n\n".into()));
        let client = Client::from_target(chat_target(&server.base_url, "secret", None, None));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        assert!(matches!(
            events.as_slice(),
            [schema::ModelStreamEvent::Error { message }]
                if message.starts_with(MODEL_RESPONSE_ERROR)
                    && message.contains("invalid provider stream event:")
        ));
    }

    #[tokio::test]
    async fn stream_model_transport_disconnect_reports_progress_and_error_chain() {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 16 * 1024];
            let _ = stream.read(&mut request);
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
                )
                .unwrap();
            let frame = b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
            stream
                .write_all(format!("{:X}\r\n", frame.len()).as_bytes())
                .and_then(|_| stream.write_all(frame))
                .and_then(|_| stream.write_all(b"\r\n20\r\ntruncated"))
                .and_then(|_| stream.flush())
                .unwrap();
            // Drop before completing the declared chunk to force reqwest's
            // response-body stream down its transport-error path.
        });

        let client = Client::from_target(chat_target(
            &format!("http://127.0.0.1:{port}"),
            "secret",
            None,
            None,
        ));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;

        assert!(events.iter().any(|event| matches!(
            event,
            schema::ModelStreamEvent::TextDelta { text, .. } if text == "partial"
        )));
        let message = match events.last() {
            Some(schema::ModelStreamEvent::Error { message }) => message,
            other => panic!("expected terminal stream error, got {other:?}"),
        };
        assert!(message.starts_with(UPSTREAM_DISCONNECTED), "{message}");
        assert!(message.contains("kind=decode"), "{message}");
        assert!(message.contains("chunks="), "{message}");
        assert!(message.contains("bytes="), "{message}");
        assert!(message.contains("frames="), "{message}");
        assert!(message.contains("elapsed_ms="), "{message}");
        assert!(message.contains("causes="), "{message}");
    }

    #[tokio::test]
    async fn stream_model_processes_usage_frames_after_finish_reason() {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 16 * 1024];
            let _ = stream.read(&mut request);
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
                )
                .unwrap();
            let finish = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\",\"index\":0}],\"usage\":null}\n\n";
            let usage = b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":62,\"completion_tokens\":29,\"total_tokens\":91,\"credit_cost\":\"0.00186\"}}\n\n";
            stream
                .write_all(format!("{:X}\r\n", finish.len()).as_bytes())
                .and_then(|_| stream.write_all(finish))
                .and_then(|_| stream.write_all(b"\r\n"))
                .and_then(|_| stream.write_all(format!("{:X}\r\n", usage.len()).as_bytes()))
                .and_then(|_| stream.write_all(usage))
                .and_then(|_| stream.write_all(b"\r\n0\r\n\r\n"))
                .and_then(|_| stream.flush())
                .unwrap();
        });

        let client = Client::from_target(chat_target(
            &format!("http://127.0.0.1:{port}"),
            "secret",
            None,
            None,
        ));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;

        let usage = events
            .iter()
            .find_map(|event| match event {
                schema::ModelStreamEvent::Usage(usage) => Some(usage),
                _ => None,
            })
            .expect("usage event after finish_reason should be preserved");
        assert_eq!(usage.prompt_tokens, 62);
        assert_eq!(usage.completion_tokens, 29);
        assert_eq!(usage.credit_cost, Some(0.00186));
        assert!(events.iter().any(|event| matches!(
            event,
            schema::ModelStreamEvent::Finish {
                reason: schema::FinishReason::Stop,
                ..
            }
        )));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stream_model_consumer_drop_closes_the_upstream_connection() {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let disconnected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed_disconnect = disconnected.clone();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 16 * 1024];
            let _ = stream.read(&mut request);
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
                )
                .unwrap();
            for _ in 0..20 {
                if stream
                    .write_all(b"3\r\n:\n\n\r\n")
                    .and_then(|_| stream.flush())
                    .is_err()
                {
                    observed_disconnect.store(true, std::sync::atomic::Ordering::Release);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        });

        let client = Client::from_target(chat_target(
            &format!("http://127.0.0.1:{port}"),
            "secret",
            None,
            None,
        ));
        let stream = client.stream_model(canonical_request()).await.unwrap();
        drop(stream);

        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while !disconnected.load(std::sync::atomic::Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("consumer drop should close the upstream stream promptly");
    }

    #[tokio::test]
    async fn stream_model_reports_body_read_errors() {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 16 * 1024];
            let _ = stream.read(&mut request);
            // Promise more bytes than we send, then close: reqwest reports a
            // body read error while draining the response stream.
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 100\r\nConnection: close\r\n\r\ndata: x",
                )
                .unwrap();
            stream.flush().unwrap();
        });

        let client = Client::from_target(chat_target(
            &format!("http://127.0.0.1:{port}"),
            "secret",
            None,
            None,
        ));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        assert!(matches!(
            events.as_slice(),
            [schema::ModelStreamEvent::Error { .. }]
        ));
    }

    #[tokio::test]
    async fn stream_model_flushes_buffered_frame_on_clean_eof() {
        // No trailing blank line: the final SSE frame is only flushed by
        // `decoder.finish()` once the upstream stream ends without a terminal
        // event, and the missing terminal frame is reported as a disconnect.
        let server = mock_server(|_| {
            (
                200,
                "text/event-stream",
                "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}".into(),
            )
        });
        let client = Client::from_target(chat_target(&server.base_url, "secret", None, None));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        assert!(events.iter().any(|event| matches!(
            event,
            schema::ModelStreamEvent::TextDelta { text, .. } if text == "hi"
        )));
        assert!(matches!(
            events.last(),
            Some(schema::ModelStreamEvent::Error { message })
                if message.starts_with(UPSTREAM_DISCONNECTED) && message.contains("kind=eof")
        ));
    }

    #[tokio::test]
    async fn responses_transport_error_cleans_unfinished_items_before_retry() {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            use std::io::{BufRead, BufReader, Read, Write};
            let mut requests = Vec::new();
            for attempt in 0..2 {
                let (socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                    .unwrap();
                let mut reader = BufReader::new(socket);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                requests.push(serde_json::from_slice::<Value>(&body).unwrap());
                let mut socket = reader.into_inner();
                let body = if attempt == 0 {
                    concat!(
                        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_done\",\"summary\":[],\"encrypted_content\":\"cipher\"}}\n\n",
                        "data: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_partial\"}}\n\n",
                        "data: {\"type\":\"response.reasoning_summary_text.delta\",\"output_index\":1,\"item_id\":\"rs_partial\",\"summary_index\":0,\"delta\":\"thinking\"}\n\n",
                        "data: {\"type\":\"response.output_item.added\",\"output_index\":2,\"item\":{\"type\":\"function_call\",\"id\":\"fc_unfinished\",\"call_id\":\"call_1\",\"name\":\"echo\"}}\n\n",
                        "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":2,\"delta\":\"{}\"}\n\n",
                        // Broken buffered SSE must not mask the transport error.
                        "data: {\"type\":",
                    )
                } else {
                    concat!(
                        "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"done\"}\n\n",
                        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n",
                    )
                };
                // Closing with a short body produces a reqwest transport error,
                // not the clean EOF covered by the other retry integration test.
                let length = body.len() + if attempt == 0 { 100 } else { 0 };
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}").unwrap();
            }
            requests
        });
        let client = Client::from_target(protocol_target(
            &format!("http://127.0.0.1:{port}"),
            schema::ProtocolConfig::OpenAiResponses(Default::default()),
        ));
        let loop_ = crate::agent::Loop::new(std::sync::Arc::new(client), "mock");
        assert_eq!(
            loop_.run_streaming("hi".into(), |_| {}).await.unwrap(),
            "done"
        );
        let requests = server.join().unwrap();
        let input = requests[1]["input"].as_array().unwrap();
        let tool = input
            .iter()
            .find(|item| item["type"] == "function_call")
            .unwrap();
        assert!(tool.get("id").is_none(), "unfinished item replayed: {tool}");
        assert_eq!(tool["call_id"], "call_1");
        assert!(input
            .iter()
            .any(|item| item["type"] == "function_call_output" && item["call_id"] == "call_1"));
        let reasoning: Vec<_> = input
            .iter()
            .filter(|item| item["type"] == "reasoning")
            .collect();
        assert_eq!(reasoning.len(), 1, "only completed reasoning is replayable");
        assert_eq!(reasoning[0]["id"], "rs_done");
        assert_eq!(reasoning[0]["encrypted_content"], "cipher");
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn anthropic_retry_projects_partial_tool_arguments_as_an_object() {
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let server = mock_server(move |_| {
            let body = if attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                concat!(
                    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"echo\",\"input\":{}}}\n\n",
                    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\":\"}}\n\n",
                )
            } else {
                concat!(
                    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
                    "data: {\"type\":\"message_stop\"}\n\n",
                )
            };
            (200, "text/event-stream", body.to_string())
        });
        let client = Client::from_target(protocol_target(
            &server.base_url,
            schema::ProtocolConfig::AnthropicMessages(Default::default()),
        ));
        let loop_ = crate::agent::Loop::new(std::sync::Arc::new(client), "mock");
        let (text, history) = loop_
            .run_streaming_with_messages(
                canonical_request().messages,
                &crate::agent::StreamContext::default(),
                |_| {},
                |_| {},
                None,
            )
            .await
            .unwrap();
        assert_eq!(text, "done");
        let requests = server.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let retry: Value = serde_json::from_str(&requests[1]).unwrap();
        let blocks: Vec<_> = retry["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().unwrap())
            .collect();
        let tool = blocks
            .iter()
            .find(|block| block["type"] == "tool_use")
            .unwrap();
        assert_eq!(tool["input"], serde_json::json!({}));
        let result = blocks
            .iter()
            .find(|block| block["type"] == "tool_result")
            .unwrap();
        assert_eq!(result["tool_use_id"], tool["id"]);
        assert!(result["content"].as_str().unwrap().contains("not executed"));
        assert!(history.iter().flat_map(|message| &message.content).any(|block| matches!(
            block,
            crate::types::ContentBlock::ToolCall { args, .. } if args == &serde_json::json!("{\"command\":")
        )), "wire normalization must not erase the original partial arguments");
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn responses_disconnect_retries_with_partial_history_over_http() {
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let server = mock_server(move |_| {
            let body = if attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                concat!(
                    "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_partial\"}}\n\n",
                    "data: {\"type\":\"response.reasoning_summary_text.delta\",\"output_index\":0,\"item_id\":\"rs_partial\",\"summary_index\":0,\"delta\":\"thinking\"}\n\n",
                    "data: {\"type\":\"response.output_text.delta\",\"output_index\":1,\"delta\":\"part \"}\n\n",
                )
            } else {
                concat!(
                    "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"done\"}\n\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n",
                )
            };
            (200, "text/event-stream", body.to_string())
        });
        let client = Client::from_target(protocol_target(
            &server.base_url,
            schema::ProtocolConfig::OpenAiResponses(Default::default()),
        ));
        let loop_ = crate::agent::Loop::new(std::sync::Arc::new(client), "mock");
        let text = loop_.run_streaming("hi".into(), |_| {}).await.unwrap();
        assert_eq!(text, "part done");
        let requests = server.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let retry: Value = serde_json::from_str(&requests[1]).unwrap();
        let input = retry["input"].as_array().unwrap();
        assert!(
            !input.iter().any(|item| item["type"] == "reasoning"),
            "unfinished reasoning must not be replayed as a provider-owned item"
        );
        assert_eq!(input.last().unwrap()["role"], "user");
        let partial = &input[input.len() - 2];
        assert_eq!(partial["role"], "assistant");
        assert_eq!(partial["content"][0]["text"], "part ");
        assert!(!loop_
            .stream_incomplete
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn stream_model_eof_is_retryable_for_every_protocol() {
        for protocol in [
            schema::ProtocolConfig::OpenAiResponses(Default::default()),
            schema::ProtocolConfig::OpenAiChat(Default::default()),
            schema::ProtocolConfig::AnthropicMessages(Default::default()),
        ] {
            let server = mock_server(|_| (200, "text/event-stream", ": heartbeat\n\n".into()));
            let client = Client::from_target(protocol_target(&server.base_url, protocol));
            let events: Vec<_> = client
                .stream_model(canonical_request())
                .await
                .unwrap()
                .collect()
                .await;
            assert!(
                matches!(events.last(), Some(schema::ModelStreamEvent::Error { message })
                if message.starts_with(UPSTREAM_DISCONNECTED))
            );
            assert!(!events
                .iter()
                .any(|event| matches!(event, schema::ModelStreamEvent::Finish { .. })));
        }
    }

    #[tokio::test]
    async fn chat_disconnect_after_finish_does_not_retry_a_completed_response() {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            use std::io::{BufRead, BufReader, Read, Write};
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(socket);
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let mut socket = reader.into_inner();
            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n";
            // HTTP is truncated, but the model's terminal frame arrived intact.
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len() + 100).unwrap();
        });
        let client = Client::from_target(chat_target(
            &format!("http://127.0.0.1:{port}"),
            "secret",
            None,
            None,
        ));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        server.join().unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            schema::ModelStreamEvent::Finish {
                reason: schema::FinishReason::Stop,
                ..
            }
        )));
        assert!(!events
            .iter()
            .any(|event| matches!(event, schema::ModelStreamEvent::Error { .. })));
    }

    #[tokio::test]
    async fn stream_model_flushes_done_marker_without_trailing_newline() {
        // A trailing `[DONE]` without a blank line is only decoded by
        // `decoder.finish()`, and marks the stream terminal so `finish_stream`
        // is skipped.
        let server = mock_server(|_| (200, "text/event-stream", "data: [DONE]".into()));
        let client = Client::from_target(chat_target(&server.base_url, "secret", None, None));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        assert!(matches!(
            events.as_slice(),
            [schema::ModelStreamEvent::Finish {
                reason: schema::FinishReason::Incomplete,
                ..
            }]
        ));
    }

    #[tokio::test]
    async fn stream_model_reports_invalid_json_in_buffered_tail() {
        // Invalid JSON flushed by `decoder.finish()` is a malformed model
        // response, not a clean incomplete finish.
        let server = mock_server(|_| (200, "text/event-stream", "data: {not json}".into()));
        let client = Client::from_target(chat_target(&server.base_url, "secret", None, None));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        assert!(matches!(
            events.as_slice(),
            [schema::ModelStreamEvent::Error { message }]
                if message.starts_with(MODEL_RESPONSE_ERROR)
        ));
    }

    #[tokio::test]
    async fn stream_model_reports_invalid_utf8_in_buffered_tail() {
        // Invalid UTF-8 flushed by `decoder.finish()` is a malformed model
        // response, not a clean incomplete finish.
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 16 * 1024];
            let _ = stream.read(&mut request);
            let body = [0xffu8, 0xfe];
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                )
                .unwrap();
            stream.write_all(&body).unwrap();
            stream.flush().unwrap();
        });

        let client = Client::from_target(chat_target(
            &format!("http://127.0.0.1:{port}"),
            "secret",
            None,
            None,
        ));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        assert!(matches!(
            events.as_slice(),
            [schema::ModelStreamEvent::Error { message }]
                if message.starts_with(MODEL_RESPONSE_ERROR)
        ));
    }

    #[tokio::test]
    async fn stream_model_reports_invalid_utf8_in_sse() {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 16 * 1024];
            let _ = stream.read(&mut request);
            let body = [0xffu8, 0xfe, b'\n'];
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                )
                .unwrap();
            stream.write_all(&body).unwrap();
            stream.flush().unwrap();
        });

        let client = Client::from_target(chat_target(
            &format!("http://127.0.0.1:{port}"),
            "secret",
            None,
            None,
        ));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        assert!(matches!(
            events.as_slice(),
            [schema::ModelStreamEvent::Error { message }]
                if message.contains("invalid UTF-8")
        ));
    }

    #[test]
    fn normalize_http_error_ctx_limit_variants_and_generic_failure() {
        // Each short-circuit OR operand that classifies a 400 as CTX_LIMIT.
        assert!(normalize_http_error(400, "maximum context", "m", 0)
            .to_string()
            .starts_with("[CTX_LIMIT]"));
        assert!(normalize_http_error(400, "context_length issue", "m", 0)
            .to_string()
            .starts_with("[CTX_LIMIT]"));
        assert!(normalize_http_error(400, "too long", "m", 0)
            .to_string()
            .starts_with("[CTX_LIMIT]"));
        // Generic failure arm.
        assert!(normalize_http_error(500, "boom", "m", 0)
            .to_string()
            .contains("HTTP 500"));
    }

    #[test]
    fn normalize_http_error_classifies_vllm_input_length_limit() {
        let body = "Request failed: Input length (262332) exceeds the configured maximum input length (262144). Set VLLM_MAX_INPUT_TOKENS to raise it.";
        let error = normalize_http_error(400, body, "deepseek-flash", body.len());
        assert!(error.to_string().starts_with("[CTX_LIMIT]"), "{error}");
        assert!(error.to_string().contains(body), "{error}");
    }

    #[tokio::test]
    async fn mock_server_survives_aborted_connections() {
        let server = mock_server_with_timeout(
            |_| (200, "text/event-stream", "data: [DONE]\n\n".into()),
            std::time::Duration::from_millis(100),
        );
        let addr = server.base_url.clone();
        let host_port = addr.strip_prefix("http://").unwrap();
        use std::io::Write;

        // (1) Connect then close immediately: EOF during header read (Ok(0)).
        drop(std::net::TcpStream::connect(host_port).unwrap());

        // (2) Partial header then stall past read timeout: Err during header read.
        {
            let mut stream = std::net::TcpStream::connect(host_port).unwrap();
            stream.write_all(b"POST / HTTP/1.1\r\nHost: x\r\n").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(200));
        }

        // (3) Full headers + partial body then close: EOF during body read.
        {
            let mut stream = std::net::TcpStream::connect(host_port).unwrap();
            stream
                .write_all(b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 50\r\n\r\npartial")
                .unwrap();
        }

        // (4) Full headers then a delayed body then close: Ok(n) + EOF in body read.
        {
            let mut stream = std::net::TcpStream::connect(host_port).unwrap();
            stream
                .write_all(b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 50\r\n\r\n")
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(50));
            stream.write_all(b"partial").unwrap();
        }

        // (5) Full headers + partial body then stall: Err during body read.
        {
            let mut stream = std::net::TcpStream::connect(host_port).unwrap();
            stream
                .write_all(b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 50\r\n\r\npartial")
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(200));
        }

        std::thread::sleep(std::time::Duration::from_millis(300));

        // A real request still succeeds after all the aborted probes.
        let client = Client::from_target(chat_target(&server.base_url, "secret", None, None));
        let events: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        assert!(!events.is_empty());
    }

    /// A provider frozen without a request deadline is still a snapshot: it keeps
    /// the generation it was taken from, so the copy cannot observe a thinking
    /// level set after the freeze. The pair it builds is the only difference from
    /// `snapshot`, and it must not turn the copy into a live view.
    #[tokio::test]
    async fn a_frozen_provider_without_a_request_deadline_keeps_the_generation_it_copied() {
        let server = mock_server(|_| {
            (
                200,
                "text/event-stream",
                "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into(),
            )
        });
        let mut target = protocol_target(
            &server.base_url,
            schema::ProtocolConfig::OpenAiChat(schema::OpenAiChatConfig {
                reasoning: schema::ChatReasoningFormat::DeepSeek,
                ..Default::default()
            }),
        );
        target.generation.thinking_level = "low".into();
        target.capabilities.max_output_tokens = 65_536;
        target.capabilities.reasoning.supported = true;
        let client = Client::from_target(target);
        let frozen = client
            .snapshot_without_request_deadline()
            .unwrap()
            .expect("a provider that can be frozen without the request deadline");
        client.update_thinking("high", 9_000);
        let _: Vec<_> = frozen
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;
        let requests = server.requests.lock().unwrap();
        let body: Value = serde_json::from_str(&requests[0]).unwrap();
        assert_eq!(
            body["reasoning_effort"], "low",
            "the frozen copy keeps the generation it was taken from"
        );
    }
    /// A 400 that names the effort is not about our level when the request
    /// carried none: `default` sends no effort at all, so the "retry without
    /// it" would repeat the identical body against a provider that is
    /// objecting to something else entirely.
    #[tokio::test]
    async fn a_400_naming_the_effort_is_not_retried_when_none_was_sent() {
        let server = mock_server(|_| {
            (
                400,
                "application/json",
                r#"{"error":{"message":"DeepSeek V4.1 reasoning_effort must be low, high, xhigh, max, or an integer within [1, 100] in chat_template_kwargs"}}"#.to_string(),
            )
        });
        let mut target = chat_target(&server.base_url, "test-only-key", None, None);
        target.generation.thinking_level = schema::DEFAULT_THINKING_LEVEL.to_string();
        let client = Client::from_target(target);
        let error = client
            .stream_model(canonical_request())
            .await
            .expect_err("with no effort on the wire this 400 is the caller's error");
        let text = error.to_string();
        assert!(text.contains("HTTP 400"), "{text}");
        assert!(!text.contains("[DEGRADED]"), "nothing was degraded: {text}");
        let requests = server.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            1,
            "a request that carried no effort must not be retried"
        );
        let sent: Value = serde_json::from_str(&requests[0]).unwrap();
        assert!(
            sent.get("reasoning_effort").is_none(),
            "the level `default` puts no effort on the wire: {sent}"
        );
    }

    /// The retry is pointless when our level travels as nothing on this
    /// provider's vocabulary: the degraded body is identical, so repeating it
    /// asks the same question twice. A level outside the product scale (a typo,
    /// or a spelling from another provider) puts us in exactly that state.
    #[tokio::test]
    async fn a_400_naming_the_effort_is_not_retried_when_the_level_sends_nothing() {
        let server = mock_server(|_| {
            (
                400,
                "application/json",
                r#"{"error":{"message":"DeepSeek V4.1 reasoning_effort must be low, high, xhigh, max, or an integer within [1, 100] in chat_template_kwargs"}}"#.to_string(),
            )
        });
        let mut target = chat_target(&server.base_url, "test-only-key", None, None);
        match &mut target.protocol {
            schema::ProtocolConfig::OpenAiChat(config) => {
                config.reasoning_effort = Some(
                    schema::ReasoningEffortVocabulary::parse(
                        "mock",
                        "mock",
                        &serde_json::json!({"values": ["low", "high"]}),
                    )
                    .expect("a vocabulary listing two levels"),
                );
            }
            other => panic!("the fixture must resolve to an openai-chat protocol: {other:?}"),
        }
        target.generation.thinking_level = "turbo".into();
        let client = Client::from_target(target);
        let error = client
            .stream_model(canonical_request())
            .await
            .expect_err("the level travels as nothing, so the 400 stands");
        let text = error.to_string();
        assert!(text.contains("HTTP 400"), "{text}");
        assert!(!text.contains("[DEGRADED]"), "nothing was degraded: {text}");
        let requests = server.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            1,
            "a body the retry would not change must not be sent twice"
        );
        let sent: Value = serde_json::from_str(&requests[0]).unwrap();
        assert!(
            sent.get("reasoning_effort").is_none(),
            "`turbo` has no rank on the product scale, so it maps onto nothing: {sent}"
        );
    }

    /// Anthropic's api-key auth carries the protocol version on every request,
    /// and a compatible endpoint reached with that auth scheme has no protocol
    /// block to read it from. The documented default is what keeps such a
    /// gateway working — and the route's own `anthropic-version` still must not
    /// stand in front of it.
    #[tokio::test]
    async fn api_key_auth_without_an_anthropic_protocol_sends_the_documented_version() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let server = mock_server(move |_| (200, "text/event-stream", sse.to_string()));
        let mut target = protocol_target(
            &server.base_url,
            schema::ProtocolConfig::OpenAiChat(schema::OpenAiChatConfig::default()),
        );
        target.route.auth = schema::AuthScheme::AnthropicApiKey;
        target.route.api_key = "route-key".into();
        target.route.headers = [("anthropic-version", "1999-01-01")]
            .into_iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let client = Client::from_target(target);
        let _: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;

        let raw = {
            let captured = server.raw_requests.lock().unwrap();
            captured[0].to_ascii_lowercase()
        };
        assert!(
            raw.contains("anthropic-version: 2023-06-01"),
            "an api-key route with no anthropic protocol falls back to the documented version: {raw}"
        );
        assert!(
            raw.contains("x-api-key: route-key"),
            "the key travels under the scheme's own header: {raw}"
        );
        assert!(
            !raw.contains("1999-01-01"),
            "the route may not restate the version the transport owns: {raw}"
        );
        assert!(
            !raw.contains("authorization:"),
            "api-key auth must not also send a bearer token: {raw}"
        );
    }

    /// A configured route may carry extra headers -- a proxy's tag, a tenant id.
    /// It must not be able to restate the four the transport owns: the auth this
    /// route's key produces, the content type the body needs, and the version the
    /// adapter decided. A header map that could override `Authorization` would let
    /// a route silently authenticate as something else.
    #[tokio::test]
    async fn a_route_header_cannot_restate_the_ones_the_transport_owns() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let server = mock_server(move |_| (200, "text/event-stream", sse.to_string()));
        let mut target = protocol_target(
            &server.base_url,
            schema::ProtocolConfig::OpenAiChat(schema::OpenAiChatConfig::default()),
        );
        target.route.headers = [
            ("Authorization", "Bearer from-route"),
            ("x-api-key", "route-key"),
            ("content-type", "text/plain"),
            ("anthropic-version", "1999-01-01"),
            ("x-tenant", "acme"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
        let client = Client::from_target(target);
        let _: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .unwrap()
            .collect()
            .await;

        let raw = {
            let captured = server.raw_requests.lock().unwrap();
            captured[0].to_ascii_lowercase()
        };
        assert!(
            raw.contains("x-tenant: acme"),
            "the route's own header still travels: {raw}"
        );
        assert!(
            raw.contains("authorization: bearer secret"),
            "auth is the route's key, not the header map: {raw}"
        );
        for replayed in ["from-route", "route-key", "text/plain", "1999-01-01"] {
            assert!(
                !raw.contains(replayed),
                "a route header must not restate {replayed}: {raw}"
            );
        }
    }

    /// A model that declares no output ceiling must take the caller's budget
    /// unchanged. Clamping against `0` would send `max_tokens: 0`, which
    /// every provider rejects — the run would die for a capability the model
    /// simply did not advertise.
    #[tokio::test]
    async fn a_model_without_a_declared_output_ceiling_takes_the_callers_budget() {
        let server = mock_server(|_| {
            (200, "text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into())
        });
        let mut unbounded = protocol_target(
            &server.base_url,
            schema::ProtocolConfig::OpenAiChat(schema::OpenAiChatConfig::default()),
        );
        unbounded.capabilities.max_output_tokens = 0;
        let _: Vec<_> = Client::from_target(unbounded)
            .stream_model_with_output_limit(canonical_request(), 512)
            .await
            .unwrap()
            .collect()
            .await;

        // Control: the very next call must still be clamped, so the arm above
        // is a choice about the capability, not an ignored ceiling.
        let mut bounded = protocol_target(
            &server.base_url,
            schema::ProtocolConfig::OpenAiChat(schema::OpenAiChatConfig::default()),
        );
        bounded.capabilities.max_output_tokens = 2_000;
        let _: Vec<_> = Client::from_target(bounded)
            .stream_model_with_output_limit(canonical_request(), 4_000)
            .await
            .unwrap()
            .collect()
            .await;

        let requests = server.requests.lock().unwrap();
        let unbounded_request: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
        let bounded_request: serde_json::Value = serde_json::from_str(&requests[1]).unwrap();
        assert_eq!(
            unbounded_request["max_tokens"], 512,
            "an unadvertised ceiling must not clamp the budget to zero"
        );
        assert_eq!(
            bounded_request["max_tokens"], 2_000,
            "a declared ceiling still caps the caller's budget"
        );
    }

    /// A live model whose protocol the build cannot construct must fail the
    /// request, naming the provider and the model. The control re-resolves the
    /// same client against a buildable model, so the failure is attributable to
    /// the model rather than to the client.
    #[tokio::test]
    async fn a_live_model_with_an_unbuildable_protocol_fails_naming_the_model() {
        let server = mock_server(|_| {
            (200, "text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into())
        });
        fn model(base_url: &str, api: &str) -> crate::models::Model {
            crate::models::Model {
                id: "m".into(),
                name: "M".into(),
                provider: "provider-a".into(),
                api: api.into(),
                base_url: base_url.into(),
                input: vec!["text".into()],
                output: vec!["text".into()],
                context_window: 8_000,
                max_tokens: 1_000,
                ..Default::default()
            }
        }
        let auth = r#"{"provider-a":{"type":"api_key","key":"k"}}"#;
        let registry = std::sync::Arc::new(parking_lot::RwLock::new(
            crate::models::Registry::from_models_and_auth(
                vec![model(&server.base_url, "carrier-pigeon")],
                auth,
            ),
        ));
        let client = Client::from_live_model("provider-a/m".into(), registry.clone());

        let error = client
            .stream_model(canonical_request())
            .await
            .expect_err("an unbuildable protocol cannot start a stream");
        let message = format!("{error:#}");
        assert!(
            message.contains("provider-a") && message.contains("`m`"),
            "the failure names the model it could not build: {message}"
        );
        assert!(
            message.contains("carrier-pigeon"),
            "the failure names the unsupported protocol: {message}"
        );

        // Control: the same client succeeds once the model is buildable, so the
        // refusal above came from the model, not from the client.
        *registry.write() = crate::models::Registry::from_models_and_auth(
            vec![model(&server.base_url, "chat")],
            auth,
        );
        let _: Vec<_> = client
            .stream_model(canonical_request())
            .await
            .expect("a buildable model streams")
            .collect()
            .await;
        assert_eq!(server.requests.lock().unwrap().len(), 1);
    }

    #[test]
    fn switching_models_does_not_read_new_bytes_for_path_only_media() {
        use crate::types::{AgentMessage, InputModalities};
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("clip.mp3");
        let video = dir.path().join("clip.mp4");
        std::fs::write(&audio, b"new audio").unwrap();
        std::fs::write(&video, b"new video").unwrap();
        let mut request = canonical_request();
        let meta = request.messages[0]
            .metadata
            .get_or_insert_with(Default::default);
        meta.insert(
            "attachments".into(),
            serde_json::json!([
                {"kind":"file", "path":audio}, {"kind":"video", "path":video}
            ]),
        );
        meta.insert(AgentMessage::FROZEN_AV_KEY.into(), true.into());
        let entry = crate::session::agent_message_to_entry(&request.messages[0]);
        request.messages = crate::session::entries_to_agent_messages(
            &[entry],
            InputModalities {
                audio: true,
                video: true,
                ..Default::default()
            },
        );
        let caps = schema::ModelCapabilities {
            supports_audio_input: true,
            supports_video_input: true,
            ..Default::default()
        };
        project_media_inputs(&mut request, &caps);
        assert_eq!(request.messages[0].content.len(), 1);
        // Legacy path-only input remains readable.
        request.messages[0]
            .metadata
            .as_mut()
            .unwrap()
            .remove(AgentMessage::FROZEN_AV_KEY);
        project_media_inputs(&mut request, &caps);
        assert_eq!(request.messages[0].content.len(), 3);
    }

    #[tokio::test]
    async fn upload_inline_videos_posts_multipart_to_future_files_and_caches_file_id() {
        let server = mock_server(|_| (200, "application/json", r#"{"id":"file-uploaded"}"#.into()));
        let mut target = chat_target(&server.base_url, "future-key", None, None);
        target.model_id = "gpt-6.3-astra".into();
        target.route.provider_id = "future".into();
        target.capabilities.supports_video_input = true;
        let video_url = "data:video/mp4;base64,AAA=";
        let mut request = canonical_request();
        request.messages.push(crate::types::AgentMessage {
            role: "user".into(),
            content: vec![crate::types::ContentBlock::video(video_url)],
            ..Default::default()
        });

        upload_inline_videos(&crate::http::client(), &target, &mut request).await;
        match &request.messages[1].content[0] {
            crate::types::ContentBlock::Video { video_url } => {
                assert_eq!(video_url.file_id.as_deref(), Some("file-uploaded"));
                assert!(video_url.url.is_none());
            }
            other => panic!("unexpected block {other:?}"),
        }
        {
            let raw = server.raw_requests.lock().unwrap();
            assert_eq!(raw.len(), 1);
            let raw = &raw[0];
            let head = raw.to_ascii_lowercase();
            assert!(
                head.starts_with("post /files?model=gpt-6.3-astra "),
                "{raw}"
            );
            assert!(head.contains("authorization: bearer future-key"), "{raw}");
            assert!(head.contains("multipart/form-data"), "{raw}");
            assert!(raw.contains("name=\"purpose\""));
            assert!(raw.contains("user_data"));
            assert!(raw.contains("name=\"file\""));
            assert!(raw.contains("filename=\"video.mp4\""));
            assert!(raw.to_ascii_lowercase().contains("content-type: video/mp4"));
        }

        // A second turn with the same attachment reuses the uploaded file id.
        upload_inline_videos(
            &crate::http::client(),
            &target,
            &mut canonical_request_with_video(video_url),
        )
        .await;
        assert_eq!(server.raw_requests.lock().unwrap().len(), 1);
    }

    fn canonical_request_with_video(video_url: &str) -> schema::ModelRequest {
        let mut request = canonical_request();
        request.messages.push(crate::types::AgentMessage {
            role: "user".into(),
            content: vec![crate::types::ContentBlock::video(video_url)],
            ..Default::default()
        });
        request
    }
}
