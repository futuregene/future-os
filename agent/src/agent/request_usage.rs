//! Per-response accounting. Only final, merged usage is recorded, never deltas.
use crate::{models::Model, types::Usage};
use serde_json::{json, Value};

/// A snapshot taken before dispatch: a provider reload during streaming must not
/// reprice this response or reattribute it to the session's next model.
pub(crate) struct Pricing {
    pub model: String,
    rates: crate::models::Cost,
    overrides: [bool; 4],
    codex: bool,
    tariff: Option<crate::models::gpt::Tariff>,
    opencode_priced: bool,
    tiers: Vec<(u64, crate::models::Cost)>,
}

impl Pricing {
    pub fn new(reference: &str, model: Option<&Model>) -> Self {
        let codex = model.is_some_and(|m| {
            m.provider == crate::llm::codex::PROVIDER && m.base_url == crate::llm::codex::ENDPOINT
        });
        let oc = model.filter(|m| {
            m.provider == crate::llm::opencode::PROVIDER
                && m.base_url == crate::llm::opencode::ENDPOINT
        });
        Self {
            opencode_priced: oc
                .is_some_and(|m| m.compat.get("openCodePriced") == Some(&Value::Bool(true))),
            tiers: oc
                .and_then(|m| m.compat.get("openCodeTiers"))
                .or_else(|| {
                    model
                        .filter(|m| {
                            m.provider == crate::llm::agy::PROVIDER
                                && m.base_url == crate::llm::agy::ENDPOINT
                        })
                        .and_then(|m| m.compat.get("agyTiers"))
                })
                .and_then(|t| serde_json::from_value(t.clone()).ok())
                .unwrap_or_default(),
            model: model
                .filter(|m| !m.provider.is_empty())
                .map(|m| format!("{}/{}", m.provider, m.id))
                .unwrap_or_else(|| reference.into()),
            rates: model.map(|m| m.cost.clone()).unwrap_or_default(),
            overrides: model.map(|m| m.custom_rates).unwrap_or_default(),
            codex,
            tariff: model
                .filter(|_| codex)
                .and_then(crate::models::gpt::configured),
        }
    }

    pub fn parts(&self, usage: &Usage) -> [f64; 4] {
        let writes = usage.cache_write_tokens.unwrap_or_default().max(0);
        let mut amounts = self.rates.parts(
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.cache_read_tokens.unwrap_or_default(),
            writes,
        );
        if let Some((_, tier)) = self
            .tiers
            .iter()
            .filter(|(size, _)| usage.prompt_tokens.max(0) as u64 > *size)
            .max_by_key(|(size, _)| *size)
        {
            let prices = tier.parts(
                usage.prompt_tokens,
                usage.completion_tokens,
                usage.cache_read_tokens.unwrap_or_default(),
                writes,
            );
            for (i, part) in amounts.iter_mut().enumerate() {
                if !self.overrides[i] {
                    *part = prices[i];
                }
            }
        }
        if let Some(tariff) = self.tariff {
            let meta = metadata(usage);
            let ttl12 = meta["cacheWrite12hTokens"]
                .as_i64()
                .unwrap_or_default()
                .clamp(0, writes);
            let rates = tariff.multipliers(usage.prompt_tokens, meta["serviceTier"].as_str());
            for (index, amount) in amounts.iter_mut().enumerate() {
                if !self.overrides[index] {
                    if index == 3 {
                        *amount += ttl12 as f64 * tariff.extra_write_cny() / 1_000_000.;
                    }
                    *amount *= rates[index];
                }
            }
        }
        amounts
    }

    pub fn priced(&self) -> bool {
        self.opencode_priced
            || self.tariff.is_some()
            || [
                self.rates.input,
                self.rates.output,
                self.rates.cache_read,
                self.rates.cache_write,
            ]
            .iter()
            .any(|v| *v > 0.)
            || self.overrides.iter().all(|v| *v)
    }

    fn open_code_usd(&self, usage: &Usage) -> Option<f64> {
        if !self.model.starts_with("opencode-cli/") {
            return None;
        }
        usage.provider_metadata.as_ref()?.get("opencode")?["providerCostUsd"]
            .as_f64()
            .filter(|amount| amount.is_finite() && *amount >= 0.)
    }

    /// Commit one final request under the same lock as the category split.
    /// A different provider never makes the OpenCode subtotal partial.
    pub(crate) fn record_session(
        &self,
        split: &mut crate::models::CostSplit,
        usage: &Usage,
        parts: [f64; 4],
    ) {
        split.record_request(parts, self.priced(), usage.credit_cost);
        if self.title_unknown(usage) {
            split.amounts.get_or_insert_default().estimate_partial = true;
        }
        if self.model.starts_with("opencode-cli/") {
            let amounts = split.amounts.get_or_insert_default();
            let usd = self.open_code_usd(usage);
            *amounts.open_code_partial.get_or_insert(false) |= usd.is_none();
            if let Some(cost) = usd {
                *amounts.open_code_cost_usd.get_or_insert(0.) += cost;
            }
        }
    }

