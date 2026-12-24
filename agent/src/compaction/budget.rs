//! Request-aware bounds shared by automatic and manual S2 compaction.
use super::{estimate_text_tokens, ContextManager, PromptContext};
use crate::types::ToolDef;

pub const TARGET_HISTORY: u64 = 32_000;
/// Economic ceiling for the compacted history, before the capacity clamp
/// (`min(this, (limit - fixed) * 3/4)`). This is where a healthy result should land, not
/// the admission bound: [`healthy_history_target`] normally binds well below it, and a
/// plan whose preserved originals need more than this is still admitted while it fits the
/// history room the window leaves (`semantic::plan` compares against that room, not this).
/// The capacity clamp keeps the ceiling below the request limit on smaller windows.
///
/// A fixed ceiling is the wrong shape on its own. On a 262K-token window the trigger is
/// 209 715, and fixed context (system prompt, tool definitions, project context) measured
/// 12K-55K on real sessions, so a 128K history left the result at 67%-87% of the trigger.
/// Re-measured against 1 033 real 262K-window compactions, the post-compaction total was
/// 183 448 at the maximum and 152 721 at p90, and 4% of them left less than one median
/// turn of growth (34K) before the trigger fired again - session `da9e0f83` compacted 81
/// times, the worst gaps 5.8-17.5 minutes apart. The assistant originals were not being
/// demoted at all (807 of 807 kept in a replay of checkpoint `cp_7b55ac22`), because the
/// absolute ceiling always left room for them.
///
/// Kept as the upper bound for a large window, where a proportional target is larger than
/// any history a session realistically carries; the capacity clamp still applies on
/// smaller ones.
pub const MAX_EXPANDED_HISTORY: u64 = 128_000;
/// Share of the effective trigger a compaction result should occupy.
///
/// The result has to survive a few more turns, not merely fit the window: a compaction
/// that leaves the session at 85% of its trigger pays for a summary and then compacts
/// again almost immediately. 60% leaves about two median turns of growth on a 262K
/// window, while 1M windows stay governed by [`MAX_EXPANDED_HISTORY`].
pub const HEALTHY_HISTORY_PERCENT: u64 = 60;

/// History tokens a compaction should retain below `trigger`, after `fixed_input_tokens`
/// of system prompt and tool definitions. The caller clamps it to
/// [`MAX_EXPANDED_HISTORY`] and its capacity bound and floors it at [`TARGET_HISTORY`].
pub fn healthy_history_target(trigger: u64, fixed_input_tokens: u64) -> u64 {
    (trigger.saturating_mul(HEALTHY_HISTORY_PERCENT) / 100).saturating_sub(fixed_input_tokens)
}
pub const RECENT_HISTORY: u64 = 8_000;

/// The economic trigger: 80% of the declared window, with no absolute cap.
///
/// A cap above this point only made large windows compact early. On a 1M-token model it
/// held the trigger at 256K, so the session compacted with three quarters of its window
/// unused; the admission check below is what actually bounds a request, and it clamps the
/// effective trigger to `window - output reserve - margin` anyway. That reserve is
/// `models::capped_output_tokens` rather than the raw catalog value, so a model declaring an
/// output limit the size of its window cannot drag the trigger down to nothing.
///
/// Consequence worth knowing: the compaction that fires at this point summarises a much
/// larger live conversation. That request reuses the turn's prefix (so it is normally
/// cache-served), but a cold cache means paying for the whole prefix at once.
pub fn trigger_tokens(window: u64) -> u64 {
    window.saturating_mul(4) / 5
}

/// Includes system/tools, conservative message framing and image allowance.
/// This remains an estimate: provider context-limit recovery is still required.
pub fn set_request_budget(
    prompt: &mut PromptContext,
    system: &str,
    tools: &[ToolDef],
    max_output: i32,
) {
    let fixed = request_fixed_tokens(system, tools);
    let messages = prompt.total_message_tokens();
    prompt.usage.fixed_input_tokens = fixed;
    prompt.usage.output_reserve_tokens = max_output.max(0) as u64;
    prompt.usage.estimated_input_tokens = fixed.saturating_add(messages);
}

/// Estimated size of the fixed part of a request: the system prompt and the tool
/// definitions. Shared by the runtime budget and the handoff-summary request so both
/// count the same overhead — after a downshift to a smaller window it is a real share of
/// a request, not a rounding difference.
pub fn request_fixed_tokens(system: &str, tools: &[ToolDef]) -> u64 {
    let tool_text = serde_json::to_string(tools).unwrap_or_default();
    estimate_text_tokens(system) as u64 + estimate_text_tokens(&tool_text) as u64
}

impl ContextManager {
    pub(crate) fn input_limit(&self, prompt: &PromptContext) -> u64 {
        self.input_limit_for_usage(&prompt.usage)
    }

