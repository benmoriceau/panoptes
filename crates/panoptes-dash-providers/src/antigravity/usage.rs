//! Token usage, cost estimation, and context-window tracking for Antigravity transcripts.

use super::transcript::TranscriptStep;
use crate::pricing::{
    ONE_MILLION_TOKENS, claude_family_context_limit, cost_of, has_1m_marker, normalize_model_id,
    rates_for_claude_model,
};
use panoptes_dash_protocol::SessionUsage;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
struct StepUsage {
    model: Option<String>,
    input: u64,
    cache_read: u64,
    cache_creation: u64,
    output: u64,
}

impl StepUsage {
    fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_creation)
    }
}

/// Whether `step` is model-produced and therefore eligible to update active context size and
/// latest model ID.
fn is_model_produced(step: &TranscriptStep) -> bool {
    match step.source.as_deref() {
        Some(src) if src.eq_ignore_ascii_case("MODEL") => true,
        None => true,
        Some(_) => matches!(
            step.step_type.as_deref(),
            Some("PLANNER_RESPONSE" | "CHECKPOINT")
        ),
    }
}

/// Cumulative token usage and active context-window tracking for one transcript.
#[derive(Debug, Default)]
pub(super) struct UsageTracker {
    indexed_usages: BTreeMap<u64, StepUsage>,
    unindexed_usages: Vec<StepUsage>,
    latest_context_tokens: Option<u64>,
    latest_usage_step_index: Option<u64>,
    latest_model: Option<String>,
    latest_model_step_index: Option<u64>,
}

impl UsageTracker {
    /// Folds model and token counts from one transcript step, deduplicating by `step_index`.
    pub fn record_step(&mut self, step: &TranscriptStep) {
        let model_produced = is_model_produced(step);
        let step_model = step
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if model_produced && let Some(model) = step_model {
            let update_model = match (self.latest_model_step_index, step.step_index) {
                (Some(prev), Some(curr)) => curr >= prev,
                (None, Some(_)) | (_, None) => true,
            };
            if update_model {
                self.latest_model = Some(model.to_string());
                if let Some(idx) = step.step_index {
                    self.latest_model_step_index = Some(idx);
                }
            }
        }

        let prev_model = step
            .step_index
            .and_then(|idx| self.indexed_usages.get(&idx))
            .and_then(|prev| prev.model.clone());
        let usage = StepUsage {
            model: step_model
                .map(str::to_string)
                .or(prev_model)
                .or_else(|| self.latest_model.clone()),
            input: step.input_tokens.unwrap_or(0),
            cache_read: step.cache_read_tokens.unwrap_or(0),
            cache_creation: step.cache_creation_tokens.unwrap_or(0),
            output: step.output_tokens.unwrap_or(0),
        };
        let total = usage.total();
        if total == 0 {
            return;
        }
        if let Some(idx) = step.step_index {
            self.indexed_usages.insert(idx, usage);
            if model_produced && self.latest_usage_step_index.is_none_or(|prev| idx >= prev) {
                self.latest_usage_step_index = Some(idx);
                self.latest_context_tokens = Some(total);
            }
        } else {
            self.unindexed_usages.push(usage);
            if model_produced && self.latest_usage_step_index.is_none() {
                self.latest_context_tokens = Some(total);
            }
        }
    }

    /// Builds [`SessionUsage`] if any token counts or model ID were observed.
    ///
    /// Computes `cost_usd` when every counted step uses a known Claude model; otherwise leaves
    /// `cost_usd` as `None`.
    pub fn build_usage(&self) -> Option<SessionUsage> {
        let mut input_tokens = 0u64;
        let mut output_tokens = 0u64;
        let mut cache_read_tokens = 0u64;
        let mut cache_creation_tokens = 0u64;
        let mut all_claude = true;
        let mut total_cost = 0.0;
        let mut counted_steps = 0usize;

        for u in self
            .indexed_usages
            .values()
            .chain(self.unindexed_usages.iter())
        {
            counted_steps += 1;
            input_tokens = input_tokens.saturating_add(u.input);
            output_tokens = output_tokens.saturating_add(u.output);
            cache_read_tokens = cache_read_tokens.saturating_add(u.cache_read);
            cache_creation_tokens = cache_creation_tokens.saturating_add(u.cache_creation);

            if all_claude {
                let model = u.model.as_deref().or(self.latest_model.as_deref());
                match model.and_then(rates_for_claude_model) {
                    Some(rates) => {
                        total_cost += cost_of(u.input, rates.input)
                            + cost_of(u.output, rates.output)
                            + cost_of(u.cache_read, rates.cache_read)
                            + cost_of(u.cache_creation, rates.cache_write_5m);
                    }
                    None => all_claude = false,
                }
            }
        }
        let total_tokens = input_tokens
            .saturating_add(output_tokens)
            .saturating_add(cache_read_tokens)
            .saturating_add(cache_creation_tokens);
        if total_tokens == 0 && self.latest_model.is_none() {
            return None;
        }
        let context_limit_tokens = self.latest_model.as_deref().and_then(infer_context_limit);
        let effort = self
            .latest_model
            .as_deref()
            .and_then(super::models::split_slug)
            .map(|(_, level)| level.to_string());
        let cost_usd = (counted_steps > 0 && all_claude).then_some(total_cost);
        Some(SessionUsage {
            context_tokens: self.latest_context_tokens,
            context_limit_tokens,
            total_tokens,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_creation_tokens,
            cost_usd,
            model: self.latest_model.clone(),
            effort,
        })
    }
}

