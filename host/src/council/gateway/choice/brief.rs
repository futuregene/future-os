//! A brief is data, not an app installation. A small, pure host adapter
//! materializes all scenarios together so a disconnected reader can explore
//! without sending inputs, allocating a worker or keeping a service alive.
use super::OptionRow;
use serde::{Deserialize, Serialize};

const LIMIT: u64 = 9_007_199_254_740_991;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Estimate {
    version: u8,
    source: String,
    quantity: String,
    unit: String,
    levels: Vec<u64>,
    rows: Vec<Rate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rate {
    id: String,
    fixed: u64,
    each: u64,
}

#[derive(Serialize)]
pub(super) struct Projection {
    kind: &'static str,
    source: String,
    quantity: String,
    unit: String,
    levels: Vec<u64>,
    // Aligned to the authoritative choice, not the order in model output.
    series: Vec<Series>,
}

#[derive(Serialize)]
struct Series {
    id: String,
    fixed: u64,
    each: u64,
    totals: Vec<u64>,
}

fn label(text: &str, max: usize) -> bool {
    !text.trim().is_empty()
        && text.len() <= max
        && !text.chars().any(|c| {
            c.is_control() || matches!(c, '<' | '>' | '`' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

/// Only an adjacent, single JSON block is recognized. An unsupported version,
/// ambiguous association or invalid rate falls back to the original question.
pub(super) fn compile(prefix: &str, options: &[OptionRow]) -> Option<Projection> {
    let prefix = prefix.trim_end();
    let data = prefix.strip_suffix("```")?;
    let (before, body) = data.rsplit_once("```futureos-estimate")?;
    if (!before.is_empty() && !before.ends_with('\n'))
        || before.contains("```futureos-estimate")
        || !body.starts_with(['\r', '\n'])
        || !body.ends_with('\n')
        || body.len() > 2048
    {
        return None;
    }
    let spec: Estimate = serde_json::from_str(body).ok()?;
    if spec.version != 1
        || !label(&spec.source, 192)
        || !label(&spec.quantity, 48)
        || !label(&spec.unit, 24)
        || !(2..=5).contains(&spec.levels.len())
        || *spec.levels.last()? > LIMIT
        || spec.levels.windows(2).any(|pair| pair[0] >= pair[1])
        || spec.rows.len() != options.len()
    {
        return None;
    }
    let mut series = Vec::with_capacity(options.len());
    for option in options {
        let rate = spec.rows.iter().find(|row| row.id == option.id)?;
        let totals = spec
            .levels
            .iter()
            .map(|&n| {
                rate.fixed
                    .checked_add(n.checked_mul(rate.each)?)
                    .filter(|v| *v <= LIMIT)
            })
            .collect::<Option<Vec<_>>>()?;
        series.push(Series {
            id: option.id.clone(),
            fixed: rate.fixed,
            each: rate.each,
            totals,
        });
    }
    Some(Projection {
        kind: "estimate-v1",
        source: spec.source,
        quantity: spec.quantity,
        unit: spec.unit,
        levels: spec.levels,
        series,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    fn project(spec: Value) -> Value {
        let reply = format!("```futureos-estimate\n{spec}\n```\n\n```futureos-choice\ntitle: Which?\noption: a | A\noption: b | B\n```");
        serde_json::to_value(super::super::parse(&reply, "q".into()).unwrap()).unwrap()
    }

    #[test]
    fn estimate_is_bounded_and_never_replaces_a_decision() {
        let spec = json!({"version":1,"source":"quotes","quantity":"copies","unit":"USD","levels":[10,100,1000],
            "rows":[{"id":"b","fixed":400,"each":1},{"id":"a","fixed":0,"each":5}]});
        let view = project(spec.clone());
        assert_eq!(view["brief"]["series"][0]["totals"], json!([50, 500, 5000]));
        assert_eq!(
            view["brief"]["series"][1]["totals"],
            json!([410, 500, 1400])
        );
        assert!(view["selectedIds"].is_null());
        for (path, invalid) in [
            ("/version", json!(2)),
            ("/rows/0/id", json!("a")),
            ("/levels/2", json!(99)),
            ("/rows/1/each", json!(u64::MAX)),
            ("/source", json!("<script>")),
        ] {
            let mut bad = spec.clone();
            *bad.pointer_mut(path).unwrap() = invalid;
            let plain = project(bad);
            assert!(plain.get("brief").is_none());
            assert_eq!(plain["options"], view["options"]);
        }
        let mut executable = spec;
        executable["url"] = json!("https://invalid.example");
        assert!(project(executable).get("brief").is_none());
    }
}
