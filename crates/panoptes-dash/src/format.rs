//! Human-readable formatting shared by CLI output and the TUI: session status icons, token
//! counts, USD costs, relative ages, wall-clock times and home-relative paths.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use panoptes_dash_protocol::{SessionStatus, SessionUsage};

/// How a session status is displayed.
///
/// [`StatusKind::of`] is the only place that matches on the protocol's [`SessionStatus`]; the
/// CLI and the TUI theme work with this closed enum instead, so a status added upstream shows
/// up as [`StatusKind::Unknown`] rather than breaking every match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusKind {
    /// Blocked on the user (permission prompt, question…).
    WaitingForInput,
    /// Busy.
    Working,
    /// Ready for the next prompt.
    Idle,
    /// Ended.
    Close,
    /// A status this build does not know.
    Unknown,
}

impl StatusKind {
    /// The display category of `status`.
    pub fn of(status: SessionStatus) -> Self {
        match status {
            SessionStatus::WaitingForInput => Self::WaitingForInput,
            SessionStatus::Working => Self::Working,
            SessionStatus::Idle => Self::Idle,
            SessionStatus::Close => Self::Close,
            SessionStatus::Unknown => Self::Unknown,
            // `SessionStatus` is `#[non_exhaustive]`: statuses added later display as unknown.
            _ => Self::Unknown,
        }
    }

    /// Plain-text icon: `◆` waiting, `⚙` working, `●` idle, `○` closed, `?` unknown.
    pub fn icon(self) -> &'static str {
        match self {
            Self::WaitingForInput => "◆",
            Self::Working => "⚙",
            Self::Idle => "●",
            Self::Close => "○",
            Self::Unknown => "?",
        }
    }
}

/// Plain-text icon of a session status (see [`StatusKind::icon`]), shared by the CLI tables
/// and the TUI theme.
// TODO(merge): `commands/list.rs::status_icon` duplicates this mapping; point it here and drop
// this `allow`.
#[allow(
    dead_code,
    reason = "commands/list.rs switches to this mapping at merge time"
)]
pub fn status_icon(status: SessionStatus) -> &'static str {
    StatusKind::of(status).icon()
}

/// One display tier of [`format_tokens`]: values are rounded to `decimals` places of
/// `n / divisor` and the tier is used while the rounded value stays below `limit`.
struct TokenTier {
    divisor: u64,
    decimals: usize,
    suffix: &'static str,
    /// Exclusive upper bound of the rounded, scaled value (in units of `10^-decimals`).
    limit: u128,
}

const TOKEN_TIERS: [TokenTier; 3] = [
    // 1.0k ..= 999.9k
    TokenTier {
        divisor: 1_000,
        decimals: 1,
        suffix: "k",
        limit: 10_000,
    },
    // 1.00M ..= 9.99M
    TokenTier {
        divisor: 1_000_000,
        decimals: 2,
        suffix: "M",
        limit: 1_000,
    },
    // 10.0M ..= 999.9M
    TokenTier {
        divisor: 1_000_000,
        decimals: 1,
        suffix: "M",
        limit: 10_000,
    },
];

/// Billions are the last tier and have no upper bound.
const BILLIONS: TokenTier = TokenTier {
    divisor: 1_000_000_000,
    decimals: 2,
    suffix: "B",
    limit: u128::MAX,
};

/// Rounds `n / divisor` half-up to `decimals` places, returned in units of `10^-decimals`.
fn round_scaled(n: u64, divisor: u64, decimals: usize) -> u128 {
    let factor = 10u128.pow(u32::try_from(decimals).unwrap_or(0));
    let divisor = u128::from(divisor);
    (u128::from(n) * factor + divisor / 2) / divisor
}

fn render_tier(n: u64, tier: &TokenTier) -> Option<String> {
    let scaled = round_scaled(n, tier.divisor, tier.decimals);
    if scaled >= tier.limit {
        return None;
    }
    let factor = 10u128.pow(u32::try_from(tier.decimals).unwrap_or(0));
    Some(format!(
        "{}.{:0width$}{}",
        scaled / factor,
        scaled % factor,
        tier.suffix,
        width = tier.decimals
    ))
}