    pub(crate) fn input_limit_for_usage(&self, usage: &super::ContextUsage) -> u64 {
        // The same bound the request path applies (`models::capped_output_tokens`):
        // a reserve cannot be allowed to consume the window it is reserving
        // space in. `set_request_budget` already receives a capped value, so this
        // normally changes nothing; it keeps the invariant true for any caller
        // that passes a raw declared limit, instead of turning it into
        // "no input room" and failing the request.
        let reserve = crate::models::capped_output_tokens(
            i32::try_from(usage.output_reserve_tokens).unwrap_or(i32::MAX),
            self.context_window,
        ) as u64;
        self.input_room(reserve, usage.provider_input_limit)
    }

    pub(super) fn input_room(&self, reserve: u64, provider_input_limit: Option<u64>) -> u64 {
        let window = self.context_window.max(1) as u64;
        let margin = 2_048.min(window / 16);
        // An independent prompt limit excludes output already: reserve the
        // completion only against the combined window, then apply one margin.
        window
            .saturating_sub(reserve)
            .min(provider_input_limit.unwrap_or(u64::MAX))
            .saturating_sub(margin)
    }

    pub(crate) fn effective_trigger(&self, prompt: &PromptContext) -> u64 {
        let configured =
            (self.context_window.max(1) as u64).saturating_sub(self.reserve_tokens.max(0) as u64);
        configured.min(self.input_limit(prompt))
    }

