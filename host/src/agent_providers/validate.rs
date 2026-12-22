//! Field validation for custom-provider upserts (see PLAN.md "Custom Provider
//! Field Validation"). These checks depend only on the request, so they run
//! before — and separate from — the locked models.json read-modify-write in
//! [`super::write`].

#[cfg(test)]
use serde_json::{json, Value};

use crate::auth_store::FUTURE_PROVIDER_ID;

use super::UpsertCustomProviderInput;

// Field-validation limits for custom providers. `pub(super)` because the write
// paths reuse the same caps for the built-in key / base-URL forms.
pub(super) const PROVIDER_ID_MIN_LEN: usize = 2;
pub(super) const PROVIDER_ID_MAX_LEN: usize = 40;
pub(super) const PROVIDER_NAME_MAX_LEN: usize = 40;
pub(super) const BASE_URL_MAX_LEN: usize = 2048;
pub(super) const API_KEY_MAX_LEN: usize = 512;
pub(super) const MODEL_ID_MAX_LEN: usize = 100;
pub(super) const MODEL_NAME_MAX_LEN: usize = 60;
pub(super) const MAX_MODELS: usize = 100;
/// Thinking levels one custom model may declare. The implicit `default` level
/// does not count (it is never stored), so a model can offer these on top of it.
pub(super) const MAX_THINKING_LEVELS: usize = 16;
/// Longest single thinking-level wire value.
pub(super) const MAX_THINKING_LEVEL_LEN: usize = 32;
/// The implicit thinking level: "send no thinking/effort parameter at all".
/// It is always offered, never stored, and a configured list must not name it.
pub(super) const DEFAULT_THINKING_LEVEL: &str = "default";
pub(super) const ALLOWED_APIS: [&str; 3] = ["openai-completions", "openai-responses", "anthropic"];

/// A validated model entry of a custom provider. Serialized to the models.json
/// `modalities` shape at write time ([`model_json_values`]) and mapped 1:1 to
/// the agent's `ProviderModel` proto message for the RPC write path.
#[derive(Debug, Clone)]
pub(super) struct ValidatedModel {
    pub(super) id: String,
    pub(super) name: String,
    /// Input modalities, e.g. `["text"]` or `["text", "image"]`.
    pub(super) modalities: Vec<String>,
    pub(super) context_window: i32,
    pub(super) max_tokens: i32,
    /// Legacy capability flag, round-tripped unchanged; nothing branches on it.
    pub(super) reasoning: bool,
    /// The model's thinking levels, normalized (wire values in declared order,
    /// the implicit `default` never listed). `None` = the client did not send a
    /// list, so an edit keeps the stored one; `Some([])` clears it.
    pub(super) thinking_levels: Option<Vec<String>>,
    /// Per-1M-token prices; all-zero means "unpriced" (inherit the catalog).
    pub(super) cost: ModelCost,
}

/// Per-1M-token prices of one custom model. Persisted as the models.json
/// `cost` object the agent's loader reads (`{input, output, cache_read,
/// cache_write}`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ModelCost {
    pub(super) input: f64,
    pub(super) output: f64,
    pub(super) cache_read: f64,
    pub(super) cache_write: f64,
}

impl ModelCost {
    /// True when no price was supplied — the `cost` object is then omitted so
    /// the model keeps inheriting a matching built-in catalog price. Only the
    /// local (test-only) models.json writer needs this: the RPC path forwards
    /// the raw rates and the agent decides which ones to persist.
    #[cfg(test)]
    fn is_unset(&self) -> bool {
        self.input == 0.0 && self.output == 0.0 && self.cache_read == 0.0 && self.cache_write == 0.0
    }
}

/// Serialize validated models to the models.json entry shape.
///
/// `existing` is the provider's stored `models` array, used only for entries
/// whose request omitted `thinkingLevels` (`None`): their stored list is copied
/// over so the local stand-in matches the agent, which preserves the list when
/// the proto presence bit is absent.
#[cfg(test)]
pub(super) fn model_json_values(
    models: &[ValidatedModel],
    existing: Option<&[Value]>,
) -> Vec<Value> {
    models
        .iter()
        .map(|model| {
            let mut entry = json!({
                "id": model.id,
                "name": model.name,
                "modalities": model.modalities,
                "contextWindow": model.context_window,
                "maxTokens": model.max_tokens,
                "reasoning": model.reasoning,
            });
            match &model.thinking_levels {
                Some(levels) if !levels.is_empty() => {
                    entry["thinkingLevels"] = json!(levels);
                }
                Some(_) => {}
                None => {
                    let stored = existing
                        .and_then(|entries| {
                            entries.iter().find(|previous| {
                                previous.get("id").and_then(Value::as_str)
                                    == Some(model.id.as_str())
                            })
                        })
                        .and_then(|previous| previous.get("thinkingLevels"))
                        .cloned();
                    if let Some(stored) = stored {
                        entry["thinkingLevels"] = stored;
                    }
                }
            }
            if !model.cost.is_unset() {
                entry["cost"] = json!({
                    "input": model.cost.input,
                    "output": model.cost.output,
                    "cache_read": model.cost.cache_read,
                    "cache_write": model.cost.cache_write,
                });
            }
            entry
        })
        .collect()
}

