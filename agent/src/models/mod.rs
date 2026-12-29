//! Model registry — mirrors Go internal/modelregistry/
//!
//! Handles model catalog (built-in + user-provided) and model resolution.
//! The Future platform catalog (fetch/cache/convert) lives in `future.rs`.

use crate::llm::{agy, codex, opencode};
use serde::{Deserialize, Serialize};

pub mod builtin;
mod cli_catalog;
pub(crate) use cli_catalog::probe_adapters;
pub use cli_catalog::CliCatalog;
mod future;
pub(crate) mod gpt;
#[cfg(test)]
mod reasoning_tests;
pub use future::set_future_models_sync_callback;
pub(crate) use future::{
    accepts_inline_audio_video, cached_model_count, display_base_url_from_auth,
    future_catalogue_fetched_at, sweep_stale_cache_temps,
};
use future::{
    derive_thinking_compat, get_future_models_with_cache,
    request_future_models_refresh as request_future_models_refresh_inner, resolve_future_base_url,
    sync_future_models_cache as sync_future_models_cache_inner,
};
use std::collections::HashMap;

pub(crate) use future_rpc::cli_adapter::CliAdapter;

/// Agent-side transport details for the shared adapter command contract.
pub(crate) trait CliAdapterExt: Sized {
    const ALL: [Self; 3];
    fn provider(self) -> &'static str;
    fn endpoint(self) -> &'static str;
    fn for_provider(provider: &str) -> Option<Self>;
    fn for_reference(id: &str) -> Option<Self>;
    async fn discover(self) -> (codex::Status, Vec<Model>);
}

impl CliAdapterExt for CliAdapter {
    const ALL: [Self; 3] = [Self::Codex, Self::OpenCode, Self::Agy];

    fn provider(self) -> &'static str {
        match self {
            Self::Codex => codex::PROVIDER,
            Self::OpenCode => opencode::PROVIDER,
            Self::Agy => agy::PROVIDER,
        }
    }

    fn endpoint(self) -> &'static str {
        match self {
            Self::Codex => codex::ENDPOINT,
            Self::OpenCode => opencode::ENDPOINT,
            Self::Agy => agy::ENDPOINT,
        }
    }

    fn for_provider(provider: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.provider() == provider)
    }

    fn for_reference(id: &str) -> Option<Self> {
        Self::for_provider(id.split_once('/')?.0)
    }

    async fn discover(self) -> (codex::Status, Vec<Model>) {
        match self {
            Self::Codex => codex::discover().await,
            Self::OpenCode => opencode::discover().await,
            Self::Agy => agy::discover().await,
        }
    }
}

/// Local Codex thread settings, retained separately from the usable token budget.
#[derive(Debug, Clone, Copy, Default)]
pub struct CodexWindow {
    pub(crate) raw: i32,
    pub(crate) percent: i32,
    pub(crate) explicit: bool,
}

/// Model represents a single model in the catalog.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub provider: String,
    #[serde(rename = "API")]
    pub api: String,
    #[serde(rename = "BaseURL", default)]
    pub base_url: String,
    #[serde(rename = "APIKey", default)]
    pub api_key: String,
    /// Do not verify the TLS certificate chain or host name for this model's
    /// endpoint. Set per provider in `models.json` (`skipTlsVerify`) for a
    /// self-hosted gateway whose certificate is self-signed or issued by a
    /// private CA: TLS still encrypts the connection, it just no longer proves
    /// who is on the other end. Never reaches the wire — see
    /// [`crate::llm::Client`], which builds the HTTP client from it.
    #[serde(rename = "SkipTLSVerify", default)]
    pub skip_tls_verify: bool,
    pub reasoning: bool,
    #[serde(default)]
    pub input: Vec<String>,
    #[serde(default)]
    pub output: Vec<String>,
    #[serde(rename = "ContextWindow")]
    pub context_window: i32,
    #[serde(skip)]
    pub codex_window: CodexWindow,
    /// Independent limits from a CLI catalogue, not the user's generation
    /// preference or the output space reserved during compaction.
    #[serde(skip)]
    pub declared_input_limit: Option<u64>,
    #[serde(skip)]
    pub declared_output_limit: Option<i32>,
    #[serde(skip)]
    pub supports_image_detail_original: bool,
    #[serde(rename = "MaxTokens", default)]
    pub max_tokens: i32,
    #[serde(rename = "Cost", default)]
    pub cost: Cost,
    /// Explicit overrides (including zero) are final rates, not OpenAI list prices.
    #[serde(skip)]
    pub custom_rates: [bool; 4],
    #[serde(rename = "Compat", default)]
    pub compat: HashMap<String, serde_json::Value>,
    /// The thinking levels this model accepts, in display order. Each entry is
    /// a wire value sent verbatim; `default` is implicit (always first, never
    /// stored) and means "send no thinking/effort parameter". Empty means the
    /// model offers only the implicit `default`.
    ///
    /// Sources: `models.json` (model list overriding the provider list), the
    /// Future catalogue's `thinking_levels`, and the built-in catalog.
    #[serde(rename = "ThinkingLevels", default)]
    pub thinking_levels: Vec<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// If true, the model is hidden from model lists but still callable.
    #[serde(default)]
    pub hide: bool,
    /// Human-readable description from the Future platform catalog
    /// (e.g. "经济实用版，日常编程和对话任务够用且实惠"). Built-in / user models
    /// leave this as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// English counterpart of `description` from the Future platform catalog
    /// (e.g. "Budget-friendly edition, solid for daily coding and chat"). The GUI
    /// shows this when the UI language is not Chinese. Built-in / user models
    /// leave this as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description_en: Option<String>,
    /// Whether the Future platform flags this model as recommended. Defaults to
    /// `false` for built-in / user models and for catalog entries that omit it.
    #[serde(default)]
    pub recommended: bool,
    /// The Future platform lists this model for everyone but only accounts with
    /// a live token-plan subscription may call it. Clients use the flag to grey
    /// the row out with a reason instead of offering a request that must fail;
    /// the agent itself still sends the call (the API is the authority).
    #[serde(default)]
    pub requires_subscription: bool,
    /// The thinking level a conversation starts at on this model, when the
    /// Future catalogue names one (`xhigh` on kimi-k3.1-pro). Clients clamp it
    /// to `thinking_levels`; absent keeps the implicit `default`, which sends
    /// no thinking parameter at all. Built-in / user models leave this `None`.
    #[serde(
        rename = "DefaultThinkingLevel",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub default_thinking_level: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Cost {
    #[serde(rename = "Input", default)]
    pub input: f64,
    #[serde(rename = "Output", default)]
    pub output: f64,
    #[serde(rename = "CacheRead", default)]
    pub cache_read: f64,
    #[serde(rename = "CacheWrite", default)]
    pub cache_write: f64,
}

impl Cost {
    /// Per-category amounts (in yuan) for one request's token usage, in the order
    /// input / output / cache read / cache write. Prices are per 1M tokens.
    ///
    /// `prompt_tokens` already includes the cached subset, so the non-cached
    /// remainder is billed at the input rate and the cached tokens at their own
    /// (usually cheaper or zero) rate — billing both would double-count cached
    /// input. This is the single definition of that rule: [`Cost::estimate`] sums
    /// it, and the session's accumulated split charges it.
    pub fn parts(
        &self,
        prompt_tokens: i64,
        completion_tokens: i64,
        cache_read_tokens: i64,
        cache_write_tokens: i64,
    ) -> [f64; 4] {
        let prompt = prompt_tokens.max(0) as f64;
        let completion = completion_tokens.max(0) as f64;
        let cache_read = cache_read_tokens.max(0) as f64;
        let cache_write = cache_write_tokens.max(0) as f64;
        let uncached_input = (prompt - cache_read - cache_write).max(0.0);
        [
            (uncached_input / 1_000_000.0) * self.input,
            (completion / 1_000_000.0) * self.output,
            (cache_read / 1_000_000.0) * self.cache_read,
            (cache_write / 1_000_000.0) * self.cache_write,
        ]
    }

    /// Estimate the cost (in yuan) of a request's token usage.
    pub fn estimate(
        &self,
        prompt_tokens: i64,
        completion_tokens: i64,
        cache_read_tokens: i64,
        cache_write_tokens: i64,
    ) -> f64 {
        self.parts(
            prompt_tokens,
            completion_tokens,
            cache_read_tokens,
            cache_write_tokens,
        )
        .iter()
        .sum()
    }
}

/// The share of a prompt that the provider served from its cache, `0.0..=1.0`.
///
/// The single definition of this ratio, for the same reason [`Cost::parts`] is
/// the single definition of the split: `prompt_tokens` already *includes* the
/// cached subset (that is what makes `prompt - cache_read - cache_write` the
/// uncached remainder above), so the rate is `cache_read / prompt` and never
/// `cache_read / (prompt + cache_read)`. Dividing by the sum halves a perfect
/// cache hit into "50%" and was the reading that made a 99.8%-cached session
/// look like a 44% one.
///
/// `None` when the provider reported no prompt tokens at all: a session with no
/// recorded request has no hit rate, which is different from a 0% one.
pub fn cache_hit_rate(prompt_tokens: i64, cache_read_tokens: i64) -> Option<f64> {
    if prompt_tokens <= 0 {
        return None;
    }
    let cached = cache_read_tokens.clamp(0, prompt_tokens);
    Some(cached as f64 / prompt_tokens as f64)
}

/// Compat key marking a model that always reasons and cannot be told to stop.
///
/// A marked model answers any request that disables the thinking toggle with
/// `HTTP 400 …该模型始终思考，不支持关闭思考；请使用 low、high 或 max`, so `off`
/// is never offered for it — even when the catalogue's level list still
/// contains it.
pub const ALWAYS_THINKING_COMPAT_KEY: &str = "alwaysThinking";
/// The wire value that asks a model to stop reasoning.
const OFF_THINKING_LEVEL: &str = "off";

impl Model {
    fn is_codex(&self) -> bool {
        self.provider == codex::PROVIDER && self.base_url == codex::ENDPOINT
    }

    fn is_cli(&self) -> bool {
        CliAdapter::for_provider(&self.provider).is_some_and(|a| self.base_url == a.endpoint())
    }

    pub(crate) fn matches_reference(&self, id: &str) -> bool {
        matches_qualified_id(&self.provider, &self.id, id)
            || (self.provider == agy::PROVIDER
                && self.base_url == agy::ENDPOINT
                && agy::legacy_variant_level(id, &self.id).is_some())
            || (self.id == id && CliAdapter::for_reference(id).is_none())
    }

    /// Apply transport gates once for the catalog, history, and request builder.
    pub(crate) fn input_modalities(&self) -> crate::types::InputModalities {
        let mut media = crate::types::InputModalities::from_inputs(&self.input);
        if !accepts_inline_audio_video(&self.provider, &self.id)
            && !(self.provider == agy::PROVIDER && self.base_url == agy::ENDPOINT)
        {
            media.audio &= self.is_codex();
            media.video = false;
        }
        media.original_image =
            media.image && self.is_codex() && self.supports_image_detail_original;
        media
    }

    /// Whether this model always reasons (see [`ALWAYS_THINKING_COMPAT_KEY`]).
    pub fn always_thinking(&self) -> bool {
        self.compat
            .get(ALWAYS_THINKING_COMPAT_KEY)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }

    /// The levels clients offer for this model, in display order: the implicit
    /// `default` first, then the configured wire values.
    pub fn allowed_thinking_levels(&self) -> Vec<String> {
        let always_thinking = self.always_thinking();
        let mut levels = Vec::with_capacity(self.thinking_levels.len() + 1);
        levels.push(crate::llm::schema::DEFAULT_THINKING_LEVEL.to_string());
        levels.extend(
            self.thinking_levels
                .iter()
                .filter(|level| !(always_thinking && level.as_str() == OFF_THINKING_LEVEL))
                .cloned(),
        );
        levels
    }

    /// The ring the cycle command walks. It is the same list clients offer:
    /// `default` first, then the declared wire values.
    pub fn cycling_thinking_levels(&self) -> Vec<String> {
        self.allowed_thinking_levels()
    }

    /// Whether the model offers any level beyond `default`/`off`.
    ///
    /// Only used for protocol capability decisions (e.g. whether to request
    /// encrypted reasoning) — never for whether a level is offered, which the
    /// list itself answers.
    pub fn has_thinking_levels(&self) -> bool {
        self.thinking_levels.iter().any(|level| level != "off")
    }

    /// Clamp a stored/requested level onto this model's list. `default` is
    /// always allowed; anything the model does not offer becomes `default`.
    ///
    /// Replacement, not rejection: a level saved before the vocabulary narrowed
    /// (or saved for another model) must still run, so an unoffered level is
    /// downgraded here and recorded once instead of failing the request.
    pub fn clamp_thinking_level(&self, level: &str) -> String {
        let clamped =
            crate::llm::schema::clamp_thinking_level(level, &self.allowed_thinking_levels());
        let requested = level.trim();
        if !requested.is_empty() && clamped != requested {
            tracing::info!(
                provider = %self.provider,
                model = %self.id,
                %requested,
                %clamped,
                always_thinking = self.always_thinking(),
                "thinking level is not available for this model; continuing at a supported level"
            );
        }
        clamped
    }
}

/// Coverage is independent per unit: a reported zero is a measurement, not
/// permission to substitute a price. Stored atomically with the category split.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionAmounts {
    pub provider_credits: Option<f64>,
    pub estimated_cost_cny: Option<f64>,
    /// Two denominations of the same estimate, never added together.
    pub estimated_cost_usd: Option<f64>,
    /// Only OpenCode requests participate. None in both fields means not used.
    pub open_code_cost_usd: Option<f64>,
    pub open_code_partial: Option<bool>,
    pub credits_partial: bool,
    pub estimate_partial: bool,
}

/// A session's spend, split by token category and accumulated one request at a
/// time — each request priced with the rates of the model that served it.
///
/// Deriving the split from the session's token totals and its *current* model
/// would re-price everything a session ever spent at the last model's rates,
/// which is wrong as soon as one conversation switches models (a cheap model's
/// tokens billed at an expensive one's rates, or the reverse). The total is
/// accumulated per request for the same reason.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CostSplit {
    #[serde(default)]
    pub input: f64,
    #[serde(default)]
    pub output: f64,
    #[serde(default)]
    pub cache_read: f64,
    #[serde(default)]
    pub cache_write: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amounts: Option<SessionAmounts>,
}

impl CostSplit {
    /// Pre-coverage snapshots can prove an estimate, never a credit charge.
    pub fn reported(&self) -> SessionAmounts {
        let mut amounts = self.amounts.unwrap_or_else(|| {
            let known = !self.is_unset();
            SessionAmounts {
                estimated_cost_cny: known
                    .then_some(self.input + self.output + self.cache_read + self.cache_write),
                credits_partial: known,
                estimate_partial: known,
                ..Default::default()
            }
        });
        // Pre-USD snapshots used the same fixed conversion. Only convert the
        // explicit API estimate, never the old mixed total or provider credits.
        amounts.estimated_cost_usd = amounts.estimated_cost_cny.map(|n| n / gpt::CNY_PER_USD);
        amounts
    }

    pub(crate) fn record_request(&mut self, parts: [f64; 4], priced: bool, credits: Option<f64>) {
        let mut amounts = self.reported();
        if let Some(credits) = credits {
            *amounts.provider_credits.get_or_insert(0.) += credits;
        } else {
            amounts.credits_partial = true;
        }
        if priced {
            self.add(parts);
            let estimate = self.input + self.output + self.cache_read + self.cache_write;
            amounts.estimated_cost_cny = Some(estimate);
            amounts.estimated_cost_usd = Some(estimate / gpt::CNY_PER_USD);
        } else {
            amounts.estimate_partial = true;
        }
        self.amounts = Some(amounts);
    }

    pub fn add(&mut self, parts: [f64; 4]) {
        self.input += parts[0];
        self.output += parts[1];
        self.cache_read += parts[2];
        self.cache_write += parts[3];
    }

