//! Anthropic (Claude) and Google (Gemini) list prices, model ID normalization, and default
//! Claude context windows.
//!
//! Shared across built-in providers (`claude` and `antigravity`) so Claude model IDs—including
//! AWS Bedrock (`us.anthropic.claude-…-v1:0`) and Google Vertex (`claude-…@20250101`)
//! forms—resolve to identical pricing tiers and context-window defaults, and published Gemini
//! models resolve to exact Google AI Studio standard paid-tier rates.

/// Context window of models with the 1M-token window (or the `context-1m` beta).
pub(crate) const ONE_MILLION_TOKENS: u64 = 1_000_000;

/// Context window of older Claude models.
pub(crate) const DEFAULT_CLAUDE_CONTEXT_TOKENS: u64 = 200_000;

/// Model families whose default context window is 1M tokens.
const ONE_MILLION_CONTEXT_PREFIXES: &[&str] = &[
    "claude-opus-5",
    "claude-sonnet-5",
    "claude-haiku-5",
    "claude-fable-5",
    "claude-opus-4-6",
    "claude-opus-4-7",
    "claude-opus-4-8",
    "claude-sonnet-4-6",
];

/// Regional routing prefixes used by AWS Bedrock cross-region inference profiles.
const REGION_PREFIXES: &[&str] = &["us.", "eu.", "apac.", "global."];

/// USD per million tokens for one model family.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ModelRates {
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

/// Models whose normalized id starts with one of `prefixes` are billed at `rates`.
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
        prefixes: &["claude-haiku-4-5", "claude-haiku-4"],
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

/// Sonnet pricing, also used as the fallback for unknown models in Claude Code sessions.
pub(crate) const DEFAULT_RATES: ModelRates = rates(3.0, 15.0, 0.30, 3.75, 6.0);

/// Google AI Studio standard paid-tier list prices (USD per million tokens), read 2027-01-02
/// from `https://aistudio.google.com/docs/pricing`.
///
/// Matched by exact base model ID (effort suffix stripped by the caller) so unlisted models
/// and orchestrators never inherit a wrong price.
const GEMINI_PRICES: &[(&str, ModelRates)] = &[
    ("gemini-4-carbon", rates(4.00, 20.00, 0.20, 5.00, 5.00)),
    ("gemini-4-neon", rates(3.00, 15.00, 0.15, 3.75, 3.75)),
    ("gemini-helium", rates(1.50, 7.50, 0.075, 1.875, 1.875)),
    ("gemini-4-hydrogen", rates(1.50, 7.50, 0.075, 1.875, 1.875)),
];

/// UTC timestamp (`2027-01-12T00:00:00Z`) from which Gemini 4 cache writes cost 1.25× input
/// (`https://aistudio.google.com/docs/caching`, read 2027-01-02).
pub(crate) const GEMINI_4_CACHE_WRITE_START_MS: u64 = 1_799_712_000_000;

/// Whether a model name carries the `[1m]` marker, in any case.
pub(crate) fn has_1m_marker(raw: &str) -> bool {
    raw.to_ascii_lowercase().contains("[1m]")
}

/// Normalizes a raw model identifier into a canonical lower-case base ID.
///
/// Strips any `[…]` context marker (e.g. `[1m]`), Bedrock region prefixes (`us.`, `eu.`,
/// `apac.`, `global.`), the `anthropic.` provider prefix, Vertex `@…` version suffixes, and
/// Bedrock `-v<digits>:<digits>` suffixes.
pub(crate) fn normalize_model_id(raw: &str) -> String {
    let base = raw.split('[').next().unwrap_or(raw).trim();
    let lower = base.to_ascii_lowercase();
    let mut id = lower.as_str();

    for region in REGION_PREFIXES {
        if let Some(rest) = id.strip_prefix(region) {
            id = rest;
            break;
        }
    }
    if let Some(rest) = id.strip_prefix("anthropic.") {
        id = rest;
    }
    if let Some((before_at, _)) = id.split_once('@') {
        id = before_at;
    }
    if let Some((before_ver, ver)) = id.rsplit_once("-v")
        && is_bedrock_version_suffix(ver)
    {
        id = before_ver;
    }

    id.to_string()
}

fn is_bedrock_version_suffix(suffix: &str) -> bool {
    let Some((major, minor)) = suffix.split_once(':') else {
        return false;
    };
    !major.is_empty()
        && !minor.is_empty()
        && major.bytes().all(|b| b.is_ascii_digit())
        && minor.bytes().all(|b| b.is_ascii_digit())
}

