//! Future platform model catalog: fetch, cache, and conversion.
//!
//! Split out of `models/mod.rs` — everything here concerns the Future
//! platform's `/v1/models` endpoint: a background single-flight refresh that
//! never blocks callers, a two-tier cache (in-process + on-disk JSON), and
//! conversion from the wire format into registry `Model`s.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Cost, Model};

/// Default Future platform host (production environment). The production and
/// test environments differ only in the host — see the shared contract below.
const DEFAULT_FUTURE_PLATFORM_URL: &str = "https://future-os.cn";

/// After a refresh attempt, don't re-hit the network for this long. `Registry::new()`
/// rebuilds on the startup path and on every RPC, so without this backoff each
/// rebuild would re-probe a slow/unreachable Future API.
const FUTURE_MODELS_REFRESH_BACKOFF: u64 = 30;

static FUTURE_MODELS_LAST_ATTEMPT: AtomicU64 = AtomicU64::new(0);
/// Single-flight slot: `0` is idle, anything else is the *ticket* of the owner.
/// Tickets come from [`FUTURE_MODELS_REFRESH_TICKETS`] so an owner can release
/// only the slot it took — a refresh thread that outlives a test reset must not
/// free a slot a later owner holds.
static FUTURE_MODELS_REFRESH_IN_FLIGHT: AtomicU64 = AtomicU64::new(0);
static FUTURE_MODELS_REFRESH_TICKETS: AtomicU64 = AtomicU64::new(0);
/// Bumped by every test reset. A background refresh reads it before fetching and
/// publishes only if it still matches, so a thread a *previous* test spawned
/// cannot overwrite the caches inside a later test's reset→assert window. It is
/// never bumped in production (nothing calls the test reset), so a real refresh
/// behaves exactly as before.
static FUTURE_MODELS_GENERATION: AtomicU64 = AtomicU64::new(0);

// Keep the pool (and blocking client's internal runtime) alive across refresh
// threads. Initialize only inside fetch_future_models' dedicated thread, never
// on a Tokio worker. Credentials and URLs remain per-request so auth/provider
// changes take effect without rebuilding the client.
static FUTURE_MODELS_HTTP_CLIENT: std::sync::LazyLock<reqwest::blocking::Client> =
    std::sync::LazyLock::new(crate::http::blocking::client);

/// In-process cache so background refreshes take effect immediately on the
/// next `Registry::new()` call (GUI polls every 10s), without waiting for
/// the file cache to be read back from disk.
static FUTURE_MODELS_MEMORY_CACHE: RwLock<Option<FutureModelsCache>> = RwLock::new(None);

/// Notified whenever a background refresh lands new Future models in the
/// caches. The models module cannot see the RPC layer's `AppState`, so the
/// service registers the wiring at startup: rebuild the shared registry and
/// publish `provider_config_changed`. Without it, the registry built against
/// a cold cache at startup stays empty until the next restart — the fetch
/// itself already succeeded, nothing ever told the registry about it.
static FUTURE_MODELS_SYNC_CALLBACK: RwLock<Option<std::sync::Arc<dyn Fn() + Send + Sync>>> =
    RwLock::new(None);

/// Install [`FUTURE_MODELS_SYNC_CALLBACK`] (see its comment). Returns the
/// previous callback so a torn-down service can restore it.
pub fn set_future_models_sync_callback(
    callback: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
) -> Option<std::sync::Arc<dyn Fn() + Send + Sync>> {
    FUTURE_MODELS_SYNC_CALLBACK.write().replace(callback?)
}

/// Fire [`FUTURE_MODELS_SYNC_CALLBACK`] once the fetched models are durable in
/// both caches. Runs on the refresh thread; panics are contained because the
/// whole refresh body already runs under `catch_unwind`.
fn notify_future_models_synced() {
    let callback = FUTURE_MODELS_SYNC_CALLBACK.read().clone();
    if let Some(callback) = callback {
        callback();
    }
}

/// Test-only: serialize the single-flight gate's check-and-acquire against
/// concurrent `Registry::new()` threads, which share these process-global
/// statics but do NOT hold `future_models_test_lock`. Without this, a refresh
/// spawned by an unrelated test can stamp `LAST_ATTEMPT` / hold `IN_FLIGHT`
/// inside a future-models test's reset→assert window and flip its assertions.
#[cfg(test)]
static FUTURE_REFRESH_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serialize reading and publishing the future-models caches in test builds.
///
/// The caches are process-global, and several test modules build a `Registry`
/// without holding a `TestHome` (so they can run beside the future-models tests
/// while those hold HOME). A build they spawn can publish a catalog between a
/// future-models test's reset and its assertion, which is the failure this
/// lock removes: a build, a reset and a publish can no longer overlap.
/// `get_future_models_with_cache` holds it too, for the whole read → seed →
/// re-read sequence: a reset landing between the seed write and the re-read
/// would otherwise leave that re-read looking at the `None` it just installed.
///
/// Re-entrancy is deliberate: `Registry::new()` may be reached from inside
/// another build (a rebuild triggered while constructing one), and a plain
/// mutex would deadlock the same thread. The depth counter makes the guard
/// outermost-only.
#[cfg(test)]
static CACHE_ACCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
thread_local! {
    static CACHE_ACCESS_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Held for the duration of a cache read, reset or publish (test builds only).
#[cfg(test)]
pub(crate) struct CacheAccess(Option<std::sync::MutexGuard<'static, ()>>);

/// Take the cache-access lock unless this thread already holds it.
#[cfg(test)]
pub(crate) fn lock_cache_access() -> CacheAccess {
    let nested = CACHE_ACCESS_DEPTH.with(|depth| {
        let current = depth.get();
        depth.set(current + 1);
        current > 0
    });
    if nested {
        return CacheAccess(None);
    }
    let guard = CACHE_ACCESS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    CacheAccess(Some(guard))
}

#[cfg(test)]
impl Drop for CacheAccess {
    fn drop(&mut self) {
        drop(self.0.take());
        CACHE_ACCESS_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Take the single-flight slot, returning the ticket that owns it, or `None`
/// when a refresh already holds it.
fn acquire_future_models_refresh_slot() -> Option<u64> {
    // 0 is the idle marker, so never hand out a (wrapped) 0 ticket.
    let ticket = FUTURE_MODELS_REFRESH_TICKETS
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1)
        .max(1);
    FUTURE_MODELS_REFRESH_IN_FLIGHT
        .compare_exchange(0, ticket, Ordering::AcqRel, Ordering::Acquire)
        .ok()
        .map(|_| ticket)
}

/// Release the slot only if `ticket` still owns it. A refresh thread's release
/// is a no-op once a test reset (or a newer refresh) has taken the slot over,
/// which is what keeps a slow background fetch from handing out a free slot
/// inside another test's assert window.
fn release_future_models_refresh_slot(ticket: u64) {
    let _ = FUTURE_MODELS_REFRESH_IN_FLIGHT.compare_exchange(
        ticket,
        0,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
}

/// Kick off a one-at-a-time background refresh of the Future model catalog,
/// respecting a backoff window. Never blocks the caller — the fetched models are
/// written to both the file cache and the in-process memory cache, so the next
/// registry rebuild picks up fresh data immediately.
///
/// Returns `true` when this call actually started a refresh. `false` is a no-op
/// rather than a failure: the backoff window is still open, another refresh is
/// already running, or there is no service to register the work with.
fn spawn_future_models_refresh(api_key: &str, base_url: &str) -> bool {
    // Test builds serialize the single-flight gate's check-and-acquire against
    // concurrent `Registry::new()` threads, which share these process-global
    // statics but do NOT hold `future_models_test_lock`. Without the gate, a
    // refresh spawned by an unrelated test can stamp `LAST_ATTEMPT` or hold
    // `IN_FLIGHT` inside a future-models test's reset→assert window.
    #[cfg(test)]
    let _gate = FUTURE_REFRESH_GATE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    spawn_future_models_refresh_unlocked(api_key, base_url).is_some()
}

/// Ask for a background refresh of the Future catalog and answer immediately.
///
/// This is the non-blocking counterpart of [`sync_future_models_cache`]: it is
/// for callers that want the catalogue to catch up *eventually* (a model picker
/// being opened) rather than right now (post-login setup), so it must never wait
/// on the platform. The refresh it starts is the same single-flight one
/// `Registry::new()` uses, behind the same backoff, and when the fetch lands the
/// service's sync callback rebuilds the registry and publishes
/// `provider_config_changed`, which is what makes an already-open list update in
/// place.
///
/// Returns `true` when a refresh was started, `false` when there is no Future
/// credential or the backoff/single-flight gate declined this call.
pub(crate) fn request_future_models_refresh() -> bool {
    request_future_models_refresh_at(now_secs())
}

/// Internal clock boundary shared by the production request and maintenance
/// tests, so backoff behavior can be checked without waiting 30 seconds.
fn request_future_models_refresh_at(now: u64) -> bool {
    let auth_store = crate::AuthStore::load();
    let Some(future_key) = auth_store.get("future") else {
        return false;
    };
    let base_url = resolve_future_base_url();
    start_future_models_refresh_at(&future_key, &base_url, now)
}

/// The credential-resolved half of [`request_future_models_refresh`]: schedule
/// the fetch and report whether it started.
///
/// Split out because a test that owns [`FUTURE_REFRESH_GATE`] (so the shared
/// statics stay its own) cannot reach the fetch through
/// [`spawn_future_models_refresh`], which takes that same gate in test builds and
/// would deadlock on the test's own guard. Production has one caller and takes
/// no lock here: the single-flight slot and the backoff stamp are the
/// concurrency control that matters.
fn start_future_models_refresh_at(api_key: &str, base_url: &str, now: u64) -> bool {
    spawn_future_models_refresh_unlocked_at(api_key, base_url, now).is_some()
}

/// Gate already held by the caller (a test that owns the [`FUTURE_REFRESH_GATE`]
/// guard, or the gated wrapper above). The actual backoff + single-flight gate.
/// Returns the refresh thread's handle when a refresh was actually spawned.
fn spawn_future_models_refresh_unlocked(
    api_key: &str,
    base_url: &str,
) -> Option<std::thread::JoinHandle<()>> {
    spawn_future_models_refresh_unlocked_at(api_key, base_url, now_secs())
}

fn spawn_future_models_refresh_unlocked_at(
    api_key: &str,
    base_url: &str,
    now: u64,
) -> Option<std::thread::JoinHandle<()>> {
    let background = crate::service::work::process_background().ok()?;
    if now.saturating_sub(FUTURE_MODELS_LAST_ATTEMPT.load(Ordering::Relaxed))
        < FUTURE_MODELS_REFRESH_BACKOFF
    {
        return None;
    }
    // Single-flight: bail if a refresh is already running.
    let ticket = acquire_future_models_refresh_slot()?;
    FUTURE_MODELS_LAST_ATTEMPT.store(now, Ordering::Relaxed);

    let api_key = api_key.to_string();
    let base_url = base_url.to_string();
    let generation = FUTURE_MODELS_GENERATION.load(Ordering::Acquire);
    Some(std::thread::spawn(move || {
        let _background = background;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            #[cfg(test)]
            inject_test_panic();
            if let Some(catalog) = fetch_future_models(&api_key, &base_url) {
                // A reset while this fetch was in flight means the state it
                // would publish belongs to a previous owner of the caches.
                if FUTURE_MODELS_GENERATION.load(Ordering::Acquire) != generation {
                    return;
                }
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let cache = FutureModelsCache {
                    fetched_at: now,
                    default_model: catalog.default_model,
                    models: catalog.models,
                };
                // Publish under the cache lock so a test's read window never
                // sees a catalog published by somebody else's refresh.
                #[cfg(test)]
                let _access = lock_cache_access();
                save_future_models_cache_inner(&cache);
                *FUTURE_MODELS_MEMORY_CACHE.write() = Some(cache);
                notify_future_models_synced();
            }
        }));
        if let Err(e) = result {
            let msg = e
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| e.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".to_string());
            tracing::warn!("Future models background refresh panicked: {msg}");
        }
        // Always release the slot — a panic must not permanently block
        // future refreshes — but only this refresh's own ticket, so a thread
        // left over from an earlier test cannot free a slot that a later owner
        // holds (that race made `refresh_bails_when_already_in_flight` fail).
        release_future_models_refresh_slot(ticket);
    }))
}

/// Test seam: force the background-refresh closure down its panic-recovery
/// path. 0 = off, 1 = &str payload, 2 = String payload, 3 = other payload.
#[cfg(test)]
static REFRESH_TEST_PANIC: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
fn inject_test_panic() {
    match REFRESH_TEST_PANIC.swap(0, Ordering::Relaxed) {
        1 => panic!("injected refresh panic"),
        2 => std::panic::panic_any(String::from("injected owned panic")),
        3 => std::panic::panic_any(42i32),
        _ => {}
    }
}

fn future_models_cache_path() -> String {
    future_models_cache_path_in(crate::utils::future_home_opt())
}

/// `future_models_cache_path` with the FutureOS home injected, so the no-home
/// fallback arm is testable (a real host always resolves one).
fn future_models_cache_path_in(future_home: Option<std::path::PathBuf>) -> String {
    future_home
        .map(|h| h.join("agent/.future-models-cache.json"))
        // No home to cache under: fall back to the platform temp directory
        // (a hard-coded `/tmp` is not a real path on Windows).
        .unwrap_or_else(|| std::env::temp_dir().join(".future/agent/.future-models-cache.json"))
        .to_string_lossy()
        .to_string()
}

/// Future models cache format
#[derive(Debug, Serialize, Deserialize)]
struct FutureModelsCache {
    fetched_at: u64,
    /// The platform's declared default model id, carried with the catalogue so
    /// a disk-cache read still knows which model a new account starts on.
    #[serde(default)]
    default_model: Option<String>,
    models: Vec<Model>,
}

/// One fetched platform catalogue: the models plus the server's default pick.
struct FutureCatalog {
    models: Vec<Model>,
    default_model: Option<String>,
}

/// Resolve the Future **platform root** (no `/api`) from `auth.json`,
/// following the shared contract in `packages/rpc/proto/future.proto` ("Future Platform URL
/// Resolution") — keep aligned with the GUI implementation in
/// `desktop/src-tauri/src/future_platform.rs`:
///   1. `future.base_url`, with a trailing `/api` stripped (the storage format
///      every writer uses: `base_url = {platform}/api`)
///   2. `future.platform_base_url` (legacy field)
///   3. [`DEFAULT_FUTURE_PLATFORM_URL`]
fn platform_url_from_auth(auth: &serde_json::Value) -> Option<String> {
    let future = auth.get("future")?;
    if let Some(base_url) = future
        .get("base_url")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
    {
        let trimmed = base_url.trim_end_matches('/');
        let platform = trimmed.strip_suffix("/api").unwrap_or(trimmed);
        return Some(platform.trim_end_matches('/').to_string());
    }
    future
        .get("platform_base_url")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(|url| url.trim_end_matches('/').to_string())
}

/// Future model API URL shown by provider-management clients. This consumes
/// the already-locked auth snapshot instead of re-reading the file.
pub(crate) fn display_base_url_from_auth(auth: &serde_json::Value) -> String {
    let platform =
        platform_url_from_auth(auth).unwrap_or_else(|| DEFAULT_FUTURE_PLATFORM_URL.to_string());
    format!("{}/api/v1", platform.trim_end_matches('/'))
}

/// Count the last successfully cached Future model catalogue for the provider
/// settings view, independent of whether the current key is present.
pub(crate) fn cached_model_count() -> usize {
    let path = crate::utils::default_config_dir().join(".future-models-cache.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|contents| serde_json::from_str::<FutureModelsCache>(&contents).ok())
        .map(|cache| cache.models.len())
        .unwrap_or(0)
}

/// Last successful Future catalogue fetch, in Unix seconds. Memory wins so a
/// freshly landed background refresh is visible before any disk re-read.
pub(crate) fn future_catalogue_fetched_at() -> Option<u64> {
    if let Some(cache) = FUTURE_MODELS_MEMORY_CACHE.read().as_ref() {
        return Some(cache.fetched_at);
    }
    load_future_models_cache().map(|cache| cache.fetched_at)
}

fn resolve_future_platform_url() -> String {
    // Try to read base_url or platform_base_url from auth.json
    let auth_path = crate::utils::default_config_dir().join("auth.json");

    std::fs::read_to_string(&auth_path)
        .ok()
        .and_then(|contents| serde_json::from_str::<serde_json::Value>(&contents).ok())
        .and_then(|auth| platform_url_from_auth(&auth))
        .unwrap_or_else(|| DEFAULT_FUTURE_PLATFORM_URL.to_string())
}

/// Resolve Future provider model-API base URL from auth.json or default:
/// `{platform}/api` (model endpoints hang off it as `{base}/v1/...`).
pub(super) fn resolve_future_base_url() -> String {
    format!("{}/api", resolve_future_platform_url())
}

/// Response format from Future server /v1/models endpoint
#[derive(Debug, Deserialize)]
struct FutureModelsResponse {
    data: Option<Vec<FutureModelEntry>>,
}

#[derive(Debug, Deserialize)]
struct FutureModelEntry {
    id: String,
    name: Option<String>,
    #[serde(alias = "ContextWindow", alias = "contextWindow")]
    context_length: Option<i64>,
    #[serde(
        alias = "maxTokens",
        alias = "max_output",
        alias = "maxOutput",
        alias = "max_output_tokens"
    )]
    max_tokens: Option<i64>,
    architecture: Option<FutureArchitecture>,
    pricing: Option<FuturePricing>,
    supported_parameters: Option<Vec<String>>,
    /// Server-declared wire values the access path accepts, in display order.
    /// Stored verbatim after normalization; absent/empty means "only the
    /// implicit default".
    #[serde(default)]
    thinking_levels: Option<Vec<String>>,
    #[allow(dead_code)]
    knowledge_cutoff: Option<String>,
    #[allow(dead_code)]
    provider: Option<String>,
    description: Option<String>,
    description_en: Option<String>,
    recommended: Option<bool>,
    /// Platform-declared default model: the one a new account starts on.
    /// Absent from today's payload, so the catalogue falls back to the first
    /// recommended entry (see [`FutureCatalog::default_model`]). Once the
    /// platform adds the key, the default follows it with no client release.
    #[serde(default, alias = "default", alias = "isDefault")]
    is_default: bool,
    /// Platform-declared starting thinking level for this model (e.g. `xhigh`
    /// for kimi-k3.1-pro). Carried onto the converted model, which clamps it to
    /// the levels it actually offers.
    #[serde(default, alias = "defaultThinkingLevel")]
    default_thinking_level: Option<String>,
    /// Platform-declared global hide: withdrawn or retired. Highest visibility
    /// precedence — the model is neither offered in the picker nor re-enablable
    /// from model settings.
    #[serde(default)]
    hide: bool,
    /// Listed for everyone, callable only by token-plan subscribers. The server
    /// omits the key for every other model, so absent means "not gated".
    #[serde(default, alias = "requiresSubscription")]
    requires_subscription: bool,
}

