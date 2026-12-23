//! Standard text API estimates, not a ChatGPT subscription invoice. USD per
//! million tokens, converted exactly once at the model catalogue boundary.
//! https://developers.openai.com/api/docs/pricing/
//! https://openai.com/index/gpt-5-6/ (1.25x cache writes from 5.6 onwards)
//! https://openai.com/index/introducing-gpt-6-1-sol/
//! https://openai.com/index/introducing-gpt-6-1-terra/
//! https://openai.com/index/introducing-gpt-6-2-astra-sol/
//! https://openai.com/index/introducing-gpt-6-3-astra/
use super::{Cost, Model};
use serde::Deserialize;
use std::{collections::HashMap, sync::LazyLock};

pub(crate) const CNY_PER_USD: f64 = 7.0;

// The embedded file and models.json overrides use the same units and schema.
// Model aliases are resolved before lookup, not in the accounting loop.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Tariff {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    cache_write12h: Option<f64>,
    long_context: Option<LongContext>,
    fast: Option<f64>,
    ultrafast: Option<f64>,
    flex: Option<f64>,
}
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LongContext {
    after: u64,
    input: f64,
    output: f64,
}

impl Tariff {
    fn valid(self) -> bool {
        let valid = |n: f64| n.is_finite() && (0.0..=1_000_000.).contains(&n);
        [self.input, self.output, self.cache_read, self.cache_write]
            .into_iter()
            .all(valid)
            && [self.cache_write12h, self.fast, self.ultrafast, self.flex]
                .into_iter()
                .flatten()
                .all(valid)
            && self
                .long_context
                .is_none_or(|t| t.after > 0 && valid(t.input) && valid(t.output))
    }
    fn cny(self) -> Cost {
        Cost {
            input: self.input * CNY_PER_USD,
            output: self.output * CNY_PER_USD,
            cache_read: self.cache_read * CNY_PER_USD,
            cache_write: self.cache_write * CNY_PER_USD,
        }
    }
    pub(crate) fn extra_write_cny(self) -> f64 {
        (self.cache_write12h.unwrap_or(self.cache_write) - self.cache_write) * CNY_PER_USD
    }
    pub(crate) fn multipliers(self, input: i64, tier: Option<&str>) -> [f64; 4] {
        let speed = match tier {
            Some("fast" | "priority") => self.fast,
            Some("ultrafast" | "ultra_fast") => self.ultrafast,
            Some("batch" | "flex") => self.flex,
            _ => None,
        }
        .unwrap_or(1.);
        if let Some(t) = self.long_context.filter(|t| input.max(0) as u64 > t.after) {
            [t.input, t.output, t.input, t.input].map(|rate| rate * speed)
        } else {
            [speed; 4]
        }
    }
}

static CATALOG: LazyLock<HashMap<String, Tariff>> = LazyLock::new(|| {
    let rows: HashMap<String, Tariff> = serde_json::from_str(include_str!("builtin/gpt-usd.json"))
        .expect("valid bundled GPT pricing");
    assert!(rows.values().all(|row| row.valid()));
    rows
});

pub(crate) fn standard(id: &str) -> Option<Cost> {
    tariff(id).map(Tariff::cny)
}

fn tariff(id: &str) -> Option<Tariff> {
    let id = id
        .strip_prefix("openai/")
        .unwrap_or(id)
        .strip_prefix("gpt-")?;
    // Only strip a dated snapshot, never a tier, :free, or an unknown variant.
    let id = match id.as_bytes().last_chunk::<11>() {
        _ if id == "4o-2024-05-13" => id,
        Some(date)
            if date.iter().enumerate().all(|(i, b)| match i {
                0 | 5 | 8 => *b == b'-',
                _ => b.is_ascii_digit(),
            }) =>
        {
            &id[..id.len() - 11]
        }
        _ => id,
    };
    let alias = id
        .strip_prefix("5-")
        .filter(|s| s.starts_with(|c: char| c.is_ascii_digit()))
        .map(|s| format!("5.{s}"));
    let id = alias.as_deref().unwrap_or(id);
    CATALOG.get(&format!("gpt-{id}")).copied()
}

const OVERRIDE: &str = "codexPricingUsd";

