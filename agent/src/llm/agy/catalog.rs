//! Snapshot: models.dev/api.json (google, USD per million, 2026-12-24),
//! intersected with agy 1.6.3 Gemini API route/limit probes. Not subscription rates.
use super::Model;
use crate::models::{gpt::CNY_PER_USD, Cost};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rates {
    input_usd: f64,
    output_usd: f64,
    cached_usd: f64,
}
impl Rates {
    fn valid(self) -> bool {
        // Reject missing/zero tariffs, nonfinite values and accidental currency
        // or unit outliers. Explicit user CNY overrides may still be zero.
        [self.input_usd, self.output_usd, self.cached_usd]
            .into_iter()
            .all(|p| p > 0. && p <= 1000.)
            && self.cached_usd <= self.input_usd
    }
    fn cny(&self) -> Cost {
        Cost {
            input: self.input_usd * CNY_PER_USD,
            output: self.output_usd * CNY_PER_USD,
            cache_read: self.cached_usd * CNY_PER_USD,
            cache_write: self.input_usd * CNY_PER_USD,
        }
    }
}
#[derive(Deserialize)]
struct Tier {
    above: u64,
    #[serde(flatten)]
    rates: Rates,
}
#[derive(Deserialize)]
struct Spec {
    context: i32,
    output: i32,
    #[serde(flatten)]
    rates: Rates,
    long: Option<Tier>,
}
static SPECS: LazyLock<HashMap<String, Spec>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../models/builtin/agy-usd.json"))
        .expect("validated AGY catalogue")
});

fn base_id(id: &str) -> Option<&str> {
    match id.rsplit_once('-') {
        Some((base, "low" | "medium" | "high" | "xhigh")) if SPECS.contains_key(base) => Some(base),
        _ => None,
    }
}

pub(super) fn apply(m: &mut Model, api: bool) {
    // Helium is a subscription route without a published equivalent API price.
    // Its verified input support must not depend on the USD price table.
    if !api
        && matches!(
            m.id.rsplit_once('-'),
            Some(("gemini-helium", "low" | "medium" | "high" | "xhigh"))
        )
    {
        m.input.push("image".into());
        return;
    }
    let Some(base) = base_id(&m.id) else { return };
    let spec = &SPECS[base];
    m.input
        .extend(["image".into(), "audio".into(), "video".into()]);
    m.cost = spec.rates.cny();
    if let Some(t) = &spec.long {
        m.compat.insert(
            "agyTiers".into(),
            serde_json::json!([[t.above, t.rates.cny()]]),
        );
    }
    // The 1M API context must not override a smaller Antigravity plan window.
    if api {
        m.context_window = spec.context;
        m.declared_input_limit = Some(spec.context as u64);
    }
    m.declared_output_limit = Some(spec.output);
    m.max_tokens = spec.output;
}

// Optional, local-only overlay: $FUTURE_HOME/agent/agy-prices.json. Rates
// never change model availability, capability, limits or tier boundaries.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePrices {
    unit: String,
    models: HashMap<String, serde_json::Value>,
}
#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct Price {
    base: Rates,
    long: Option<Rates>,
}
impl Price {
    fn apply(self, m: &mut Model, spec: &Spec) {
        let cost = self.base.cny();
        if !m.custom_rates[0] {
            m.cost.input = cost.input;
        }
        if !m.custom_rates[1] {
            m.cost.output = cost.output;
        }
        if !m.custom_rates[2] {
            m.cost.cache_read = cost.cache_read;
        }
        if !m.custom_rates[3] {
            m.cost.cache_write = cost.cache_write;
        }
        // Pricing::parts applies the same per-field overrides to long requests.
        if let (Some(long), Some(tier), Some(t)) =
            (self.long, &spec.long, m.compat.get_mut("agyTiers"))
        {
            if *t == serde_json::json!([[tier.above, tier.rates.cny()]]) {
                *t = serde_json::json!([[tier.above, long.cny()]]);
            }
        }
    }
}
fn read_prices(path: &Path) -> Option<HashMap<String, Price>> {
    const MAX: u64 = 64 * 1024;
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX {
        return None;
    }
    let file: FilePrices = serde_json::from_slice(&bytes).ok()?;
    if file.unit != "USD/1M_tokens" {
        return None;
    }
    Some(
        file.models
            .into_iter()
            .filter_map(|(id, row)| {
                let spec = SPECS.get(&id)?;
                // No unrecognized per-tier fields (including competing units).
                for tier in row.as_object()?.values() {
                    if tier.as_object()?.len() != 3 {
                        return None;
                    }
                }
                let price: Price = serde_json::from_value(row).ok()?;
                (price.base.valid()
                    && price.long.is_some() == spec.long.is_some()
                    && price.long.is_none_or(Rates::valid))
                .then_some((id, price))
            })
            .collect(),
    )
}

#[derive(Default)]
struct Local {
    checked: Option<Instant>,
    path: PathBuf,
    rows: HashMap<String, Price>,
}
impl Local {
    fn lookup(&mut self, path: PathBuf, base: &str, now: Instant) -> Option<Price> {
        if self.path != path
            || self
                .checked
                .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(5))
        {
            self.rows = read_prices(&path).unwrap_or_default();
            self.checked = Some(now);
            self.path = path;
        }
        self.rows.get(base).copied()
    }
}
static LOCAL: LazyLock<parking_lot::Mutex<Local>> = LazyLock::new(Default::default);