#[derive(Debug, Deserialize)]
struct FutureArchitecture {
    modality: Option<String>,
    #[allow(dead_code)]
    tokenizer: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FuturePricing {
    #[allow(dead_code)]
    currency: Option<String>,
    price_unit: Option<i64>,
    prices: Option<Vec<FuturePriceRule>>,
}

#[derive(Debug, Deserialize)]
struct FuturePriceRule {
    input: Option<String>,
    output: Option<String>,
    input_cache_read: Option<String>,
    input_cache_write: Option<String>,
    cached_input: Option<String>,
    cache_read: Option<String>,
    cache_write: Option<String>,
}

/// Fetch models from Future server.
/// Runs in a dedicated thread to isolate reqwest::blocking's internal runtime.
fn fetch_future_models(api_key: &str, base_url: &str) -> Option<FutureCatalog> {
    let api_key = api_key.to_string();
    let base_url = base_url.to_string();

    std::thread::spawn(move || {
        let url = format!("{}/v1/models", base_url.trim_end_matches('/'));
        let response = match FUTURE_MODELS_HTTP_CLIENT
            .get(&url)
            .header("Authorization", format!("Bearer {}", api_key))
            .timeout(std::time::Duration::from_secs(10))
            .send()
        {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(url = %url, error = %error, "Future model catalog refresh failed; retaining the previous cache");
                return None;
            }
        };

        if !response.status().is_success() {
            tracing::warn!(url = %url, status = %response.status(), "Future model catalog refresh failed; retaining the previous cache");
            return None;
        }

        let body: serde_json::Value = match response.json() {
            Ok(body) => body,
            Err(error) => {
                tracing::warn!(url = %url, error = %error, "Future model catalog returned an unreadable response; retaining the previous cache");
                return None;
            }
        };

        // Handle both array response and {data: [...]} response
        let entries: Vec<FutureModelEntry> =
            match serde_json::from_value::<FutureModelsResponse>(body.clone()) {
                Ok(resp) => resp.data.unwrap_or_default(),
                Err(_) => match serde_json::from_value::<Vec<FutureModelEntry>>(body) {
                    Ok(arr) => arr,
                    Err(error) => {
                        tracing::warn!(url = %url, error = %error, "Future model catalog had an invalid model array; retaining the previous cache");
                        return None;
                    }
                },
            };

        let models_url = format!("{}/v1", base_url.trim_end_matches('/'));

        // The platform names its default model explicitly when it can
        // (`default: true`); otherwise the first recommended entry wins, so
        // ordering the recommended list is an equally valid way to set it.
        // Both readings are server data — no model id is baked into the client.
        let default_model = entries
            .iter()
            .find(|entry| entry.is_default)
            .or_else(|| entries.iter().find(|entry| entry.recommended == Some(true)))
            .map(|entry| entry.id.clone());

        let models: Vec<Model> = entries
            .into_iter()
            .map(|entry| convert_future_model(entry, &models_url))
            .collect();

        Some(FutureCatalog {
            models,
            default_model,
        })
    })
    .join()
    .ok()?
}

/// Future-platform models whose catalogue entry omits `architecture.modality`
/// even though the upstream accepts image input. Today the platform payload for
/// `deepseek-flash` carries no architecture at all, which would otherwise
/// default to text-only and make the Computer Use vision gate strip the tool
/// from the exact model the feature was built for. Drop this override once the
/// catalogue declares image input itself.
const FUTURE_IMAGE_INPUT_MODELS: &[&str] = &["deepseek-flash"];

/// Future-platform models that accept audio and video input upstream even
/// before the catalogue's `architecture.modality` catches up. GPT 6.3 Astra
/// shipped with `text+image->text` in the platform payload and native audio /
/// video input on the model; drop this once `/v1/models` declares them.
///
/// It is also the runtime gate for inline audio/video: see
/// [`accepts_inline_audio_video`].
const FUTURE_AV_INPUT_MODELS: &[&str] = &["gpt-6.3-astra"];

/// Whether audio and video attachments are sent as inline media blocks for
/// this model.
///
/// Only the Future platform's Astra is wired end-to-end for both (`input_audio`
/// / `video_url`, and a `/files` upload for video). The built-in catalogue
/// declares `audio`/`video` on hundreds of third-party models, but those keep
/// the path-manifest projection — an inline block is not something every
/// OpenAI-compatible endpoint accepts, and neither the adapters nor the video
/// upload path were verified against them.
pub(crate) fn accepts_inline_audio_video(provider: &str, id: &str) -> bool {
    provider == "future"
        && FUTURE_AV_INPUT_MODELS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(id))
}

fn apply_known_input_modalities(id: &str, input: &mut Vec<String>) {
    if FUTURE_IMAGE_INPUT_MODELS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(id))
        && !input.iter().any(|kind| kind == "image")
    {
        input.push("image".to_string());
    }
    if FUTURE_AV_INPUT_MODELS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(id))
    {
        for kind in ["image", "audio", "video"] {
            if !input.iter().any(|existing| existing == kind) {
                input.push(kind.to_string());
            }
        }
    }
}

/// Future-platform models that always reason: the access path rejects any
/// request that disables the thinking toggle (`HTTP 400 …该模型始终思考，
/// 不支持关闭思考；请使用 low、high 或 max`), although the platform's
/// `/v1/models` payload still advertises `off` among the model's levels.
/// The payload has no field for this fact yet, so it is declared here; drop the
/// entry once the platform can state it.
const FUTURE_ALWAYS_THINKING_MODELS: &[&str] = &["glm-5.3", "glm-5.3-flash"];