    /// True when nothing has been priced yet — an agent too old to have
    /// accumulated a split, or a session whose models have no prices on file.
    pub fn is_unset(&self) -> bool {
        self.input == 0.0 && self.output == 0.0 && self.cache_read == 0.0 && self.cache_write == 0.0
    }
}

/// Catalog summary of one built-in provider: how many models it has and its
/// catalog base URL (no `models.json` overrides applied — clients merge those
/// themselves, and need the raw catalog URL to detect placeholder URLs), plus
/// the provider's human-readable display name. Serialized into the `list_models`
/// response when the client sets `include_builtin_providers`, so clients can
/// fetch the catalog at runtime instead of compiling it in. The agent is the
/// single source of truth for these display names — clients render `name`
/// verbatim rather than maintaining their own id→name maps.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinProviderSummary {
    pub name: String,
    pub model_count: usize,
    pub base_url: String,
}

/// Human-readable display name for a provider id. Curated brand casings for the
/// well-known providers; a title-case fallback for everything else. This is the
/// single source of truth for provider display names (the GUI renders the
/// `name` it receives over RPC rather than hard-coding its own map).
pub fn provider_display_name(id: &str) -> String {
    match id {
        "amazon-bedrock" => "Amazon Bedrock".to_string(),
        "anthropic" => "Anthropic".to_string(),
        "azure-openai-responses" => "Azure OpenAI Responses".to_string(),
        "cerebras" => "Cerebras".to_string(),
        "cloudflare-workers-ai" => "Cloudflare Workers AI".to_string(),
        "deepseek" => "DeepSeek".to_string(),
        "github-copilot" => "GitHub Copilot".to_string(),
        "google" => "Google".to_string(),
        "google-vertex" => "Google Vertex".to_string(),
        "groq" => "Groq".to_string(),
        "huggingface" => "Hugging Face".to_string(),
        "kimi-coding" => "Kimi Coding".to_string(),
        "minimax" => "MiniMax".to_string(),
        "minimax-cn" => "MiniMax CN".to_string(),
        "mistral" => "Mistral".to_string(),
        "moonshotai" => "Moonshot AI".to_string(),
        "moonshotai-cn" => "Moonshot AI CN".to_string(),
        "openai" => "OpenAI".to_string(),
        "openai-codex" => "OpenAI Codex".to_string(),
        "opencode" => "opencode".to_string(),
        "opencode-go" => "opencode Go".to_string(),
        "openrouter" => "OpenRouter".to_string(),
        "vercel-ai-gateway" => "Vercel AI Gateway".to_string(),
        "xai" => "xAI".to_string(),
        "xiaomi" => "Xiaomi".to_string(),
        "xiaomi-token-plan-ams" => "Xiaomi Token Plan AMS".to_string(),
        "xiaomi-token-plan-cn" => "Xiaomi Token Plan CN".to_string(),
        "xiaomi-token-plan-sgp" => "Xiaomi Token Plan SGP".to_string(),
        "zai" => "Z.ai".to_string(),
        "zhipuai" => "ZhipuAI".to_string(),
        _ => id
            .split('-')
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                // The filter above guarantees at least one char.
                let first = chars.next().expect("non-empty part");
                format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// Process-wide shared copy of the parsed built-in catalog.  The embedded
/// models.json is ~1.9 MB; parsing it costs ~1.5 MB of fresh heap and
/// several ms of CPU on every call, so parse once and share an `Arc`.
pub fn builtin_models_shared() -> std::sync::Arc<Vec<Model>> {
    static BUILTIN_MODELS: std::sync::OnceLock<std::sync::Arc<Vec<Model>>> =
        std::sync::OnceLock::new();
    BUILTIN_MODELS
        .get_or_init(|| std::sync::Arc::new(builtin_models()))
        .clone()
}

/// BuiltinModels returns the generated model catalog from models_generated.rs.
/// All models are maintained by: make generate-models
pub fn builtin_models() -> Vec<Model> {
    builtin::init_builtin_models()
        .into_iter()
        .map(model_from_builtin)
        .collect()
}

fn model_from_builtin(m: builtin::Model) -> Model {
    let cost = gpt::catalogue(
        &m.id,
        Cost {
            input: m.cost_input,
            output: m.cost_output,
            cache_read: m.cost_cache_read,
            cache_write: m.cost_cache_write,
        },
    );
    Model {
        id: m.id,
        name: m.name,
        provider: m.provider,
        api: m.api,
        base_url: m.base_url,
        api_key: String::new(),
        skip_tls_verify: false,
        reasoning: m.reasoning,
        input: m.input,
        output: m.output,
        context_window: m.context_window,
        codex_window: Default::default(),
        declared_input_limit: None,
        declared_output_limit: None,
        supports_image_detail_original: false,
        max_tokens: m.max_tokens,
        cost,
        custom_rates: [false; 4],
        compat: serde_json::from_str(&m.compat_json).unwrap_or_default(),
        // The generated catalog declares the wire values the access path
        // accepts; an empty list means the model offers only `default`.
        thinking_levels: m.thinking_levels,
        headers: serde_json::from_str(&m.headers_json).unwrap_or_default(),
        hide: m.hide,
        description: None,
        description_en: None,
        recommended: false,
        requires_subscription: false,
        default_thinking_level: None,
    }
}

/// Whether the resolved model advertises image input (catalog `input`
/// modalities). Unknown models → false. Shared by the prompt path (deciding
/// image_url vs. a path fallback) and session reload (re-hydrating images).
///
/// Prefer `model_accepts_images_with(registry, model)` to avoid the expensive
/// `Registry::new()` call in hot paths.
pub fn model_accepts_images(model: &str) -> bool {
    model_accepts_images_with(&Registry::new(), model)
}

/// Like `model_accepts_images` but reuses an existing registry to avoid
/// re-deserialising the 906-model built-in catalog on every call.
pub fn model_accepts_images_with(registry: &Registry, model: &str) -> bool {
    registry
        .resolve(model)
        .map(|m| m.input.iter().any(|i| i == "image"))
        .unwrap_or(false)
}

/// Absolute ceiling on the output budget this agent requests or reserves.
///
/// Providers advertise theoretical maxima that say nothing about what one
/// response should spend. Measured over 12 599 real calls in this repo's own
/// Agent database, the largest single call produced 16 384 completion tokens
/// (twice, both times hitting `length`), and only 28 exceeded 8 192, so this
/// ceiling is four times the observed peak and does not truncate ordinary work.
pub const MAX_OUTPUT_TOKENS: i32 = 65_536;

/// Shape a declared output limit into the budget this agent will actually use,
/// for both the request it sends and the capacity it reserves.
///
/// A declared limit is not a reserve. Providers may report a limit that equals
/// the context window — Kimi's `/v1/models` returns
/// `{"context_length": 1048576, "max_tokens": 1048576}`, because input and
/// output share one window — and reserving that leaves no room for input at
/// all (`window - reserve - margin <= 0`), which fails every request including
/// the first. The provider itself accepts the oversized `max_tokens` and
/// trims, so the hazard is purely local arithmetic.
///
/// Bound it by a quarter of the window (the same proportional rule the retired
/// summary budget used: a 4K model cannot reserve 32K) and by
/// [`MAX_OUTPUT_TOKENS`]. An unknown window (`<= 0`) keeps only the absolute
/// ceiling: zero is "not configured", not "no room".
pub fn capped_output_tokens(declared: i32, context_window: i32) -> i32 {
    let capped = declared.clamp(0, MAX_OUTPUT_TOKENS);
    if context_window > 0 {
        capped.min(context_window / 4)
    } else {
        capped
    }
}

/// Resolve the output token budget for a model: the catalog limit (bounded by
/// [`capped_output_tokens`]), or the thinking/non-thinking fallback when the
/// model declares none. This is the single source of truth for both the
/// generation request and the output space its compaction budget reserves.
/// Codex app-server only supports a soft budget, not a generation cap.
pub fn effective_max_tokens(model: &Model) -> i32 {
    let declared = if model.max_tokens > 0 {
        model.max_tokens
    } else if model.has_thinking_levels() {
        32000
    } else {
        16384
    };
    let bounded = model
        .declared_output_limit
        .map_or(declared, |cap| cap.min(declared));
    capped_output_tokens(bounded, model.context_window)
}

/// UserModelsPath returns ~/.future/agent/models.json.
pub fn user_models_path() -> String {
    crate::utils::default_config_dir()
        .join("models.json")
        .to_string_lossy()
        .to_string()
}

/// SettingsPath returns ~/.future/agent/settings.json.
pub fn settings_path() -> String {
    crate::utils::default_config_dir()
        .join("settings.json")
        .to_string_lossy()
        .to_string()
}

/// Get the first available model, or None.
pub fn get_default_model() -> Option<String> {
    get_default_model_with(&Registry::new())
}

/// Like `get_default_model_with` but reuses an existing registry to avoid
/// re-deserialising the model catalog on every GUI poll.
pub fn get_default_model_with(registry: &Registry) -> Option<String> {
    let auth = &registry.auth_store;
    let all: Vec<_> = registry
        .all_models()
        .into_iter()
        .filter(|model| model.output.iter().any(|kind| kind == "text"))
        .collect();

    // The platform names its default model: an explicit `default: true` in the
    // catalogue, else its first recommended entry. Consulted only while the
    // Future provider is usable.
    let platform_default = if auth.get("future").is_some()
        || all
            .iter()
            .any(|m| m.provider == "future" && !m.api_key.is_empty())
    {
        crate::models::future::platform_default_model_id()
    } else {
        None
    };

    // The locally saved default (`settings.json` `defaultModel`, written by
    // `set_default_model`) is the user's explicit choice and outranks the
    // platform's declaration; with nothing saved, resolution falls back to the
    // platform's default. Read fresh from disk so a change is picked up on the
    // next resolution without restarting the agent.
    let saved_default = crate::config::load_settings(&std::path::PathBuf::from(settings_path()))
        .map(|settings| settings.default_model)
        .unwrap_or_default();

    resolve_default_model(&all, auth, platform_default.as_deref(), &saved_default)
}

/// The default-model precedence, in order:
///
/// 1. the locally saved default (`settings.json` `defaultModel`, written by
///    `set_default_model`) — an explicit choice the user made in the desktop,
///    TUI or onboarding picker; it must win over what the catalogue declares,
///    otherwise choosing a default would silently do nothing on an account
///    whose platform names one;
/// 2. the platform's declaration (`default: true`, else its first recommended
///    entry) — the fallback when no local choice exists;
/// 3. the first credentialed text model.
///
/// Every candidate must be credential-reachable and not `hide`n: a stale or
/// now-unconfigured choice must not poison new sessions, and falls through to
/// the next level.
fn resolve_default_model(
    all: &[Model],
    auth: &crate::AuthStore,
    platform_default: Option<&str>,
    saved_default: &str,
) -> Option<String> {
    let credentialed = |m: &Model| !m.api_key.is_empty() || auth.get(&m.provider).is_some();

    let chosen = saved_default.trim();
    if !chosen.is_empty() {
        let matches = |m: &Model| (credentialed(m) || m.is_cli()) && m.matches_reference(chosen);
        if let Some(m) = all.iter().find(|m| matches(m) && !m.hide) {
            return Some(format!("{}/{}", m.provider, m.id));
        }
    }

    if let Some(default_id) = platform_default.filter(|id| !id.is_empty()) {
        if let Some(m) = all
            .iter()
            .find(|m| m.provider == "future" && m.id == default_id && !m.hide && credentialed(m))
        {
            return Some(format!("future/{}", m.id));
        }
    }

    all.iter()
        .find(|m| !m.hide && credentialed(m))
        .or_else(|| all.iter().find(|m| m.is_cli() && !m.hide))
        .map(|m| format!("{}/{}", m.provider, m.id))
}

/// The platform's declared default model id: an explicit `default: true` in
/// the Future catalogue, else its first recommended entry. `None` until a
/// catalogue has been fetched. See [`future::platform_default_model_id`].
pub(crate) fn platform_default_model_id() -> Option<String> {
    future::platform_default_model_id()
}

/// Synchronously pull the Future provider's models from the platform and warm
/// the on-disk + in-memory caches. Used by the post-login `sync_future_models`
/// RPC so a subsequent registry rebuild sees a complete model list. Returns
/// `true` when the caches were populated. See [`future::sync_future_models_cache`].
pub fn sync_future_models_cache() -> bool {
    sync_future_models_cache_inner()
}

/// Ask for a background Future-catalogue refresh without waiting for it. Used by
/// the model-picker `request_future_models_refresh` RPC: the picker must open
/// immediately, and the refreshed list reaches it through the sync callback's
/// `provider_config_changed` publication. Returns `true` when a refresh started.
/// See [`future::request_future_models_refresh`].
pub fn request_future_models_refresh() -> bool {
    request_future_models_refresh_inner()
}

/// The effort values a hand-written provider entry may omit because its model
/// id names the generation that fixes them.
///
/// Our thinking levels are one scale for every model, and a level travels
/// verbatim unless the entry declares `compat.reasoningEffort`. A provider that
/// validates `reasoning_effort` against its *own* fixed set therefore fails the
/// whole turn when a level is spelled on our scale but not on theirs — the
/// reported failure on `intranet/deepseek-v4.1-flash` (2026-11-10, session
/// `8c9af0d2`), which sent `medium` and got:
///
/// ```text
/// HTTP 400: DeepSeek V4.1 reasoning_effort must be low, high, xhigh, max,
/// or an integer within [1, 100] in chat_template_kwargs
/// ```
///
/// The model id is the only signal such an entry carries, and it is enough
/// here because the *generation* fixes the dialect, not the family: the
/// catalogue's `deepseek-v4-*` models accept `minimal|low|medium|high`, so only
/// the `v4.1` spellings match. The declared parameter is `chat_template_kwargs`,
/// the same place the identical message forced on `westlakehpc/deepseek-flash`.
///
/// This is a gap-filler, not a policy: an explicit `compat.reasoningEffort` on
/// the model or on its provider always wins, and only user-configured entries
/// are covered — the Future catalogue states its own vocabulary.
fn implied_reasoning_effort(model_id: &str) -> Option<serde_json::Value> {
    let key: String = model_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if !key.contains("deepseekv41") {
        return None;
    }
    Some(serde_json::json!({
        "values": ["low", "high", "xhigh", "max"],
        "integer": {"min": 1, "max": 100},
        "param": "chat_template_kwargs.reasoning_effort"
    }))
}

/// LoadUserModels reads a models.json file.
/// Returns empty vec if file doesn't exist.
/// Load user models + provider-level overrides from models.json.
/// Providers without models still contribute baseUrl/compat overrides.
fn load_user_models_with_overrides(
    path: &str,
) -> Result<(Vec<Model>, HashMap<String, ProviderOverride>), String> {
    let data = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let cfg: ModelsConfig = serde_json::from_str(&data).map_err(|e| e.to_string())?;

    let providers = match cfg.providers {
        Some(p) => p,
        None => return Ok((vec![], HashMap::new())),
    };

    let mut models = vec![];
    let mut overrides = HashMap::new();

    for (provider_name, provider) in providers {
        // Store provider-level override (even if no models listed)
        if provider.base_url.is_some()
            || provider.api_key.is_some()
            || provider.skip_tls_verify.is_some()
        {
            overrides.insert(
                provider_name.clone(),
                ProviderOverride {
                    base_url: provider.base_url.clone(),
                    api_key: provider.api_key.clone(),
                    skip_tls_verify: provider.skip_tls_verify,
                },
            );
        }

        // Use provider-level api_key if present, otherwise models will rely on auth.json
        let api_key = provider.api_key.clone().unwrap_or_default();
        let adapter = CliAdapter::for_provider(&provider_name);
        // An omitted CLI protocol inherits the discovery result. CLI overrides
        // cannot substitute an HTTP endpoint for the checked stdio route.
        let provider_api = provider.api.unwrap_or_else(|| {
            if adapter.is_some() {
                String::new()
            } else {
                "openai".to_string()
            }
        });
        let provider_base_url = adapter
            .map(|a| a.endpoint().to_owned())
            .unwrap_or_else(|| provider.base_url.unwrap_or_default());

        // Load explicit models
        for model in provider.models.unwrap_or_default() {
            let mut m = Model {
                id: model.id.clone(),
                name: model.name.unwrap_or_else(|| model.id.clone()),
                provider: provider_name.clone(),
                api: provider_api.clone(),
                base_url: provider_base_url.clone(),
                api_key: api_key.clone(),
                skip_tls_verify: provider.skip_tls_verify.unwrap_or(false),
                reasoning: model.reasoning.unwrap_or(true),
                input: model.modalities.unwrap_or_default(),
                output: vec!["text".to_string()],
                context_window: model
                    .context_window
                    .or_else(|| model.limit.as_ref().and_then(|l| l.context))
                    .unwrap_or(0),
                max_tokens: model
                    .max_tokens
                    .or_else(|| model.limit.as_ref().and_then(|l| l.output))
                    .unwrap_or(0),
                custom_rates: model
                    .cost
                    .as_ref()
                    .map(|c| {
                        [
                            c.input.is_some(),
                            c.output.is_some(),
                            c.cache_read.is_some(),
                            c.cache_write.is_some(),
                        ]
                    })
                    .unwrap_or_default(),
                cost: model.cost.unwrap_or_default().resolve(&model.id),
                hide: model.hide,
                ..Default::default()
            };
            if let Some(ref compat) = provider.compat {
                m.compat = compat.clone();
            }
            // Thinking levels: the model-level list wins the provider-level one;
            // an absent list means "only the implicit default". Entries are wire
            // values and are normalized into the fixed display order.
            let declared = model
                .thinking_levels
                .clone()
                .or_else(|| provider.thinking_levels.clone())
                .unwrap_or_default();
            m.thinking_levels =
                crate::llm::schema::normalize_thinking_levels(&provider_name, &m.id, declared);
            // Derive compat from supportedParameters (e.g. max_completion_tokens
            // → maxTokensField).  This mirrors what convert_future_model does for
            // Future platform models.
            if let Some(ref supported_params) = model.supported_parameters {
                for (k, v) in derive_thinking_compat(supported_params, None) {
                    m.compat.insert(k, v);
                }
            }
            // Model-level compat overrides provider-level compat on a per-key basis
            if let Some(ref model_compat) = model.compat {
                for (k, v) in model_compat {
                    m.compat.insert(k.clone(), v.clone());
                }
            }
            if m.is_codex() {
                gpt::configure(&mut m, model.pricing_usd);
            }
            // A generation whose endpoint fixes the effort vocabulary does not
            // need the entry to spell it out (see `implied_reasoning_effort`);
            // an explicit declaration merged above always wins.
            if !m.compat.contains_key("reasoningEffort") {
                if let Some(vocabulary) = implied_reasoning_effort(&m.id) {
                    m.compat.insert("reasoningEffort".into(), vocabulary);
                }
            }
            models.push(m);
        }
    }

    Ok((models, overrides))
}

/// ModelsConfig mirrors Go internal/models/models.go
#[derive(Debug, Deserialize)]
struct ModelsConfig {
    #[serde(rename = "providers", default)]
    providers: Option<HashMap<String, ProviderConfig>>,
}

#[derive(Debug, Deserialize)]
struct ProviderConfig {
    #[serde(rename = "api", default)]
    api: Option<String>,
    #[serde(rename = "apiKey", default)]
    api_key: Option<String>,
    #[serde(rename = "baseUrl", default)]
    base_url: Option<String>,
    /// Provider-level opt-out of TLS certificate verification; every model
    /// under this provider inherits it. See [`Model::skip_tls_verify`].
    #[serde(rename = "skipTlsVerify", default)]
    skip_tls_verify: Option<bool>,
    #[serde(rename = "compat", default)]
    compat: Option<HashMap<String, serde_json::Value>>,
    /// Provider-level default for every model under it (`thinkingLevels`): an
    /// unlisted model in this `models[]` inherits it. An empty array (or an
    /// absent field) means "only the implicit default level".
    #[serde(rename = "thinkingLevels", default)]
    thinking_levels: Option<Vec<String>>,
    #[serde(rename = "models", default)]
    models: Option<Vec<ModelConfig>>,
}

#[derive(Debug, Deserialize)]
struct ModelConfig {
    #[serde(rename = "id")]
    id: String,
    #[serde(rename = "name", default)]
    name: Option<String>,
    /// Custom models opt in to thinking controls unless explicitly disabled.
    #[serde(rename = "reasoning", default)]
    reasoning: Option<bool>,
    #[serde(rename = "modalities", default)]
    modalities: Option<Vec<String>>,
    #[serde(rename = "contextWindow", default)]
    context_window: Option<i32>,
    #[serde(rename = "maxTokens", default)]
    max_tokens: Option<i32>,
    #[serde(rename = "limit", default)]
    limit: Option<ModelLimit>,
    #[serde(rename = "cost", default)]
    cost: Option<ModelCost>,
    #[serde(rename = "pricingUsd", default)]
    pricing_usd: Option<serde_json::Value>,
    /// If true, the model is hidden from model lists but still callable.
    #[serde(default)]
    hide: bool,
    /// Model-level compat overrides (e.g. maxTokensField for reasoning models).
    #[serde(rename = "compat", default)]
    compat: Option<HashMap<String, serde_json::Value>>,
    /// The thinking levels this model offers (`thinkingLevels`); overrides the
    /// provider-level list. Entries are wire values sent verbatim; absent or
    /// empty means "only the implicit default level".
    #[serde(rename = "thinkingLevels", default)]
    thinking_levels: Option<Vec<String>>,
    /// Supported parameters, used to auto-derive compat (maxTokensField, thinkingFormat, etc.).
    #[serde(rename = "supportedParameters", default)]
    supported_parameters: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct ModelLimit {
    #[serde(rename = "context", default)]
    context: Option<i32>,
    #[serde(rename = "output", default)]
    output: Option<i32>,
}

#[derive(Debug, Default, Deserialize)]
struct ModelCost {
    #[serde(rename = "input", default)]
    input: Option<f64>,
    #[serde(rename = "output", default)]
    output: Option<f64>,
    #[serde(rename = "cache_read", alias = "cacheRead", default)]
    cache_read: Option<f64>,
    #[serde(rename = "cache_write", alias = "cacheWrite", default)]
    cache_write: Option<f64>,
}

impl ModelCost {
    fn resolve(self, id: &str) -> Cost {
        let default = gpt::standard(id).unwrap_or_default();
        Cost {
            input: self.input.unwrap_or(default.input),
            output: self.output.unwrap_or(default.output),
            cache_read: self.cache_read.unwrap_or(default.cache_read),
            cache_write: self.cache_write.unwrap_or(default.cache_write),
        }
    }
}

/// Provider-level override from user models.json (no models needed — just baseUrl/apiKey/compat etc.)
#[derive(Debug, Clone, Default)]
struct ProviderOverride {
    base_url: Option<String>,
    api_key: Option<String>,
    /// The provider entry's `skipTlsVerify`, when it states one. Applying it
    /// here (rather than only onto the models this file declares) is what makes
    /// the flag reach a custom provider whose models are listed, a bare
    /// `baseUrl` override of a built-in provider, and a provider discovered
    /// through the user's own `models[]` alike.
    skip_tls_verify: Option<bool>,
}

/// Calculate a simple similarity score between two provider names.
/// Used to pick the best matching builtin when multiple models share the same ID
/// but come from different providers (e.g. "azure" vs "openai" for gpt-* models).
fn provider_similarity(a: &str, b: &str) -> f64 {
    let a = a.to_lowercase();
    let b = b.to_lowercase();

    // Exact match
    if a == b {
        return 1.0;
    }

    // One contains the other (e.g. "azurefo" contains no common substring with "openai")
    if a.contains(&b) || b.contains(&a) {
        return 0.9;
    }

    // Normalize: extract alphanumeric chars only
    let na: String = a.chars().filter(|c| c.is_alphanumeric()).collect();
    let nb: String = b.chars().filter(|c| c.is_alphanumeric()).collect();

    if na == nb {
        return 0.8;
    }
    if na.contains(&nb) || nb.contains(&na) {
        return 0.7;
    }

    // Known provider groups — providers within the same group get a bonus
    let groups: &[&[&str]] = &[
        &["openai", "azure", "azurefo"],
        &["anthropic", "claude"],
        &["deepseek"],
        &["google", "gemini", "vertex"],
        &["qwen", "dashscope", "alibaba"],
    ];
    for group in groups {
        let a_in = group.iter().any(|g| na.contains(g) || g.contains(&na));
        let b_in = group.iter().any(|g| nb.contains(g) || g.contains(&nb));
        if a_in && b_in {
            return 0.5;
        }
    }

    0.0
}

/// Find the best matching builtin model for a user-provided model.
/// Matches by `id` first; if multiple builtins share the same ID (different
/// providers), picks the one whose provider name is most similar.
fn find_best_builtin_match<'a>(user_model: &Model, builtins: &'a [Model]) -> Option<&'a Model> {
    let candidates: Vec<&'a Model> = builtins.iter().filter(|b| b.id == user_model.id).collect();

    match candidates.len() {
        0 => None,
        1 => Some(candidates[0]),
        _ => {
            // Multiple matches — pick by provider similarity
            candidates.into_iter().max_by(|a, b| {
                let sa = provider_similarity(&user_model.provider, &a.provider);
                let sb = provider_similarity(&user_model.provider, &b.provider);
                sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
            })
        }
    }
}

/// Enrich user-provided models with missing parameters from the builtin catalog.
///
/// When a user defines a custom model in models.json they often omit
/// provider-specific parameters (thinking format, compat flags, cost, etc.).
/// This function matches each user model against the builtin catalog by model
/// ID (with provider-similarity tie-breaking) and back-fills any fields the
/// user didn't explicitly set.
///
/// Rules:
/// - `compat` — empty map → take all from builtin; non-empty → merge key-by-key
/// - `thinking_levels` — never back-filled: absent means "only the implicit
///   default", which is a real choice the user made, not a missing parameter
/// - `reasoning` — preserve the user's value (defaults to true at load time);
///   it is legacy metadata and does not affect any behavior
/// - `input` — fill from builtin when empty
/// - `context_window` — fill only when omitted (0); explicit 128000 is a real limit
/// - `max_tokens` — fill when == 0
/// - `cost` — fill each field when == 0.0
/// - `headers` — merge from builtin
fn enrich_user_models(user_models: &mut [Model], builtins: &[Model]) {
    for user_model in user_models.iter_mut() {
        if user_model.is_cli() {
            // CLI entries overlay discovery, never an unrelated builtin sharing the ID.
            user_model.codex_window.explicit = user_model.context_window > 0;
            if user_model.is_codex() {
                let (context_window, max_tokens) = codex::default_limits(&user_model.id);
                if !user_model.codex_window.explicit {
                    user_model.context_window = context_window;
                }
                if user_model.max_tokens == 0 {
                    user_model.max_tokens = max_tokens;
                }
            }
            continue;
        }
        let best = match find_best_builtin_match(user_model, builtins) {
            Some(b) => b,
            None => {
                if user_model.context_window == 0 {
                    user_model.context_window = 128000;
                }
                continue;
            }
        };

        // input: fill from builtin if user didn't specify
        if user_model.input.is_empty() && !best.input.is_empty() {
            user_model.input = best.input.clone();
        }

        // Keep absence distinct from every valid explicit limit, including 128k.
        if user_model.context_window == 0 {
            user_model.context_window = if best.context_window > 0 {
                best.context_window
            } else {
                128000
            };
        }

        // max_tokens: fill if user didn't specify
        if user_model.max_tokens == 0 {
            user_model.max_tokens = best.max_tokens;
        }

        // GPT defaults were applied before deserialization lost the distinction
        // between an absent price and an explicit zero (including a free route).
        if gpt::standard(&user_model.id).is_none() {
            // cost: per-field fill
            if user_model.cost.input == 0.0 {
                user_model.cost.input = best.cost.input;
            }
            if user_model.cost.output == 0.0 {
                user_model.cost.output = best.cost.output;
            }
            if user_model.cost.cache_read == 0.0 {
                user_model.cost.cache_read = best.cost.cache_read;
            }
            if user_model.cost.cache_write == 0.0 {
                user_model.cost.cache_write = best.cost.cache_write;
            }
        }

        // compat: empty → full takeover; non-empty → merge missing keys
        if user_model.compat.is_empty() {
            user_model.compat = best.compat.clone();
        } else {
            for (k, v) in &best.compat {
                user_model
                    .compat
                    .entry(k.clone())
                    .or_insert_with(|| v.clone());
            }
        }

        // headers: merge from builtin
        for (k, v) in &best.headers {
            user_model
                .headers
                .entry(k.clone())
                .or_insert_with(|| v.clone());
        }

        // Token parameter names depend on the model family, NOT the user's
        // thinking switch. Most non-OpenAI models still require max_tokens.
        if !user_model.compat.contains_key("maxTokensField")
            && uses_openai_completion_tokens(&user_model.id)
            && is_openai_compatible_api(&user_model.api)
        {
            user_model.compat.insert(
                "maxTokensField".to_string(),
                serde_json::json!("max_completion_tokens"),
            );
        }
    }
}

/// Known OpenAI reasoning families use max_completion_tokens even when the
/// user disables thinking controls. Provider-qualified catalog IDs are allowed.
fn uses_openai_completion_tokens(id: &str) -> bool {
    let id = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
    ["gpt-5", "gpt-6", "gpt-oss", "o1", "o3", "o4"]
        .iter()
        .any(|family| {
            id == *family
                || id
                    .strip_prefix(family)
                    .is_some_and(|suffix| suffix.starts_with('-') || suffix.starts_with('.'))
        })
}

/// Check whether an API identifier refers to an OpenAI-compatible
/// endpoint with a configurable completion-token parameter.
fn is_openai_compatible_api(api: &str) -> bool {
    matches!(
        api,
        "openai-completions" | "chat" | "openai" | "azure-openai-responses"
    )
}

/// Does `provider/id` equal `target`, without building the joined string?
///
/// `resolve` tests this against every candidate in the catalog, and the
/// embedded built-in catalog holds ~3.8k models — `format!("{provider}/{id}")`
/// allocated a `String` per comparison, which made `list_models` (one
/// availability check per model: ~3.8k × ~1.9k comparisons) the most
/// CPU-expensive unary command in the product. Slicing the target instead
/// costs no allocation and returns exactly the same answer for every input,
/// including an empty provider (`format!` would yield `"/id"`; `strip_prefix("")`
/// is the identity and the leading `/` is then required).
fn matches_qualified_id(provider: &str, id: &str, target: &str) -> bool {
    target
        .strip_prefix(provider)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|rest| rest == id)
}