/// Rates for a recognized Claude model, or `None` for non-Claude / unknown models.
pub(crate) fn rates_for_claude_model(model: &str) -> Option<ModelRates> {
    let id = normalize_model_id(model);
    if let Some(tier) = PRICING_TIERS
        .iter()
        .find(|tier| tier.prefixes.iter().any(|prefix| id.starts_with(prefix)))
    {
        return Some(tier.rates);
    }
    id.starts_with("claude-").then_some(DEFAULT_RATES)
}

/// Rates for an exact recognized Gemini model ID (effort suffix already stripped), or `None`
/// for orchestrators and unlisted models.
pub(crate) fn rates_for_gemini_model(id: &str) -> Option<ModelRates> {
    let key = id.trim().to_ascii_lowercase();
    GEMINI_PRICES
        .iter()
        .find(|(model, _)| *model == key)
        .map(|(_, rates)| *rates)
}

/// Whether `id` is a Gemini 4 model subject to the 1.25× cache-write rate from
/// [`GEMINI_4_CACHE_WRITE_START_MS`].
pub(crate) fn is_gemini_4_model(id: &str) -> bool {
    let key = id.trim().to_ascii_lowercase();
    key.starts_with("gemini-4-") || key == "gemini-helium"
}

/// Rates for `model` (any `[1m]`, Bedrock, or Vertex decoration ignored); Sonnet rates when
/// unknown or absent.
pub(crate) fn rates_for_model(model: Option<&str>) -> ModelRates {
    model
        .and_then(rates_for_claude_model)
        .unwrap_or(DEFAULT_RATES)
}

/// Built-in default context-window ceiling for a normalized Claude model ID, or `None` for
/// non-Claude models.
pub(crate) fn claude_family_context_limit(normalized_id: &str) -> Option<u64> {
    if ONE_MILLION_CONTEXT_PREFIXES
        .iter()
        .any(|prefix| normalized_id.starts_with(prefix))
    {
        Some(ONE_MILLION_TOKENS)
    } else if normalized_id.starts_with("claude-") {
        Some(DEFAULT_CLAUDE_CONTEXT_TOKENS)
    } else {
        None
    }
}

/// Cost in USD of `tokens` at `usd_per_million`.
pub(crate) fn cost_of(tokens: u64, usd_per_million: f64) -> f64 {
    // Precision loss above 2^53 tokens is irrelevant for an estimate.
    let tokens = tokens as f64;
    tokens * usd_per_million / 1_000_000.0
}