/// Record the always-thinking fact in a Future catalogue model's compat.
fn apply_always_thinking(compat: &mut HashMap<String, serde_json::Value>, id: &str) {
    if FUTURE_ALWAYS_THINKING_MODELS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(id))
    {
        compat.insert(
            super::ALWAYS_THINKING_COMPAT_KEY.into(),
            serde_json::json!(true),
        );
    }
}

/// The Future gateway needs its explicit disabled effort as well as the
/// vendor toggle. A thinking toggle alone leaves gateway effort enabled.
fn apply_disabled_effort_compat(model: &mut Model) {
    if model.id == "deepseek-flash"
        && model
            .compat
            .get("thinkingFormat")
            .and_then(serde_json::Value::as_str)
            == Some("deepseek")
        && model.thinking_levels.iter().any(|level| level == "off")
        && !model
            .compat
            .get(super::ALWAYS_THINKING_COMPAT_KEY)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    {
        model
            .compat
            .entry("disabledReasoningEffort".into())
            .or_insert_with(|| serde_json::json!("none"));
    }
}

/// Derive the protocol-shape compat for a Future platform model from its
/// supported_parameters list and tokenizer.
///
/// Only the request *shape* is inferred here (which toggle/format to send).
/// Which levels the model accepts is data: the catalogue's `thinking_levels`
/// list, stored verbatim. The tokenizer no longer changes any wire value — a
/// provider that needs a non-standard spelling for a level declares that
/// spelling in the catalogue itself.
pub(super) fn derive_thinking_compat(
    supported_params: &[String],
    tokenizer: Option<&str>,
) -> HashMap<String, serde_json::Value> {
    use std::collections::HashMap;

    let mut compat: HashMap<String, serde_json::Value> = HashMap::new();

    let has = |s: &str| supported_params.iter().any(|p| p == s);
    let is_glm = tokenizer
        .map(|t| t.eq_ignore_ascii_case("GLM"))
        .unwrap_or(false);

    if is_glm {
        // GLM / Z.AI models: enable_thinking toggle (+ reasoning_effort depth,
        // now sent verbatim for every declared level).
        compat.insert("thinkingFormat".into(), serde_json::json!("zai"));
    } else if has("enable_thinking") {
        // Qwen family: enable_thinking + thinking_budget
        compat.insert("thinkingFormat".into(), serde_json::json!("qwen"));
    } else if has("reasoning_split") {
        // MiniMax M3: reasoning_split only, no depth control
        compat.insert(
            "thinkingFormat".into(),
            serde_json::json!("reasoning-split"),
        );
    } else if has("thinking")
        || has("reasoning_effort")
        || has("reasoning")
        || has("include_reasoning")
    {
        // DeepSeek-shaped providers: thinking toggle + reasoning_effort for
        // depth. The level values themselves come from the catalogue.
        compat.insert("thinkingFormat".into(), serde_json::json!("deepseek"));
    }
    // else: no thinking parameters → empty compat (model doesn't support thinking)

    // Models that declare max_completion_tokens (e.g. o1/o3/gpt-5 reasoning models)
    // must use it instead of max_tokens
    if has("max_completion_tokens") {
        compat.insert(
            "maxTokensField".into(),
            serde_json::json!("max_completion_tokens"),
        );
    }

    // Models that advertise tool_stream support (e.g. GLM series) must send
    // `tool_stream: true` so tool calls stream incrementally instead of only
    // at the end of a long generation (which can exceed the stream-idle
    // timeout in llm/mod.rs).
    if has("tool_stream") {
        compat.insert("toolStream".into(), serde_json::json!(true));
    }

    compat
}

/// Convert Future server model entry to agent Model
fn convert_future_model(entry: FutureModelEntry, base_url: &str) -> Model {
    let supported_params = entry.supported_parameters.unwrap_or_default();
    // A model supports reasoning if it has ANY thinking-related parameter.
    let reasoning = supported_params.iter().any(|p| {
        matches!(
            p.as_str(),
            "reasoning"
                | "reasoning_effort"
                | "include_reasoning"
                | "thinking"
                | "enable_thinking"
                | "reasoning_split"
                | "thinking_budget"
        )
    });

    // Derive the request shape from supported_parameters.
    let tokenizer = entry
        .architecture
        .as_ref()
        .and_then(|a| a.tokenizer.as_deref());
    let mut compat = derive_thinking_compat(&supported_params, tokenizer);
    apply_always_thinking(&mut compat, &entry.id);
    // The catalogue declares the exact wire values this access path accepts.
    // They are stored verbatim (normalized) and are the only source of levels.
    let thinking_levels = crate::llm::schema::normalize_thinking_levels(
        "future",
        &entry.id,
        entry.thinking_levels.clone().unwrap_or_default(),
    );

    let (mut input, output) = entry
        .architecture
        .as_ref()
        .and_then(|a| a.modality.as_ref())
        .map(|m| {
            let parts: Vec<&str> = m.split("->").collect();
            let input_str = parts.first().unwrap_or(&"text");
            let output_str = parts.get(1).unwrap_or(&"text");

            let input: Vec<String> = input_str
                .split('+')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            let output: Vec<String> = output_str
                .split('+')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            (input, output)
        })
        .unwrap_or_else(|| (vec!["text".to_string()], vec!["text".to_string()]));
    apply_known_input_modalities(&entry.id, &mut input);

    let context_window = entry
        .context_length
        .and_then(|v| i32::try_from(v).ok())
        .filter(|v| *v > 0)
        .unwrap_or(128000);
    let max_tokens = entry
        .max_tokens
        .filter(|value| *value > 0)
        .and_then(|value| i32::try_from(value).ok())
        .unwrap_or(0);

    // Parse pricing
    let (cost_input, cost_output, cost_cache_read, cost_cache_write) = entry
        .pricing
        .as_ref()
        .and_then(|p| p.prices.as_ref())
        .and_then(|prices| prices.first())
        .map(|rule| {
            let price_unit = entry
                .pricing
                .as_ref()
                .and_then(|p| p.price_unit)
                .unwrap_or(1)
                .max(1) as f64;
            // Future Server names passive cache reads `cached_input` and
            // active cache operations `cache_read` / `cache_write`. The agent
            // currently exposes one read bucket, populated from
            // prompt_tokens_details.cached_tokens, so prefer the matching
            // passive-cache price while preserving the legacy aliases.
            let cache_read = rule
                .cached_input
                .as_ref()
                .or(rule.cache_read.as_ref())
                .or(rule.input_cache_read.as_ref())
                .cloned();
            let cache_write = rule
                .cache_write
                .as_ref()
                .or(rule.input_cache_write.as_ref())
                .cloned();
            (
                parse_price_string(&rule.input, price_unit),
                parse_price_string(&rule.output, price_unit),
                parse_price_string(&cache_read, price_unit),
                parse_price_string(&cache_write, price_unit),
            )
        })
        .unwrap_or_else(|| {
            let rate = super::gpt::standard(&entry.id).unwrap_or_default();
            (rate.input, rate.output, rate.cache_read, rate.cache_write)
        });

    let name = entry.name.unwrap_or_else(|| entry.id.clone());

    let mut model = Model {
        id: entry.id,
        name: name.clone(),
        provider: "future".to_string(),
        api: "openai-completions".to_string(),
        base_url: base_url.to_string(),
        api_key: String::new(), // Will be resolved from auth_store at runtime
        skip_tls_verify: false,
        reasoning,
        input,
        output,
        context_window,
        codex_window: Default::default(),
        declared_input_limit: None,
        declared_output_limit: None,
        supports_image_detail_original: false,
        max_tokens,
        custom_rates: [false; 4],
        cost: Cost {
            input: cost_input,
            output: cost_output,
            cache_read: cost_cache_read,
            cache_write: cost_cache_write,
        },
        compat,
        thinking_levels,
        headers: HashMap::new(),
        hide: entry.hide,
        description: entry.description,
        description_en: entry.description_en,
        recommended: entry.recommended.unwrap_or(false),
        requires_subscription: entry.requires_subscription,
        default_thinking_level: entry
            .default_thinking_level
            .map(|level| level.trim().to_string())
            .filter(|level| !level.is_empty()),
    };
    apply_disabled_effort_compat(&mut model);
    model
}

/// Parse price string to per-million-tokens cost
fn parse_price_string(value: &Option<String>, price_unit: f64) -> f64 {
    value
        .as_ref()
        .and_then(|s| s.parse::<f64>().ok())
        .map(|v| v * 1_000_000.0 / price_unit)
        .unwrap_or(0.0)
}

/// Load cached future models
fn load_future_models_cache() -> Option<FutureModelsCache> {
    let path = future_models_cache_path();
    let contents = std::fs::read_to_string(&path).ok()?;
    let mut cache: FutureModelsCache = serde_json::from_str(&contents).ok()?;
    // A cache written before a model was marked keeps advertising `off`.
    // Re-apply the declaration on read so the narrowed vocabulary takes effect
    // without waiting for the next network refresh.
    for model in &mut cache.models {
        apply_always_thinking(&mut model.compat, &model.id);
        apply_disabled_effort_compat(model);
    }
    Some(cache)
}

/// Save future models cache to disk (internal helper).
fn save_future_models_cache_inner(cache: &FutureModelsCache) {
    // `FutureModelsCache` is a flat serializable struct (string-keyed maps,
    // integer/bool/string fields); serde_json cannot fail here, so an
    // `if let Ok` guard would leave an unreachable Err arm.
    let json =
        serde_json::to_string_pretty(cache).expect("FutureModelsCache serialization cannot fail");
    let path = std::path::PathBuf::from(future_models_cache_path());
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Atomic replace: write a sibling temp file and rename it over the
    // target. A plain truncate+write lets a concurrent reader (the GUI
    // polls models every 10s; a test reading right after a background
    // refresh) observe an empty/partial file. Rename swaps the contents
    // atomically within the same directory on all supported platforms.
    // The temp name MUST be unique per writer: a fixed `models.tmp` shared
    // by two concurrent writers lets their write/rename interleavings leave
    // a torn file at the final path (flaky "disk cache load returned None
    // right after a successful sync" under parallel tests).
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Prefix of every cache temp file: `<cache>.tmp-<pid>-<seq>`.
const CACHE_TEMP_PREFIX: &str = ".future-models-cache.tmp-";

/// How long a temp file from another process may sit before it is debris.
const CACHE_TEMP_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(3600);

/// Remove cache temp files left behind by writers that are gone.
///
/// [`save_future_models_cache_inner`] replaces the cache atomically — write a
/// sibling, then rename — so a `tmp-*` file still on disk means that write or
/// its rename did not finish: a killed process, a full disk. It is evidence of
/// that once and useless afterwards, and nothing else on the machine collects
/// it.
///
/// Two conditions must both hold before one is removed, because either alone
/// would delete a live writer's file:
///
/// - the pid in its name is **not** this process's (a task in this process may
///   be between its write and its rename right now), and
/// - its mtime is more than [`CACHE_TEMP_MAX_AGE`] old (an interrupted writer
///   from a moment ago is about to be superseded, not missed).
///
/// Any other entry is left alone, including one whose name does not parse: not
/// being able to prove a file is ours is a reason not to delete it. Failures are
/// logged and skipped — housekeeping must never fail a start.
///
/// Returns how many were removed.
pub(crate) fn sweep_stale_cache_temps() -> usize {
    let cache = std::path::PathBuf::from(future_models_cache_path());
    let Some(dir) = cache.parent().map(std::path::Path::to_path_buf) else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        // No cache directory yet: there is nothing that could be stale.
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0;
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        // Both halves of the suffix must parse: that is what proves the name is
        // the one this writer produced rather than something similar.
        let Some((writer_pid, seq)) = name
            .strip_prefix(CACHE_TEMP_PREFIX)
            .and_then(|rest| rest.split_once('-'))
            .and_then(|(pid, seq)| Some((pid.parse::<u32>().ok()?, seq.parse::<u64>().ok()?)))
        else {
            continue;
        };
        let _ = seq;
        if writer_pid == std::process::id() {
            continue;
        }
        let stale = entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > CACHE_TEMP_MAX_AGE);
        if !stale {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => removed += 1,
            Err(error) => tracing::debug!(
                path = %entry.path().display(),
                %error,
                "left a stale models-cache temp file in place"
            ),
        }
    }
    if removed > 0 {
        tracing::info!(count = removed, "removed stale models-cache temp files");
    }
    removed
}