/// Formats a token count compactly: `999`, `1.5k`, `2.50M`, `15.0M`, `1.25B`.
///
/// The tier is chosen on the *rounded* value, so `999_999` becomes `1.00M` rather than
/// `1000.0k`.
pub fn format_tokens(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    TOKEN_TIERS
        .iter()
        .find_map(|tier| render_tier(n, tier))
        .or_else(|| render_tier(n, &BILLIONS))
        .unwrap_or_else(|| n.to_string())
}

/// Formats a context-window limit, preferring exact `200k` / `1M` spellings.
pub fn format_limit_tokens(n: u64) -> String {
    if n >= 1_000_000 && n.is_multiple_of(1_000_000) {
        format!("{}M", n / 1_000_000)
    } else if n >= 1_000 && n.is_multiple_of(1_000) {
        format!("{}k", n / 1_000)
    } else {
        format_tokens(n)
    }
}

/// Formats an estimated USD cost; non-finite and non-positive values render as `$0.00`.
pub fn format_usd(cost: f64) -> String {
    if !cost.is_finite() || cost <= 0.0 {
        "$0.00".to_string()
    } else if cost < 0.01 {
        format!("${cost:.4}")
    } else if cost < 100.0 {
        format!("${cost:.2}")
    } else {
        format!("${cost:.1}")
    }
}

/// Context-window usage in whole percent (rounded half-up), when a non-zero limit is known.
pub fn context_percent(context_tokens: Option<u64>, limit_tokens: Option<u64>) -> Option<u64> {
    match (context_tokens, limit_tokens) {
        (Some(used), Some(limit)) if limit > 0 => {
            let limit = u128::from(limit);
            let pct = (u128::from(used) * 100 + limit / 2) / limit;
            Some(u64::try_from(pct).unwrap_or(u64::MAX))
        }
        _ => None,
    }
}

/// One-line plain-text usage summary: `Ctx: 175.8k/1M (18%) · Tok: 3.96M · $4.34`.
pub fn format_usage_plain(usage: Option<&SessionUsage>) -> String {
    let Some(u) = usage else {
        return "Ctx: - · Tok: - · $-".to_string();
    };
    let ctx_str = match (u.context_tokens, u.context_limit_tokens) {
        (Some(c), Some(lim)) if lim > 0 => {
            let pct = context_percent(Some(c), Some(lim)).unwrap_or(0);
            format!("{}/{} ({pct}%)", format_tokens(c), format_limit_tokens(lim))
        }
        (Some(c), _) => format_tokens(c),
        (None, Some(lim)) => format!("-/{}", format_limit_tokens(lim)),
        (None, None) => "-".to_string(),
    };
    let tok_str = format_tokens(u.total_tokens);
    let cost_str = u
        .cost_usd
        .map(format_usd)
        .unwrap_or_else(|| "$-".to_string());
    format!("Ctx: {ctx_str} · Tok: {tok_str} · {cost_str}")
}

/// Formats how long ago `updated_ms` was relative to `now_ms` (`just now`, `25s ago`, `3h ago`…).
pub fn format_relative_age(now_ms: u64, updated_ms: u64) -> String {
    if updated_ms == 0 || now_ms <= updated_ms {
        return "just now".to_string();
    }
    let secs = (now_ms - updated_ms) / 1000;
    if secs < 5 {
        "just now".to_string()
    } else if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

/// Formats a refresh interval: whole seconds as `2s`, anything else as `500ms`.
pub fn format_interval(interval_ms: u64) -> String {
    if interval_ms.is_multiple_of(1000) {
        format!("{}s", interval_ms / 1000)
    } else {
        format!("{interval_ms}ms")
    }
}

/// Time zone used to render wall-clock times as `HH:MM:SS`.
///
/// The TUI uses [`ClockZone::Local`]; tests use [`ClockZone::Utc`] so rendered output does not
/// depend on the machine's time zone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ClockZone {
    /// The machine's local time zone.
    #[default]
    Local,
    /// Coordinated Universal Time.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "used for deterministic test snapshots")
    )]
    Utc,
}