/// Normalize one model's declared thinking levels.
///
/// `None` means "not supplied" and stays `None` so an edit preserves the stored
/// list. Entries are trimmed, empties and the reserved `default` are dropped,
/// duplicates collapse onto their first occurrence, and the order is preserved.
/// Any other non-empty token is a valid wire value and travels verbatim.
fn normalize_thinking_levels(
    model_id: &str,
    levels: Option<&[String]>,
) -> Result<Option<Vec<String>>, crate::Error> {
    let Some(levels) = levels else {
        return Ok(None);
    };
    let mut normalized: Vec<String> = Vec::new();
    for raw in levels {
        let level = raw.trim();
        if level.is_empty() || level == DEFAULT_THINKING_LEVEL {
            continue;
        }
        if level.chars().count() > MAX_THINKING_LEVEL_LEN {
            return Err(format!(
                "Model `{model_id}` thinking level `{level}` is too long (max {MAX_THINKING_LEVEL_LEN})."
            )
            .into());
        }
        if normalized.iter().any(|known| known == level) {
            continue;
        }
        if normalized.len() >= MAX_THINKING_LEVELS {
            return Err(format!(
                "Model `{model_id}` cannot offer more than {MAX_THINKING_LEVELS} thinking levels."
            )
            .into());
        }
        normalized.push(level.to_string());
    }
    Ok(Some(normalized))
}

/// A custom-provider request with every field validated and normalized, ready
/// for the locked models.json read-modify-write in
/// [`super::write::upsert_custom_provider`].
#[derive(Debug)]
pub(super) struct ValidatedCustomProvider {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) api: String,
    pub(super) base_url: String,
    /// Present only when a non-empty key was supplied (trimmed); otherwise the
    /// existing key is left untouched.
    pub(super) api_key: Option<String>,
    /// Validated model entries (see [`ValidatedModel`]).
    pub(super) models: Vec<ValidatedModel>,
    /// Carried through unchanged: `Some` sets or clears the stored
    /// `skipTlsVerify`, `None` leaves it alone.
    pub(super) skip_tls_verify: Option<bool>,
    /// Carried through: true when creating a new provider (vs editing).
    pub(super) create: bool,
}