fn infer_context_limit(model: &str) -> Option<u64> {
    let normalized = normalize_model_id(model);
    if normalized.starts_with("gemini") {
        return Some(ONE_MILLION_TOKENS);
    }
    if has_1m_marker(model)
        || (normalized.starts_with("claude-") && model.to_ascii_lowercase().contains("1m"))
    {
        return Some(ONE_MILLION_TOKENS);
    }
    claude_family_context_limit(&normalized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[test]
    fn deduplicates_usage_by_step_index_and_tracks_checkpoint_compaction() {
        let mut tracker = UsageTracker::default();
        tracker.record_step(&TranscriptStep {
            step_index: Some(1),
            step_type: Some("PLANNER_RESPONSE".into()),
            model: Some("gemini-4-carbon-high".into()),
            input_tokens: Some(1000),
            cache_read_tokens: Some(500),
            output_tokens: Some(200),
            ..Default::default()
        });
        // Re-emitted step_index 1 should replace rather than double-count.
        tracker.record_step(&TranscriptStep {
            step_index: Some(1),
            step_type: Some("PLANNER_RESPONSE".into()),
            model: Some("gemini-4-carbon-high".into()),
            input_tokens: Some(1000),
            cache_read_tokens: Some(500),
            output_tokens: Some(250),
            ..Default::default()
        });
        // Compaction checkpoint resets active context size.
        tracker.record_step(&TranscriptStep {
            step_index: Some(2),
            step_type: Some("CHECKPOINT".into()),
            input_tokens: Some(300),
            output_tokens: Some(100),
            ..Default::default()
        });
        let usage = tracker.build_usage().unwrap();
        assert_eq!(usage.context_tokens, Some(400));
        assert_eq!(usage.context_limit_tokens, Some(1_000_000));
        assert_eq!(usage.input_tokens, 1300);
        assert_eq!(usage.cache_read_tokens, 500);
        assert_eq!(usage.output_tokens, 350);
        assert_eq!(usage.total_tokens, 2150);
        assert_eq!(usage.cost_usd, None);
        assert_eq!(usage.model.as_deref(), Some("gemini-4-carbon-high"));
        assert_eq!(usage.effort.as_deref(), Some("high"));
    }

    #[test]
    fn effort_tracks_model_slug_level_and_clears_when_model_has_none() {
        let mut tracker = UsageTracker::default();
        tracker.record_step(&TranscriptStep {
            step_index: Some(1),
            source: Some("MODEL".into()),
            step_type: Some("PLANNER_RESPONSE".into()),
            model: Some("gemini-4-neon-high".into()),
            input_tokens: Some(100),
            ..Default::default()
        });
        let first = tracker.build_usage().unwrap();
        assert_eq!(first.model.as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(first.effort.as_deref(), Some("high"));

        // Switching to a model without an effort suffix clears effort while keeping full model id.
        tracker.record_step(&TranscriptStep {
            step_index: Some(2),
            source: Some("MODEL".into()),
            step_type: Some("PLANNER_RESPONSE".into()),
            model: Some("gemini-pro-orchestrator".into()),
            input_tokens: Some(100),
            ..Default::default()
        });
        let second = tracker.build_usage().unwrap();
        assert_eq!(second.model.as_deref(), Some("gemini-pro-orchestrator"));
        assert_eq!(second.effort, None);

        // Switching to another level reports the new level without shortening usage.model.
        tracker.record_step(&TranscriptStep {
            step_index: Some(3),
            source: Some("MODEL".into()),
            step_type: Some("PLANNER_RESPONSE".into()),
            model: Some("claude-opus-5-6-xhigh".into()),
            input_tokens: Some(100),
            ..Default::default()
        });
        let third = tracker.build_usage().unwrap();
        assert_eq!(third.model.as_deref(), Some("claude-opus-5-6-xhigh"));
        assert_eq!(third.effort.as_deref(), Some("xhigh"));
    }

    #[test]
    fn prices_claude_steps_individually_and_omits_cost_when_mixed_with_gemini() {
        let mut tracker = UsageTracker::default();
        // Step 1: Opus 4.6 ($5/M in, $25/M out, $0.50/M cache read) -> $0.50 + $0.25 + $0.05 = $0.80
        tracker.record_step(&TranscriptStep {
            step_index: Some(1),
            source: Some("MODEL".into()),
            step_type: Some("PLANNER_RESPONSE".into()),
            model: Some("us.anthropic.claude-opus-4-6-v1:0".into()),
            input_tokens: Some(100_000),
            output_tokens: Some(10_000),
            cache_read_tokens: Some(100_000),
            ..Default::default()
        });
        // Step 2: Haiku 4.5 ($1/M in, $5/M out, $1.25/M cache write 5m) -> $0.10 + $0.05 + $0.05 = $0.20
        tracker.record_step(&TranscriptStep {
            step_index: Some(2),
            source: Some("MODEL".into()),
            step_type: Some("PLANNER_RESPONSE".into()),
            model: Some("claude-haiku-4-5-20251001".into()),
            input_tokens: Some(100_000),
            output_tokens: Some(10_000),
            cache_creation_tokens: Some(40_000),
            ..Default::default()
        });

        let usage = tracker.build_usage().unwrap();
        assert!((usage.cost_usd.unwrap() - 1.00).abs() < 1e-9, "{usage:?}");

        // Adding a Gemini step makes the session's total cost unknown -> None.
        tracker.record_step(&TranscriptStep {
            step_index: Some(3),
            source: Some("MODEL".into()),
            step_type: Some("PLANNER_RESPONSE".into()),
            model: Some("gemini-2.5-pro".into()),
            input_tokens: Some(1_000),
            ..Default::default()
        });
        assert_eq!(tracker.build_usage().unwrap().cost_usd, None);
    }

    #[test]
    fn non_model_steps_do_not_overwrite_latest_context_or_model() {
        let mut tracker = UsageTracker::default();
        tracker.record_step(&TranscriptStep {
            step_index: Some(1),
            source: Some("MODEL".into()),
            step_type: Some("PLANNER_RESPONSE".into()),
            model: Some("claude-opus-4-6".into()),
            input_tokens: Some(50_000),
            output_tokens: Some(1_000),
            ..Default::default()
        });
        tracker.record_step(&TranscriptStep {
            step_index: Some(2),
            source: Some("USER".into()),
            step_type: Some("USER_INPUT".into()),
            model: Some("claude-haiku-4-5".into()),
            input_tokens: Some(200),
            ..Default::default()
        });

        let usage = tracker.build_usage().unwrap();
        assert_eq!(usage.model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(usage.context_tokens, Some(51_000));
    }

    #[rstest]
    #[case::opus_4_6("claude-opus-4-6", Some(1_000_000))]
    #[case::opus_4_7("claude-opus-4-7", Some(1_000_000))]
    #[case::opus_4_8("claude-opus-4-8", Some(1_000_000))]
    #[case::sonnet_4_6("claude-sonnet-4-6", Some(1_000_000))]
    #[case::opus_5("claude-opus-5-5", Some(1_000_000))]
    #[case::bedrock_opus_4_6("us.anthropic.claude-opus-4-6-v1:0", Some(1_000_000))]
    #[case::vertex_sonnet_4_6("claude-sonnet-4-6@20250101", Some(1_000_000))]
    #[case::sonnet_4_5("claude-sonnet-4-5", Some(200_000))]
    #[case::sonnet_4_5_1m("claude-sonnet-4-5[1m]", Some(1_000_000))]
    #[case::gemini("gemini-4-carbon-high", Some(1_000_000))]
    #[case::unknown("gpt-5", None)]
    fn infers_context_limits(#[case] model: &str, #[case] expected: Option<u64>) {
        assert_eq!(infer_context_limit(model), expected);
    }
}