/// Registry provides model resolution.
pub struct Registry {
    // Shared, parsed-once built-in catalog (see `builtin_models_shared`).
    // Copy-on-write: registries that inject future-provider models clone the
    // Vec via Arc::make_mut; everyone else just shares the Arc.
    builtin: std::sync::Arc<Vec<Model>>,
    user: Vec<Model>,
    provider_overrides: HashMap<String, ProviderOverride>,
    /// Credentials captured in the same immutable provider snapshot as the
    /// model catalog and route overrides. Provider mutations replace the whole
    /// Registry under one write lock; request paths therefore cannot observe a
    /// new key with an old base URL, protocol, modality, or token limit.
    auth_store: crate::AuthStore,
}

/// Apply a `models.json` CLI entry on top of its discovery result.
/// Explicit configured values win; omitted fields keep the discovered
/// model's transport, thinking vocabulary, input modalities and limits.
fn merge_cli_config(configured: &mut Model, discovered: &Model) {
    if configured.name == configured.id && !discovered.name.is_empty() {
        configured.name = discovered.name.clone();
    }
    if configured.base_url.is_empty() {
        configured.base_url = discovered.base_url.clone();
    }
    if configured.api.is_empty() {
        configured.api = discovered.api.clone();
    }
    // An explicit allowlist can narrow, but never expand, CLI capabilities.
    if configured.input.is_empty() {
        configured.input.clone_from(&discovered.input);
    } else {
        configured
            .input
            .retain(|kind| discovered.input.contains(kind));
    }
    configured.supports_image_detail_original = discovered.supports_image_detail_original;
    if configured.output.is_empty() {
        configured.output = discovered.output.clone();
    }
    configured.declared_input_limit = discovered.declared_input_limit;
    configured.declared_output_limit = discovered.declared_output_limit;
    configured.codex_window = CodexWindow {
        explicit: configured.codex_window.explicit,
        ..discovered.codex_window
    };
    if !configured.codex_window.explicit {
        configured.context_window = discovered.context_window;
    }
    if configured.max_tokens <= 0 {
        configured.max_tokens = discovered.max_tokens;
    }
    if configured.thinking_levels.is_empty() {
        configured.thinking_levels = discovered.thinking_levels.clone();
        configured.default_thinking_level = discovered.default_thinking_level.clone();
    } else if configured.default_thinking_level.is_none() {
        configured.default_thinking_level = discovered
            .default_thinking_level
            .clone()
            .filter(|level| configured.thinking_levels.contains(level));
    }
    // Explicit USD tariffs may legitimately contain zero. Only inherit the
    // CLI catalogue where neither a tariff nor a final CNY override was set.
    if !configured.is_codex() || gpt::configured(configured).is_none() {
        if !configured.custom_rates[0] && configured.cost.input == 0.0 {
            configured.cost.input = discovered.cost.input;
        }
        if !configured.custom_rates[1] && configured.cost.output == 0.0 {
            configured.cost.output = discovered.cost.output;
        }
        if !configured.custom_rates[2] && configured.cost.cache_read == 0.0 {
            configured.cost.cache_read = discovered.cost.cache_read;
        }
        if !configured.custom_rates[3] && configured.cost.cache_write == 0.0 {
            configured.cost.cache_write = discovered.cost.cache_write;
        }
    }
    for (key, value) in &discovered.compat {
        configured
            .compat
            .entry(key.clone())
            .or_insert_with(|| value.clone());
    }
    for (key, value) in &discovered.headers {
        configured
            .headers
            .entry(key.clone())
            .or_insert_with(|| value.clone());
    }
}