    fn title_unknown(&self, u: &Usage) -> bool {
        self.model.starts_with("agy-cli/")
            && u.provider_metadata
                .as_ref()
                .and_then(|m| m.get("agy"))
                .is_some_and(|v| v["titleUsageUnknown"] == true)
    }
    pub fn record(&self, u: &Usage, parts: [f64; 4]) -> Value {
        let meta = metadata(u);
        let mut row = json!({
            "model":self.model, "requestId":meta["responseId"].as_str().map(str::to_owned).unwrap_or_else(crate::utils::generate_id),
            "inputTokens":u.prompt_tokens,"outputTokens":u.completion_tokens,
            "cacheReadTokens":u.cache_read_tokens.unwrap_or_default(),"cacheWriteTokens":u.cache_write_tokens.unwrap_or_default(),
            "source": "unknown"
        });
        if self.model.starts_with("agy-cli/") {
            if let Some(agy) = u.provider_metadata.as_ref().and_then(|m| m.get("agy")) {
                if let (Some(window), Some(used)) =
                    (agy["contextWindow"].as_u64(), agy["contextUsed"].as_u64())
                {
                    row["agyContextWindow"] = json!(window);
                    row["agyContextUsed"] = json!(used);
                }
                if agy["nativeCompaction"] == true {
                    row["agyNativeCompaction"] = json!(true);
                }
                if let Some(continued) = agy["continued"].as_bool() {
                    row["agyContinued"] = json!(continued);
                }
                if let Some(parts) = agy["fragments"].as_u64() {
                    row["agyFragments"] = json!(parts);
                }
            }
        }
        if self.title_unknown(u) {
            row["estimatePartial"] = json!(true);
            row["titleUsageUnknown"] = json!(true);
        }
        if let Some(n) = u.reasoning_tokens {
            row["reasoningTokens"] = json!(n);
        }
        if self.priced() {
            row["estimatedCostCny"] = json!(parts.iter().sum::<f64>());
            row["source"] = json!("estimate");
        }
        if let Some(cost) = u.credit_cost {
            row["creditCost"] = json!(cost);
            row["source"] = json!("provider");
        }
        // OpenCode's USD record may itself be an estimate. Preserve a true zero.
        if let Some(cost) = self.open_code_usd(u) {
            row["providerCostUsd"] = json!(cost);
        }
        if self.codex {
            // Codex's amount has no guaranteed currency. Preserve it separately;
            // it is neither a Future credit charge nor a subscription balance.
            for key in [
                "serviceTier",
                "reasoningEffort",
                "cacheWrite30mTokens",
                "cacheWrite12hTokens",
                "providerAmount",
            ] {
                if !meta[key].is_null() {
                    row[key] = meta[key].clone();
                }
            }
        }
        row
    }
}

fn metadata(u: &Usage) -> &Value {
    u.provider_metadata
        .as_ref()
        .and_then(|m| m.get("codex"))
        .unwrap_or(&Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn request_prices_use_total_input_tier_and_preserve_custom_zero() {
        let mut model = Model {
            provider: "codex-cli".into(),
            base_url: "stdio://codex".into(),
            id: "gpt-6.3-astra".into(),
            cost: crate::models::gpt::standard("gpt-6.3-astra").unwrap(),
            ..Default::default()
        };
        let mut u = Usage {
            prompt_tokens: 272000,
            completion_tokens: 100,
            cache_read_tokens: Some(270000),
            cache_write_tokens: Some(1000),
            reasoning_tokens: Some(40),
            provider_metadata: Some(serde_json::Map::from_iter([(
                "codex".into(),
                json!({"cacheWrite12hTokens":400,"responseId":"r"}),
            )])),
            ..Default::default()
        };
        let p = Pricing::new("", Some(&model));
        let short = p.parts(&u);
        u.prompt_tokens += 1;
        let long = p.parts(&u);
        for (got, want) in long.into_iter().zip([
            1001. * 112. / 1e6,
            100. * 420. / 1e6,
            270000. * 5.6 / 1e6,
            1400. * 140. / 1e6,
        ]) {
            assert!((got - want).abs() < 1e-10);
        }
        assert!((short[1] * 1.5 - long[1]).abs() < 1e-10);
        let row = p.record(&u, long);
        assert_eq!(row["requestId"], "r");
        assert_eq!(row["reasoningTokens"], 40);
        assert!(row.get("creditCost").is_none());
        model.custom_rates = [true; 4];
        model.cost = Default::default();
        u.credit_cost = Some(0.);
        let p = Pricing::new("", Some(&model));
        let row = p.record(&u, p.parts(&u));
        assert_eq!(row["estimatedCostCny"], 0.);
        assert_eq!(row["creditCost"], 0.);
    }
}