/// Cost in USD of `requests` server-side web searches.
pub(crate) fn web_search_cost_usd(requests: u64) -> f64 {
    // Precision loss above 2^53 requests is irrelevant for an estimate.
    let requests = requests as f64;
    requests * WEB_SEARCH_USD_PER_REQUEST
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::plain("claude-opus-4-6", "claude-opus-4-6")]
    #[case::one_m_marker("claude-opus-5-5[1m]", "claude-opus-5-5")]
    #[case::bedrock_us("us.anthropic.claude-opus-4-6-v1:0", "claude-opus-4-6")]
    #[case::bedrock_eu("eu.anthropic.claude-sonnet-4-6-v1:0", "claude-sonnet-4-6")]
    #[case::bedrock_apac(
        "apac.anthropic.claude-haiku-4-5-20251001-v1:0",
        "claude-haiku-4-5-20251001"
    )]
    #[case::bedrock_global("global.anthropic.claude-sonnet-4-6-v1:0", "claude-sonnet-4-6")]
    #[case::bedrock_no_region(
        "anthropic.claude-haiku-4-5-20251001-v1:0",
        "claude-haiku-4-5-20251001"
    )]
    #[case::vertex("claude-opus-4-6@20250101", "claude-opus-4-6")]
    #[case::vertex_upper_1m("CLAUDE-OPUS-4-6@20250101[1M]", "claude-opus-4-6")]
    #[case::preserves_non_version_v("claude-opus-4-6-vnext", "claude-opus-4-6-vnext")]
    fn normalizes_model_ids(#[case] raw: &str, #[case] expected: &str) {
        assert_eq!(normalize_model_id(raw), expected);
    }

    #[rstest]
    #[case::opus_5("claude-opus-5-5", rates(4.0, 20.0, 0.20, 5.0, 8.0))]
    #[case::fable_5("claude-fable-5", rates(4.0, 20.0, 0.20, 5.0, 8.0))]
    #[case::opus_4_5("claude-opus-4-5", rates(5.0, 25.0, 0.50, 6.25, 10.0))]
    #[case::opus_4_8("claude-opus-4-8-20260101", rates(5.0, 25.0, 0.50, 6.25, 10.0))]
    #[case::bedrock_opus_4_6(
        "us.anthropic.claude-opus-4-6-v1:0",
        rates(5.0, 25.0, 0.50, 6.25, 10.0)
    )]
    #[case::vertex_opus_4_6("claude-opus-4-6@20250101", rates(5.0, 25.0, 0.50, 6.25, 10.0))]
    #[case::opus_4_1("claude-opus-4-1", rates(15.0, 75.0, 1.50, 18.75, 30.0))]
    #[case::opus_3("claude-3-opus", rates(15.0, 75.0, 1.50, 18.75, 30.0))]
    #[case::haiku_5("claude-haiku-5-5", rates(0.10, 0.50, 0.01, 0.125, 0.20))]
    #[case::haiku_4_5("claude-haiku-4-5", rates(1.0, 5.0, 0.10, 1.25, 2.0))]
    #[case::haiku_4_general("claude-haiku-4-20250501", rates(1.0, 5.0, 0.10, 1.25, 2.0))]
    #[case::bedrock_haiku_4_5(
        "anthropic.claude-haiku-4-5-20251001-v1:0",
        rates(1.0, 5.0, 0.10, 1.25, 2.0)
    )]
    #[case::haiku_3_5("claude-3-5-haiku", rates(0.80, 4.0, 0.08, 1.0, 1.60))]
    #[case::haiku_3("claude-3-haiku", rates(0.25, 1.25, 0.03, 0.30, 0.50))]
    #[case::sonnet_4_5("claude-sonnet-4-5", DEFAULT_RATES)]
    #[case::bedrock_sonnet_4_6("global.anthropic.claude-sonnet-4-6-v1:0", DEFAULT_RATES)]
    #[case::one_million_suffix("claude-opus-5-5[1m]", rates(4.0, 20.0, 0.20, 5.0, 8.0))]
    #[case::upper_case("Claude-Haiku-5-5", rates(0.10, 0.50, 0.01, 0.125, 0.20))]
    #[case::unknown("gpt-5", DEFAULT_RATES)]
    fn rates_by_model(#[case] model: &str, #[case] expected: ModelRates) {
        assert_eq!(rates_for_model(Some(model)), expected);
    }

    #[rstest]
    #[case::claude_sonnet("claude-sonnet-4-6", true)]
    #[case::bedrock_opus("us.anthropic.claude-opus-4-6-v1:0", true)]
    #[case::gemini("gemini-2.5-pro", false)]
    #[case::gpt("gpt-5", false)]
    #[case::empty("", false)]
    fn rates_for_claude_model_rejects_non_claude(#[case] model: &str, #[case] known: bool) {
        assert_eq!(rates_for_claude_model(model).is_some(), known);
    }

    #[test]
    fn missing_model_uses_default_rates() {
        assert_eq!(rates_for_model(None), DEFAULT_RATES);
    }

    #[test]
    fn cost_is_per_million_tokens() {
        assert!((cost_of(2_000_000, 3.0) - 6.0).abs() < 1e-12);
    }

    #[rstest]
    #[case::carbon("gemini-4-carbon", Some(rates(4.00, 20.00, 0.20, 5.00, 5.00)))]
    #[case::neon("gemini-4-neon", Some(rates(3.00, 15.00, 0.15, 3.75, 3.75)))]
    #[case::helium("gemini-helium", Some(rates(1.50, 7.50, 0.075, 1.875, 1.875)))]
    #[case::hydrogen("gemini-4-hydrogen", Some(rates(1.50, 7.50, 0.075, 1.875, 1.875)))]
    #[case::uppercase("GEMINI-4-NEON", Some(rates(3.00, 15.00, 0.15, 3.75, 3.75)))]
    #[case::orchestrator("gemini-pro-orchestrator", None)]
    #[case::orchestrator_neon("gemini-pro-orchestrator-neon", None)]
    #[case::similar_prefix("gemini-4-neon-lite", None)]
    #[case::unstripped_effort("gemini-4-carbon-high", None)]
    #[case::older_gemini("gemini-2.5-pro", None)]
    #[case::claude("claude-opus-4-6", None)]
    fn rates_for_gemini_model_matches_exact_ids_only(
        #[case] model: &str,
        #[case] expected: Option<ModelRates>,
    ) {
        assert_eq!(rates_for_gemini_model(model), expected);
    }
}