impl Registry {
    #[cfg(test)]
    pub(crate) fn replace_codex_models(&mut self, models: Vec<Model>) -> bool {
        self.replace_cli_models(CliAdapter::Codex, models)
    }

    /// Only selected discoveries belong in this snapshot. The control plane
    /// keeps the full catalogue so changing selection needs no CLI invocation.
    pub(crate) fn replace_cli_models(&mut self, adapter: CliAdapter, models: Vec<Model>) -> bool {
        let provider = adapter.provider();
        if self.builtin.iter().any(|m| m.provider == provider) {
            std::sync::Arc::make_mut(&mut self.builtin).retain(|m| m.provider != provider);
        }
        if !models.is_empty() {
            if self.auth_store.has_entry(provider) {
                return false;
            }
            std::sync::Arc::make_mut(&mut self.builtin).extend(
                models
                    .into_iter()
                    .filter(|m| m.provider == provider && m.is_cli()),
            );
        }
        true
    }

    // Replay only the live, filtered snapshots against fresh models.json overrides.
    pub(crate) fn reload(&mut self) {
        let mut fresh = Self::new();
        for adapter in CliAdapter::ALL {
            fresh.replace_cli_models(
                adapter,
                self.builtin
                    .iter()
                    .filter(|m| m.provider == adapter.provider() && m.is_cli())
                    .cloned()
                    .collect(),
            );
        }
        *self = fresh;
    }

    pub fn new() -> Self {
        let (mut user_models, overrides) =
            load_user_models_with_overrides(&user_models_path()).unwrap_or_default();

        let mut builtin = builtin_models_shared();

        // Load Future provider models dynamically if auth is available
        let auth_store = crate::AuthStore::load();
        let future_provider_override = if let Some(future_key) = auth_store.get("future") {
            let base_url = resolve_future_base_url();
            let future_models = get_future_models_with_cache(&future_key, &base_url);

            // Add future models to builtin (they override same-ID builtin
            // models).  Clones the shared Vec only on this path.
            let builtin_mut = std::sync::Arc::make_mut(&mut builtin);
            for fm in future_models {
                if let Some(idx) = builtin_mut.iter().position(|m| m.id == fm.id) {
                    builtin_mut[idx] = fm;
                } else {
                    builtin_mut.push(fm);
                }
            }

            // Return provider override for "future" provider
            Some((
                "future".to_string(),
                ProviderOverride {
                    base_url: Some(format!("{}/v1", base_url)),
                    api_key: Some(future_key),
                    ..Default::default()
                },
            ))
        } else {
            None
        };

        // Enrich user models with missing parameters from builtin catalog
        // (e.g. compat, cost) based on model ID match.
        enrich_user_models(&mut user_models, &builtin);

        let mut final_overrides = overrides;
        if let Some((name, ov)) = future_provider_override {
            final_overrides.insert(name, ov);
        }

        Self {
            builtin,
            user: user_models,
            provider_overrides: final_overrides,
            auth_store,
        }
    }

    #[cfg(test)]
    pub(crate) fn from_models_and_auth(models: Vec<Model>, auth_json: &str) -> Self {
        Self {
            builtin: std::sync::Arc::new(models),
            user: Vec::new(),
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::from_json(auth_json).expect("valid test auth"),
        }
    }

    /// Resolve the complete authoritative configuration for one LLM request.
    ///
    /// Sessions persist only the canonical `provider/model` reference. Every
    /// request resolves that reference against the latest Registry snapshot so
    /// provider key/base URL/headers and model protocol/modalities/context/token
    /// limits never become session-owned cached state. Credential lookup is
    /// exact by provider; no model-id or account-wide fallback is permitted.
    pub fn resolve_for_request(&self, id: &str) -> Option<(Model, String)> {
        let mut model = self.resolve(id)?;
        if CliAdapter::for_provider(&model.provider).is_some() {
            // A user-defined models.json route is not a successful CLI check.
            return (model.is_cli() && self.live_cli_model(&model).is_some())
                .then_some((model, String::new()));
        }
        // Future auth stores the platform API root (`{platform}/api`), not an
        // OpenAI-compatible model route. Registry construction has already
        // derived `{platform}/api/v1`; do not collapse it back to `/api` here.
        // Other providers store their request base URL directly in auth.json.
        if model.provider != "future" {
            if let Some(base_url) = self.auth_store.base_url(&model.provider) {
                model.base_url = base_url;
            }
        }
        let api_key = self
            .auth_store
            .get(&model.provider)
            .or_else(|| (!model.api_key.is_empty()).then(|| model.api_key.clone()))
            .unwrap_or_default();
        // Explicit user providers may intentionally be keyless (for example a
        // local Ollama-compatible endpoint). Built-in providers are callable
        // only with their own exact credential or embedded provider key.
        if api_key.is_empty() && !self.is_user_defined(&model) {
            return None;
        }
        Some((model, api_key))
    }

    /// Resolve the selected identity for an actual request, falling back —
    /// **within the same provider** — when the historical model cannot be
    /// called right now. This closes the narrow race where a run was accepted
    /// just before an authoritative Registry swap.
    ///
    /// The fallback never crosses providers: a conversation whose owner
    /// temporarily lost a credential must fail with a clear error rather than
    /// run on another vendor's endpoint and bill it. Cross-provider movement is
    /// reserved for [`Self::replacement_model`], which callers use only when a
    /// reference is genuinely stale (see [`Self::reference_is_stale`]).
    pub fn resolve_request_target(&self, id: &str) -> Option<(String, Model, String)> {
        if let Some((model, api_key)) = self.resolve_for_request(id) {
            return Some((format!("{}/{}", model.provider, model.id), model, api_key));
        }
        if CliAdapter::for_reference(id).is_some() {
            return None;
        }
        // No recorded identity (a direct/ephemeral run with an empty reference)
        // has no provider to defend, so the registry's default applies.
        let replacement = if id.trim().is_empty() {
            self.replacement_model(id)?
        } else {
            self.same_provider_replacement(id)?
        };
        let (model, api_key) = self.resolve_for_request(&replacement)?;
        Some((replacement, model, api_key))
    }

    pub fn is_model_available(&self, id: &str) -> bool {
        self.resolve_for_request(id).is_some()
    }

    /// Whether a persisted `provider/model` reference has to be replaced.
    ///
    /// A session stores only that reference; credentials, base URLs and the
    /// model metadata are resolved per request. Replacing the persisted
    /// reference is therefore reserved for facts that no transient state can
    /// explain:
    ///
    /// * the model is gone from a catalog that is otherwise healthy for its
    ///   provider, or
    /// * the provider itself is no longer configured in any form.
    ///
    /// Everything else must leave the reference alone. A provider whose key is
    /// momentarily absent (an environment switch drops `future.key` until the
    /// next login) or whose catalog is still cold on startup is *not* a
    /// removal: rewriting the reference there silently moved conversations onto
    /// whatever the global default happened to be and persisted it, so logging
    /// back in never restored the model the user had chosen.
    pub fn reference_is_stale(&self, id: &str) -> bool {
        // A CLI logout or temporary discovery failure must never reroute a session.
        if CliAdapter::for_reference(id).is_some() {
            return false;
        }
        if id.trim().is_empty() {
            return true;
        }
        match self.resolve(id) {
            // In the catalog: only an unconfigured provider counts as gone.
            Some(model) => !self.provider_is_configured(&model.provider),
            None => match id.split_once('/') {
                Some((provider, _)) if !provider.is_empty() => {
                    if !self.provider_is_configured(provider) {
                        // No credential and no catalogue entry: the provider
                        // itself was removed, so its references are stale.
                        true
                    } else {
                        // Servable models mean the catalogue is authoritative
                        // for this provider and the missing one was removed.
                        // None means the catalogue is still cold — keep it.
                        self.provider_has_models(provider)
                    }
                }
                // A bare id that no longer resolves has no provider to defend.
                _ => true,
            },
        }
    }

    /// Whether `provider` is configured in any form — an auth entry (even with
    /// an empty key, which is what an environment switch leaves behind) or at
    /// least one model in the catalog.
    fn provider_is_configured(&self, provider: &str) -> bool {
        self.auth_store.has_entry(provider) || self.provider_has_models(provider)
    }

    /// Whether the catalog currently exposes any model for `provider`. Hidden
    /// models count: they stay callable through `resolve()`.
    fn provider_has_models(&self, provider: &str) -> bool {
        self.user
            .iter()
            .chain(self.builtin.iter())
            .any(|model| model.provider == provider)
    }

    pub fn request_model_accepts_images(&self, id: &str) -> bool {
        self.request_model_accepts_media(id, "image")
    }

    pub fn request_model_accepts_audio(&self, id: &str) -> bool {
        self.request_model_input_modalities(id).audio
    }

    pub fn request_model_accepts_video(&self, id: &str) -> bool {
        self.request_model_input_modalities(id).video
    }

    fn request_model_accepts_media(&self, id: &str, kind: &str) -> bool {
        self.resolve_request_target(id)
            .is_some_and(|(_, model, _)| model.input.iter().any(|value| value == kind))
    }

    /// Only advertise attachments this route will actually transmit.
    pub fn request_model_input_modalities(&self, id: &str) -> crate::types::InputModalities {
        self.resolve_request_target(id)
            .map(|(_, model, _)| model.input_modalities())
            .unwrap_or_default()
    }

    /// Choose a deterministic replacement for an empty/removed/unconfigured
    /// session model. Preserve the selected provider whenever it still has a
    /// callable model; only cross providers when that provider itself is no
    /// longer usable. The user-selected global default wins within the same
    /// provider, followed by provider-recommended models and stable id order.
    pub fn replacement_model(&self, current: &str) -> Option<String> {
        if CliAdapter::for_reference(current).is_some() {
            return None;
        }
        let current_provider = current.split_once('/').map(|(provider, _)| provider);
        let global_default = get_default_model_with(self);
        if let (Some(provider), Some(default)) = (current_provider, global_default.as_deref()) {
            if default.split_once('/').map(|(p, _)| p) == Some(provider) {
                return Some(default.to_string());
            }
        }

        if let Some(provider) = current_provider {
            let mut same_provider = self
                .all_models()
                .into_iter()
                .filter(|model| model.provider == provider)
                .filter(|model| model.output.iter().any(|kind| kind == "text"))
                .filter(|model| {
                    self.is_model_available(&format!("{}/{}", model.provider, model.id))
                })
                .collect::<Vec<_>>();
            same_provider.sort_by(|left, right| {
                right
                    .recommended
                    .cmp(&left.recommended)
                    .then_with(|| left.id.cmp(&right.id))
            });
            if let Some(model) = same_provider.first() {
                return Some(format!("{}/{}", model.provider, model.id));
            }
        }

        global_default
    }

    /// A callable replacement from the *same* provider as `current`, or `None`.
    ///
    /// Request-time fallback uses this instead of [`Self::replacement_model`] so
    /// a provider that is momentarily unusable (credential re-established,
    /// catalog still cold) cannot hand the conversation to another vendor.
    pub fn same_provider_replacement(&self, current: &str) -> Option<String> {
        let provider = current.split_once('/')?.0;
        if provider.is_empty() || CliAdapter::for_provider(provider).is_some() {
            return None;
        }
        let global_default = get_default_model_with(self);
        if let Some(default) = global_default.as_deref() {
            if default.split_once('/').map(|(p, _)| p) == Some(provider)
                && self.is_model_available(default)
            {
                return Some(default.to_string());
            }
        }
        let mut candidates = self
            .all_models()
            .into_iter()
            .filter(|model| model.provider == provider)
            .filter(|model| model.output.iter().any(|kind| kind == "text"))
            .filter(|model| self.is_model_available(&format!("{}/{}", model.provider, model.id)))
            .collect::<Vec<_>>();
        candidates.sort_by(|left, right| {
            right
                .recommended
                .cmp(&left.recommended)
                .then_with(|| left.id.cmp(&right.id))
        });
        candidates
            .first()
            .map(|model| format!("{}/{}", model.provider, model.id))
    }

    /// Settings shows the same name and price overrides as the picker, even
    /// for discoveries currently excluded from the request registry.
    pub(crate) fn cli_override(&self, discovered: &Model) -> Option<Model> {
        let mut configured = self
            .user
            .iter()
            .find(|m| m.provider == discovered.provider && m.id == discovered.id)?
            .clone();
        merge_cli_config(&mut configured, discovered);
        Some(configured)
    }

    pub(crate) fn live_cli_model(&self, model: &Model) -> Option<&Model> {
        self.builtin
            .iter()
            .find(|b| b.provider == model.provider && b.id == model.id && b.is_cli())
    }

    fn apply_override(&self, model: &mut Model) {
        // Merge on the resolved copy, not the configured template. Otherwise a
        // recheck cannot tell an inherited modality from a user restriction.
        if model.is_cli() {
            if self.is_user_defined(model) {
                if let Some(discovered) = self.live_cli_model(model) {
                    merge_cli_config(model, discovered);
                }
            }
            if let Some(calibrated) = agy::calibrated(model) {
                *model = calibrated;
            }
            return;
        }
        if let Some(ov) = self.provider_overrides.get(&model.provider) {
            if let Some(ref url) = ov.base_url {
                if !url.is_empty() {
                    model.base_url = url.clone();
                }
            }
            if let Some(ref key) = ov.api_key {
                if !key.is_empty() {
                    model.api_key = key.clone();
                }
            }
            // Not `if true`: an explicit `false` is the user turning the flag
            // back off for this provider, and must override a model entry that
            // still carries it.
            if let Some(skip_tls_verify) = ov.skip_tls_verify {
                model.skip_tls_verify = skip_tls_verify;
            }
        }
    }