    /// Hard admission for one request: its *local* total must fit the window.
    ///
    /// Deliberately not the calibrated estimate. Calibration corrects a
    /// systematic over-report on text the heuristic knows how to classify; a
    /// prompt whose mix tokenizes worse than the heuristic assumes could pass it
    /// and still be rejected by the provider. So the calibrated value only moves
    /// the economic trigger ([`Self::effective_trigger`]), while the request path
    /// keeps bounding the local total.
    pub(crate) fn admits(&self, usage: &super::ContextUsage, local_total: u64) -> bool {
        local_total <= self.input_limit_for_usage(usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_input_ceiling_applies_before_admission_and_compaction() {
        for (window, input, output, bound, trigger) in [
            (400_000, 272_000, 65_536, 269_952, 269_952),
            (200_000, 160_000, 32_000, 157_952, 157_952),
            (1_048_576, 917_504, 65_536, 915_456, 838_860),
            (400_000, 400_000, 65_536, 332_416, 320_000),
        ] {
            let (reserve_tokens, keep_recent_tokens) = super::super::context_token_budgets(window);
            let manager = ContextManager {
                enabled: true,
                reserve_tokens,
                keep_recent_tokens,
                context_window: window,
                model: "test".into(),
            };
            let mut prompt = super::super::project_prompt_context(&[], None, None, window as u64);
            prompt.usage.provider_input_limit = Some(input);
            set_request_budget(&mut prompt, "system", &[], output);
            assert_eq!(manager.input_limit(&prompt), bound);
            assert_eq!(manager.effective_trigger(&prompt), trigger);
            assert!(manager.admits(&prompt.usage, bound));
            assert!(!manager.admits(&prompt.usage, bound + 1));
        }
    }

    #[test]
    fn trigger_follows_the_window_without_an_absolute_cap() {
        assert_eq!(trigger_tokens(1_000_000), 800_000);
        assert_eq!(trigger_tokens(640_000), 512_000);
        assert_eq!(trigger_tokens(320_000), 256_000);
        assert_eq!(trigger_tokens(200_000), 160_000);
        assert_eq!(trigger_tokens(128_000), 102_400);
        assert_eq!(trigger_tokens(32_000), 25_600);
    }

    /// The retained history scales with the window instead of using the absolute ceiling,
    /// and the fixed request context is subtracted first so the *total* lands at 60% of
    /// what would trigger the next compaction.
    #[test]
    fn healthy_history_leaves_room_below_the_trigger() {
        // 262K window: trigger 209 715; 60% is 125 829. On the sessions measured with
        // 30K-55K of fixed context that leaves 70K-96K of history, so the projected
        // total is about 60% of the trigger instead of the 128K-history + fixed 67%-87%
        // the absolute ceiling produced.
        let trigger = trigger_tokens(262_144);
        assert_eq!(trigger, 209_715);
        assert_eq!(healthy_history_target(trigger, 30_000), 95_829);
        assert_eq!(healthy_history_target(trigger, 55_000), 70_829);
        assert!(healthy_history_target(trigger, 30_000) + 30_000 <= trigger * 3 / 5);
        // A large window is larger than any realistic history; the caller's
        // MAX_EXPANDED_HISTORY clamp binds there, not this function.
        assert_eq!(
            healthy_history_target(trigger_tokens(1_000_000), 12_000),
            468_000
        );
        // Fixed context larger than the share cannot produce a negative budget.
        assert_eq!(healthy_history_target(trigger, trigger), 0);
    }
    /// Calibration moves only the economic trigger. A prompt the heuristic
    /// places above the window must stay rejected even when the anchor would
    /// place it below: the anchor corrects a bias on text the heuristic knows,
    /// and it must never license a request the provider would refuse.
    #[test]
    fn calibration_never_admits_a_prompt_above_the_hard_bound() {
        let window = 262_144;
        let (reserve_tokens, keep_recent_tokens) = super::super::context_token_budgets(window);
        let manager = ContextManager {
            enabled: true,
            reserve_tokens,
            keep_recent_tokens,
            context_window: window,
            model: "deepseek-flash".into(),
        };
        let usage = super::super::ContextUsage {
            output_reserve_tokens: 32_768,
            prompt_anchor: Some(super::super::PromptAnchor {
                provider_tokens: 120_000,
                local_estimate: 170_000,
            }),
            ..Default::default()
        };
        assert_eq!(manager.input_limit_for_usage(&usage), 227_328);
        assert!(!manager.admits(&usage, 240_000));
        // …while the calibrated figure would have looked comfortable.
        assert!(usage.admission_estimate(240_000) < manager.input_limit_for_usage(&usage));
    }

    /// The trigger can never sit above the bound that actually admits a
    /// request, or compaction would be skipped on prompts the request path
    /// still rejects.
    #[test]
    fn the_economic_trigger_never_exceeds_the_admission_bound() {
        for window in [8_192, 128_000, 262_144, 1_000_000] {
            let (reserve_tokens, keep_recent_tokens) = super::super::context_token_budgets(window);
            let manager = ContextManager {
                enabled: true,
                reserve_tokens,
                keep_recent_tokens,
                context_window: window,
                model: "m".into(),
            };
            let mut prompt = super::super::project_prompt_context(&[], None, None, window as u64);
            set_request_budget(&mut prompt, "s", &[], window / 8);
            assert!(
                manager.effective_trigger(&prompt) <= manager.input_limit(&prompt),
                "window {window}: trigger {} exceeds admission {}",
                manager.effective_trigger(&prompt),
                manager.input_limit(&prompt)
            );
        }
    }

    #[test]
    fn overhead_and_output_reserve_are_counted() {
        let mut prompt = super::super::project_prompt_context(&[], None, None, 128_000);
        set_request_budget(&mut prompt, &"x".repeat(400), &[], 32_000);
        assert!(prompt.usage.fixed_input_tokens >= 100);
        let manager = ContextManager {
            enabled: true,
            reserve_tokens: 25_600,
            keep_recent_tokens: 8000,
            context_window: 128_000,
            model: "m".into(),
        };
        assert_eq!(manager.input_limit(&prompt), 93_952);
        assert_eq!(manager.effective_trigger(&prompt), 93_952);
    }

    /// The Kimi shape end to end: the catalog declares an output limit equal to
    /// the window, and both the request and the reserve go through
    /// `models::effective_max_tokens`. Every request of that session — the first
    /// one included — used to fail with "system/tools and output reservation
    /// leave no input room" before any provider was called.
    #[test]
    fn a_declared_output_limit_equal_to_the_window_still_admits_input() {
        let model = crate::models::Model {
            id: "kimi-k3".into(),
            context_window: 1_048_576,
            max_tokens: 1_048_576,
            reasoning: true,
            ..Default::default()
        };
        let mut prompt = super::super::project_prompt_context(&[], None, None, 1_048_576);
        set_request_budget(
            &mut prompt,
            &"s".repeat(120_000), // a realistic system prompt + tool definitions
            &[],
            crate::models::effective_max_tokens(&model),
        );
        assert_eq!(prompt.usage.output_reserve_tokens, 65_536);
        let (reserve_tokens, keep_recent_tokens) =
            super::super::context_token_budgets(model.context_window);
        let manager = ContextManager {
            enabled: true,
            reserve_tokens,
            keep_recent_tokens,
            context_window: model.context_window,
            model: model.id.clone(),
        };
        assert_eq!(manager.input_limit(&prompt), 980_992);
        // 80% of the window with no absolute cap: the reserve no longer drags
        // the trigger down to a fraction of the window.
        assert_eq!(manager.effective_trigger(&prompt), 838_860);
    }

    /// The invariant holds even for a caller that hands `set_request_budget` a
    /// raw declared limit instead of the capped one.
    #[test]
    fn a_raw_reserve_larger_than_the_window_cannot_consume_it() {
        let mut prompt = super::super::project_prompt_context(&[], None, None, 1_048_576);
        set_request_budget(&mut prompt, "system", &[], 1_048_576);
        assert_eq!(prompt.usage.output_reserve_tokens, 1_048_576);
        let (reserve_tokens, keep_recent_tokens) = super::super::context_token_budgets(1_048_576);
        let manager = ContextManager {
            enabled: true,
            reserve_tokens,
            keep_recent_tokens,
            context_window: 1_048_576,
            model: "m".into(),
        };
        assert_eq!(manager.input_limit(&prompt), 980_992);
    }
}
