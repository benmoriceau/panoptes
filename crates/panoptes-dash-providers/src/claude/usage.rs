//! Token usage, context size and cost accounting for one transcript.
//!
//! Two sources are fused:
//! - per-turn `usage` on assistant messages, deduplicated by message id because streaming
//!   writes the same turn several times;
//! - `cost-state` checkpoints, Claude Code's own running totals, which also cover turns no
//!   longer in the transcript. Turns after the latest checkpoint are added on top of it.

use super::line::{RawApiRequestParams, RawMessageUsage, RawModelUsage};
use super::model_catalog::{ModelCatalog, clean_model_name, has_1m_marker};
use super::pricing::{cost_of, rates_for_model, web_search_cost_usd};
use panoptes_dash_protocol::SessionUsage;
use std::collections::{BTreeMap, HashMap};

/// Token counts and cost, as summed over turns or reported by a checkpoint.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct UsageTotals {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    pub cost_usd: f64,
}

impl UsageTotals {
    /// Field-wise saturating sum.
    pub fn plus(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            cache_creation: self.cache_creation.saturating_add(other.cache_creation),
            cost_usd: self.cost_usd + other.cost_usd,
        }
    }

    /// Field-wise difference, clamped at zero.
    pub fn minus(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_sub(other.input),
            output: self.output.saturating_sub(other.output),
            cache_read: self.cache_read.saturating_sub(other.cache_read),
            cache_creation: self.cache_creation.saturating_sub(other.cache_creation),
            cost_usd: (self.cost_usd - other.cost_usd).max(0.0),
        }
    }

    /// All tokens, cached or not.
    pub fn total_tokens(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_creation)
    }
}

impl From<&RawModelUsage> for UsageTotals {
    fn from(raw: &RawModelUsage) -> Self {
        Self {
            input: raw.input_tokens,
            output: raw.output_tokens,
            cache_read: raw.cache_read_input_tokens,
            cache_creation: raw.cache_creation_input_tokens,
            cost_usd: raw.cost_usd,
        }
    }
}

/// Usage of one assistant turn (one API response).
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct TurnUsage {
    pub model: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    /// Part of `cache_creation_tokens` written with the 1-hour lifetime.
    pub cache_1h_tokens: u64,
    pub web_search_requests: u64,
}

impl TurnUsage {
    /// Reads the `usage` object of an assistant message.
    pub fn from_raw(raw: &RawMessageUsage, model: Option<String>) -> Self {
        Self {
            model,
            input_tokens: raw.input_tokens.unwrap_or(0),
            output_tokens: raw.output_tokens.unwrap_or(0),
            cache_read_tokens: raw.cache_read_input_tokens.unwrap_or(0),
            cache_creation_tokens: raw.cache_creation_input_tokens.unwrap_or(0),
            cache_1h_tokens: raw
                .cache_creation
                .as_ref()
                .and_then(|c| c.ephemeral_1h_input_tokens)
                .unwrap_or(0),
            web_search_requests: raw
                .server_tool_use
                .as_ref()
                .and_then(|s| s.web_search_requests)
                .unwrap_or(0),
        }
    }

    /// Tokens this turn put in the context window: everything sent plus the reply.
    pub fn context_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_creation_tokens)
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.output_tokens)
    }

    /// Folds in another streamed copy of the same turn: counts only ever grow, so keep the
    /// per-field maximum; keep the first known model.
    fn merge(&mut self, other: &Self) {
        if self.model.is_none() {
            self.model.clone_from(&other.model);
        }
        self.input_tokens = self.input_tokens.max(other.input_tokens);
        self.output_tokens = self.output_tokens.max(other.output_tokens);
        self.cache_read_tokens = self.cache_read_tokens.max(other.cache_read_tokens);
        self.cache_creation_tokens = self.cache_creation_tokens.max(other.cache_creation_tokens);
        self.cache_1h_tokens = self.cache_1h_tokens.max(other.cache_1h_tokens);
        self.web_search_requests = self.web_search_requests.max(other.web_search_requests);
    }

    /// Estimated list-price cost in USD.
    pub fn estimated_cost_usd(&self) -> f64 {
        let rates = rates_for_model(self.model.as_deref());
        let cache_1h = self.cache_1h_tokens.min(self.cache_creation_tokens);
        let cache_5m = self.cache_creation_tokens.saturating_sub(cache_1h);
        cost_of(self.input_tokens, rates.input)
            + cost_of(self.output_tokens, rates.output)
            + cost_of(self.cache_read_tokens, rates.cache_read)
            + cost_of(cache_5m, rates.cache_write_5m)
            + cost_of(cache_1h, rates.cache_write_1h)
            + web_search_cost_usd(self.web_search_requests)
    }

    fn totals(&self) -> UsageTotals {
        UsageTotals {
            input: self.input_tokens,
            output: self.output_tokens,
            cache_read: self.cache_read_tokens,
            cache_creation: self.cache_creation_tokens,
            cost_usd: self.estimated_cost_usd(),
        }
    }
}