    /// Whether the model was explicitly configured by the user in
    /// models.json (as opposed to coming from the builtin catalog). Used by
    /// `list_models` to keep user-configured models listed even when they
    /// carry no API key (e.g. local endpoints like `http://127.0.0.1:8000`).
    pub fn is_user_defined(&self, model: &Model) -> bool {
        self.user
            .iter()
            .any(|u| u.provider == model.provider && u.id == model.id)
    }

    /// Get all available models (user models override built-in with same ID).
    /// Models with `hide: true` are excluded from the listing but remain callable via `resolve()`.
    pub fn all_models(&self) -> Vec<Model> {
        let mut models = self.builtin.as_ref().clone();
        for user_model in self.active_user_models() {
            if let Some(idx) = models.iter().position(|model| {
                model.provider == user_model.provider && model.id == user_model.id
            }) {
                models[idx] = user_model.clone();
            } else {
                models.push(user_model.clone());
            }
        }
        for m in &mut models {
            self.apply_override(m);
        }
        // Filter out hidden models from the list
        models.retain(|m| !m.hide);
        models
    }

    /// Summaries of the built-in provider catalog, keyed by provider id: model
    /// count and the catalog base URL. The dynamic Future platform catalog is
    /// excluded — clients present that provider separately. Serves the
    /// `list_models` `include_builtin_providers` flag so clients can fetch the
    /// catalog at runtime instead of compiling it in.
    pub fn builtin_provider_summaries(
        &self,
    ) -> std::collections::BTreeMap<String, BuiltinProviderSummary> {
        let mut summaries = std::collections::BTreeMap::new();
        for model in self.builtin.iter() {
            if model.hide
                || model.provider.is_empty()
                || model.provider == "future"
                || model.is_cli()
            {
                continue;
            }
            let entry =
                summaries
                    .entry(model.provider.clone())
                    .or_insert_with(|| BuiltinProviderSummary {
                        name: provider_display_name(&model.provider),
                        model_count: 0,
                        base_url: String::new(),
                    });
            entry.model_count += 1;
            if entry.base_url.is_empty() && !model.base_url.is_empty() {
                entry.base_url = model.base_url.clone();
            }
        }
        summaries
    }

    /// The set of built-in provider ids (plus the reserved Future platform id).
    /// Used to reject custom-provider writes that would collide with a built-in —
    /// the agent is the authority on its own catalog, so this guard stays
    /// correct regardless of which client issues the write and whether any
    /// client-side catalog is stale or unavailable.
    pub fn builtin_provider_ids(&self) -> std::collections::HashSet<String> {
        let mut ids: std::collections::HashSet<String> = self
            .builtin
            .iter()
            .filter(|model| !model.provider.is_empty())
            .map(|model| model.provider.clone())
            .collect();
        ids.insert("future".to_string());
        ids
    }

    // Keep inactive CLI overrides for the next discovery, but never treat
    // them as standalone models (including bare IDs and saved defaults).
    fn active_user_models(&self) -> impl Iterator<Item = &Model> {
        self.user
            .iter()
            .filter(|m| !m.is_cli() || self.live_cli_model(m).is_some())
    }

    /// Resolve a model ID to a Model (checks user first, then builtin)
    pub fn resolve(&self, id: &str) -> Option<Model> {
        // Prefer an exact qualified identity. Model IDs may themselves contain
        // slashes, so a failed qualified lookup must still try the bare ID.
        if let Some(mut model) = self
            .active_user_models()
            .chain(self.builtin.iter())
            .find(|m| matches_qualified_id(&m.provider, &m.id, id))
            .cloned()
        {
            self.apply_override(&mut model);
            return Some(model);
        }
        // Legacy AGY references name a combined model/level variant; resolve
        // them to the split base model while the session restores the level.
        if let Some(mut model) = self
            .active_user_models()
            .chain(self.builtin.iter())
            .find(|m| m.matches_reference(id))
            .cloned()
        {
            self.apply_override(&mut model);
            return Some(model);
        }
        // A failed CLI identity must not resolve as another provider's bare ID.
        if CliAdapter::for_reference(id).is_some() {
            return None;
        }
        // Check user models first by exact ID
        if let Some(mut m) = self.active_user_models().find(|m| m.id == id).cloned() {
            self.apply_override(&mut m);
            return Some(m);
        }
        // Then builtin
        self.builtin
            .iter()
            .find(|m| m.id == id)
            .cloned()
            .map(|mut m| {
                self.apply_override(&mut m);
                m
            })
    }

    /// Get default model for a provider
    pub fn default_for_provider(&self, provider: &str) -> Option<Model> {
        self.active_user_models()
            .chain(self.builtin.iter())
            .find(|m| m.provider == provider)
            .cloned()
            .map(|mut m| {
                self.apply_override(&mut m);
                m
            })
    }

    /// Resolve enabled_models patterns to available model IDs.
    /// Filters by auth (only models with configured API keys) and supports glob patterns.
    /// Returns ordered list of model IDs matching the patterns.
    pub fn resolve_scope(&self, patterns: &[String], auth: &crate::AuthStore) -> Vec<String> {
        let mut all = self.all_models();

        // Filter to only auth-configured models
        all.retain(|m| !m.api_key.is_empty() || auth.get(&m.provider).is_some());

        // Filter to only models matching patterns
        let mut matched: Vec<String> = vec![];
        for pattern in patterns {
            let pattern_lower = pattern.to_lowercase();
            for m in &all {
                let id_lower = m.id.to_lowercase();
                let prov_lower = m.provider.to_lowercase();
                let full = format!("{}/{}", prov_lower, id_lower);

                // Match: exact ID, glob *, or provider/model format
                let is_match = glob_match(&pattern_lower, &id_lower)
                    || glob_match(&pattern_lower, &full)
                    || glob_match(&pattern_lower, &prov_lower);

                if is_match && !matched.contains(&m.id) {
                    matched.push(m.id.clone());
                }
            }
        }

        matched
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

/// Simple glob matching: supports * wildcard and literal matching.
fn glob_match(pattern: &str, target: &str) -> bool {
    if !pattern.contains('*') && !pattern.contains('?') {
        return pattern == target;
    }

    let parts: Vec<&str> = pattern.split('*').collect();
    let mut pos = 0;

    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }

        if i == 0 {
            // First part must match at beginning
            if !target.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if i == parts.len() - 1 {
            // Last part must match at end
            let remaining = &target[pos..];
            if !remaining.ends_with(part) {
                return false;
            }
        } else {
            // Middle parts must match somewhere
            if let Some(idx) = target[pos..].find(part) {
                pos += idx + part.len();
            } else {
                return false;
            }
        }
    }

    true
}

#[cfg(test)]
impl Registry {
    /// Test-only seam: register a model verbatim, bypassing the loader
    /// normalization that rewrites `context_window == 0` (the exact edge
    /// get_state's zero-percent arm handles).
    pub fn test_insert(&mut self, model: Model) {
        self.user.push(model);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        derive_thinking_compat, enrich_user_models, find_best_builtin_match, provider_similarity,
    };
    use super::{Cost, CostSplit, Model, ProviderOverride, Registry};
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn cost_estimate_bills_uncached_input_and_output_separately() {
        let cost = Cost {
            input: 4.5,
            output: 13.5,
            cache_read: 0.0,
            cache_write: 0.0,
        };
        // 1M prompt + 1M completion, no cache.
        let est = cost.estimate(1_000_000, 1_000_000, 0, 0);
        assert!((est - (4.5 + 13.5)).abs() < 1e-9, "{est}");
    }

    #[test]
    fn cost_estimate_does_not_double_count_cached_input() {
        let cost = Cost {
            input: 4.5,
            output: 13.5,
            cache_read: 1.0,
            cache_write: 0.0,
        };
        // 1M prompt tokens, of which 900k were cache reads. Cached input is
        // billed at the cache_read rate, not the input rate.
        let est = cost.estimate(1_000_000, 0, 900_000, 0);
        let expected = (100_000.0 / 1_000_000.0) * 4.5 + (900_000.0 / 1_000_000.0) * 1.0;
        assert!((est - expected).abs() < 1e-9, "{est} != {expected}");
    }

    #[test]
    fn cost_estimate_clamps_negative_and_zeroes() {
        let cost = Cost {
            input: 4.5,
            output: 13.5,
            cache_read: 1.0,
            cache_write: 0.0,
        };
        // Cache tokens exceeding prompt must not produce a negative uncached
        // remainder, and negative inputs clamp to zero.
        assert_eq!(cost.estimate(0, 0, 0, 0), 0.0);
        assert!(cost.estimate(-5, -5, 0, 0) >= 0.0);
        assert!(cost.estimate(10, 0, 100, 0) >= 0.0);
    }

    #[test]
    fn derives_max_completion_tokens_field_from_supported_parameters() {
        let supported = vec![
            "max_tokens".to_string(),
            "max_completion_tokens".to_string(),
        ];

        let compat = derive_thinking_compat(&supported, Some("GPT"));

        assert_eq!(
            compat
                .get("maxTokensField")
                .and_then(|value| value.as_str()),
            Some("max_completion_tokens")
        );
    }

    #[test]
    fn keeps_default_max_tokens_field_when_not_advertised() {
        let supported = vec!["max_tokens".to_string()];

        let compat = derive_thinking_compat(&supported, None);

        assert!(!compat.contains_key("maxTokensField"));
    }

    // ── provider_similarity ──

    #[test]
    fn provider_similarity_exact_match() {
        assert_eq!(provider_similarity("openai", "openai"), 1.0);
    }

    #[test]
    fn provider_similarity_contains() {
        // "azurefo" contains neither "openai" nor vice versa, but falls
        // through to group matching.
        assert!(provider_similarity("azurefo", "openai") > 0.0);
    }

    #[test]
    fn provider_similarity_different_groups() {
        assert_eq!(provider_similarity("openai", "deepseek"), 0.0);
    }

    // ── find_best_builtin_match ──

