//! Anthropic list prices used to estimate session cost.

use super::model_catalog::ModelSpec;

/// USD per million tokens for one model family.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ModelRates {
    /// Uncached input tokens.
    pub input: f64,
    /// Output tokens.
    pub output: f64,
    /// Cache reads.
    pub cache_read: f64,
    /// Cache writes with the default 5-minute lifetime.
    pub cache_write_5m: f64,
    /// Cache writes with the 1-hour lifetime.
    pub cache_write_1h: f64,
}

/// USD per server-side web search request.
const WEB_SEARCH_USD_PER_REQUEST: f64 = 0.01;

/// Models whose lower-cased id starts with one of `prefixes` are billed at `rates`.
struct PricingTier {
    prefixes: &'static [&'static str],
    rates: ModelRates,
}

const fn rates(
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write_5m: f64,
    cache_write_1h: f64,
) -> ModelRates {
    ModelRates {
        input,
        output,
        cache_read,
        cache_write_5m,
        cache_write_1h,
    }
}

/// Price tiers, checked in order: the first matching prefix wins, so specific prefixes
/// (`claude-opus-4-5`) must come before general ones (`claude-opus-4`).
const PRICING_TIERS: &[PricingTier] = &[
    PricingTier {
        prefixes: &["claude-opus-5", "claude-fable-5"],
        rates: rates(4.0, 20.0, 0.20, 5.0, 8.0),
    },
    PricingTier {
        prefixes: &[
            "claude-opus-4-5",
            "claude-opus-4-6",
            "claude-opus-4-7",
            "claude-opus-4-8",
        ],
        rates: rates(5.0, 25.0, 0.50, 6.25, 10.0),
    },
    PricingTier {
        prefixes: &["claude-opus-4", "claude-3-opus"],
        rates: rates(15.0, 75.0, 1.50, 18.75, 30.0),
    },
    PricingTier {
        prefixes: &["claude-haiku-5"],
        rates: rates(0.10, 0.50, 0.01, 0.125, 0.20),
    },
    PricingTier {
        prefixes: &["claude-haiku-4-5"],
        rates: rates(1.0, 5.0, 0.10, 1.25, 2.0),
    },
    PricingTier {
        prefixes: &["claude-3-5-haiku"],
        rates: rates(0.80, 4.0, 0.08, 1.0, 1.60),
    },
    PricingTier {
        prefixes: &["claude-3-haiku"],
        rates: rates(0.25, 1.25, 0.03, 0.30, 0.50),
    },
];

/// Sonnet pricing, also used for unknown models.
const DEFAULT_RATES: ModelRates = rates(3.0, 15.0, 0.30, 3.75, 6.0);

/// Rates for `model` (any `[1m]` suffix ignored); Sonnet rates when unknown or absent.
pub(super) fn rates_for_model(model: Option<&str>) -> ModelRates {
    let Some(model) = model else {
        return DEFAULT_RATES;
    };
    let id = ModelSpec::parse(model).base.to_ascii_lowercase();
    PRICING_TIERS
        .iter()
        .find(|tier| tier.prefixes.iter().any(|prefix| id.starts_with(prefix)))
        .map_or(DEFAULT_RATES, |tier| tier.rates)
}

/// Cost in USD of `tokens` at `usd_per_million`.
pub(super) fn cost_of(tokens: u64, usd_per_million: f64) -> f64 {
    // Precision loss above 2^53 tokens is irrelevant for an estimate.
    let tokens = tokens as f64;
    tokens * usd_per_million / 1_000_000.0
}

/// Cost in USD of `requests` server-side web searches.
pub(super) fn web_search_cost_usd(requests: u64) -> f64 {
    // Precision loss above 2^53 requests is irrelevant for an estimate.
    let requests = requests as f64;
    requests * WEB_SEARCH_USD_PER_REQUEST
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::opus_5("claude-opus-5-5", rates(4.0, 20.0, 0.20, 5.0, 8.0))]
    #[case::fable_5("claude-fable-5", rates(4.0, 20.0, 0.20, 5.0, 8.0))]
    #[case::opus_4_5("claude-opus-4-5", rates(5.0, 25.0, 0.50, 6.25, 10.0))]
    #[case::opus_4_8("claude-opus-4-8-20260101", rates(5.0, 25.0, 0.50, 6.25, 10.0))]
    #[case::opus_4_1("claude-opus-4-1", rates(15.0, 75.0, 1.50, 18.75, 30.0))]
    #[case::opus_3("claude-3-opus", rates(15.0, 75.0, 1.50, 18.75, 30.0))]
    #[case::haiku_5("claude-haiku-5-5", rates(0.10, 0.50, 0.01, 0.125, 0.20))]
    #[case::haiku_4_5("claude-haiku-4-5", rates(1.0, 5.0, 0.10, 1.25, 2.0))]
    #[case::haiku_3_5("claude-3-5-haiku", rates(0.80, 4.0, 0.08, 1.0, 1.60))]
    #[case::haiku_3("claude-3-haiku", rates(0.25, 1.25, 0.03, 0.30, 0.50))]
    #[case::sonnet_4_5("claude-sonnet-4-5", DEFAULT_RATES)]
    #[case::one_million_suffix("claude-opus-5-5[1m]", rates(4.0, 20.0, 0.20, 5.0, 8.0))]
    #[case::upper_case("Claude-Haiku-5-5", rates(0.10, 0.50, 0.01, 0.125, 0.20))]
    #[case::unknown("gpt-5", DEFAULT_RATES)]
    fn rates_by_model(#[case] model: &str, #[case] expected: ModelRates) {
        assert_eq!(rates_for_model(Some(model)), expected);
    }

    #[test]
    fn missing_model_uses_default_rates() {
        assert_eq!(rates_for_model(None), DEFAULT_RATES);
    }

    #[test]
    fn cost_is_per_million_tokens() {
        assert!((cost_of(2_000_000, 3.0) - 6.0).abs() < 1e-12);
    }
}