/// A `cost-state` checkpoint and the per-turn totals at the moment it was written.
#[derive(Debug, Clone, Copy)]
struct CostCheckpoint {
    reported: UsageTotals,
    turns_before: UsageTotals,
}

/// Usage accumulated from one transcript.
#[derive(Debug, Default)]
pub(super) struct UsageLedger {
    turns: HashMap<String, TurnUsage>,
    turn_totals: UsageTotals,
    checkpoint: Option<CostCheckpoint>,
    /// Current context size in tokens: from the latest main-chain turn or compaction.
    pub context_tokens: Option<u64>,
    /// Most recent main-chain model.
    pub last_model: Option<String>,
    /// Whether the 1M-context beta or a `[1m]` model was seen.
    pub has_1m_beta: bool,
}

impl UsageLedger {
    /// Records an assistant turn.
    ///
    /// `key` identifies the turn across streamed copies (message id, else request id, else
    /// line uuid). Main-chain turns (not `sidechain`, i.e. not subagents) also set the
    /// current context size and model; every turn counts towards totals.
    pub fn record_turn(&mut self, key: Option<String>, mut turn: TurnUsage, sidechain: bool) {
        if !sidechain {
            let context = turn.context_tokens();
            if context > 0 {
                self.context_tokens = Some(context);
            }
            if let Some(model) = &turn.model {
                self.last_model = Some(model.clone());
            }
        }
        if turn.model.is_none() {
            turn.model.clone_from(&self.last_model);
        }

        let key = key.unwrap_or_else(|| format!("anon-{}", self.turns.len()));
        let entry = self.turns.entry(key).or_default();
        let before = entry.totals();
        entry.merge(&turn);
        self.turn_totals = self.turn_totals.minus(before).plus(entry.totals());
    }

    /// Records a compaction: the context now holds `post_tokens`.
    pub fn record_compaction(&mut self, post_tokens: u64) {
        self.context_tokens = Some(post_tokens);
    }

    /// Records the parameters of an outgoing API request (model and betas).
    pub fn record_api_request(&mut self, params: &RawApiRequestParams) {
        let betas = params.betas.iter().flatten();
        if betas.into_iter().any(|beta| beta.starts_with("context-1m")) {
            self.has_1m_beta = true;
        }
        if self.last_model.is_none() {
            self.last_model = params.model.as_deref().and_then(clean_model_name);
        }
    }

    /// Records a `cost-state` checkpoint: Claude Code's totals per model, and optionally its
    /// own total cost (preferred over the per-model sum when valid).
    pub fn record_cost_state(
        &mut self,
        total_cost_usd: Option<f64>,
        model_usage: Option<&BTreeMap<String, RawModelUsage>>,
    ) {
        let mut reported = UsageTotals::default();
        for (raw_model, usage) in model_usage.into_iter().flatten() {
            if has_1m_marker(raw_model) {
                self.has_1m_beta = true;
            }
            reported = reported.plus(UsageTotals::from(usage));
        }
        if self.last_model.is_none() {
            self.last_model = model_usage.and_then(heaviest_model);
        }
        if let Some(total) = total_cost_usd.filter(|c| c.is_finite() && *c >= 0.0) {
            reported.cost_usd = total;
        }
        self.checkpoint = Some(CostCheckpoint {
            reported,
            turns_before: self.turn_totals,
        });
    }

    /// Session totals: the latest checkpoint plus the turns recorded after it, or the turn
    /// totals alone without a checkpoint.
    pub fn session_totals(&self) -> UsageTotals {
        match &self.checkpoint {
            Some(cp) => cp.reported.plus(self.turn_totals.minus(cp.turns_before)),
            None => self.turn_totals,
        }
    }