    fn make_model(id: &str, provider: &str) -> Model {
        Model {
            id: id.to_string(),
            provider: provider.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn effective_max_tokens_caps_a_catalog_limit_that_equals_the_window() {
        // Kimi's `/v1/models` reports `max_tokens == context_length` because
        // input and output share one window. Reserving that used to leave the
        // whole window unavailable for input (`window - reserve - margin <= 0`),
        // failing every request of the session, including the first.
        let kimi = Model {
            id: "kimi-k3".into(),
            context_window: 1_048_576,
            max_tokens: 1_048_576,
            reasoning: true,
            ..Default::default()
        };
        assert_eq!(super::effective_max_tokens(&kimi), super::MAX_OUTPUT_TOKENS);
        assert_eq!(
            super::effective_max_tokens(&Model {
                context_window: 262_144,
                max_tokens: 262_144,
                ..Default::default()
            }),
            super::MAX_OUTPUT_TOKENS
        );
    }

    #[test]
    fn effective_max_tokens_caps_at_a_quarter_of_a_small_window() {
        // The absolute ceiling is far above a small model's window, so the
        // proportional bound is what applies: a 131 072-token model cannot
        // reserve 100 000 of it for one response.
        let model = Model {
            context_window: 131_072,
            max_tokens: 100_000,
            reasoning: true,
            ..Default::default()
        };
        assert_eq!(super::effective_max_tokens(&model), 32_768);
    }

    #[test]
    fn effective_max_tokens_leaves_a_limit_under_both_caps_alone() {
        for (window, declared) in [
            (262_144, 32_768),   // doubao-seed: unchanged
            (1_000_000, 65_500), // qwen3.7: just under the absolute ceiling
        ] {
            let model = Model {
                context_window: window,
                max_tokens: declared,
                reasoning: true,
                ..Default::default()
            };
            assert_eq!(super::effective_max_tokens(&model), declared);
        }
    }

    #[test]
    fn capped_output_tokens_without_a_window_keeps_only_the_absolute_ceiling() {
        // An unknown window is "not configured", never "no room": a user model
        // without `contextWindow` must keep working.
        assert_eq!(super::capped_output_tokens(1_048_576, 0), 65_536);
        assert_eq!(super::capped_output_tokens(-1, 0), 0);
        assert_eq!(super::capped_output_tokens(8_192, -5), 8_192);
    }

    #[test]
    fn effective_max_tokens_uses_fallback_only_when_missing() {
        let thinking = Model {
            thinking_levels: vec!["high".to_string()],
            ..Default::default()
        };
        let plain = Model::default();
        assert_eq!(super::effective_max_tokens(&thinking), 32000);
        assert_eq!(super::effective_max_tokens(&plain), 16384);
    }

    #[test]
    fn effective_max_tokens_bounds_the_fallback_by_the_window_too() {
        // The fallback is a declared limit like any other: on a 32K model it
        // would otherwise reserve the entire window.
        let small = Model {
            context_window: 32_000,
            reasoning: true,
            ..Default::default()
        };
        assert_eq!(super::effective_max_tokens(&small), 8_000);
    }

    #[test]
    fn find_best_builtin_match_no_candidates() {
        let builtins = vec![make_model("gpt-4", "openai")];
        let user = make_model("claude-opus-4-8", "realapi");
        assert!(find_best_builtin_match(&user, &builtins).is_none());
    }

    #[test]
    fn find_best_builtin_match_single_candidate() {
        let builtins = vec![make_model("gpt-4", "openai")];
        let user = make_model("gpt-4", "azurefo");
        let result = find_best_builtin_match(&user, &builtins);
        assert!(result.is_some());
        assert_eq!(result.unwrap().provider, "openai");
    }

    #[test]
    fn find_best_builtin_match_picks_by_provider_similarity() {
        let builtins = vec![
            make_model("gpt-5.6-sol", "amazon-bedrock"),
            make_model("gpt-5.6-sol", "openai"),
        ];
        let user = make_model("gpt-5.6-sol", "azurefo");
        let result = find_best_builtin_match(&user, &builtins);
        assert!(result.is_some());
        // azurefo should be closer to openai than amazon-bedrock
        assert_eq!(result.unwrap().provider, "openai");
    }

    // ── enrich_user_models ──

    fn make_builtin_deepseek_v4() -> Model {
        let mut compat = HashMap::new();
        compat.insert("thinkingFormat".to_string(), json!("deepseek"));
        compat.insert(
            "requiresReasoningContentOnAssistantMessages".to_string(),
            json!(true),
        );

        Model {
            id: "deepseek-v4-pro".to_string(),
            name: "DeepSeek V4 Pro".to_string(),
            provider: "deepseek".to_string(),
            reasoning: true,
            input: vec!["text".to_string(), "image".to_string()],
            context_window: 1000000,
            max_tokens: 384000,
            cost: Cost {
                input: 1.74,
                output: 3.48,
                cache_read: 0.14,
                cache_write: 0.0,
            },
            compat,
            thinking_levels: vec!["off".to_string(), "low".to_string(), "high".to_string()],
            ..Default::default()
        }
    }

    #[test]
    fn enrich_fills_empty_compat_from_builtin() {
        let builtins = vec![make_builtin_deepseek_v4()];
        let mut models = vec![Model {
            id: "deepseek-v4-pro".to_string(),
            name: "DSv4".to_string(),
            provider: "custom-provider".to_string(),
            ..Default::default()
        }];

        enrich_user_models(&mut models, &builtins);

        let enriched = &models[0];
        assert_eq!(
            enriched
                .compat
                .get("thinkingFormat")
                .and_then(|v| v.as_str()),
            Some("deepseek")
        );
        // Levels are the user's own choice and are never back-filled: the
        // custom model above declared none, so it keeps only the implicit
        // default.
        assert!(enriched.thinking_levels.is_empty());
    }

    #[test]
    fn enrich_merges_compat_key_by_key() {
        let builtins = vec![make_builtin_deepseek_v4()];

        // User already set maxTokensField but not thinkingFormat
        let mut models = vec![Model {
            id: "deepseek-v4-pro".to_string(),
            name: "DSv4".to_string(),
            provider: "custom-provider".to_string(),
            compat: {
                let mut c = HashMap::new();
                c.insert("maxTokensField".to_string(), json!("max_completion_tokens"));
                c
            },
            ..Default::default()
        }];

        enrich_user_models(&mut models, &builtins);

        let user = &models[0];
        // User's key preserved
        assert_eq!(
            user.compat.get("maxTokensField").and_then(|v| v.as_str()),
            Some("max_completion_tokens")
        );
        // Missing keys filled from builtin
        assert_eq!(
            user.compat.get("thinkingFormat").and_then(|v| v.as_str()),
            Some("deepseek")
        );
    }

    #[test]
    fn enrich_fills_scalar_fields_from_builtin() {
        let builtins = vec![make_builtin_deepseek_v4()];
        let mut models = vec![Model {
            id: "deepseek-v4-pro".to_string(),
            name: "DSv4".to_string(),
            provider: "custom-provider".to_string(),
            ..Default::default()
        }];

        enrich_user_models(&mut models, &builtins);

        let user = &models[0];
        assert!(
            !user.reasoning,
            "enrichment must preserve the configured flag"
        );
        assert_eq!(user.input, vec!["text", "image"]);
        assert_eq!(user.context_window, 1000000);
        assert_eq!(user.max_tokens, 384000);
        assert_eq!(user.cost.input, 1.74);
        assert_eq!(user.cost.output, 3.48);
        assert_eq!(user.cost.cache_read, 0.14);
    }

    #[test]
    fn enrich_respects_user_scalar_values() {
        let builtins = vec![make_builtin_deepseek_v4()];
        let mut models = vec![Model {
            id: "deepseek-v4-pro".to_string(),
            name: "DSv4".to_string(),
            provider: "custom-provider".to_string(),
            // Explicit false must survive even when the builtin supports thinking.
            input: vec!["text".to_string()],
            context_window: 128000,
            max_tokens: 8192,
            cost: Cost {
                input: 0.5,
                output: 1.0,
                cache_read: 0.0,
                cache_write: 0.0,
            },
            ..Default::default()
        }];

        enrich_user_models(&mut models, &builtins);

        let user = &models[0];
        assert!(
            !user.reasoning,
            "the user's switch wins over builtin metadata"
        );
        // User-provided values preserved
        assert_eq!(user.input, vec!["text"]);
        assert_eq!(user.context_window, 128000);
        assert_eq!(user.max_tokens, 8192);
        assert_eq!(user.cost.input, 0.5);
        assert_eq!(user.cost.output, 1.0);
    }

    #[test]
    fn derive_max_tokens_field_from_only_max_completion_tokens() {
        // Exact gpt-5.5 scenario: only "max_completion_tokens" in supportedParameters
        let supported = vec!["max_completion_tokens".to_string()];
        let compat = derive_thinking_compat(&supported, None);
        assert_eq!(
            compat.get("maxTokensField").and_then(|v| v.as_str()),
            Some("max_completion_tokens"),
            "maxTokensField should be set when supportedParameters has max_completion_tokens"
        );
    }

    #[test]
    fn enrich_gpt55_from_builtin_preserves_derived_max_tokens_field() {
        // Simulate the builtin gpt-5.5 entries (all have empty compat_json)
        let builtins = vec![
            Model {
                id: "gpt-5.5".to_string(),
                provider: "openai".to_string(),
                reasoning: true,
                context_window: 272000,
                max_tokens: 128000,
                thinking_levels: vec!["off".to_string(), "xhigh".to_string()],
                ..Default::default()
            },
            Model {
                id: "gpt-5.5".to_string(),
                provider: "github-copilot".to_string(),
                reasoning: true,
                context_window: 400000,
                max_tokens: 128000,
                ..Default::default()
            },
        ];

        // Simulate user model from models.json: azurefo/gpt-5.5 with
        // supportedParameters: ["max_completion_tokens"]
        // After load_user_models_with_overrides processing:
        let mut compat = HashMap::new();
        // derive_thinking_compat would have set this from supportedParameters
        let derived_compat = derive_thinking_compat(&["max_completion_tokens".to_string()], None);
        for (k, v) in derived_compat {
            compat.insert(k, v);
        }

        let user = Model {
            id: "gpt-5.5".to_string(),
            provider: "azurefo".to_string(),
            reasoning: true, // loader default when omitted
            max_tokens: 0,   // user didn't set it
            compat,
            ..Default::default()
        };

        let mut models = vec![user];
        enrich_user_models(&mut models, &builtins);
        let user = &models[0];

        // After enrichment:
        // - maxTokensField from supportedParameters MUST be preserved
        assert_eq!(
            user.compat.get("maxTokensField").and_then(|v| v.as_str()),
            Some("max_completion_tokens"),
            "maxTokensField from supportedParameters should survive enrichment"
        );
        // - the loader's reasoning value is preserved
        assert!(user.reasoning);
        // - levels are never back-filled from builtin: the user declared none
        assert!(user.thinking_levels.is_empty());
    }

    #[test]
    fn enrich_no_match_does_nothing() {
        let builtins = vec![make_builtin_deepseek_v4()];
        let mut models = vec![Model {
            id: "nonexistent-model".to_string(),
            provider: "custom-provider".to_string(),
            ..Default::default()
        }];

        let original = models[0].clone();
        enrich_user_models(&mut models, &builtins);

        // No match → model unchanged
        assert_eq!(models[0].compat, original.compat);
        assert_eq!(models[0].max_tokens, original.max_tokens);
    }

    #[test]
    fn enrich_infers_max_tokens_field_for_reasoning_models() {
        // gpt-5.5 with no supportedParameters, no compat at all.
        // Builtin also has empty compat. Fallback should infer maxTokensField
        // from the OpenAI model family + chat API, independent of the switch.
        let builtins = vec![Model {
            id: "gpt-5.5".to_string(),
            provider: "openai".to_string(),
            reasoning: true,
            ..Default::default()
        }];

        let mut models = vec![Model {
            id: "gpt-5.5".to_string(),
            provider: "azurefo".to_string(),
            api: "openai-completions".to_string(),
            reasoning: false,
            ..Default::default()
        }];

        enrich_user_models(&mut models, &builtins);

        let user = &models[0];
        assert!(!user.reasoning, "explicit false must survive enrichment");
        assert_eq!(
            user.compat.get("maxTokensField").and_then(|v| v.as_str()),
            Some("max_completion_tokens"),
            "maxTokensField should be inferred for reasoning models on openai-compatible API"
        );
    }

    // ─── glob_match ────────────────────────────────────────────────────────

    #[test]
    fn glob_match_exact() {
        assert!(super::glob_match("gpt-4o", "gpt-4o"));
        assert!(!super::glob_match("gpt-4o", "gpt-4"));
    }

    #[test]
    fn glob_match_star_prefix() {
        assert!(super::glob_match("*", "anything"));
        assert!(super::glob_match("gpt-*", "gpt-4o"));
        assert!(super::glob_match("gpt-*", "gpt-3.5"));
        assert!(!super::glob_match("gpt-*", "claude-3"));
    }

    #[test]
    fn glob_match_star_suffix() {
        assert!(super::glob_match("*.txt", "file.txt"));
        assert!(!super::glob_match("*.txt", "file.rs"));
    }

    #[test]
    fn glob_match_star_middle() {
        assert!(super::glob_match("gpt*4o", "gpt-4o"));
        assert!(super::glob_match("gpt*4o", "gpt4o"));
        assert!(!super::glob_match("gpt*4o", "claude-4o"));
    }

    #[test]
    fn glob_match_multiple_stars() {
        assert!(super::glob_match("*-*-*", "a-b-c"));
        assert!(super::glob_match("*-*-*", "gpt-4o-turbo"));
        assert!(!super::glob_match("*-*-*", "a-b"));
    }

    // ─── is_openai_compatible_api ──────────────────────────────────────────

    #[test]
    fn is_openai_compatible_api_true() {
        assert!(super::is_openai_compatible_api("openai"));
        assert!(super::is_openai_compatible_api("openai-completions"));
        assert!(super::is_openai_compatible_api("chat"));
        assert!(super::is_openai_compatible_api("azure-openai-responses"));
    }

    #[test]
    fn is_openai_compatible_api_false() {
        assert!(!super::is_openai_compatible_api("anthropic"));
        assert!(!super::is_openai_compatible_api("gemini"));
        assert!(!super::is_openai_compatible_api(""));
    }

    // ─── model_accepts_images ──────────────────────────────────────────────

    #[test]
    fn model_accepts_images_returns_bool() {
        // The decision is read from the model's declared `input` list, so a
        // registry fixture pins both arms without depending on the host's
        // auth.json / models.json.
        let model = |id: &str, input: &[&str]| Model {
            provider: "cov100-fixture".into(),
            id: id.into(),
            input: input.iter().map(|kind| kind.to_string()).collect(),
            ..Default::default()
        };
        let registry = Registry {
            builtin: std::sync::Arc::new(vec![
                model("cov100-vision", &["text", "image"]),
                model("cov100-text-only", &["text"]),
            ]),
            user: vec![],
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::default(),
        };
        assert!(super::model_accepts_images_with(&registry, "cov100-vision"));
        assert!(super::model_accepts_images_with(
            &registry,
            "cov100-fixture/cov100-vision"
        ));
        assert!(!super::model_accepts_images_with(
            &registry,
            "cov100-text-only"
        ));
        // An unresolvable model takes the `unwrap_or(false)` arm: no image
        // support is assumed for a model the catalog cannot resolve.
        assert!(!super::model_accepts_images_with(
            &registry,
            "cov100-no-such-model-xyz"
        ));

        // The global entry point reads the builtin catalog, where gpt-4o
        // declares `image` input.
        assert!(
            super::model_accepts_images("gpt-4o"),
            "the builtin catalog declares image input for gpt-4o"
        );
    }

    #[test]
    fn model_accepts_images_unknown_returns_false() {
        assert!(!super::model_accepts_images(
            "definitely-not-a-real-model-xyz"
        ));
    }

    // ─── builtin_models / user_models_path / settings_path / get_default_model ──

    #[test]
    fn builtin_output_metadata_survives_conversion_and_filters_replacements() {
        let _home = crate::test_support::TestHome::new();
        let mut template = serde_json::to_value(super::builtin::init_builtin_models().remove(0))
            .expect("catalog entry serializes");
        template.as_object_mut().unwrap().remove("output");
        let legacy = serde_json::from_value(template.clone()).unwrap();
        assert_eq!(super::model_from_builtin(legacy).output, ["text"]);

        let mut models = Vec::new();
        for (id, output) in [
            ("a-image", vec!["image"]),
            ("b-embedding", vec!["embedding"]),
            ("c-empty", vec![]),
            ("z-chat", vec!["text", "image"]),
        ] {
            template["id"] = serde_json::json!(id);
            template["provider"] = serde_json::json!("fixture");
            template["output"] = serde_json::json!(output);
            let entry = serde_json::from_value(template.clone()).unwrap();
            let mut model = super::model_from_builtin(entry);
            assert_eq!(model.output, output);
            model.api_key = "fixture-key".into();
            models.push(model);
        }
        let registry = Registry {
            builtin: std::sync::Arc::new(models),
            user: vec![],
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::default(),
        };
        assert_eq!(
            registry.replacement_model("fixture/removed").as_deref(),
            Some("fixture/z-chat"),
            "non-text models sorting before chat must not become replacements"
        );
    }

    #[test]
    fn builtin_models_returns_nonempty() {
        let models = super::builtin_models();
        assert!(!models.is_empty(), "builtin models should not be empty");
    }

    #[test]
    fn user_models_path_contains_models_json() {
        let path = super::user_models_path();
        assert!(path.contains("models.json"));
    }

    #[test]
    fn settings_path_contains_settings_json() {
        let path = super::settings_path();
        assert!(path.contains("settings.json"));
    }

    #[test]
    fn get_default_model_returns_something() {
        // Pin the ambient environment instead of inheriting whichever isolated
        // home a previously-run test left behind: without a configured, resolvable
        // default the two lines below are covered or not depending on test ORDER
        // (measured: identical source reported them covered in one run and
        // uncovered in the next), which is not an assertion about this code.
        let home = crate::test_support::TestHome::new();
        let candidate = Registry::new()
            .all_models()
            .into_iter()
            .find(|model| {
                model.provider != "future" && model.output.iter().any(|kind| kind == "text")
            })
            .expect("the builtin catalog has a non-future text model");
        let chosen = format!("{}/{}", candidate.provider, candidate.id);
        let auth_path = home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            serde_json::json!({ candidate.provider.clone(): {"type": "api_key", "key": "sk-cov100"} })
                .to_string(),
        )
        .unwrap();
        std::fs::write(
            home.settings_path(),
            serde_json::json!({ "defaultModel": chosen }).to_string(),
        )
        .unwrap();

        // Whatever this host has configured, a named default must be an id the
        // same catalog can resolve — never a half-formatted `provider//id` or a
        // stale preference pointing at a model that no longer exists. With the
        // pinned home the selection must also return the configured choice.
        let id = super::get_default_model()
            .expect("a configured, credentialed default must resolve to a model");
        let resolved = super::Registry::new().resolve(&id).is_some();
        assert!(resolved, "unresolvable default model: {id:?}");
        assert_eq!(
            id, chosen,
            "the configured choice must win over the heuristics"
        );

        // The selection rule, against registries built in the test so the
        // result does not depend on the host's auth.json / settings.json.
        let model = |provider: &str, id: &str, output: &[&str], key: &str| Model {
            provider: provider.into(),
            id: id.into(),
            output: output.iter().map(|kind| kind.to_string()).collect(),
            api_key: key.into(),
            ..Default::default()
        };
        let auth_without_future =
            crate::AuthStore::from_json(r#"{"cov100-fixture":{"type":"api_key","key":"k"}}"#)
                .expect("fixture auth parses");
        let registry = Registry {
            builtin: std::sync::Arc::new(vec![
                // Text-capable and first in the catalog, but no credentials
                // anywhere → never the default.
                model("cov100-unconfigured", "cov100-text", &["text"], ""),
                // Credentialed through the auth store (empty inline key).
                model("cov100-fixture", "cov100-auth-text", &["text"], ""),
                // Credentialed inline, but not text-capable → never a default.
                model("cov100-fixture", "cov100-vision", &["image"], "inline"),
            ]),
            user: vec![],
            provider_overrides: HashMap::new(),
            auth_store: auth_without_future.clone(),
        };
        assert_eq!(
            super::get_default_model_with(&registry).as_deref(),
            Some("cov100-fixture/cov100-auth-text"),
            "the first credentialed *text* model must win, not the first catalog entry"
        );

        // A configured `future` provider short-circuits to its flagship model,
        // even when an earlier text model is credentialed.
        let auth_with_future =
            crate::AuthStore::from_json(r#"{"future":{"type":"api_key","key":"f"}}"#)
                .expect("fixture auth parses");
        let future_registry = Registry {
            builtin: std::sync::Arc::new(vec![
                model("cov100-fixture", "cov100-auth-text", &["text"], "inline"),
                model("future", "deepseek-v4-pro", &["text"], ""),
            ]),
            user: vec![],
            provider_overrides: HashMap::new(),
            auth_store: auth_with_future.clone(),
        };
        // A configured Future provider no longer short-circuits to a hard-coded
        // flagship. Its default is whatever the *platform* declares — an
        // explicit `default: true`, else the first recommended entry — and that
        // is carried in the catalogue cache. With no catalogue fetched here,
        // the first credentialed text model wins.
        assert_eq!(
            super::get_default_model_with(&future_registry).as_deref(),
            Some("cov100-fixture/cov100-auth-text"),
            "without a platform-declared default, the first credentialed text model wins"
        );
    }

    // ─── provider_similarity additional ────────────────────────────────────

    #[test]
    fn provider_similarity_same_string_always_one() {
        assert_eq!(provider_similarity("any", "any"), 1.0);
    }

    // ─── Registry ──────────────────────────────────────────────────────────

    #[test]
    fn registry_new_creates_instance() {
        let reg = super::Registry::new();
        let models = reg.all_models();
        assert!(!models.is_empty(), "registry should have models");
    }

    #[test]
    fn registry_resolve_existing_model() {
        let reg = super::Registry::new();
        let models = reg.all_models();
        let first = models.first().expect("builtin catalog is non-empty");
        let resolved = reg.resolve(&first.id);
        assert!(resolved.is_some());
        assert_eq!(resolved.unwrap().id, first.id);
    }

    /// The qualified lookup is allocation-free, so it must answer exactly like
    /// the `format!("{provider}/{id}") == target` comparison it replaced — for
    /// every shape the resolver can see, including the two that a naive
    /// rewrite gets wrong: an empty provider (joined form starts with `/`) and
    /// a model id that itself contains slashes (splitting on the FIRST `/`
    /// would truncate the id).
    #[test]
    fn qualified_match_matches_the_allocating_form_everywhere() {
        for (provider, id, target) in [
            ("openai", "gpt-4o", "openai/gpt-4o"),
            ("openai", "gpt-4o", "openai/gpt-4o-mini"),
            ("openai", "gpt-4o", "gpt-4o"),
            ("openai", "gpt-4o", "openai/"),
            ("openai", "", "openai/"),
            ("openai", "", "openai"),
            ("", "gpt-4o", "/gpt-4o"),
            ("", "gpt-4o", "gpt-4o"),
            ("a/b", "c", "a/b/c"),
            ("first", "family/model", "first/family/model"),
            ("second", "family/model", "first/family/model"),
            ("special", "unique/slash", "special/unique/slash"),
            ("special", "unique/slash", "unique/slash"),
            ("openai", "gpt-4o", ""),
        ] {
            assert_eq!(
                super::matches_qualified_id(provider, id, target),
                format!("{provider}/{id}") == target,
                "provider={provider:?} id={id:?} target={target:?}"
            );
        }
    }

    #[test]
    fn resolver_preserves_qualified_provider_identity_and_bare_slash_ids() {
        let model = |provider: &str, id: &str| Model {
            provider: provider.into(),
            id: id.into(),
            ..Default::default()
        };
        let registry = Registry {
            builtin: std::sync::Arc::new(vec![]),
            user: vec![
                model("first", "family/model"),
                model("second", "family/model"),
                model("special", "unique/slash"),
            ],
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::default(),
        };
        assert_eq!(
            registry.resolve("first/family/model").unwrap().provider,
            "first"
        );
        assert_eq!(
            registry.resolve("second/family/model").unwrap().provider,
            "second"
        );
        assert_eq!(
            registry.resolve("unique/slash").unwrap().provider,
            "special"
        );
        assert!(registry.resolve("missing/slash").is_none());
    }

    #[test]
    fn registry_resolve_nonexistent_returns_none() {
        let reg = super::Registry::new();
        assert!(reg.resolve("definitely-not-real-model-xyz").is_none());
    }

    #[test]
    fn registry_resolve_provider_slash_format() {
        let reg = super::Registry::new();
        let models = reg.all_models();
        let first = models.first().expect("builtin catalog is non-empty");
        let full_id = format!("{}/{}", first.provider, first.id);
        let resolved = reg.resolve(&full_id);
        assert!(resolved.is_some());
    }

    #[test]
    fn registry_default_for_provider() {
        let reg = super::Registry::new();
        let models = reg.all_models();
        let first = models.first().expect("builtin catalog is non-empty");
        let resolved = reg.default_for_provider(&first.provider);
        assert!(resolved.is_some());
    }

    #[test]
    fn registry_resolve_scope_with_star() {
        // Only credential-reachable models are in scope: `cov100-fixture` is
        // credentialed through the auth store, `cov100-other` is not.
        let auth =
            crate::AuthStore::from_json(r#"{"cov100-fixture":{"type":"api_key","key":"k"}}"#)
                .expect("fixture auth parses");
        let model = |provider: &str, id: &str| Model {
            provider: provider.into(),
            id: id.into(),
            ..Default::default()
        };
        let registry = Registry {
            builtin: std::sync::Arc::new(vec![
                model("cov100-fixture", "cov100-alpha"),
                model("cov100-other", "cov100-unconfigured"),
                model("cov100-fixture", "cov100-beta"),
            ]),
            user: vec![],
            provider_overrides: HashMap::new(),
            auth_store: auth.clone(),
        };

        // `*` matches every credentialed model in catalog order; the
        // unconfigured provider is filtered out before matching.
        assert_eq!(
            registry.resolve_scope(&["*".to_string()], &auth),
            vec!["cov100-alpha".to_string(), "cov100-beta".to_string()]
        );
        // The bare provider name is itself a valid pattern.
        assert_eq!(
            registry.resolve_scope(&["cov100-fixture".to_string()], &auth),
            vec!["cov100-alpha".to_string(), "cov100-beta".to_string()]
        );
        // A pattern matching nothing yields an empty scope rather than falling
        // back to the whole catalog.
        assert!(registry
            .resolve_scope(&["cov100-no-such-model".to_string()], &auth)
            .is_empty());
    }

    // ─── derive_thinking_compat ────────────────────────────────────────────

    #[test]
    fn derive_thinking_compat_none_reasoning() {
        let compat = derive_thinking_compat(&[], None);
        assert!(compat.is_empty());
    }

    #[test]
    fn derive_thinking_compat_glm() {
        let compat = derive_thinking_compat(&[], Some("GLM"));
        assert!(!compat.is_empty());
        assert_eq!(
            compat.get("thinkingFormat").and_then(|v| v.as_str()),
            Some("zai")
        );
    }

    #[test]
    fn derive_thinking_compat_with_reasoning_params() {
        let supported = vec!["reasoning_effort".to_string()];
        let compat = derive_thinking_compat(&supported, None);
        assert!(!compat.is_empty());
        assert_eq!(
            compat.get("thinkingFormat").and_then(|v| v.as_str()),
            Some("deepseek")
        );
    }

    #[test]
    fn derive_thinking_compat_with_enable_thinking() {
        let supported = vec!["enable_thinking".to_string()];
        let compat = derive_thinking_compat(&supported, None);
        assert!(!compat.is_empty());
        assert_eq!(
            compat.get("thinkingFormat").and_then(|v| v.as_str()),
            Some("qwen")
        );
    }

    #[test]
    fn derive_thinking_compat_with_reasoning_split() {
        let supported = vec!["reasoning_split".to_string()];
        let compat = derive_thinking_compat(&supported, None);
        assert!(!compat.is_empty());
        assert_eq!(
            compat.get("thinkingFormat").and_then(|v| v.as_str()),
            Some("reasoning-split")
        );
    }

    // ─── load_user_models_with_overrides ────────────────────────────────────

    #[test]
    fn load_user_models_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        let content = r#"{
            "providers": {
                "custom": {
                    "baseUrl": "https://custom.api.com/v1",
                    "apiKey": "sk-custom",
                    "api": "openai",
                    "models": [{
                        "id": "custom-model",
                        "name": "Custom Model",
                        "reasoning": true,
                        "contextWindow": 64000,
                        "maxTokens": 4096,
                        "modalities": ["text", "image"],
                        "cost": {"input": 1.0, "output": 2.0, "cacheRead": 0.5, "cacheWrite": 0.3}
                    }]
                }
            }
        }"#;
        std::fs::write(&path, content).unwrap();

        let (models, overrides) =
            super::load_user_models_with_overrides(path.to_str().unwrap()).unwrap();

        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "custom-model");
        assert_eq!(models[0].provider, "custom");
        assert_eq!(models[0].api_key, "sk-custom");
        assert!(models[0].reasoning);
        assert_eq!(models[0].context_window, 64000);
        assert_eq!(models[0].max_tokens, 4096);
        assert_eq!(models[0].cost.input, 1.0);
        assert_eq!(models[0].cost.output, 2.0);
        assert_eq!(overrides.len(), 1);
        assert_eq!(
            overrides["custom"].base_url.as_deref(),
            Some("https://custom.api.com/v1")
        );
    }

    #[test]
    fn load_user_models_missing_file_errors() {
        let result = super::load_user_models_with_overrides("/no/such/file.json");
        assert!(result.is_err());
    }

    /// `skipTlsVerify` is provider-level state: it has to come out of models.json
    /// on the models it declares *and* as an override, because a custom provider
    /// whose entry a client only partly rewrote still resolves through the
    /// override path.
    #[test]
    fn load_user_models_reads_skip_tls_verify() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        std::fs::write(
            &path,
            r#"{
                "providers": {
                    "gateway": {
                        "baseUrl": "https://gateway.internal/v1",
                        "skipTlsVerify": true,
                        "models": [{ "id": "m1", "name": "M1" }]
                    },
                    "plain": {
                        "baseUrl": "https://plain.example/v1",
                        "models": [{ "id": "m2", "name": "M2" }]
                    }
                }
            }"#,
        )
        .unwrap();

