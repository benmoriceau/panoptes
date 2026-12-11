//! Token usage and context-window tracking for Antigravity transcripts.

use super::transcript::TranscriptStep;
use panoptes_dash_protocol::SessionUsage;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default)]
struct StepUsage {
    input: u64,
    cache_read: u64,
    cache_creation: u64,
    output: u64,
}

impl StepUsage {
    fn total(self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_creation)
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
        if let Some(model) = step
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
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

        let usage = StepUsage {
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
            if self.latest_usage_step_index.is_none_or(|prev| idx >= prev) {
                self.latest_usage_step_index = Some(idx);
                self.latest_context_tokens = Some(total);
            }
        } else {
            self.unindexed_usages.push(usage);
            if self.latest_usage_step_index.is_none() {
                self.latest_context_tokens = Some(total);
            }
        }
    }

    /// Builds [`SessionUsage`] if any token counts or model ID were observed.
    pub fn build_usage(&self) -> Option<SessionUsage> {
        let mut input_tokens = 0u64;
        let mut output_tokens = 0u64;
        let mut cache_read_tokens = 0u64;
        let mut cache_creation_tokens = 0u64;
        for u in self
            .indexed_usages
            .values()
            .chain(self.unindexed_usages.iter())
        {
            input_tokens = input_tokens.saturating_add(u.input);
            output_tokens = output_tokens.saturating_add(u.output);
            cache_read_tokens = cache_read_tokens.saturating_add(u.cache_read);
            cache_creation_tokens = cache_creation_tokens.saturating_add(u.cache_creation);
        }
        let total_tokens = input_tokens
            .saturating_add(output_tokens)
            .saturating_add(cache_read_tokens)
            .saturating_add(cache_creation_tokens);
        if total_tokens == 0 && self.latest_model.is_none() {
            return None;
        }
        let context_limit_tokens = self.latest_model.as_deref().and_then(infer_context_limit);
        Some(SessionUsage {
            context_tokens: self.latest_context_tokens,
            context_limit_tokens,
            total_tokens,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_creation_tokens,
            cost_usd: None,
            model: self.latest_model.clone(),
        })
    }
}

fn infer_context_limit(model: &str) -> Option<u64> {
    let lower = model.to_ascii_lowercase();
    if lower.starts_with("gemini") {
        Some(1_000_000)
    } else if lower.starts_with("claude") {
        if lower.contains("1m") {
            Some(1_000_000)
        } else {
            Some(200_000)
        }
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(usage.model.as_deref(), Some("gemini-4-carbon-high"));
    }
}