    /// Whether anything usage-related was recorded.
    pub fn has_data(&self) -> bool {
        !self.turns.is_empty() || self.checkpoint.is_some() || self.context_tokens.is_some()
    }
}

/// The model with the most tokens in a `cost-state` (the last one on ties).
fn heaviest_model(model_usage: &BTreeMap<String, RawModelUsage>) -> Option<String> {
    model_usage
        .iter()
        .filter_map(|(raw, usage)| {
            let name = clean_model_name(raw)?;
            Some((UsageTotals::from(usage).total_tokens(), name))
        })
        .max_by_key(|(tokens, _)| *tokens)
        .map(|(_, name)| name)
}

/// Builds the [`SessionUsage`] shown on a tile.
///
/// `ledger` is `None` when the session has no transcript yet. Closed sessions without any
/// usage data get `None`; open sessions always get a value (zeros, and the default model
/// from settings when no model has been seen).
pub(super) fn build_session_usage(
    ledger: Option<&UsageLedger>,
    catalog: &ModelCatalog,
    is_open: bool,
) -> Option<SessionUsage> {
    let empty;
    let ledger = match ledger {
        Some(ledger) => ledger,
        None => {
            empty = UsageLedger::default();
            &empty
        }
    };
    if !ledger.has_data() && !is_open {
        return None;
    }

    let totals = ledger.session_totals();
    let default_model = catalog.default_model();
    let model = ledger.last_model.clone().or_else(|| {
        default_model
            .filter(|spec| !spec.base.is_empty())
            .map(|spec| spec.base.to_string())
    });
    let has_1m = ledger.has_1m_beta
        || (ledger.last_model.is_none() && default_model.is_some_and(|spec| spec.has_1m));

    Some(SessionUsage {
        context_tokens: ledger.context_tokens.or(is_open.then_some(0)),
        context_limit_tokens: catalog.context_limit_tokens(model.as_deref(), has_1m),
        total_tokens: totals.total_tokens(),
        input_tokens: totals.input,
        output_tokens: totals.output,
        cache_read_tokens: totals.cache_read,
        cache_creation_tokens: totals.cache_creation,
        cost_usd: Some(totals.cost_usd),
        model,
    })
}

#[cfg(test)]
mod tests {
    use super::super::model_catalog::ONE_MILLION_TOKENS;
    use super::*;
    use rstest::rstest;