/// Get future models with caching logic.
///
/// Never blocks the caller — always returns whatever cache is available
/// immediately (in-memory first, then on-disk) and triggers a background
/// refresh.  When the background refresh completes, it writes fresh data
/// into the in-process memory cache so the very next `Registry::new()`
/// call (GUI polls models every 10s) picks up the updated catalog without
/// re-reading the file.
pub(super) fn get_future_models_with_cache(api_key: &str, base_url: &str) -> Vec<Model> {
    // Always kick off a background refresh (backoff + single-flight prevent
    // hammering the server).  This ensures that when the user removes models
    // from the API, the client picks up the change within one backoff window
    // instead of waiting for an hour-long TTL.
    let _ = spawn_future_models_refresh(api_key, base_url);

    // Test builds: hold the cache-access lock across the whole read → seed →
    // re-read sequence below. Without it, a `reset_future_caches_for_tests` on
    // another thread could clear the memory cache between the seed write and
    // the re-read that moves the catalog out, and that re-read would hit its
    // `expect`. Taken AFTER the refresh spawn on purpose: the spawn takes
    // `FUTURE_REFRESH_GATE` in test builds, and the tests that hold both take
    // the cache lock first (see `reset_future_caches_for_tests`), so acquiring
    // the gate while holding this lock would invert that order.
    #[cfg(test)]
    let _access = lock_cache_access();

    // Prefer the in-process memory cache — it is updated by completed
    // background refreshes and avoids reading the file from disk.
    if let Some(ref cache) = *FUTURE_MODELS_MEMORY_CACHE.read() {
        return cache.models.clone();
    }

    // Fall back to on-disk cache.
    if let Some(cache) = load_future_models_cache() {
        // Seed the in-process cache so we don't keep hitting disk.
        {
            let mut mem = FUTURE_MODELS_MEMORY_CACHE.write();
            if mem.is_none() {
                *mem = Some(cache);
            }
        }
        // Re-read to return (avoids clone before moving into mem). The seed
        // above (or a concurrently completed refresh) guarantees the memory
        // cache is populated here.
        return FUTURE_MODELS_MEMORY_CACHE
            .read()
            .as_ref()
            .expect("memory cache seeded above")
            .models
            .clone();
    }

    // First login on this machine: no cache at all.  The background refresh
    // kicked off above will populate both caches.
    Vec::new()
}

/// The platform's declared default model id, read from the in-memory catalogue
/// cache (falling back to the on-disk one). `None` until a catalogue has been
/// fetched; callers then use their own resolution order.
pub(crate) fn platform_default_model_id() -> Option<String> {
    {
        let guard = FUTURE_MODELS_MEMORY_CACHE.read();
        if let Some(cache) = guard.as_ref() {
            return cache.default_model.clone();
        }
    }
    load_future_models_cache().and_then(|cache| cache.default_model)
}

/// Synchronously fetch the Future provider's models from the platform and
/// write them to both the on-disk and in-memory caches. Returns `true` when the
/// caches were populated, `false` when there is no Future key or the platform
/// could not be reached.
///
/// This is the explicit synchronization path used by post-login setup, manual
/// refresh, and low-frequency maintenance. Unlike
/// [`get_future_models_with_cache`] — which never blocks and returns an empty
/// list on a cold cache, leaving the just-rebuilt registry model-less until a
/// later refresh — this call blocks (up to the fetch timeout) so the caller can
/// rebuild the registry against a *warm* cache and serve a complete model list
/// immediately. It does not touch the shared registry itself; the caller
/// (`sync_future_models` RPC) rebuilds it afterwards.
pub(super) fn sync_future_models_cache() -> bool {
    let auth_store = crate::AuthStore::load();
    let Some(future_key) = auth_store.get("future") else {
        return false;
    };
    let base_url = resolve_future_base_url();

    let generation = FUTURE_MODELS_GENERATION.load(Ordering::Acquire);
    let Some(catalog) = fetch_future_models(&future_key, &base_url) else {
        return false;
    };
    if FUTURE_MODELS_GENERATION.load(Ordering::Acquire) != generation {
        // The caches were reset while this fetch ran; publishing would seed a
        // stale catalog into whoever owns them now.
        return false;
    }

    let cache = FutureModelsCache {
        fetched_at: now_secs(),
        default_model: catalog.default_model,
        models: catalog.models,
    };
    #[cfg(test)]
    let _access = lock_cache_access();
    save_future_models_cache_inner(&cache);
    *FUTURE_MODELS_MEMORY_CACHE.write() = Some(cache);
    true
}

/// Process-global future-models caches are shared across test modules
/// (models::mod tests build a Registry that reads them) — serialize every
/// accessor through one lock.
#[cfg(test)]
pub(crate) static FUTURE_MODELS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn future_models_test_lock() -> std::sync::MutexGuard<'static, ()> {
    FUTURE_MODELS_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// Reset every future-models cache static to a clean slate for tests. This
/// force-clears the in-flight slot rather than waiting out a slow refresh (which
/// may be hitting a real URL for up to 10s); the leftover thread's own release
/// then fails its ticket check and is a no-op for whoever owns the slot now.
#[cfg(test)]
pub(crate) fn reset_future_caches_for_tests() {
    #[cfg(test)]
    let _access = lock_cache_access();
    let _gate = FUTURE_REFRESH_GATE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    reset_future_caches_for_tests_unlocked();
}