// Only a usage update attached to a completed model turn can refine the
// catalogue. The size broadcast at session/new may be for a different model.
static OBSERVED: LazyLock<parking_lot::Mutex<(u64, HashMap<String, i32>)>> =
    LazyLock::new(|| parking_lot::Mutex::new((0, HashMap::new())));

pub(super) fn generation() -> u64 {
    OBSERVED.lock().0
}
pub(super) fn invalidate() {
    let mut windows = OBSERVED.lock();
    windows.0 = windows.0.wrapping_add(1);
    windows.1.clear();
}
pub(super) fn observe(generation: u64, id: &str, size: u64) {
    if !(4096..=16_777_216).contains(&size) {
        return;
    }
    let mut windows = OBSERVED.lock();
    if windows.0 == generation && windows.1.len() < 1024 {
        windows.1.insert(id.to_owned(), size as i32);
    }
}
pub(crate) fn calibrated(model: &Model) -> Option<Model> {
    if model.provider != super::PROVIDER || model.base_url != super::ENDPOINT {
        return None;
    }
    let size = OBSERVED.lock().1.get(&model.id).copied();
    let local = base_id(&model.id).and_then(|base| {
        let path = crate::utils::default_config_dir().join("agy-prices.json");
        LOCAL
            .lock()
            .lookup(path, base, Instant::now())
            .map(|price| (price, &SPECS[base]))
    });
    if size.is_none() && local.is_none() {
        return None;
    }
    let mut m = model.clone();
    if let Some((price, spec)) = local {
        price.apply(&mut m, spec);
    }
    if let Some(size) = size {
        m.context_window = if m.codex_window.explicit {
            m.context_window.min(size)
        } else {
            size
        };
        m.declared_input_limit = Some(
            m.declared_input_limit
                .map_or(size as u64, |n| n.min(size as u64)),
        );
    }
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agent::Pricing, types::Usage};
    use serde_json::json;

    fn rates(input: f64) -> serde_json::Value {
        json!({"inputUsd":input, "outputUsd":16, "cachedUsd":0.1})
    }

    #[test]
    fn only_complete_known_prices_in_explicit_units_are_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agy-prices.json");
        let mut file = json!({"unit":"USD/1M_tokens", "models":{
            "gemini-4-neon":{"base":rates(5.)}, "unknown":{"base":rates(4.)},
            "gemini-4-carbon":{"base":rates(-1.)}, "gemini-4-argon":{"base":rates(0.)},
            "gemini-4-hydrogen":{"base":rates(1e300)}, "gemini-3.1-pro":{"base":rates(4.)},
            "gemini-3.7-flash":{"base":rates(4.),"long":rates(8.)},
            "gemini-3.8-flash":{"base":{"inputUsd":1}},
            "gemini-3.6-flash":{"base":rates(0.01)}
        }});
        std::fs::write(&path, file.to_string()).unwrap();
        let prices = read_prices(&path).unwrap();
        assert_eq!(prices.len(), 1);
        assert!(prices.contains_key("gemini-4-neon"));
        file["unit"] = json!("CNY/1K_tokens");
        std::fs::write(&path, file.to_string()).unwrap();
        assert!(read_prices(&path).is_none());
        std::fs::write(&path, vec![b' '; 65537]).unwrap();
        assert!(read_prices(&path).is_none());
    }

    #[test]
    fn reload_preserves_tier_boundary_zero_override_and_inflight_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agy-prices.json");
        let id = "gemini-3.1-pro";
        let now = Instant::now();
        let mut cache = Local::default();
        assert!(cache.lookup(path.clone(), id, now).is_none());
        let file = json!({"unit":"USD/1M_tokens", "models":{
            "gemini-3.1-pro":{"base":rates(5.),"long":rates(8.)}
        }});
        std::fs::write(&path, file.to_string()).unwrap();
        let price = cache
            .lookup(path.clone(), id, now + Duration::from_secs(5))
            .unwrap();
        let mut m = super::super::catalogue("gemini-3.1-pro-high\tPro", true).remove(0);
        let builtin = Pricing::new("", Some(&m));
        m.custom_rates[1] = true;
        m.cost.output = 0.;
        price.apply(&mut m, &SPECS[id]);
        let local = Pricing::new("", Some(&m));
        let mut u = Usage {
            prompt_tokens: 200_000,
            completion_tokens: 1000,
            ..Default::default()
        };
        assert_eq!(local.parts(&u)[1], 0.);
        assert!((local.parts(&u)[0] - CNY_PER_USD).abs() < 1e-10);
        u.prompt_tokens += 1;
        assert_eq!(local.parts(&u)[1], 0.);
        assert!((local.parts(&u)[0] - 2. * builtin.parts(&u)[0]).abs() < 1e-10);
        std::fs::remove_file(&path).unwrap();
        assert!(cache
            .lookup(path, id, now + Duration::from_secs(10))
            .is_none());
    }
}