    fn turn(
        model: &str,
        input: u64,
        output: u64,
        cache_read: u64,
        cache_creation: u64,
    ) -> TurnUsage {
        TurnUsage {
            model: Some(model.into()),
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: cache_read,
            cache_creation_tokens: cache_creation,
            ..TurnUsage::default()
        }
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "got {actual}, expected {expected}"
        );
    }

    /// (model, input, output, cache read, cache write 5m, cache write 1h) in USD per million.
    #[rstest]
    #[case::opus_5("claude-opus-5-5", [4.0, 20.0, 0.20, 5.0, 8.0])]
    #[case::fable_5("claude-fable-5", [4.0, 20.0, 0.20, 5.0, 8.0])]
    #[case::opus_4_5("claude-opus-4-5", [5.0, 25.0, 0.50, 6.25, 10.0])]
    #[case::opus_4_1("claude-opus-4-1", [15.0, 75.0, 1.50, 18.75, 30.0])]
    #[case::opus_3("claude-3-opus", [15.0, 75.0, 1.50, 18.75, 30.0])]
    #[case::haiku_5("claude-haiku-5-5", [0.10, 0.50, 0.01, 0.125, 0.20])]
    #[case::haiku_4_5("claude-haiku-4-5", [1.0, 5.0, 0.10, 1.25, 2.0])]
    #[case::haiku_3_5("claude-3-5-haiku", [0.80, 4.0, 0.08, 1.0, 1.60])]
    #[case::haiku_3("claude-3-haiku", [0.25, 1.25, 0.03, 0.30, 0.50])]
    #[case::sonnet_4_5("claude-sonnet-4-5", [3.0, 15.0, 0.30, 3.75, 6.0])]
    fn turn_cost_uses_tier_rates_and_clamps_1h_cache_writes(
        #[case] model: &str,
        #[case] rates: [f64; 5],
    ) {
        let [input, output, cache_read, _write_5m, write_1h] = rates;
        let usage = TurnUsage {
            cache_1h_tokens: 3_000_000, // more than written: clamped to 2M, leaving 0 at 5m
            web_search_requests: 2,
            ..turn(model, 1_000_000, 1_000_000, 1_000_000, 2_000_000)
        };
        let expected = input + output + cache_read + 2.0 * write_1h + 0.02;
        assert_close(usage.estimated_cost_usd(), expected);
    }

    #[rstest]
    #[case::opus_5("claude-opus-5-5", 5.0)]
    #[case::haiku_3("claude-3-haiku", 0.30)]
    #[case::sonnet_4_5("claude-sonnet-4-5", 3.75)]
    fn cache_writes_default_to_the_5_minute_rate(#[case] model: &str, #[case] write_5m: f64) {
        let usage = turn(model, 0, 0, 0, 1_000_000);
        assert_close(usage.estimated_cost_usd(), write_5m);
    }

    #[test]
    fn streamed_copies_of_a_turn_count_once() {
        let mut ledger = UsageLedger::default();
        let copy = turn("claude-opus-5-5", 10, 100, 10_000, 2_000);
        ledger.record_turn(Some("msg_1".into()), copy.clone(), false);
        ledger.record_turn(Some("msg_1".into()), copy, false);

        let totals = ledger.session_totals();
        assert_eq!(totals.total_tokens(), 12_110);
    }

    #[test]
    fn streamed_copies_keep_the_largest_counts() {
        let mut ledger = UsageLedger::default();
        ledger.record_turn(
            Some("m".into()),
            turn("claude-opus-5-5", 10, 5, 0, 0),
            false,
        );
        ledger.record_turn(
            Some("m".into()),
            turn("claude-opus-5-5", 10, 50, 0, 0),
            false,
        );
        assert_eq!(ledger.session_totals().output, 50);
    }

    #[test]
    fn turns_without_a_key_are_all_counted() {
        let mut ledger = UsageLedger::default();
        ledger.record_turn(None, turn("claude-opus-5-5", 1, 0, 0, 0), false);
        ledger.record_turn(None, turn("claude-opus-5-5", 1, 0, 0, 0), false);
        assert_eq!(ledger.session_totals().input, 2);
    }

    #[test]
    fn sidechain_turns_count_towards_totals_but_not_context() {
        let mut ledger = UsageLedger::default();
        ledger.record_turn(
            Some("main".into()),
            turn("claude-opus-5-5", 10, 0, 0, 0),
            false,
        );
        ledger.record_turn(
            Some("side".into()),
            turn("claude-haiku-5-5", 1_000, 500, 0, 0),
            true,
        );

        assert_eq!(ledger.context_tokens, Some(10));
        assert_eq!(ledger.last_model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(ledger.session_totals().input, 1_010);
    }

    #[test]
    fn turns_without_a_model_are_priced_as_the_last_model() {
        let mut ledger = UsageLedger::default();
        ledger.record_turn(Some("a".into()), turn("claude-opus-5-5", 0, 0, 0, 0), false);
        let unnamed = TurnUsage {
            model: None,
            ..turn("", 1_000_000, 0, 0, 0)
        };
        ledger.record_turn(Some("b".into()), unnamed, false);
        assert_close(ledger.session_totals().cost_usd, 4.0);
    }

    #[test]
    fn compaction_resets_the_context_size() {
        let mut ledger = UsageLedger::default();
        ledger.record_turn(
            Some("a".into()),
            turn("claude-opus-5-5", 10, 0, 90_000, 0),
            false,
        );
        ledger.record_compaction(16_056);
        assert_eq!(ledger.context_tokens, Some(16_056));
    }

    #[test]
    fn api_request_sets_the_1m_beta_and_first_model() {
        let mut ledger = UsageLedger::default();
        ledger.record_api_request(&RawApiRequestParams {
            model: Some("claude-opus-5-5".into()),
            betas: Some(vec!["context-1m-2025-08-07".into()]),
        });
        ledger.record_api_request(&RawApiRequestParams {
            model: Some("claude-haiku-5-5".into()),
            betas: None,
        });
        assert!(ledger.has_1m_beta);
        assert_eq!(ledger.last_model.as_deref(), Some("claude-opus-5-5"));
    }

    fn model_usage(entries: &[(&str, u64, f64)]) -> BTreeMap<String, RawModelUsage> {
        entries
            .iter()
            .map(|(model, input, cost)| {
                let usage = RawModelUsage {
                    input_tokens: *input,
                    cost_usd: *cost,
                    ..RawModelUsage::default()
                };
                ((*model).to_string(), usage)
            })
            .collect()
    }

    #[test]
    fn checkpoint_totals_replace_earlier_turns() {
        let mut ledger = UsageLedger::default();
        ledger.record_turn(
            Some("a".into()),
            turn("claude-opus-5-5", 100, 0, 0, 0),
            false,
        );
        let usage = model_usage(&[("claude-opus-5-5", 2_000, 1.0)]);
        ledger.record_cost_state(Some(4.5), Some(&usage));

        let totals = ledger.session_totals();
        assert_eq!(totals.input, 2_000);
        assert_close(totals.cost_usd, 4.5);
    }

    #[test]
    fn turns_after_a_checkpoint_are_added_to_it() {
        let mut ledger = UsageLedger::default();
        let usage = model_usage(&[("claude-opus-5-5", 2_000, 4.5)]);
        ledger.record_cost_state(None, Some(&usage));
        ledger.record_turn(
            Some("b".into()),
            turn("claude-opus-5-5", 1_000_000, 0, 0, 0),
            false,
        );

        let totals = ledger.session_totals();
        assert_eq!(totals.input, 1_002_000);
        assert_close(totals.cost_usd, 8.5);
    }

    #[rstest]
    #[case::negative(Some(-1.0))]
    #[case::not_finite(Some(f64::NAN))]
    #[case::absent(None)]
    fn invalid_checkpoint_cost_falls_back_to_the_model_sum(#[case] total: Option<f64>) {
        let mut ledger = UsageLedger::default();
        let usage = model_usage(&[("claude-opus-5-5", 1, 1.25), ("claude-haiku-5-5", 1, 0.5)]);
        ledger.record_cost_state(total, Some(&usage));
        assert_close(ledger.session_totals().cost_usd, 1.75);
    }

    #[test]
    fn checkpoint_picks_the_heaviest_model_and_1m_marker() {
        let mut ledger = UsageLedger::default();
        let usage = model_usage(&[
            ("claude-haiku-5-5", 10, 0.0),
            ("claude-opus-5-5[1m]", 900, 0.0),
        ]);
        ledger.record_cost_state(None, Some(&usage));
        assert_eq!(ledger.last_model.as_deref(), Some("claude-opus-5-5[1m]"));
        assert!(ledger.has_1m_beta);
    }

    #[test]
    fn closed_session_without_transcript_has_no_usage() {
        let catalog = ModelCatalog::from_parts(&[], &[], Some("claude-sonnet-4-5[1m]"));
        assert_eq!(build_session_usage(None, &catalog, false), None);
    }

    #[test]
    fn open_session_without_transcript_uses_the_default_model() {
        let catalog = ModelCatalog::from_parts(&[], &[], Some("claude-sonnet-4-5[1m]"));
        let usage = build_session_usage(None, &catalog, true).unwrap();
        assert_eq!(usage.context_tokens, Some(0));
        assert_eq!(usage.context_limit_tokens, Some(ONE_MILLION_TOKENS));
        assert_eq!(usage.model.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(usage.cost_usd, Some(0.0));
    }

    #[rstest]
    #[case::closed(false, false)]
    #[case::open(true, true)]
    fn empty_ledger_has_usage_only_while_open(#[case] is_open: bool, #[case] expected: bool) {
        let ledger = UsageLedger::default();
        let usage = build_session_usage(Some(&ledger), &ModelCatalog::default(), is_open);
        assert_eq!(usage.is_some(), expected);
    }

    #[test]
    fn seen_model_wins_over_the_default_model() {
        let catalog = ModelCatalog::from_parts(&[], &[], Some("claude-sonnet-4-5[1m]"));
        let mut ledger = UsageLedger::default();
        ledger.record_turn(
            Some("a".into()),
            turn("claude-3-5-sonnet", 1, 0, 0, 0),
            false,
        );

        let usage = build_session_usage(Some(&ledger), &catalog, false).unwrap();
        assert_eq!(usage.model.as_deref(), Some("claude-3-5-sonnet"));
        assert_eq!(usage.context_limit_tokens, Some(200_000));
    }
}