        let (models, overrides) =
            super::load_user_models_with_overrides(path.to_str().unwrap()).unwrap();

        let gateway = models.iter().find(|m| m.id == "m1").unwrap();
        assert!(gateway.skip_tls_verify, "the declared model inherits it");
        let plain = models.iter().find(|m| m.id == "m2").unwrap();
        assert!(!plain.skip_tls_verify, "absent means verification stays on");

        assert_eq!(overrides["gateway"].skip_tls_verify, Some(true));
        assert_eq!(
            overrides["plain"].skip_tls_verify, None,
            "an absent key must stay absent, so a model carrying it is not reset"
        );
    }

    /// A `skipTlsVerify`-only entry still produces a provider override.
    ///
    /// This is the shape the provider view can leave behind: the flag is a
    /// property of a provider the user edits, and the override is what carries
    /// it to the built-in models resolved under that provider id.
    #[test]
    fn a_skip_tls_verify_only_entry_still_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        std::fs::write(&path, r#"{"providers":{"gateway":{"skipTlsVerify":true}}}"#).unwrap();

        let (models, overrides) =
            super::load_user_models_with_overrides(path.to_str().unwrap()).unwrap();
        assert!(models.is_empty());
        assert_eq!(overrides["gateway"].skip_tls_verify, Some(true));
    }

    /// The override is applied both ways: `true` reaches a model that did not
    /// carry it, and an explicit `false` clears one that did.
    #[test]
    fn apply_override_sets_and_clears_skip_tls_verify() {
        let reg_with = |skip_tls_verify: bool| Registry {
            builtin: std::sync::Arc::new(vec![]),
            user: vec![],
            provider_overrides: HashMap::from([(
                "gateway".to_string(),
                ProviderOverride {
                    skip_tls_verify: Some(skip_tls_verify),
                    ..Default::default()
                },
            )]),
            auth_store: crate::AuthStore::default(),
        };

        let mut model = Model {
            provider: "gateway".to_string(),
            ..Default::default()
        };
        reg_with(true).apply_override(&mut model);
        assert!(model.skip_tls_verify);

        // The user turned the switch back off: the stored model entry may still
        // say `true`, and the explicit provider-level `false` must win.
        model.skip_tls_verify = true;
        reg_with(false).apply_override(&mut model);
        assert!(!model.skip_tls_verify);
    }

    /// A provider entry that never mentions the flag must not clear it.
    #[test]
    fn apply_override_without_skip_tls_verify_leaves_the_model_alone() {
        let reg = Registry {
            builtin: std::sync::Arc::new(vec![]),
            user: vec![],
            provider_overrides: HashMap::from([(
                "gateway".to_string(),
                ProviderOverride {
                    base_url: Some("https://gateway.internal/v1".to_string()),
                    ..Default::default()
                },
            )]),
            auth_store: crate::AuthStore::default(),
        };
        let mut model = Model {
            provider: "gateway".to_string(),
            skip_tls_verify: true,
            ..Default::default()
        };
        reg.apply_override(&mut model);
        assert!(model.skip_tls_verify);
    }

    #[test]
    fn load_user_models_no_providers_returns_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.json");
        std::fs::write(&path, r#"{}"#).unwrap();

        let (models, overrides) =
            super::load_user_models_with_overrides(path.to_str().unwrap()).unwrap();

        assert!(models.is_empty());
        assert!(overrides.is_empty());
    }