/// Gate already held by the caller.
#[cfg(test)]
fn reset_future_caches_for_tests_unlocked() {
    FUTURE_MODELS_GENERATION.fetch_add(1, Ordering::AcqRel);
    FUTURE_MODELS_LAST_ATTEMPT.store(0, Ordering::Relaxed);
    FUTURE_MODELS_REFRESH_IN_FLIGHT.store(0, Ordering::Relaxed);
    *FUTURE_MODELS_MEMORY_CACHE.write() = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    // ─── parse_price_string ────────────────────────────────────────────────

    #[test]
    fn parse_price_valid() {
        let val = Some("0.00025".to_string());
        assert_eq!(parse_price_string(&val, 1.0), 250.0); // 0.00025 * 1M / 1
    }

    #[test]
    fn parse_price_with_unit() {
        let val = Some("0.001".to_string());
        assert_eq!(parse_price_string(&val, 1000.0), 1.0); // 0.001 * 1M / 1000
    }

    #[test]
    fn parse_price_none() {
        assert_eq!(parse_price_string(&None, 1.0), 0.0);
    }

    #[test]
    fn parse_price_invalid_string() {
        let val = Some("not_a_number".to_string());
        assert_eq!(parse_price_string(&val, 1.0), 0.0);
    }

    #[test]
    fn parse_price_empty_string() {
        let val = Some("".to_string());
        assert_eq!(parse_price_string(&val, 1.0), 0.0);
    }

    // ─── derive_thinking_compat ────────────────────────────────────────────

    #[test]
    fn glm_model_gets_zai_format() {
        let params: Vec<String> = vec![];
        let compat = derive_thinking_compat(&params, Some("GLM"));
        assert_eq!(
            compat.get("thinkingFormat").unwrap(),
            &serde_json::json!("zai")
        );
    }

    #[test]
    fn glm_case_insensitive() {
        let params: Vec<String> = vec![];
        let compat = derive_thinking_compat(&params, Some("glm"));
        assert_eq!(
            compat.get("thinkingFormat").unwrap(),
            &serde_json::json!("zai")
        );
    }

    #[test]
    fn qwen_model_gets_qwen_format() {
        let params: Vec<String> = vec!["enable_thinking".to_string()];
        let compat = derive_thinking_compat(&params, None);
        assert_eq!(
            compat.get("thinkingFormat").unwrap(),
            &serde_json::json!("qwen")
        );
    }

    #[test]
    fn reasoning_split_gets_split_format() {
        let params: Vec<String> = vec!["reasoning_split".to_string()];
        let compat = derive_thinking_compat(&params, None);
        assert_eq!(
            compat.get("thinkingFormat").unwrap(),
            &serde_json::json!("reasoning-split")
        );
    }

    #[test]
    fn deepseek_thinking_params_get_deepseek_format() {
        let params: Vec<String> = vec!["thinking".to_string()];
        let compat = derive_thinking_compat(&params, None);
        assert_eq!(
            compat.get("thinkingFormat").unwrap(),
            &serde_json::json!("deepseek")
        );
    }

    #[test]
    fn reasoning_effort_alone_gets_deepseek() {
        let params: Vec<String> = vec!["reasoning_effort".to_string()];
        let compat = derive_thinking_compat(&params, None);
        assert_eq!(
            compat.get("thinkingFormat").unwrap(),
            &serde_json::json!("deepseek")
        );
    }

    #[test]
    fn include_reasoning_gets_deepseek() {
        let params: Vec<String> = vec!["include_reasoning".to_string()];
        let compat = derive_thinking_compat(&params, None);
        assert_eq!(
            compat.get("thinkingFormat").unwrap(),
            &serde_json::json!("deepseek")
        );
    }

    #[test]
    fn tokenizer_no_longer_changes_wire_values_or_disables() {
        // Doubao/kimi/deepseek used to get different level maps and a
        // "thinkingRequired" flag. The catalogue now carries the exact wire
        // values, so the shape is all that is derived.
        let params: Vec<String> = vec!["reasoning".to_string(), "thinking".to_string()];
        for tokenizer in ["Doubao", "doubao", "Kimi", "DeepSeek", "anything"] {
            let compat = derive_thinking_compat(&params, Some(tokenizer));
            assert_eq!(
                compat.get("thinkingFormat").unwrap(),
                &serde_json::json!("deepseek"),
                "tokenizer {tokenizer} only affects shape"
            );
            assert!(!compat.contains_key("thinkingRequired"));
            assert!(!compat.contains_key("supportsReasoningEffort"));
            assert!(!compat.contains_key("reasoningEffortValues"));
        }
    }

    #[test]
    fn no_thinking_params_empty_compat() {
        let params: Vec<String> = vec!["temperature".to_string()];
        let compat = derive_thinking_compat(&params, None);
        assert!(!compat.contains_key("thinkingFormat"));
    }

    #[test]
    fn max_completion_tokens_sets_field() {
        let params: Vec<String> = vec!["max_completion_tokens".to_string()];
        let compat = derive_thinking_compat(&params, None);
        assert_eq!(
            compat.get("maxTokensField").unwrap(),
            &serde_json::json!("max_completion_tokens")
        );
    }

    #[test]
    fn empty_params_no_max_tokens_field() {
        let params: Vec<String> = vec![];
        let compat = derive_thinking_compat(&params, None);
        assert!(!compat.contains_key("maxTokensField"));
    }

    #[test]
    fn tool_stream_param_sets_compat_flag() {
        let params: Vec<String> = vec!["tool_stream".to_string(), "temperature".to_string()];
        let compat = derive_thinking_compat(&params, Some("GLM"));
        assert_eq!(
            compat.get("toolStream").and_then(|v| v.as_bool()),
            Some(true)
        );
    }

    #[test]
    fn no_tool_stream_param_leaves_compat_absent() {
        let params: Vec<String> = vec!["temperature".to_string()];
        let compat = derive_thinking_compat(&params, Some("GLM"));
        assert!(!compat.contains_key("toolStream"));
    }

    // ─── platform_url_from_auth (shared URL contract) ─────────────────────

    fn auth_with(future: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "future": future })
    }

    #[test]
    fn platform_url_defaults_when_absent() {
        assert_eq!(platform_url_from_auth(&serde_json::json!({})), None);
        assert_eq!(
            platform_url_from_auth(&auth_with(serde_json::json!({}))),
            None
        );
    }

    #[test]
    fn platform_url_strips_trailing_api_from_base_url() {
        // Writers store `base_url = {platform}/api`; the platform is that minus /api.
        let auth = auth_with(serde_json::json!({ "base_url": "https://future-os.cn/api" }));
        assert_eq!(
            platform_url_from_auth(&auth).as_deref(),
            Some("https://future-os.cn")
        );

        let trailing = auth_with(serde_json::json!({ "base_url": "https://future-os.cn/api/" }));
        assert_eq!(
            platform_url_from_auth(&trailing).as_deref(),
            Some("https://future-os.cn")
        );
    }

    #[test]
    fn base_url_wins_over_platform_base_url() {
        // Same precedence as the desktop (packages/rpc/proto/future.proto contract): the stored
        // `base_url` beats a stale `platform_base_url`.
        let auth = auth_with(serde_json::json!({
            "base_url": "https://future-os.cn/api",
            "platform_base_url": "https://stale.example.com",
        }));
        assert_eq!(
            platform_url_from_auth(&auth).as_deref(),
            Some("https://future-os.cn")
        );
    }

    #[test]
    fn platform_base_url_is_the_legacy_fallback() {
        let auth =
            auth_with(serde_json::json!({ "platform_base_url": "https://staging.example.com/" }));
        assert_eq!(
            platform_url_from_auth(&auth).as_deref(),
            Some("https://staging.example.com")
        );
    }

    #[test]
    fn base_url_without_api_suffix_is_used_as_platform() {
        // A bare host (no /api) is treated as the platform root verbatim.
        let auth = auth_with(serde_json::json!({ "base_url": "https://custom.example.com" }));
        assert_eq!(
            platform_url_from_auth(&auth).as_deref(),
            Some("https://custom.example.com")
        );
    }

    #[test]
    fn resolve_future_base_url_returns_default() {
        // Hermetic: an empty isolated $HOME (no auth.json) always resolves the
        // default. TestHome also holds the process-global HOME lock for the
        // test's duration, so a parallel fixture's auth.json (e.g. an http://
        // mock base_url) cannot leak in and flip the scheme assertion.
        let _home = crate::test_support::TestHome::new();
        let url = resolve_future_base_url();
        assert!(!url.is_empty());
        assert!(url.starts_with("https://"));
        assert!(url.ends_with("/api"));
    }

    // ─── convert_future_model (via public interface) ───────────────────────

    #[test]
    fn context_window_conversion_rejects_overflow_and_nonpositive_values() {
        for (value, expected) in [
            (0, 128000),
            (-1, 128000),
            (3_000_000_000_i64, 128000),
            (64_000, 64_000),
        ] {
            let entry: FutureModelEntry =
                serde_json::from_value(serde_json::json!({"id":"bounds", "context_length":value}))
                    .unwrap();
            assert_eq!(
                convert_future_model(entry, "https://example.invalid").context_window,
                expected
            );
        }
    }

    #[test]
    fn deepseek_flash_catalogue_entry_declares_image_input_for_computer_use() {
        let model = convert_future_model(
            serde_json::from_value(serde_json::json!({"id":"deepseek-flash"})).unwrap(),
            "https://example.invalid",
        );
        assert!(model.input.iter().any(|kind| kind == "image"));
        let other = convert_future_model(
            serde_json::from_value(serde_json::json!({"id":"text-only-model"})).unwrap(),
            "https://example.invalid",
        );
        assert!(!other.input.iter().any(|kind| kind == "image"));
    }

    #[test]
    fn disabled_effort_compat_is_limited_to_the_verified_access_path() {
        let mut model = convert_future_model(serde_json::from_value(serde_json::json!({"id":"deepseek-flash","supported_parameters":["reasoning_effort"],"thinking_levels":["off","high"]})).unwrap(), "https://example.invalid");
        assert_eq!(
            model.compat.get("disabledReasoningEffort"),
            Some(&serde_json::json!("none"))
        );
        model.compat.remove("disabledReasoningEffort");
        model.id = "untested-model".into();
        apply_disabled_effort_compat(&mut model);
        assert!(!model.compat.contains_key("disabledReasoningEffort"));
        model.id = "deepseek-flash".into();
        model.thinking_levels = vec!["high".into()];
        apply_disabled_effort_compat(&mut model);
        assert!(!model.compat.contains_key("disabledReasoningEffort"));
    }

    #[test]
    fn convert_model_reasoning_detection() {
        let entry = FutureModelEntry {
            id: "test-model".to_string(),
            name: Some("Test".to_string()),
            context_length: Some(128000),
            max_tokens: Some(384000),
            architecture: Some(FutureArchitecture {
                modality: Some("text+image->text".to_string()),
                tokenizer: None,
            }),
            pricing: None,
            supported_parameters: Some(vec![
                "thinking".to_string(),
                "reasoning_effort".to_string(),
            ]),
            thinking_levels: None,
            knowledge_cutoff: None,
            provider: None,
            description: None,
            description_en: None,
            recommended: None,
            hide: false,
            is_default: false,
            requires_subscription: false,
            default_thinking_level: None,
        };
        let model = convert_future_model(entry, "https://api.example.com/v1");
        assert!(model.reasoning);
        assert_eq!(model.provider, "future");
        assert_eq!(model.max_tokens, 384000);
    }

    /// A catalogue-declared starting thinking level rides the converted model
    /// and is trimmed; a blank declaration is the same as none.
    #[test]
    fn convert_model_carries_the_declared_starting_thinking_level() {
        let entry = FutureModelEntry {
            id: "kimi-k3.1-pro".to_string(),
            name: None,
            context_length: Some(1048576),
            max_tokens: Some(1048576),
            architecture: None,
            pricing: None,
            supported_parameters: Some(vec!["reasoning_effort".to_string()]),
            thinking_levels: Some(vec![
                "off".to_string(),
                "low".to_string(),
                "xhigh".to_string(),
            ]),
            knowledge_cutoff: None,
            provider: None,
            description: None,
            description_en: None,
            recommended: Some(true),
            hide: false,
            is_default: true,
            requires_subscription: false,
            default_thinking_level: Some("  xhigh  ".to_string()),
        };
        let model = convert_future_model(entry, "https://api.example.com/v1");
        assert_eq!(model.default_thinking_level.as_deref(), Some("xhigh"));

        let blank = serde_json::json!({
            "id": "plain",
            "default_thinking_level": "   ",
        });
        let entry: FutureModelEntry = serde_json::from_value(blank).unwrap();
        let model = convert_future_model(entry, "https://api.example.com/v1");
        assert_eq!(
            model.default_thinking_level, None,
            "a blank declaration is the same as none"
        );
    }

    #[test]
    fn convert_model_no_reasoning() {
        let entry = FutureModelEntry {
            id: "plain-model".to_string(),
            name: None,
            context_length: Some(64000),
            max_tokens: Some(65536),
            architecture: None,
            pricing: None,
            supported_parameters: Some(vec!["temperature".to_string()]),
            thinking_levels: None,
            knowledge_cutoff: None,
            provider: None,
            description: None,
            description_en: None,
            recommended: None,
            hide: false,
            is_default: false,
            requires_subscription: false,
            default_thinking_level: None,
        };
        let model = convert_future_model(entry, "https://api.example.com/v1");
        assert!(!model.reasoning);
        assert_eq!(model.name, "plain-model"); // falls back to id
        assert_eq!(model.max_tokens, 65536);
    }

    #[test]
    fn convert_model_gpt63_astra_declares_audio_and_video_input() {
        let entry: FutureModelEntry = serde_json::from_value(serde_json::json!({
            "id": "gpt-6.3-astra",
            "architecture": {"modality": "text+image->text"},
        }))
        .unwrap();
        let model = convert_future_model(entry, "https://api.example.com/v1");
        for kind in ["text", "image", "audio", "video"] {
            assert!(
                model.input.iter().any(|value| value == kind),
                "missing {kind} in {:?}",
                model.input
            );
        }
    }

    #[test]
    fn accepts_inline_audio_video_only_for_future_astra() {
        assert!(accepts_inline_audio_video("future", "gpt-6.3-astra"));
        assert!(accepts_inline_audio_video("future", "GPT-6.3-Astra"));
        // Same model name under another provider, or another Future model, is
        // not covered by the Astra wiring.
        assert!(!accepts_inline_audio_video("custom", "gpt-6.3-astra"));
        assert!(!accepts_inline_audio_video("future", "gemini-2.5-flash"));
    }

    #[test]
    fn convert_model_image_input() {
        let entry = FutureModelEntry {
            id: "vision".to_string(),
            name: Some("Vision".to_string()),
            context_length: None,
            max_tokens: None,
            architecture: Some(FutureArchitecture {
                modality: Some("text+image->text".to_string()),
                tokenizer: None,
            }),
            pricing: None,
            supported_parameters: None,
            thinking_levels: None,
            knowledge_cutoff: None,
            provider: None,
            description: None,
            description_en: None,
            recommended: None,
            hide: false,
            is_default: false,
            requires_subscription: false,
            default_thinking_level: None,
        };
        let model = convert_future_model(entry, "https://api.example.com/v1");
        assert!(model.input.iter().any(|i| i == "image"));
        assert_eq!(model.context_window, 128000); // default
        assert_eq!(model.max_tokens, 0); // runtime fallback applies when omitted
    }

    #[test]
    fn gpt_estimates_only_fill_missing_platform_pricing() {
        for (pricing, expected) in [
            (serde_json::Value::Null, 56.),
            (serde_json::json!({"prices":[{"input":"0"}]}), 0.),
        ] {
            let entry = serde_json::from_value(
                serde_json::json!({"id":"gpt-6.3-astra", "pricing":pricing}),
            )
            .unwrap();
            assert_eq!(
                convert_future_model(entry, "https://example.invalid")
                    .cost
                    .input,
                expected
            );
        }
    }

    #[test]
    fn convert_model_pricing() {
        let entry = FutureModelEntry {
            id: "priced".to_string(),
            name: None,
            context_length: Some(128000),
            max_tokens: Some(8192),
            architecture: None,
            pricing: Some(FuturePricing {
                currency: None,
                price_unit: Some(1),
                prices: Some(vec![FuturePriceRule {
                    input: Some("0.001".to_string()),
                    output: Some("0.002".to_string()),
                    input_cache_read: Some("0.0005".to_string()),
                    input_cache_write: None,
                    cached_input: None,
                    cache_read: None,
                    cache_write: None,
                }]),
            }),
            supported_parameters: None,
            thinking_levels: None,
            knowledge_cutoff: None,
            provider: None,
            description: None,
            description_en: None,
            recommended: None,
            hide: false,
            is_default: false,
            requires_subscription: false,
            default_thinking_level: None,
        };
        let model = convert_future_model(entry, "https://api.example.com/v1");
        assert_eq!(model.cost.input, 1000.0); // 0.001 * 1M / 1
        assert_eq!(model.cost.output, 2000.0);
        assert_eq!(model.cost.cache_read, 500.0);
        assert_eq!(model.cost.cache_write, 0.0); // None → 0
    }

    #[test]
    fn convert_model_pricing_accepts_platform_cache_field_names() {
        let entry: FutureModelEntry = serde_json::from_value(serde_json::json!({
            "id": "qwen3.8-max",
            "pricing": {
                "currency": "CREDIT",
                "price_unit": 1_000_000,
                "prices": [{
                    "input": "12",
                    "output": "36",
                    "cached_input": "1.5",
                    "cache_read": "1",
                    "cache_write": "15"
                }]
            }
        }))
        .unwrap();

        let model = convert_future_model(entry, "https://api.example.com/v1");

        // `prompt_tokens_details.cached_tokens` is passive cache usage, so the
        // matching `cached_input` rate takes precedence over explicit cache_read.
        assert_eq!(model.cost.cache_read, 1.5);
        assert_eq!(model.cost.cache_write, 15.0);
    }

    // ─── server-declared reasoning_effort vocabulary ───────────────────────

    /// Build a request body for `model` at a given thinking level. Local copy
    /// of the `request_at_level` helper from reasoning_tests.rs (private to
    /// that module) so future.rs tests exercise the same end-to-end path:
    /// `ResolvedModelTarget::from_model` → adapter `build_body`.
    fn future_request_body_at_level(model: &Model, level: &str) -> serde_json::Value {
        use std::str::FromStr;
        let mut target = crate::llm::schema::ResolvedModelTarget::from_model(
            model,
            String::new(),
            None,
            Some(16384),
        )
        .unwrap();
        target.generation.thinking_level = level.to_string();
        target.generation.thinking_budget = 8192;
        crate::llm::adapters::AdapterRegistry::default()
            .get(crate::llm::schema::ApiProtocol::from_str(&model.api).unwrap())
            .unwrap()
            .build_body(
                &target,
                &crate::llm::schema::ModelRequest {
                    model: model.id.clone(),
                    system_prompt: String::new(),
                    messages: vec![],
                    tools: vec![],
                },
            )
            .unwrap()
    }

    #[test]
    fn catalogue_thinking_levels_are_stored_verbatim_and_sent_verbatim() {
        // Doubao's catalogue now says exactly which values its endpoint
        // accepts; no tokenizer heuristic and no "can't disable" flag.
        let entry: FutureModelEntry = serde_json::from_value(serde_json::json!({
            "id": "doubao-wire",
            "supported_parameters": ["reasoning", "thinking"],
            "architecture": { "tokenizer": "Doubao" },
            "thinking_levels": ["low", "high", "max"]
        }))
        .unwrap();
        let model = convert_future_model(entry, "https://api.example.com/v1");
        assert_eq!(
            model.thinking_levels,
            vec!["low".to_string(), "high".to_string(), "max".to_string()]
        );
        assert!(!model.compat.contains_key("reasoningEffortValues"));
        assert!(!model.compat.contains_key("thinkingRequired"));

        let body = future_request_body_at_level(&model, "max");
        assert_eq!(body["reasoning_effort"], serde_json::json!("max"));
        assert_eq!(body["thinking"], serde_json::json!({"type": "enabled"}));

        // A declared "off" is the explicit disable spelling.
        let entry: FutureModelEntry = serde_json::from_value(serde_json::json!({
            "id": "toggle-wire",
            "supported_parameters": ["reasoning"],
            "thinking_levels": ["off", "high"]
        }))
        .unwrap();
        let model = convert_future_model(entry, "https://api.example.com/v1");
        let body = future_request_body_at_level(&model, "off");
        assert_eq!(body["thinking"], serde_json::json!({"type": "disabled"}));
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn absent_thinking_levels_offer_only_the_implicit_default() {
        let entry: FutureModelEntry = serde_json::from_value(serde_json::json!({
            "id": "legacy-model",
            "supported_parameters": ["reasoning"],
            "architecture": { "tokenizer": "DeepSeek" }
        }))
        .unwrap();
        let model = convert_future_model(entry, "https://api.example.com/v1");
        assert!(model.thinking_levels.is_empty());
        assert!(model.compat.contains_key("thinkingFormat"));

        // `default` sends nothing at all, not even the thinking toggle.
        let body = future_request_body_at_level(&model, "default");
        assert!(body.get("thinking").is_none());
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn catalogue_levels_are_normalized() {
        let entry: FutureModelEntry = serde_json::from_value(serde_json::json!({
            "id": "messy-levels",
            "thinking_levels": ["high", " high ", "", "default", "low", "high"]
        }))
        .unwrap();
        let model = convert_future_model(entry, "https://api.example.com/v1");
        assert_eq!(
            model.thinking_levels,
            vec!["low".to_string(), "high".to_string()],
            "catalogue order is normalized to the fixed display order"
        );
    }

    // ─── fetch/cache/refresh against a mock server ─────────────────────────

    /// HTTP server: answers up to 8 requests with a canned (status, body).
    fn mock_json_server(status: u16, body: String) -> String {
        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for _ in 0..8 {
                // Blocking accept on a live listener does not error; a parked
                // surplus iteration is harmless (test process exit reaps it).
                let (mut stream, _) = listener.accept().expect("mock server accept");
                let mut sink = [0u8; 8192];
                let _ = stream.read(&mut sink);
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                if stream.write_all(response.as_bytes()).is_err() {
                    return;
                }
                let _ = stream.flush();
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    /// Serializes tests that touch the process-global future-models statics.
    fn future_test_lock() -> std::sync::MutexGuard<'static, ()> {
        super::future_models_test_lock()
    }

    /// Serializes the single-flight gate against concurrent `Registry::new()`
    /// threads (which don't hold `future_test_lock`), for tests that reset the
    /// shared statics and then assert on them exclusively.
    fn future_refresh_gate() -> std::sync::MutexGuard<'static, ()> {
        FUTURE_REFRESH_GATE
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn reset_future_cache_state() {
        super::reset_future_caches_for_tests();
    }

    /// Owns the single-flight slot the way a running refresh does, releasing it
    /// by ticket on drop (so a failing assertion cannot leak the slot).
    struct HeldRefreshSlot(Option<u64>);

    impl Drop for HeldRefreshSlot {
        fn drop(&mut self) {
            if let Some(ticket) = self.0.take() {
                release_future_models_refresh_slot(ticket);
            }
        }
    }

    /// Take the single-flight slot for real, instead of faking the flag with a
    /// bare store: only the ticket holder can release it, so a refresh thread
    /// left running by some earlier test cannot free it underneath us.
    fn hold_refresh_slot() -> HeldRefreshSlot {
        HeldRefreshSlot(Some(
            acquire_future_models_refresh_slot().expect("slot is free after a reset"),
        ))
    }

    #[test]
    fn fetch_future_models_parses_data_and_array_forms() {
        let _guard = future_test_lock();
        let entry = r#"{"id":"future-model-1","name":"Future One","context_length":128000}"#;
        let base = mock_json_server(200, format!(r#"{{"data":[{entry}]}}"#));
        let models = fetch_future_models("k", &base)
            .expect("data form parses")
            .models;
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "future-model-1");

        let base = mock_json_server(200, format!("[{entry}]"));
        let models = fetch_future_models("k", &base)
            .expect("array form parses")
            .models;
        assert_eq!(models.len(), 1);

        // HTTP error → None.
        let base = mock_json_server(500, "{}".to_string());
        assert!(fetch_future_models("k", &base).is_none());

        // Unparseable body → None.
        let base = mock_json_server(200, "not json".to_string());
        assert!(fetch_future_models("k", &base).is_none());

        // Connection refused → None (no server listening here).
        assert!(fetch_future_models("k", "http://127.0.0.1:1").is_none());
    }

    /// The catalogue marks a model every account can see but only subscribers
    /// may call; the flag has to survive the conversion so a picker can grey the
    /// row out instead of offering a request the API must refuse. Absent (the
    /// normal case, and every non-Future provider) means callable by all.
    #[test]
    fn convert_future_model_carries_the_subscriber_only_flag() {
        let gated: FutureModelEntry =
            serde_json::from_str(r#"{"id":"future-free","requires_subscription":true}"#)
                .expect("gated entry");
        assert!(convert_future_model(gated, "https://example.invalid").requires_subscription);

        let open: FutureModelEntry =
            serde_json::from_str(r#"{"id":"deepseek-flash"}"#).expect("plain entry");
        assert!(!convert_future_model(open, "https://example.invalid").requires_subscription);
    }

    /// The default model and the global-hide flag are server data: an explicit
    /// `default: true` wins, the first recommended entry is the fallback, and a
    /// `hide: true` model reaches the catalogue marked as withdrawn.
    #[test]
    fn fetch_future_models_reads_the_platform_default_and_hide_flags() {
        let _guard = future_test_lock();
        let entries = r#"[{"id":"a-flash","recommended":true},{"id":"b-pro","recommended":true}]"#;
        let base = mock_json_server(200, format!("[{entries}]"));
        let catalog = fetch_future_models("k", &base).expect("array form parses");
        assert_eq!(catalog.default_model.as_deref(), Some("a-flash"));
        assert!(!catalog.models[0].hide);

        let entries = r#"[
            {"id":"a-flash","recommended":true},
            {"id":"b-pro","default":true},
            {"id":"retired","hide":true}
        ]"#;
        let base = mock_json_server(200, format!("[{entries}]"));
        let catalog = fetch_future_models("k", &base).expect("array form parses");
        assert_eq!(catalog.default_model.as_deref(), Some("b-pro"));
        assert!(catalog.models.iter().any(|m| m.id == "retired" && m.hide));
    }

    /// The catalogue's declared default is what the RPC layer reports as
    /// `recommendedDefault`, and it is read from the same in-memory cache the
    /// registry is built from.
    #[test]
    fn platform_default_model_id_reads_the_memory_cache() {
        let _access = lock_cache_access();
        *FUTURE_MODELS_MEMORY_CACHE.write() = Some(FutureModelsCache {
            fetched_at: 1,
            default_model: Some("kimi-k3.1-pro".into()),
            models: vec![],
        });
        assert_eq!(
            platform_default_model_id().as_deref(),
            Some("kimi-k3.1-pro")
        );
        *FUTURE_MODELS_MEMORY_CACHE.write() = None;
    }

    #[test]
    fn fetch_future_models_parses_thinking_levels_in_both_shapes() {
        let _guard = future_test_lock();
        let entry = r#"{"id":"level-wire","supported_parameters":["reasoning"],"thinking_levels":["low","high","max"]}"#;
        let expected = vec!["low".to_string(), "high".to_string(), "max".to_string()];
        // {data:[...]} wrapped form…
        let base = mock_json_server(200, format!(r#"{{"data":[{entry}]}}"#));
        let models = fetch_future_models("k", &base)
            .expect("data form parses")
            .models;
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].thinking_levels, expected);
        // …and the bare array form.
        let base = mock_json_server(200, format!("[{entry}]"));
        let models = fetch_future_models("k", &base)
            .expect("array form parses")
            .models;
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].thinking_levels, expected);
    }

    #[tokio::test]
    async fn fetch_future_models_reuses_connection_with_current_credentials() {
        use std::io::{BufRead, BufReader, Write};

        crate::test_support::ensure_fd_headroom();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            // Accept exactly one socket: both refreshes must use it, even
            // though fetch_future_models runs each request on a new thread.
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut socket = BufReader::new(socket);
            for key in ["first-key", "rotated-key"] {
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    assert_ne!(socket.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    request.push_str(&line);
                }
                assert!(request.starts_with("GET /api/v1/models HTTP/1.1\r\n"));
                assert!(request.lines().any(|line| {
                    line.split_once(':').is_some_and(|(name, value)| {
                        name.eq_ignore_ascii_case("authorization")
                            && value.trim() == format!("Bearer {key}")
                    })
                }));
                let body = r#"{"data":[{"id":"reused-model"}]}"#;
                write!(
                    socket.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });

        // Calling from a Tokio runtime also checks that the blocking client's
        // lazy initialization remains inside the dedicated fetch thread.
        let first = fetch_future_models("first-key", &format!("{base}/api"));
        let second = fetch_future_models("rotated-key", &format!("{base}/api"));
        server.join().unwrap();
        for models in [first, second] {
            let models = models
                .expect("refresh succeeds on the shared connection")
                .models;
            assert_eq!(models.len(), 1);
            assert_eq!(models[0].id, "reused-model");
        }
    }

    #[test]
    fn sync_future_models_cache_warms_disk_and_memory() {
        let _guard = future_test_lock();
        let home = crate::test_support::TestHome::new();
        reset_future_cache_state();
        let entry = r#"{"id":"sync-model","name":"Synced","context_length":64000}"#;
        let base = mock_json_server(200, format!(r#"{{"data":[{entry}]}}"#));
        // Point the future provider at the mock via auth.json baseUrl.
        let auth_path = home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            format!(r#"{{"future": {{"type": "api_key", "key": "k", "base_url": "{base}/api"}}}}"#),
        )
        .unwrap();

        let synced = sync_future_models_cache();
        assert!(synced);
        // The in-process cache now serves the model…
        let cached_ids: Vec<String> = FUTURE_MODELS_MEMORY_CACHE
            .read()
            .as_ref()
            .unwrap()
            .models
            .iter()
            .map(|m| m.id.clone())
            .collect();
        assert_eq!(cached_ids, ["sync-model"]);
        // …and the disk cache was written.
        let disk = load_future_models_cache().unwrap();
        assert_eq!(disk.models[0].id, "sync-model");
    }

    /// A background refresh that lands new models must fire the sync callback
    /// (the service's wiring rebuilds the shared registry from it), and not
    /// fire it when the fetch fails — a failing platform must not trigger
    /// pointless rebuilds. This is the seam that keeps a cold-started
    /// registry from staying empty until restart.
    #[test]
    fn background_refresh_notifies_the_sync_callback_on_success_only() {
        // Lock order: the isolated HOME before the refresh gate. Every test that
        // needs both takes them this way round — the reverse (the gate first,
        // then a HOME) deadlocks any test that holds a HOME and then goes
        // through `spawn_future_models_refresh`, which takes that gate itself.
        let home = crate::test_support::TestHome::new();
        let _gate = FUTURE_REFRESH_GATE
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        reset_future_caches_for_tests_unlocked();
        std::fs::create_dir_all(home.path().join(".future/agent")).unwrap();

        let notified = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let previous = set_future_models_sync_callback(Some({
            let notified = notified.clone();
            std::sync::Arc::new(move || {
                notified.fetch_add(1, Ordering::Relaxed);
            })
        }));
        // Restore whatever a concurrently-run service test installed; tests
        // share this process-global slot.
        let _restore = RestoreCallback(previous);

        let entry = r#"{"id":"notify-model","name":"Notify","context_length":64000}"#;
        let base = mock_json_server(200, format!(r#"{{"data":[{entry}]}}"#));
        let auth_path = home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            format!(r#"{{"future": {{"type": "api_key", "key": "k", "base_url": "{base}/api"}}}}"#),
        )
        .unwrap();

        spawn_future_models_refresh_unlocked("k", &format!("{base}/api/v1"))
            .expect("the refresh thread spawns")
            .join()
            .expect("the refresh thread completes");
        assert_eq!(
            notified.load(Ordering::Relaxed),
            1,
            "a successful fetch fires the callback once"
        );
        assert!(load_future_models_cache()
            .expect("the disk cache was written")
            .models
            .iter()
            .any(|m| m.id == "notify-model"));

        // A failing fetch (401) must not fire it again. reset unlocks the
        // refreshed state while the gate stays held (the helper takes it).
        let denied = mock_json_server(401, "{}".to_string());
        reset_future_caches_for_tests_unlocked();
        spawn_future_models_refresh_unlocked("k", &format!("{denied}/api/v1"))
            .expect("the refresh thread spawns")
            .join()
            .expect("the refresh thread completes");
        assert_eq!(
            notified.load(Ordering::Relaxed),
            1,
            "a failed fetch does not fire the callback"
        );
    }

    /// Puts the previous sync callback back when the test's override drops,
    /// so one test's teardown cannot clear another's registration.
    struct RestoreCallback(Option<std::sync::Arc<dyn Fn() + Send + Sync>>);
    impl Drop for RestoreCallback {
        fn drop(&mut self) {
            let _ = set_future_models_sync_callback(self.0.take());
        }
    }

    #[test]
    fn cache_save_and_concurrent_load_never_torn() {
        let _guard = future_test_lock();
        let home = crate::test_support::TestHome::new();
        reset_future_cache_state();
        std::fs::create_dir_all(home.path().join(".future/agent")).unwrap();

        // A large payload stretches the truncate→write window of a non-atomic
        // save, so a reader racing the writer observes torn (empty/partial)
        // files unless the save goes through tmp+rename.
        let models: Vec<Model> = (0..800)
            .map(|i| {
                convert_future_model(
                    serde_json::from_str(&format!(
                        r#"{{"id":"big-model-{i}","name":"Big {i}","context_length":64000}}"#
                    ))
                    .unwrap(),
                    "http://x/v1",
                )
            })
            .collect();
        let expected_len = models.len();

        use std::sync::atomic::{AtomicBool, Ordering};
        let first_write_done = std::sync::Arc::new(AtomicBool::new(false));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let writer = std::thread::spawn({
            let first_write_done = first_write_done.clone();
            let stop = stop.clone();
            move || {
                let mut i = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    save_future_models_cache_inner(&FutureModelsCache {
                        fetched_at: i,
                        default_model: None,
                        models: models.clone(),
                    });
                    first_write_done.store(true, Ordering::Relaxed);
                    i += 1;
                }
            }
        });

        while !first_write_done.load(Ordering::Relaxed) {
            std::hint::spin_loop();
        }
        let mut torn = 0u64;
        let mut foreign = 0u64;
        for _ in 0..500 {
            // After the first completed save, the file must always be readable
            // as a COMPLETE document. Only two shapes count as torn:
            // unreadable/unparseable, or missing entirely — what a
            // truncate→write save leaves behind. A complete document with a
            // different model count is a *neighbour's* write, not corruption:
            // `set_auth_writes_auth_json_and_reports_success` stores a real
            // `future` credential, so its `Registry::new()` starts a live
            // refresh whose thread resolves the cache path when it finishes —
            // by which time `HOME` belongs to whichever test is running now.
            match load_future_models_cache() {
                Some(cache) if cache.models.len() == expected_len => {}
                Some(_) => foreign += 1,
                None => torn += 1,
            }
        }
        stop.store(true, Ordering::Relaxed);
        writer.join().unwrap();
        assert_eq!(
            torn, 0,
            "torn/partial cache reads observed (foreign complete writes seen: {foreign})"
        );
    }

    #[test]
    fn get_future_models_with_cache_prefers_memory_then_disk() {
        let _guard = future_test_lock();
        let home = crate::test_support::TestHome::new();
        reset_future_cache_state();

        // Seed only the memory cache → returned directly.
        let mem_model = convert_future_model(
            serde_json::from_str(r#"{"id":"mem-model"}"#).unwrap(),
            "http://x/v1",
        );
        *FUTURE_MODELS_MEMORY_CACHE.write() = Some(FutureModelsCache {
            fetched_at: 1,
            default_model: None,
            models: vec![mem_model],
        });
        let models = get_future_models_with_cache("k", "http://127.0.0.1:1");
        assert_eq!(models[0].id, "mem-model");

        // Clear memory; seed only the disk cache → disk arm re-seeds memory.
        reset_future_cache_state();
        std::fs::create_dir_all(home.path().join(".future/agent")).unwrap();
        let disk_model = convert_future_model(
            serde_json::from_str(r#"{"id":"disk-model"}"#).unwrap(),
            "http://x/v1",
        );
        save_future_models_cache_inner(&FutureModelsCache {
            fetched_at: 1,
            default_model: None,
            models: vec![disk_model],
        });
        let models = get_future_models_with_cache("k", "http://127.0.0.1:1");
        assert_eq!(models[0].id, "disk-model");
        assert!(FUTURE_MODELS_MEMORY_CACHE.read().is_some());
        drop(home);
    }

    /// Regression: `get_future_models_with_cache` seeds the memory cache from
    /// the disk one and then re-reads it to move the catalog out. That pair used
    /// to sit outside the test-only `CACHE_ACCESS` lock, so a concurrent
    /// `reset_future_caches_for_tests` could clear the cache in between and the
    /// re-read panicked on `expect("memory cache seeded above")` — the panic an
    /// unrelated rpc test hit intermittently on this line.
    ///
    /// The window is genuinely narrow (two lock statements apart), so this test
    /// brackets it with a tight reader loop on one side and thousands of resets
    /// on the other rather than trying to land inside it by luck.
    #[test]
    fn cache_read_survives_a_concurrent_reset() {
        let _guard = future_test_lock();
        let home = crate::test_support::TestHome::new();
        reset_future_cache_state();
        std::fs::create_dir_all(home.path().join(".future/agent")).unwrap();
        save_future_models_cache_inner(&FutureModelsCache {
            fetched_at: 1,
            default_model: None,
            models: vec![convert_future_model(
                serde_json::from_str(r#"{"id":"race-model"}"#).unwrap(),
                "http://x/v1",
            )],
        });

        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let started = std::sync::Arc::new(AtomicBool::new(false));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let reads = std::sync::Arc::new(AtomicU64::new(0));
        let reader = std::thread::spawn({
            let started = started.clone();
            let stop = stop.clone();
            let reads = reads.clone();
            move || {
                while !stop.load(Ordering::Relaxed) {
                    // The reset loop below keeps emptying the memory cache, so
                    // every iteration walks the disk-seed → re-read arm.
                    let models = get_future_models_with_cache("k", "http://127.0.0.1:1");
                    assert_eq!(
                        models.first().map(|m| m.id.as_str()),
                        Some("race-model"),
                        "a concurrent reset must not tear the read+seed window"
                    );
                    reads.fetch_add(1, Ordering::Relaxed);
                    started.store(true, Ordering::Relaxed);
                }
            }
        });
        // Start resetting only once the reader is live, so the resets below
        // land around reads instead of racing the thread's start-up.
        while !started.load(Ordering::Relaxed) {
            std::thread::yield_now();
        }
        for _ in 0..20_000 {
            reset_future_caches_for_tests();
        }
        stop.store(true, Ordering::Relaxed);
        reader
            .join()
            .expect("the read+seed window survives a concurrent reset");
        assert!(
            reads.load(Ordering::Relaxed) > 0,
            "the reader must have walked the disk-seed arm"
        );
        drop(home);
    }

    #[test]
    fn spawn_refresh_respects_backoff_window() {
        let _guard = future_test_lock();
        let _gate = future_refresh_gate();
        reset_future_caches_for_tests_unlocked();
        // First call spawns a refresh thread (fetch to a dead port fails fast).
        let handle = spawn_future_models_refresh_unlocked("k", "http://127.0.0.1:1")
            .expect("first refresh spawns");
        // The attempt timestamp is now fresh — an immediate second call hits
        // the backoff window and returns without spawning.
        assert!(
            spawn_future_models_refresh_unlocked("k", "http://127.0.0.1:1").is_none(),
            "second call must be blocked by the backoff window"
        );
        assert!(FUTURE_MODELS_LAST_ATTEMPT.load(Ordering::Relaxed) > 0);
        // Join the refresh thread deterministically, then assert the slot cleared.
        handle.join().unwrap();
        assert_eq!(FUTURE_MODELS_REFRESH_IN_FLIGHT.load(Ordering::Relaxed), 0);
    }

    /// The picker-facing entry point: it reads the credential and starts the
    /// same backoff-guarded refresh `Registry::new()` uses, answering at once
    /// (the picker must not wait on the platform), and declines — rather than
    /// failing — when there is no Future credential.
    #[test]
    fn a_refresh_request_needs_a_future_credential_and_never_waits() {
        // Lock order matches the rest of this module: the cache test lock, then
        // the isolated HOME, then the refresh gate (see
        // `background_refresh_notifies_the_sync_callback_on_success_only`).
        // Holding the gate keeps every other test's `Registry::new()` from
        // stamping the shared backoff statics inside this test's assertions.
        let _guard = future_test_lock();
        let home = crate::test_support::TestHome::new();
        let _gate = future_refresh_gate();
        reset_future_caches_for_tests_unlocked();

        // Nothing configured yet: no fetch is possible, and that is a no-op.
        assert!(!request_future_models_refresh());
        assert_eq!(FUTURE_MODELS_LAST_ATTEMPT.load(Ordering::Relaxed), 0);

        let auth_path = home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            r#"{"future": {"type": "api_key", "key": "k", "base_url": "http://127.0.0.1:1/api"}}"#,
        )
        .unwrap();

        assert!(
            request_future_models_refresh(),
            "a Future credential starts the background fetch"
        );
        // The attempt was stamped before returning, so opening a picker again
        // inside the backoff window asks for nothing instead of a second
        // platform call.
        assert!(!request_future_models_refresh());
        assert!(FUTURE_MODELS_LAST_ATTEMPT.load(Ordering::Relaxed) > 0);
    }

    /// Wait until the background refresh the request path started releases its
    /// single-flight slot.
    ///
    /// The request path answers before the fetch completes and keeps no thread
    /// handle, so the slot is the only completion signal available to a test.
    /// Poll it against a wall-clock deadline rather than a fixed iteration
    /// count: the spawned thread has to be scheduled first (it hands the
    /// request to a second thread and joins it) and its first fetch builds the
    /// process-wide blocking HTTP client, so on a cold or contended runner — a
    /// Windows CI box running the whole lib suite in parallel — seconds can
    /// pass before the connection to the dead port is even attempted. A counter
    /// cannot express "long enough", because how much wall time one iteration
    /// takes differs per platform and with the host's timer resolution. The
    /// fetch's own request timeout is 10s, so 30s covers that plus scheduling
    /// and first-touch setup; the happy path returns as soon as the slot clears
    /// and pays none of it.
    fn wait_for_background_refresh_to_finish(context: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while FUTURE_MODELS_REFRESH_IN_FLIGHT.load(Ordering::Relaxed) != 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "{context} did not finish within 30s: the background thread still holds the single-flight slot"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// A maintenance tick uses the real credential-resolved refresh path and
    /// its existing backoff. The injected timestamp makes the 30-second window
    /// deterministic; the dead localhost port keeps each spawned fetch local
    /// and short-lived.
    #[test]
    fn maintenance_tick_uses_real_refresh_backoff() {
        let _guard = future_test_lock();
        let home = crate::test_support::TestHome::new();
        let _gate = future_refresh_gate();
        reset_future_caches_for_tests_unlocked();
        let auth_path = home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            r#"{"future": {"type": "api_key", "key": "k", "base_url": "http://127.0.0.1:1/api"}}"#,
        )
        .unwrap();

        let first_tick = 1_800_000_000;
        assert!(request_future_models_refresh_at(first_tick));
        assert_eq!(
            FUTURE_MODELS_LAST_ATTEMPT.load(Ordering::Relaxed),
            first_tick
        );
        assert!(
            !request_future_models_refresh_at(first_tick + 29),
            "a maintenance tick inside the same window must not fetch again"
        );
        assert_eq!(
            FUTURE_MODELS_LAST_ATTEMPT.load(Ordering::Relaxed),
            first_tick
        );
        wait_for_background_refresh_to_finish("maintenance refresh");

        assert!(
            request_future_models_refresh_at(first_tick + 30),
            "the first tick at or after the backoff boundary may refresh"
        );
        assert_eq!(
            FUTURE_MODELS_LAST_ATTEMPT.load(Ordering::Relaxed),
            first_tick + 30
        );
        wait_for_background_refresh_to_finish("maintenance refresh");
    }

    #[test]
    fn maintenance_cycle_publishes_mock_catalogue_and_advances_fetched_at() {
        let _guard = future_test_lock();
        let home = crate::test_support::TestHome::new();
        let _gate = future_refresh_gate();
        reset_future_caches_for_tests_unlocked();
        let old = FutureModelsCache {
            fetched_at: 1,
            default_model: None,
            models: vec![Model {
                id: "old-model".into(),
                provider: "future".into(),
                ..Default::default()
            }],
        };
        save_future_models_cache_inner(&old);
        *FUTURE_MODELS_MEMORY_CACHE.write() = Some(old);

        let base = mock_json_server(
            200,
            r#"{"data":[{"id":"deepseek-flash","name":"Corrected Flash","context_length":262144,"max_tokens":32768}]}"#.to_string(),
        );
        let auth_path = home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            format!(r#"{{"future":{{"type":"api_key","key":"k","base_url":"{base}/api"}}}}"#),
        )
        .unwrap();

        assert!(request_future_models_refresh_at(1_800_000_000));
        wait_for_background_refresh_to_finish("maintenance cycle refresh");
        assert_eq!(FUTURE_MODELS_REFRESH_IN_FLIGHT.load(Ordering::Relaxed), 0);
        let (fetched_at, models) = {
            let guard = FUTURE_MODELS_MEMORY_CACHE.read();
            let cache = guard.as_ref().unwrap();
            (cache.fetched_at, cache.models.clone())
        };
        assert!(fetched_at > 1, "the maintenance fetch must advance time");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "deepseek-flash");
        assert_eq!(models[0].context_window, 262_144);
        assert_eq!(models[0].max_tokens, 32_768);
        assert_eq!(
            future_catalogue_fetched_at(),
            Some(fetched_at),
            "the JSON surface reads this same successful fetch"
        );
    }

    #[test]
    fn refresh_bails_when_already_in_flight() {
        let _guard = future_test_lock();
        let _gate = future_refresh_gate();
        reset_future_caches_for_tests_unlocked();
        let held = hold_refresh_slot();
        assert!(
            spawn_future_models_refresh_unlocked("k", "http://127.0.0.1:1").is_none(),
            "already-in-flight must bail"
        );
        // Bailed at the single-flight gate: no new attempt was stamped.
        assert_eq!(FUTURE_MODELS_LAST_ATTEMPT.load(Ordering::Relaxed), 0);
        drop(held);
        assert_eq!(FUTURE_MODELS_REFRESH_IN_FLIGHT.load(Ordering::Relaxed), 0);
    }

    /// A refresh thread that outlives the test reset must not free the slot a
    /// later owner took. This used to be a bare `store(false)` in the refresh
    /// thread, which let a leftover thread from any earlier test hand
    /// `spawn_future_models_refresh_unlocked` a free slot between another test's
    /// acquire and its assertion.
    #[test]
    fn stale_refresh_owner_cannot_free_a_newer_slot() {
        let _guard = future_test_lock();
        let _gate = future_refresh_gate();
        reset_future_caches_for_tests_unlocked();
        // A refresh that is still fetching when the reset below arrives.
        let stale_ticket = acquire_future_models_refresh_slot().expect("slot is free");
        reset_future_caches_for_tests_unlocked();
        let held = hold_refresh_slot();
        // The stale thread finishes and releases its own ticket: no-op here.
        release_future_models_refresh_slot(stale_ticket);
        assert!(
            spawn_future_models_refresh_unlocked("k", "http://127.0.0.1:1").is_none(),
            "a stale owner's release must not free the current slot"
        );
        drop(held);
        reset_future_caches_for_tests_unlocked();
    }

    #[test]
    fn refresh_recovers_from_closure_panics() {
        let _guard = future_test_lock();
        let _gate = future_refresh_gate();
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .finish(),
        );
        for payload_kind in [1usize, 2, 3] {
            reset_future_caches_for_tests_unlocked();
            REFRESH_TEST_PANIC.store(payload_kind, Ordering::Relaxed);
            let handle = spawn_future_models_refresh_unlocked("k", "http://127.0.0.1:1")
                .expect("refresh spawns");
            // The panic is caught and the single-flight slot released.
            handle.join().unwrap();
            assert_eq!(
                FUTURE_MODELS_REFRESH_IN_FLIGHT.load(Ordering::Relaxed),
                0,
                "panic must not wedge the in-flight slot"
            );
        }
    }

    /// A temp file is evidence that a cache write or its rename did not finish,
    /// so the sweep is deliberately narrow. Another process's file goes only once
    /// it is an hour old; this process's own temp never goes, because a save in
    /// this very process may be between its write and its rename right now.
    #[test]
    fn sweep_removes_only_other_processes_old_temps() {
        let _guard = future_test_lock();
        let _home = crate::test_support::TestHome::new();
        let dir = std::path::Path::new(&super::future_models_cache_path())
            .parent()
            .expect("cache directory")
            .to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();

        fn write_with_age(path: &std::path::Path, age: std::time::Duration) {
            std::fs::write(path, "{}").unwrap();
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(std::time::SystemTime::now() - age)
                .unwrap();
        }

        let me = std::process::id();
        let other = me.wrapping_add(1);
        let old = std::time::Duration::from_secs(2 * 60 * 60);
        let fresh = std::time::Duration::from_secs(60);

        // Names use the writer's own shape: `.future-models-cache.tmp-<pid>-<seq>`.
        let stale = dir.join(format!(".future-models-cache.tmp-{other}-0"));
        let own = dir.join(format!(".future-models-cache.tmp-{me}-0"));
        let live = dir.join(format!(".future-models-cache.tmp-{other}-7"));
        let unparseable = dir.join(".future-models-cache.tmp-notapid-0");
        let cache = dir.join(".future-models-cache.json");

        write_with_age(&stale, old);
        write_with_age(&own, old);
        write_with_age(&live, fresh);
        write_with_age(&unparseable, old);
        std::fs::write(&cache, "{\"fetched_at\":0,\"models\":[]}").unwrap();

        assert_eq!(super::sweep_stale_cache_temps(), 1, "only the stale one");

        assert!(!stale.exists(), "an hour-old temp of a dead writer goes");
        assert!(own.exists(), "this process's own temp is never swept");
        assert!(live.exists(), "a fresh temp is not adopted yet");
        assert!(unparseable.exists(), "an unprovable name is left alone");
        assert!(cache.exists(), "the cache itself is not a temp");
    }

    #[test]
    fn cache_path_falls_back_to_tmp_without_home() {
        // Joined with the platform separator, so the expectation is built the
        // same way instead of hard-coding POSIX separators.
        let tail = std::path::Path::new(".future/agent/.future-models-cache.json");
        assert_eq!(
            future_models_cache_path_in(None),
            std::env::temp_dir()
                .join(tail)
                .to_string_lossy()
                .into_owned()
        );
        // A resolved FutureOS home (the `~/.future` root itself, which is what
        // `FUTURE_HOME` redirects) holds the cache directly.
        assert_eq!(
            future_models_cache_path_in(Some(std::path::PathBuf::from("/home/x/.future"))),
            std::path::Path::new("/home/x/.future")
                .join("agent/.future-models-cache.json")
                .to_string_lossy()
                .into_owned()
        );
    }

    #[test]
    fn fetch_returns_none_for_unexpected_json_shape() {
        let _guard = future_test_lock();
        // Valid JSON, but neither the {data:[...]} form nor the array form.
        let base = mock_json_server(200, "42".to_string());
        assert!(fetch_future_models("k", &base).is_none());
    }

    #[test]
    fn get_models_with_cache_cold_start_returns_empty() {
        let _guard = future_test_lock();
        let _home = crate::test_support::TestHome::new();
        reset_future_cache_state();
        // No memory cache, no disk cache, refresh target unreachable → the
        // first-login path returns an empty catalog immediately.
        let models = get_future_models_with_cache("k", "http://127.0.0.1:1");
        assert!(models.is_empty());
    }

    #[test]
    fn sync_cache_returns_false_when_fetch_fails() {
        let _guard = future_test_lock();
        let home = crate::test_support::TestHome::new();
        reset_future_cache_state();
        let auth_path = home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            r#"{"future": {"type": "api_key", "key": "k", "base_url": "http://127.0.0.1:1/api"}}"#,
        )
        .unwrap();
        assert!(!sync_future_models_cache());
    }

    #[test]
    fn save_cache_inner_ignores_write_failure() {
        let _guard = future_test_lock();
        let home = crate::test_support::TestHome::new();
        reset_future_cache_state();
        // Make the cache's parent directory a plain file so both the
        // create_dir_all and the temp write fail (no panic; rename skipped).
        let agent_dir = home.path().join(".future/agent");
        std::fs::create_dir_all(home.path().join(".future")).unwrap();
        std::fs::write(&agent_dir, "not a dir").unwrap();
        save_future_models_cache_inner(&FutureModelsCache {
            fetched_at: 1,
            default_model: None,
            models: vec![],
        });
    }

    /// The platform catalogue lists `off` for `glm-5.3`, but the access path
    /// rejects a disabled thinking toggle with HTTP 400. The conversion must
    /// record that fact so no client offers the level.
    #[test]
    fn conversion_marks_an_always_thinking_platform_model() {
        for id in ["glm-5.3", "glm-5.3-flash"] {
            let model = convert_future_model(
            serde_json::from_str(
                &format!(r#"{{"id":"{id}","supported_parameters":["thinking_budget"],"thinking_levels":["off","low","medium","high","max"]}}"#),
            )
            .unwrap(),
            "https://future-os.cn/api",
        );
            assert!(model.always_thinking());
            assert_eq!(
                model.allowed_thinking_levels(),
                vec!["default", "low", "medium", "high", "max"]
            );
        }
        let ordinary = convert_future_model(
            serde_json::from_str(r#"{"id":"kimi-k3","thinking_levels":["off","low","high"]}"#)
                .unwrap(),
            "https://future-os.cn/api",
        );
        assert!(!ordinary.always_thinking());
        assert!(ordinary
            .allowed_thinking_levels()
            .iter()
            .any(|l| l == "off"));
    }

    /// A cache written before the mark existed still advertises `off`; reading
    /// it must apply the declaration instead of waiting for a network refresh.
    #[test]
    fn a_cache_written_before_the_mark_is_corrected_on_read() {
        let _guard = future_test_lock();
        let home = crate::test_support::TestHome::new();
        reset_future_cache_state();
        std::fs::create_dir_all(home.path().join(".future/agent")).unwrap();

        let mut stale = convert_future_model(
            serde_json::from_str(r#"{"id":"glm-5.3","thinking_levels":["off","low","high"]}"#)
                .unwrap(),
            "https://future-os.cn/api",
        );
        // Reproduce the pre-change record: no `alwaysThinking` key at all.
        stale
            .compat
            .remove(super::super::ALWAYS_THINKING_COMPAT_KEY);
        save_future_models_cache_inner(&FutureModelsCache {
            fetched_at: 1,
            default_model: None,
            models: vec![stale],
        });

        let cache = load_future_models_cache().expect("disk cache");
        let model = &cache.models[0];
        assert!(model.always_thinking());
        assert!(!model.allowed_thinking_levels().iter().any(|l| l == "off"));
        drop(home);
    }
}