impl ClockZone {
    /// Formats a Unix timestamp in milliseconds as `HH:MM:SS`, or `--:--:--` when out of range.
    pub fn format_ms(self, ms: u64) -> String {
        let Some(time) = i64::try_from(ms)
            .ok()
            .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        else {
            return "--:--:--".to_string();
        };
        let zone = match self {
            ClockZone::Local => TimeZone::system(),
            ClockZone::Utc => TimeZone::UTC,
        };
        zone.to_datetime(time).strftime("%H:%M:%S").to_string()
    }
}

/// Replaces the user's home directory prefix of `path` with `~`.
pub fn shorten_home_path(path: &str) -> String {
    match dirs::home_dir() {
        Some(home) => shorten_path_with_home(path, &home.to_string_lossy()),
        None => path.to_string(),
    }
}

/// Replaces a leading `home` directory in `path` with `~` (only on a path-component boundary).
pub fn shorten_path_with_home(path: &str, home: &str) -> String {
    if home.is_empty() {
        return path.to_string();
    }
    if path == home {
        return "~".to_string();
    }
    match path.strip_prefix(home) {
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rstest::rstest;

    #[rstest]
    #[case::waiting(SessionStatus::WaitingForInput, StatusKind::WaitingForInput, "◆")]
    #[case::working(SessionStatus::Working, StatusKind::Working, "⚙")]
    #[case::idle(SessionStatus::Idle, StatusKind::Idle, "●")]
    #[case::close(SessionStatus::Close, StatusKind::Close, "○")]
    #[case::unknown(SessionStatus::Unknown, StatusKind::Unknown, "?")]
    fn status_kinds_and_icons(
        #[case] status: SessionStatus,
        #[case] kind: StatusKind,
        #[case] icon: &str,
    ) {
        assert_eq!(StatusKind::of(status), kind);
        assert_eq!(status_icon(status), icon);
    }

    #[rstest]
    #[case::zero(0, "0")]
    #[case::below_thousand(999, "999")]
    #[case::one_thousand(1_000, "1.0k")]
    #[case::thousands(1_500, "1.5k")]
    #[case::rounds_half_up(123_456, "123.5k")]
    #[case::largest_k(999_949, "999.9k")]
    #[case::rolls_over_to_millions(999_950, "1.00M")]
    #[case::just_below_million(999_999, "1.00M")]
    #[case::one_million(1_000_000, "1.00M")]
    #[case::two_decimal_millions(2_500_000, "2.50M")]
    #[case::largest_two_decimal_millions(9_994_999, "9.99M")]
    #[case::rolls_over_to_one_decimal(9_995_000, "10.0M")]
    #[case::one_decimal_millions(15_000_000, "15.0M")]
    #[case::largest_millions(999_949_999, "999.9M")]
    #[case::rolls_over_to_billions(999_950_000, "1.00B")]
    #[case::billions(1_250_000_000, "1.25B")]
    fn format_tokens_picks_tier_from_rounded_value(#[case] n: u64, #[case] expected: &str) {
        assert_eq!(format_tokens(n), expected);
    }

    proptest! {
        #[test]
        fn format_tokens_never_shows_a_four_digit_mantissa(n in any::<u64>()) {
            let out = format_tokens(n);
            // `B` is the top tier, so only it may grow past three integer digits.
            if !out.ends_with('B') {
                let mantissa: String = out.chars().take_while(|c| *c != '.').collect();
                prop_assert!(mantissa.len() <= 3, "{n} formatted as {out}");
            }
        }
    }

    #[rstest]
    #[case::exact_millions(1_000_000, "1M")]
    #[case::exact_thousands(200_000, "200k")]
    #[case::falls_back_to_tokens(123_456, "123.5k")]
    #[case::small(999, "999")]
    fn format_limit_tokens_prefers_exact_units(#[case] n: u64, #[case] expected: &str) {
        assert_eq!(format_limit_tokens(n), expected);
    }

    #[rstest]
    #[case::nan(f64::NAN, "$0.00")]
    #[case::infinite(f64::INFINITY, "$0.00")]
    #[case::negative(-1.0, "$0.00")]
    #[case::zero(0.0, "$0.00")]
    #[case::sub_cent(0.0042, "$0.0042")]
    #[case::dollars(4.34, "$4.34")]
    #[case::hundreds(125.67, "$125.7")]
    fn format_usd_cases(#[case] cost: f64, #[case] expected: &str) {
        assert_eq!(format_usd(cost), expected);
    }

    #[rstest]
    #[case::known_limit(Some(175_800), Some(1_000_000), Some(18))]
    #[case::rounds_half_up(Some(5), Some(1_000), Some(1))]
    #[case::zero_limit(Some(50_000), Some(0), None)]
    #[case::unknown_usage(None, Some(200_000), None)]
    #[case::unknown_limit(Some(50_000), None, None)]
    fn context_percent_cases(
        #[case] used: Option<u64>,
        #[case] limit: Option<u64>,
        #[case] expected: Option<u64>,
    ) {
        assert_eq!(context_percent(used, limit), expected);
    }

    fn usage(
        context: Option<u64>,
        limit: Option<u64>,
        total: u64,
        cost: Option<f64>,
    ) -> SessionUsage {
        SessionUsage {
            context_tokens: context,
            context_limit_tokens: limit,
            total_tokens: total,
            cost_usd: cost,
            ..Default::default()
        }
    }

    #[test]
    fn format_usage_plain_without_usage_shows_placeholders() {
        assert_eq!(format_usage_plain(None), "Ctx: - · Tok: - · $-");
    }

    #[rstest]
    #[case::full(
        usage(Some(175_800), Some(1_000_000), 3_960_000, Some(4.34)),
        "Ctx: 175.8k/1M (18%) · Tok: 3.96M · $4.34"
    )]
    #[case::zero_limit(
        usage(Some(50_000), Some(0), 1_000, None),
        "Ctx: 50.0k · Tok: 1.0k · $-"
    )]
    #[case::limit_only(
        usage(None, Some(200_000), 500, Some(0.25)),
        "Ctx: -/200k · Tok: 500 · $0.25"
    )]
    #[case::nothing_known(usage(None, None, 0, None), "Ctx: - · Tok: 0 · $-")]
    fn format_usage_plain_cases(#[case] usage: SessionUsage, #[case] expected: &str) {
        assert_eq!(format_usage_plain(Some(&usage)), expected);
    }

    const NOW: u64 = 1_000_000_000;

    #[rstest]
    #[case::unknown(0, "just now")]
    #[case::future(NOW + 500, "just now")]
    #[case::under_five_seconds(NOW - 4_000, "just now")]
    #[case::seconds(NOW - 25_000, "25s ago")]
    #[case::minutes(NOW - 5 * 60_000, "5m ago")]
    #[case::hours(NOW - 3 * 3_600_000, "3h ago")]
    #[case::days(NOW - 2 * 86_400_000, "2d ago")]
    fn format_relative_age_cases(#[case] updated: u64, #[case] expected: &str) {
        assert_eq!(format_relative_age(NOW, updated), expected);
    }

    #[rstest]
    #[case::whole_seconds(1_000, "1s")]
    #[case::several_seconds(5_000, "5s")]
    #[case::sub_second(500, "500ms")]
    #[case::fractional(1_500, "1500ms")]
    fn format_interval_cases(#[case] interval_ms: u64, #[case] expected: &str) {
        assert_eq!(format_interval(interval_ms), expected);
    }

    #[test]
    fn utc_clock_formats_hours_minutes_seconds() {
        assert_eq!(ClockZone::Utc.format_ms(1_700_000_000_000), "22:13:20");
    }

    /// The times that [`prints_local_times`] prints, in Unix milliseconds.
    const LOCAL_TIMES_MS: &str = "PANOPTES_TEST_LOCAL_TIMES_MS";

    /// Prints local times in the time zone of its own process, which a test cannot change for
    /// itself. Run by [`local_times_in`].
    #[test]
    #[ignore = "run by the tests that need another time zone"]
    fn prints_local_times() {
        let times = std::env::var(LOCAL_TIMES_MS).unwrap_or_default();
        for ms in times.split_whitespace() {
            println!("local {}", ClockZone::Local.format_ms(ms.parse().unwrap()));
        }
    }

    /// What [`ClockZone::Local`] makes of `times_ms` when `TZ` is `time_zone`.
    fn local_times_in(time_zone: &str, times_ms: &[u64]) -> Vec<String> {
        let times: Vec<String> = times_ms.iter().map(u64::to_string).collect();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "format::tests::prints_local_times"])
            .args(["--ignored", "--nocapture"])
            .env(LOCAL_TIMES_MS, times.join(" "))
            .env("TZ", time_zone)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| Some(line.split_once("local ")?.1.to_string()))
            .collect()
    }

    /// Central European Time as a rule, which needs no time zone database.
    const CENTRAL_EUROPE: &str = "CET-1CEST,M3.5.0,M10.5.0/3";

    #[rstest]
    #[case::fixed_offset("IST-5:30", 1_700_000_000_000, "03:43:20")]
    #[case::before_the_clocks_go_forward(CENTRAL_EUROPE, 1_774_745_999_999, "01:59:59")]
    #[case::after_the_clocks_went_forward(CENTRAL_EUROPE, 1_774_746_000_000, "03:00:00")]
    #[case::before_the_clocks_go_back(CENTRAL_EUROPE, 1_792_889_999_999, "02:59:59")]
    #[case::after_the_clocks_went_back(CENTRAL_EUROPE, 1_792_890_000_000, "02:00:00")]
    fn local_clock_follows_the_time_zone_and_its_daylight_saving(
        #[case] time_zone: &str,
        #[case] ms: u64,
        #[case] expected: &str,
    ) {
        assert_eq!(local_times_in(time_zone, &[ms]), [expected]);
    }

    #[test]
    fn local_clock_knows_the_named_time_zones() {
        if !std::path::Path::new("/usr/share/zoneinfo/America/New_York").exists() {
            return;
        }
        // A winter and a summer time.
        assert_eq!(
            local_times_in("America/New_York", &[1_700_000_000_000, 1_720_000_000_000]),
            ["17:13:20", "05:46:40"]
        );
    }

    #[rstest]
    #[case::local(ClockZone::Local)]
    #[case::utc(ClockZone::Utc)]
    fn out_of_range_clock_renders_placeholder(#[case] zone: ClockZone) {
        assert_eq!(zone.format_ms(u64::MAX), "--:--:--");
    }

    #[rstest]
    #[case::home_itself("/home/me", "~")]
    #[case::inside_home("/home/me/proj", "~/proj")]
    #[case::sibling_with_same_prefix("/home/me2/proj", "/home/me2/proj")]
    #[case::elsewhere("/tmp/other", "/tmp/other")]
    fn shorten_path_with_home_cases(#[case] path: &str, #[case] expected: &str) {
        assert_eq!(shorten_path_with_home(path, "/home/me"), expected);
    }

    #[test]
    fn shorten_path_with_empty_home_is_identity() {
        assert_eq!(shorten_path_with_home("/tmp/x", ""), "/tmp/x");
    }

    #[test]
    fn shorten_home_path_uses_real_home_directory() {
        if let Some(home) = dirs::home_dir() {
            let home = home.to_string_lossy().to_string();
            assert_eq!(shorten_home_path(&format!("{home}/proj")), "~/proj");
        }
        assert_eq!(shorten_home_path("/tmp/other"), "/tmp/other");
    }
}