/// Parse a full replacement price row, never partially update rates. Keep the
/// immutable row with the registry snapshot, not a global user/home cache.
pub(super) fn configure(model: &mut Model, price: Option<serde_json::Value>) {
    model.compat.remove(OVERRIDE);
    let Some(price) = price else { return };
    let Some(t) = serde_json::from_value::<Tariff>(price.clone())
        .ok()
        .filter(|t| t.valid())
    else {
        tracing::warn!(model=%model.id,"invalid pricingUsd; using bundled rates");
        return;
    };
    let rates = t.cny();
    if !model.custom_rates[0] {
        model.cost.input = rates.input;
    }
    if !model.custom_rates[1] {
        model.cost.output = rates.output;
    }
    if !model.custom_rates[2] {
        model.cost.cache_read = rates.cache_read;
    }
    if !model.custom_rates[3] {
        model.cost.cache_write = rates.cache_write;
    }
    model.compat.insert(OVERRIDE.into(), price);
}

pub(crate) fn configured(model: &Model) -> Option<Tariff> {
    model
        .compat
        .get(OVERRIDE)
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .or_else(|| tariff(&model.id))
}

/// Generated third-party catalogues often mirror the USD list prices verbatim.
/// Respect independent tariffs and free routes rather than converting them as OpenAI.
pub(super) fn catalogue(id: &str, supplied: Cost) -> Cost {
    if let Some(rate) = standard(id) {
        if supplied.input * CNY_PER_USD == rate.input
            && supplied.output * CNY_PER_USD == rate.output
        {
            return rate;
        }
    }
    supplied
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_is_independent_of_context_and_model() {
        let multipliers = |id: &str, input, tier| tariff(id).unwrap().multipliers(input, tier);
        assert_eq!(multipliers("gpt-6-luna", 272000, Some("priority")), [2.; 4]);
        assert_eq!(
            multipliers("gpt-6.2-sol", 272001, Some("ultrafast")),
            [6., 4.5, 6., 6.]
        );
        assert_eq!(
            multipliers("gpt-6-astra", 272000, Some("ultrafast")),
            [6.; 4]
        );
        assert_eq!(multipliers("gpt-6-astra", 272000, Some("high")), [1.; 4]);
    }

    #[test]
    fn standard_rates_cover_codex_and_bill_cached_subsets_once() {
        for (id, input, read, output) in [
            ("6.3-astra", 56., 2.8, 280.),
            ("6.2-astra", 56., 2.8, 280.),
            ("6.2-sol", 14., 0.7, 70.),
            ("6.1-sol", 14., 0.7, 70.),
            ("6.1-terra", 7., 0.35, 35.),
            ("6-sol", 14., 1.4, 70.),
            ("6-luna", 0.7, 0.07, 3.5),
            ("6-astra", 70., 7., 350.),
            ("5.6-luna", 1.4, 0.14, 8.4),
        ] {
            let rate = standard(&format!("gpt-{id}")).unwrap();
            let parts = rate.parts(3_000_000, 1_000_000, 1_000_000, 1_000_000);
            for (got, want) in parts.into_iter().zip([input, output, read, input * 1.25]) {
                assert!((got - want).abs() < 1e-10, "{id}: {got} vs {want}");
            }
        }
        let cost = standard("gpt-6.3-astra")
            .unwrap()
            .estimate(110071, 1883, 0, 0);
        assert!((cost - 6.691216).abs() < 1e-8);
    }

    #[test]
    fn custom_prices_override_only_the_specified_fields() {
        let prices: super::super::ModelCost =
            serde_json::from_str(r#"{"input":0,"cacheRead":0,"cache_write":9}"#).unwrap();
        let rate = prices.resolve("gpt-6.3-astra");
        assert_eq!(
            [rate.input, rate.output, rate.cache_read, rate.cache_write],
            [0., 280., 0., 9.]
        );
    }

    #[test]
    fn snapshots_aliases_and_nonstandard_tariffs() {
        assert_eq!(
            standard("openai/gpt-4.1-mini-2025-04-14").unwrap().output,
            1.6 * 7.
        );
        assert_eq!(standard("gpt-5-4-mini").unwrap().input, 5.25);
        for id in [
            "gpt-5.4:free",
            "gpt-oss-120b",
            "gpt-6.3-astra-other",
            "custom/gpt-5",
        ] {
            assert!(standard(id).is_none());
        }
        for input in [0., 1.25, 9.] {
            let cost = catalogue(
                "gpt-5",
                Cost {
                    input,
                    output: 10.,
                    ..Default::default()
                },
            );
            assert_eq!(cost.input, if input == 1.25 { 8.75 } else { input });
        }
    }
}
