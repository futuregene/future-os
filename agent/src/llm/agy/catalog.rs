//! Snapshot: models.dev/api.json (google, USD per million, 2026-12-24),
//! intersected with agy 1.6.3 Gemini API route/limit probes. Not subscription rates.
use super::{bounded, command, Model};
use crate::models::{gpt::CNY_PER_USD, Cost};
use serde::Deserialize;
use std::{collections::HashMap, path::Path, process::Stdio, sync::LazyLock};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rates {
    input_usd: f64,
    output_usd: f64,
    cached_usd: f64,
}
impl Rates {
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

// A key in the environment alone does not select the API route. Ask the CLI,
// not a credential file. Discard all quota data, and fail conservative on timeout.
pub(super) async fn api_mode(path: &Path, cwd: &Path) -> bool {
    let probe = async {
        let mut child = command(path, cwd)
            .args(["usage", "--json"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let err = bounded(child.stderr.take()?, 65536).await.ok()?;
        let status = child.wait().await.ok()?;
        Some(
            status.code() == Some(2)
                && String::from_utf8_lossy(&err)
                    .contains("usage is not available with a Gemini API key"),
        )
    };
    matches!(
        tokio::time::timeout(std::time::Duration::from_secs(3), probe).await,
        Ok(Some(true))
    )
}

pub(super) fn apply(m: &mut Model, api: bool) {
    let Some((base, "low" | "medium" | "high" | "xhigh")) = m.id.rsplit_once('-') else {
        return;
    };
    let Some(spec) = SPECS.get(base) else { return };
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
    let size = *OBSERVED.lock().1.get(&model.id)?;
    let mut m = model.clone();
    m.context_window = if m.codex_window.explicit {
        m.context_window.min(size)
    } else {
        size
    };
    m.declared_input_limit = Some(
        m.declared_input_limit
            .map_or(size as u64, |n| n.min(size as u64)),
    );
    Some(m)
}