    #[test]
    fn load_user_models_provider_without_models() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("override-only.json");
        std::fs::write(
            &path,
            r#"{
            "providers": {
                "test": {
                    "baseUrl": "https://test.api.com/v1",
                    "apiKey": "key123"
                }
            }
        }"#,
        )
        .unwrap();

        let (models, overrides) =
            super::load_user_models_with_overrides(path.to_str().unwrap()).unwrap();

        assert!(models.is_empty());
        assert_eq!(overrides.len(), 1);
        assert_eq!(
            overrides["test"].base_url.as_deref(),
            Some("https://test.api.com/v1")
        );
    }

    // ── coverage batch: merge/override/scope arms ───────────────────────────

    #[test]
    fn provider_similarity_scores() {
        assert_eq!(provider_similarity("openai", "OPENAI"), 1.0);
        assert_eq!(provider_similarity("openai", "openai-azure"), 0.9);
        assert_eq!(provider_similarity("gpt-4", "gpt4"), 0.8);
        // Normalized containment without raw containment.
        assert_eq!(provider_similarity("gpt4o", "gpt-4o-mini"), 0.7);
        // Same known group → bonus over unrelated.
        let grouped = provider_similarity("openai", "azure");
        let unrelated = provider_similarity("openai", "zzz");
        assert!(grouped > unrelated, "{grouped} vs {unrelated}");
    }

    #[test]
    fn registry_merges_user_provider_models_and_overrides() {
        let home = crate::test_support::TestHome::new();
        let models_path = home.models_path();
        std::fs::create_dir_all(models_path.parent().unwrap()).unwrap();
        std::fs::write(
            &models_path,
            r#"{
              "providers": {
                "custom": {
                  "api": "openai-completions",
                  "baseUrl": "https://custom.example.com/v1",
                  "apiKey": "sk-custom",
                  "compat": {"providerFlag": true},
                  "thinkingLevels": ["off", "low", "high"],
                  "models": [
                    {
                      "id": "custom-model",
                      "name": "Custom Model",
                      "supportedParameters": ["max_completion_tokens"],
                      "compat": {"modelFlag": "on"},
                      "limit": {"context": 99999, "output": 4096}
                    }
                  ]
                },
                "deepseek": {"baseUrl": "https://proxy.example.com/v1", "apiKey": "sk-override"}
              }
            }"#,
        )
        .unwrap();

        let reg = super::Registry::new();
        // User model via exact-id resolve.
        let m = reg.resolve("custom-model").expect("user model resolves");
        assert_eq!(m.provider, "custom");
        assert_eq!(m.api, "openai-completions");
        assert_eq!(m.api_key, "sk-custom");
        assert_eq!(m.context_window, 99999);
        assert_eq!(m.max_tokens, 4096);
        // supportedParameters derived the maxTokensField compat…
        assert_eq!(
            m.compat.get("maxTokensField").and_then(|v| v.as_str()),
            Some("max_completion_tokens")
        );
        // …model-level compat overrides per-key…
        assert_eq!(
            m.compat.get("modelFlag").and_then(|v| v.as_str()),
            Some("on")
        );
        // …and provider-level compat / declared levels filled the rest.
        assert_eq!(m.compat.get("providerFlag"), Some(&json!(true)));
        assert_eq!(
            m.thinking_levels,
            vec!["off".to_string(), "low".to_string(), "high".to_string()],
            "provider-level thinkingLevels are inherited"
        );

        // Provider override rewrites the builtin model's endpoint + key.
        let gpt = reg
            .resolve("deepseek/deepseek-chat")
            .expect("builtin resolves");
        assert_eq!(gpt.base_url, "https://proxy.example.com/v1");
        assert_eq!(gpt.api_key, "sk-override");
    }

    #[test]
    fn registry_resolve_scope_matches_globs_and_providers() {
        let home = crate::test_support::TestHome::new();
        let auth_path = home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            r#"{"openai": {"type": "api_key", "key": "sk-x"},
                "deepseek": {"type": "api_key", "key": "sk-y"}}"#,
        )
        .unwrap();
        let reg = super::Registry::new();
        let auth = crate::AuthStore::load();

        let scoped = reg.resolve_scope(&["deepseek/*".to_string()], &auth);
        assert!(!scoped.is_empty());
        assert!(scoped.iter().all(|id| !id.is_empty()));

        let by_provider = reg.resolve_scope(&["deepseek".to_string()], &auth);
        assert!(!by_provider.is_empty());

        let exact = reg.resolve_scope(&["deepseek-chat".to_string()], &auth);
        assert!(exact.contains(&"deepseek-chat".to_string()));

        assert!(reg
            .resolve_scope(&["no-such-provider/*".to_string()], &auth)
            .is_empty());
    }

    #[test]
    fn default_model_prefers_user_choice_when_credentialed() {
        let home = crate::test_support::TestHome::new();
        let auth_path = home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            r#"{"deepseek": {"type": "api_key", "key": "sk-x"}}"#,
        )
        .unwrap();
        std::fs::write(
            home.settings_path(),
            r#"{"defaultModel": "deepseek/deepseek-chat"}"#,
        )
        .unwrap();
        let reg = super::Registry::new();
        let chosen = super::get_default_model_with(&reg).expect("a default resolves");
        assert_eq!(chosen, "deepseek/deepseek-chat");
    }

    #[test]
    fn locally_saved_default_outranks_the_platform_declaration() {
        // The user picked `deepseek-flash` in Settings → Models while the
        // platform catalogue declares `kimi-k3.1-pro`: the explicit local
        // choice is what new sessions start on.
        let auth = crate::AuthStore::from_json(r#"{"future":{"type":"api_key","key":"f"}}"#)
            .expect("fixture auth parses");
        let flash = make_model("deepseek-flash", "future");
        let kimi = make_model("kimi-k3.1-pro", "future");
        let all = vec![flash, kimi];

        assert_eq!(
            super::resolve_default_model(
                &all,
                &auth,
                Some("kimi-k3.1-pro"),
                "future/deepseek-flash",
            )
            .as_deref(),
            Some("future/deepseek-flash")
        );

        // With nothing saved the platform declaration is the default.
        assert_eq!(
            super::resolve_default_model(&all, &auth, Some("kimi-k3.1-pro"), "").as_deref(),
            Some("future/kimi-k3.1-pro")
        );
        // No platform declaration (a BYOK-only catalogue): the saved choice is
        // still honoured, which is what keeps a local default meaningful.
        assert_eq!(
            super::resolve_default_model(&all, &auth, None, "future/deepseek-flash").as_deref(),
            Some("future/deepseek-flash")
        );

        // A hidden saved choice falls through to the platform declaration.
        let mut hidden_saved = vec![
            make_model("deepseek-flash", "future"),
            make_model("kimi-k3.1-pro", "future"),
        ];
        hidden_saved[0].hide = true;
        assert_eq!(
            super::resolve_default_model(
                &hidden_saved,
                &auth,
                Some("kimi-k3.1-pro"),
                "future/deepseek-flash",
            )
            .as_deref(),
            Some("future/kimi-k3.1-pro")
        );

        // A platform default that is hidden or uncredentialed falls through
        // instead of being returned anyway.
        let mut withdrawn = make_model("kimi-k3.1-pro", "future");
        withdrawn.hide = true;
        let uncredentialed = crate::AuthStore::from_json(r#"{}"#).expect("fixture auth parses");
        assert_eq!(
            super::resolve_default_model(
                &[withdrawn, make_model("deepseek-flash", "future")],
                &uncredentialed,
                Some("kimi-k3.1-pro"),
                "future/deepseek-flash",
            ),
            None,
            "neither candidate is callable"
        );
    }

    #[test]
    fn enrich_user_models_fills_from_builtin_match() {
        let builtins = vec![Model {
            reasoning: true,
            headers: [("X-Custom".to_string(), "v".to_string())]
                .into_iter()
                .collect(),
            ..make_model("gpt-4", "openai")
        }];
        let mut user = vec![Model {
            thinking_levels: vec!["low".to_string()],
            ..make_model("gpt-4", "custom")
        }];
        enrich_user_models(&mut user, &builtins);
        assert!(!user[0].reasoning, "configured flag is preserved");
        assert_eq!(
            user[0].headers.get("X-Custom").map(String::as_str),
            Some("v")
        );
        // Levels are the user's own declaration and are never merged from the
        // builtin catalog.
        assert_eq!(user[0].thinking_levels, vec!["low".to_string()]);
    }

    #[test]
    fn apply_override_with_only_api_key_leaves_base_url() {
        let mut overrides = HashMap::new();
        overrides.insert(
            "testprov".to_string(),
            ProviderOverride {
                base_url: None,
                api_key: Some("override-key".to_string()),
                ..Default::default()
            },
        );
        let reg = Registry {
            builtin: std::sync::Arc::new(vec![]),
            user: vec![],
            provider_overrides: overrides,
            auth_store: crate::AuthStore::default(),
        };
        let mut model = Model {
            provider: "testprov".to_string(),
            base_url: "https://original.example".to_string(),
            api_key: "original-key".to_string(),
            ..Default::default()
        };
        reg.apply_override(&mut model);
        assert_eq!(model.base_url, "https://original.example");
        assert_eq!(model.api_key, "override-key");
    }

    #[test]
    fn all_models_user_model_replaces_builtin_with_same_id() {
        let builtin = make_model("shared-id", "testprov");
        let mut user = make_model("shared-id", "testprov");
        user.name = "User Override".to_string();
        let reg = Registry {
            builtin: std::sync::Arc::new(vec![builtin]),
            user: vec![user],
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::default(),
        };
        let models = reg.all_models();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].name, "User Override");
    }

    #[test]
    fn all_models_keeps_same_id_from_different_providers() {
        let builtin = make_model("shared-id", "provider-a");
        let user = make_model("shared-id", "provider-b");
        let reg = Registry {
            builtin: std::sync::Arc::new(vec![builtin]),
            user: vec![user],
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::default(),
        };
        let models = reg.all_models();
        assert_eq!(models.len(), 2);
        assert_eq!(
            reg.resolve("provider-a/shared-id").unwrap().provider,
            "provider-a"
        );
        assert_eq!(
            reg.resolve("provider-b/shared-id").unwrap().provider,
            "provider-b"
        );
    }

    #[test]
    fn builtin_provider_summaries_skips_hidden_future_and_providerless() {
        let mut hidden = make_model("hidden-model", "testprov");
        hidden.hide = true;
        let future = make_model("future-model", "future");
        let no_provider = make_model("orphan-model", "");
        let reg = Registry {
            builtin: std::sync::Arc::new(vec![
                hidden,
                future,
                no_provider,
                make_model("visible", "testprov"),
            ]),
            user: vec![],
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::default(),
        };
        let summaries = reg.builtin_provider_summaries();
        assert_eq!(summaries.len(), 1);
        assert!(summaries.contains_key("testprov"));
    }

    #[test]
    fn registry_default_matches_new() {
        let reg = Registry::default();
        assert!(!reg.all_models().is_empty());
    }

    /// The environment switch a user performs in the app rewrites the `future`
    /// auth block with a base URL and no key. Every `future/*` model then
    /// disappears from the registry (its catalogue is only injected when the
    /// key is present), which used to read as "the model was removed" and
    /// silently moved the conversation onto the global default — persisting it,
    /// so logging back in never restored the model the user had chosen.
    #[test]
    fn reference_is_stale_keeps_a_provider_whose_key_is_temporarily_gone() {
        let reg = Registry {
            builtin: std::sync::Arc::new(vec![]),
            user: vec![],
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::from_json(
                r#"{"future":{"type":"api_key","base_url":"https://test.future-os.cn/api"}}"#,
            )
            .unwrap(),
        };
        assert!(
            !reg.is_model_available("future/deepseek-flash"),
            "a keyless provider serves nothing"
        );
        assert!(
            !reg.reference_is_stale("future/deepseek-flash"),
            "a temporarily credential-less provider is not a removed one"
        );
    }

    /// A keyless catalogue is not authoritative: nothing says the model was
    /// removed, so the reference survives a cold start as well.
    #[test]
    fn reference_is_stale_keeps_a_model_that_is_still_in_the_catalogue() {
        let reg = Registry {
            builtin: std::sync::Arc::new(vec![make_model("deepseek-flash", "future")]),
            user: vec![],
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::from_json(
                r#"{"future":{"type":"api_key","base_url":"https://test.future-os.cn/api"}}"#,
            )
            .unwrap(),
        };
        assert!(!reg.reference_is_stale("future/deepseek-flash"));
    }

    /// With the provider healthy (it still serves other models), a missing
    /// model really was removed, and the reference must be replaced.
    #[test]
    fn reference_is_stale_replaces_a_model_removed_from_a_healthy_catalogue() {
        let reg = Registry {
            builtin: std::sync::Arc::new(vec![make_model("glm-5.3", "future")]),
            user: vec![],
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::from_json(
                r#"{"future":{"type":"api_key","key":"k","base_url":"https://test.future-os.cn/api"}}"#,
            )
            .unwrap(),
        };
        assert!(reg.reference_is_stale("future/deepseek-flash"));
    }

    /// A provider that no longer exists in any form is stale.
    #[test]
    fn reference_is_stale_replaces_a_removed_provider() {
        let reg = Registry {
            builtin: std::sync::Arc::new(vec![make_model("model-x", "kept")]),
            user: vec![],
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::from_json(r#"{"kept":{"type":"api_key","key":"k"}}"#)
                .unwrap(),
        };
        assert!(reg.reference_is_stale("gone/vanished"));
        assert!(reg.reference_is_stale(""));
    }

    /// Request-time fallback must stay inside the session's provider: a
    /// conversation whose provider is momentarily unusable fails with a clear
    /// error instead of silently running on (and billing) another vendor.
    #[test]
    fn request_target_never_falls_back_to_another_provider() {
        let reg = Registry {
            builtin: std::sync::Arc::new(vec![
                make_model("deepseek-flash", "future"),
                make_model("gpt-6-astra", "azure"),
            ]),
            user: vec![],
            provider_overrides: HashMap::new(),
            auth_store: crate::AuthStore::from_json(
                r#"{"future":{"type":"api_key","base_url":"https://test.future-os.cn/api"},
                    "azure":{"type":"api_key","key":"azure-key"}}"#,
            )
            .unwrap(),
        };
        assert!(
            reg.resolve_request_target("azure/gpt-6-astra").is_some(),
            "the configured provider still serves its own model"
        );
        assert!(
            reg.resolve_request_target("future/deepseek-flash")
                .is_none(),
            "an unusable provider must not borrow another provider's model"
        );
    }

    /// A split is "unset" until something was actually priced, which is what
    /// keeps a session running on a price-less model from being shown as a
    /// zero-cost run.
    #[test]
    fn a_cost_split_is_unset_until_a_charge_is_priced() {
        let mut split = CostSplit::default();
        assert!(split.is_unset(), "nothing priced yet");
        split.add([0.5, 0.25, 0.0, 1.0]);
        assert!(!split.is_unset(), "a priced category is not unset");
        let mut zero = CostSplit::default();
        zero.add([0.0, 0.0, 0.0, 0.0]);
        assert!(zero.is_unset(), "zero is not a price");
    }

    #[test]
    fn registry_injects_future_models_from_disk_cache() {
        // Serialize against future.rs tests and start from cold caches so the
        // disk seed below is the only catalog source. The cache-access guard is
        // held for the whole body: another module's registry build publishes
        // into the same process-global caches, and one that landed between the
        // reset and the assertion would answer for this seed.
        // Lock order is global: the future-models test lock first, then the
        // cache-access lock (every other test resets caches with the test lock
        // already held, so the reverse order would deadlock).
        let _cache_guard = super::future::future_models_test_lock();
        let _access = super::future::lock_cache_access();
        let home = crate::test_support::TestHome::new();
        // Acquiring HOME can wait behind other registry tests. Reset only AFTER
        // that wait: those tests may populate the cache while owning the old
        // HOME, otherwise our supposedly cold registry reads their catalog.
        super::future::reset_future_caches_for_tests();
        // Auth present (dead base URL — no network) + a disk-cached catalog
        // entry whose ID matches no builtin → pushed into the registry.
        let auth_path = home.auth_path();
        std::fs::create_dir_all(auth_path.parent().unwrap()).unwrap();
        std::fs::write(
            &auth_path,
            r#"{"future": {"type": "api_key", "key": "k", "base_url": "http://127.0.0.1:1/api"}}"#,
        )
        .unwrap();
        let future_model = Model {
            id: "future-cov-model".to_string(),
            provider: "future".to_string(),
            ..Default::default()
        };
        let cache = serde_json::json!({
            "fetched_at": 1,
            "models": [serde_json::to_value(&future_model).unwrap()],
        });
        std::fs::write(
            home.path().join(".future/agent/.future-models-cache.json"),
            serde_json::to_string(&cache).unwrap(),
        )
        .unwrap();

        let reg = Registry::new();
        assert!(
            reg.all_models()
                .iter()
                .any(|m| m.id == "future-cov-model" && m.provider == "future"),
            "cached future model must be injected into the registry"
        );
    }

    // ── same_provider_replacement ──

    /// A request-time fallback may only move to another *model*, never to
    /// another vendor: the run was admitted for one provider, and a
    /// momentarily missing credential must fail there rather than bill a
    /// different endpoint.
    #[test]
    fn a_request_time_fallback_stays_inside_the_current_models_provider() {
        let _home = crate::test_support::TestHome::new();
        let mut registry = Registry::new();
        let mut plain = make_model("a-plain", "prov");
        plain.output = vec!["text".to_string()];
        let mut recommended = make_model("z-recommended", "prov");
        recommended.output = vec!["text".to_string()];
        recommended.recommended = true;
        let mut image_only = make_model("b-image", "prov");
        image_only.output = vec!["image".to_string()];
        let mut elsewhere = make_model("a-plain", "other");
        elsewhere.output = vec!["text".to_string()];
        for model in [plain, recommended, image_only, elsewhere] {
            registry.test_insert(model);
        }

        // The recommended text model wins over the alphabetically first one,
        // the image-only model is never a text fallback, and the identically
        // named model of another provider is not a candidate at all.
        assert_eq!(
            registry.same_provider_replacement("prov/a-plain"),
            Some("prov/z-recommended".to_string())
        );
        // A reference with no provider half has no provider to defend.
        assert_eq!(registry.same_provider_replacement("a-plain"), None);
        assert_eq!(registry.same_provider_replacement("/a-plain"), None);
    }

    #[test]
    fn request_media_modalities_limit_audio_video_to_future_astra() {
        let with_media = |id: &str, provider: &str| {
            let mut model = make_model(id, provider);
            model.api = "chat".into();
            model.input = vec![
                "text".into(),
                "image".into(),
                "audio".into(),
                "video".into(),
            ];
            model.output = vec!["text".into()];
            model
        };
        let registry = Registry::from_models_and_auth(
            vec![
                with_media("gemini-2.5-flash", "gemini"),
                with_media("gemini-2.5-pro", "future"),
                with_media("gpt-6.3-astra", "future"),
            ],
            r#"{"gemini":{"type":"api_key","key":"g"},"future":{"type":"api_key","key":"f"}}"#,
        );

        let gemini = registry.request_model_input_modalities("gemini/gemini-2.5-flash");
        assert!(gemini.image, "image input follows the catalogue");
        assert!(!gemini.audio, "third-party audio stays path-manifest");
        assert!(!gemini.video, "third-party video stays path-manifest");
        assert!(registry.request_model_accepts_images("gemini/gemini-2.5-flash"));
        assert!(!registry.request_model_accepts_audio("gemini/gemini-2.5-flash"));
        assert!(!registry.request_model_accepts_video("gemini/gemini-2.5-flash"));

        let other_future = registry.request_model_input_modalities("future/gemini-2.5-pro");
        assert!(other_future.image);
        assert!(!other_future.audio);
        assert!(!other_future.video);

        let astra = registry.request_model_input_modalities("future/gpt-6.3-astra");
        assert!(astra.image && astra.audio && astra.video);
        assert!(registry.request_model_accepts_audio("future/gpt-6.3-astra"));
        assert!(registry.request_model_accepts_video("future/gpt-6.3-astra"));
    }
}