/// Validate and normalize an upsert request. Contents-dependent checks (id/name
/// uniqueness against existing entries and the built-in catalog) stay in the
/// locked write path; only request-local rules live here.
pub(super) fn validate_custom_provider(
    input: UpsertCustomProviderInput,
) -> Result<ValidatedCustomProvider, crate::Error> {
    // Provider id: lowercased, [a-z0-9_-], length-bounded, `future` reserved.
    let id = input.id.trim().to_lowercase();
    if id.is_empty() {
        return Err("Provider ID is required.".into());
    }
    if id == FUTURE_PROVIDER_ID {
        return Err(
            "`future` is reserved for built-in FutureGene; please choose another ID.".into(),
        );
    }
    if id.len() < PROVIDER_ID_MIN_LEN || id.len() > PROVIDER_ID_MAX_LEN {
        return Err(format!(
            "Provider ID length must be between {PROVIDER_ID_MIN_LEN}–{PROVIDER_ID_MAX_LEN} characters."
        )
        .into());
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err("Provider ID may only contain lowercase letters, digits, '-', and '_'.".into());
    }

    // Base URL: parseable http/https, length-bounded.
    let base_url = input.base_url.trim().to_string();
    if base_url.is_empty() {
        return Err("Base URL is required.".into());
    }
    if base_url.len() > BASE_URL_MAX_LEN {
        return Err("Base URL is too long.".into());
    }
    match reqwest::Url::parse(&base_url) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => {}
        _ => return Err("Base URL must be a valid http/https address.".into()),
    }

    // API type: must be a supported value.
    let api = {
        let trimmed = input.api.trim();
        if trimmed.is_empty() {
            "openai-completions".to_string()
        } else if ALLOWED_APIS.contains(&trimmed) {
            trimmed.to_string()
        } else {
            return Err(format!("Unsupported API type: `{trimmed}`.").into());
        }
    };

    // Name: optional (falls back to id); when given, ASCII only (no CJK / emoji /
    // full-width), restricted punctuation, length-bounded.
    let name = {
        let trimmed = input.name.trim();
        if trimmed.is_empty() {
            id.clone()
        } else {
            if trimmed.chars().count() > PROVIDER_NAME_MAX_LEN {
                return Err(format!(
                    "Provider name cannot exceed {PROVIDER_NAME_MAX_LEN} characters."
                )
                .into());
            }
            if !is_provider_name_ok(trimmed) {
                return Err(
                    "Provider name may only contain letters, digits, spaces, and _.()-; Chinese / emoji / fullwidth characters are not supported."
                        .into(),
                );
            }
            trimmed.to_string()
        }
    };

    // API key: validated here, written after models.json by the caller (so an
    // invalid key doesn't leave a half-applied change).
    let api_key = input
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if let Some(key) = api_key {
        if key.len() > API_KEY_MAX_LEN {
            return Err("API Key exceeds the maximum length.".into());
        }
        if !is_ascii_no_control(key) {
            return Err("API Key contains illegal characters.".into());
        }
    }

    // Models: validate ids/names, dedupe within the provider, cap the count.
    let mut seen_model_ids = std::collections::HashSet::new();
    let mut models: Vec<ValidatedModel> = Vec::new();
    for model in &input.models {
        let model_id = model.id.trim();
        if model_id.is_empty() {
            continue;
        }
        if model_id.len() > MODEL_ID_MAX_LEN {
            return Err(
                format!("Model ID `{model_id}` is too long (max {MODEL_ID_MAX_LEN}).").into(),
            );
        }
        if !is_model_id_ok(model_id) {
            return Err(format!("Model ID `{model_id}` contains illegal characters.").into());
        }
        if !seen_model_ids.insert(model_id.to_string()) {
            return Err(format!("Model ID `{model_id}` is duplicated.").into());
        }
        if model.context_window <= 0 || model.max_tokens <= 0 {
            return Err(
                format!("Model `{model_id}` token limits must be positive integers.").into(),
            );
        }
        if model.max_tokens > model.context_window {
            return Err(format!(
                "Model `{model_id}` maximum output tokens cannot exceed its context window."
            )
            .into());
        }
        let model_name = model.name.trim();
        let model_name = if model_name.is_empty() {
            model_id
        } else {
            if model_name.chars().count() > MODEL_NAME_MAX_LEN {
                return Err(
                    format!("Model name cannot exceed {MODEL_NAME_MAX_LEN} characters.").into(),
                );
            }
            if !is_ascii_no_control(model_name) {
                return Err(
                    format!("Model name `{model_name}` contains illegal characters.").into(),
                );
            }
            model_name
        };
        // Text is always supported; image is opt-in. Persisted as `modalities`
        // so the agent's models.json loader maps it to the model's input
        // modalities.
        let mut modalities = vec!["text".to_string()];
        if model.supports_images {
            modalities.push("image".to_string());
        }
        if model.supports_audio {
            modalities.push("audio".to_string());
        }
        if model.supports_video {
            modalities.push("video".to_string());
        }
        // Prices are optional; when given they must be finite and non-negative
        // (a negative or NaN rate would corrupt the running total the GUI
        // displays).
        let cost = ModelCost {
            input: model.input_cost,
            output: model.output_cost,
            cache_read: model.cache_read_cost,
            cache_write: model.cache_write_cost,
        };
        for (label, value) in [
            ("Input", cost.input),
            ("Output", cost.output),
            ("Cache read", cost.cache_read),
            ("Cache write", cost.cache_write),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(format!(
                    "Model `{model_id}` {label} price must be a non-negative number."
                )
                .into());
            }
        }
        models.push(ValidatedModel {
            id: model_id.to_string(),
            name: model_name.to_string(),
            modalities,
            context_window: model.context_window,
            max_tokens: model.max_tokens,
            reasoning: model.reasoning,
            thinking_levels: normalize_thinking_levels(model_id, model.thinking_levels.as_deref())?,
            cost,
        });
    }
    if models.len() > MAX_MODELS {
        return Err(format!("Number of models cannot exceed {MAX_MODELS}.").into());
    }

    Ok(ValidatedCustomProvider {
        id,
        name,
        api,
        base_url,
        api_key: api_key.map(str::to_string),
        models,
        skip_tls_verify: input.skip_tls_verify,
        create: input.create,
    })
}

/// Provider display name: ASCII letters/digits, space, and `_.()-` only —
/// rejects control chars and all non-ASCII (CJK / emoji / full-width).
fn is_provider_name_ok(value: &str) -> bool {
    value.chars().all(|c| {
        c.is_ascii()
            && !c.is_control()
            && (c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '.' | '(' | ')' | '-'))
    })
}

/// Model id: ASCII, no whitespace, plus `._:/-` (covers ids like
/// `anthropic/claude-3.5-sonnet`).
fn is_model_id_ok(value: &str) -> bool {
    !value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii()
                && !c.is_whitespace()
                && (c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-'))
        })
}

/// Free-form-ish text (model name, API key): ASCII, no control chars. Shared
/// with the built-in key form in [`super::write`].
pub(super) fn is_ascii_no_control(value: &str) -> bool {
    value.chars().all(|c| c.is_ascii() && !c.is_control())
}
