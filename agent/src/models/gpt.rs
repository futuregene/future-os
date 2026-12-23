//! Standard text API estimates, not a ChatGPT subscription invoice. USD per
//! million tokens, converted exactly once at the model catalogue boundary.
//! https://developers.openai.com/api/docs/pricing/
//! https://openai.com/index/gpt-5-6/ (1.25x cache writes from 5.6 onwards)
//! https://openai.com/index/introducing-gpt-6-1-sol/
//! https://openai.com/index/introducing-gpt-6-1-terra/
//! https://openai.com/index/introducing-gpt-6-2-astra-sol/
//! https://openai.com/index/introducing-gpt-6-3-astra/
use super::Cost;

const CNY_PER_USD: f64 = 7.0;

pub(crate) fn standard(id: &str) -> Option<Cost> {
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
    // Uncached input, cache read, output, cache write. Older models do not
    // have a separate write premium; count any reported writes as input.
    let (input, read, output, write) = match id {
        "6.3-astra" | "6.2-astra" => (8., 0.40, 40., 10.),
        "6.2-sol" | "6.1-sol" => (2., 0.10, 10., 2.50),
        "6.1-terra" => (1., 0.05, 5., 1.25),
        "6-astra" => (10., 1., 50., 12.50),
        "6-sol" => (2., 0.20, 10., 2.50),
        "6-luna" => (0.10, 0.01, 0.50, 0.125),
        "5.6-sol" => (5., 0.50, 30., 6.25),
        "5.6-terra" => (2., 0.20, 12., 2.50),
        "5.6-luna" => (0.20, 0.02, 1.20, 0.25),
        "5.5" | "5.5-instant" => (5., 0.50, 30., 5.),
        "5.4-pro" | "5.5-pro" => (30., 30., 180., 30.),
        "5.4" => (2.50, 0.25, 15., 2.50),
        "5.4-mini" => (0.75, 0.075, 4.50, 0.75),
        "5.4-nano" => (0.20, 0.02, 1.25, 0.20),
        "5.2-pro" => (21., 21., 168., 21.),
        "5.2" | "5.2-instant" | "5.3-instant" | "5.2-chat" | "5.2-chat-latest" | "5.2-codex"
        | "5.3-chat" | "5.3-chat-latest" | "5.3-codex" | "5.3-codex-xhigh" => {
            (1.75, 0.175, 14., 1.75)
        }
        "5-pro" => (15., 15., 120., 15.),
        "5" | "5-chat" | "5-chat-latest" | "5-codex" | "5-thinking" | "5.1" | "5.1-chat"
        | "5.1-instant" | "5.1-thinking" | "5.1-chat-latest" | "5.1-codex" | "5.1-codex-max" => {
            (1.25, 0.125, 10., 1.25)
        }
        "5-mini" | "5.1-codex-mini" => (0.25, 0.025, 2., 0.25),
        "5-nano" => (0.05, 0.005, 0.40, 0.05),
        "4.1" => (2., 0.50, 8., 2.),
        "4.1-mini" => (0.40, 0.10, 1.60, 0.40),
        "4.1-nano" => (0.10, 0.025, 0.40, 0.10),
        "4o-2024-05-13" => (5., 5., 15., 5.),
        "4o" | "4o-aug" | "4o-search" | "4o-search-preview" => (2.50, 1.25, 10., 2.50),
        "4o-mini" | "4o-mini-search" | "4o-mini-search-preview" => (0.15, 0.075, 0.60, 0.15),
        "4-turbo" | "4-turbo-preview" | "4-1106-preview" => (10., 10., 30., 10.),
        "4" | "4-0314" | "4-classic" | "4-classic-0314" => (30., 30., 60., 30.),
        "3.5-turbo-16k" => (3., 3., 4., 3.),
        "3.5-turbo-0613" | "3.5-turbo-instruct" => (1.50, 1.50, 2., 1.50),
        "3.5-turbo" => (0.50, 0.50, 1.50, 0.50),
        _ => return None,
    };
    Some(Cost {
        input: input * CNY_PER_USD,
        cache_read: read * CNY_PER_USD,
        output: output * CNY_PER_USD,
        cache_write: write * CNY_PER_USD,
    })
}

/// Standard API equivalent, per request (cached input counts toward 272k).
/// Only explicit service tiers change the rate; reasoning effort is unrelated.
pub(crate) fn multipliers(model: &str, input: i64, tier: Option<&str>) -> [f64; 4] {
    let id = model.strip_prefix("codex-cli/").unwrap_or(model);
    if !matches!(
        id,
        "gpt-6.3-astra"
            | "gpt-6.2-astra"
            | "gpt-6.2-sol"
            | "gpt-6.1-terra"
            | "gpt-6.1-sol"
            | "gpt-6-astra"
            | "gpt-6-sol"
            | "gpt-6-luna"
            | "gpt-5.6-luna"
            | "gpt-5.6-sol"
            | "gpt-5.6-terra"
    ) {
        return [1.; 4];
    }
    let speed = match tier {
        Some("fast" | "priority") => 2.,
        Some("ultrafast" | "ultra_fast") => match id {
            "gpt-6.2-astra" | "gpt-6.2-sol" => 3.,
            "gpt-6-astra" | "gpt-6.1-sol" => 6.,
            _ => 1.,
        },
        Some("batch" | "flex") => 0.5,
        _ => 1.,
    };
    if input > 272_000 {
        [2., 1.5, 2., 2.].map(|rate| rate * speed)
    } else {
        [speed; 4]
    }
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
