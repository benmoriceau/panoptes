//! Bottom bar: optional remaining-quota rows (horizontal bars for session & weekly windows per
//! available provider, how old they are when they are stale, plus the last refresh time) above
//! key hints and the current notice (or the first error / startup warning).

use super::key_hints::KeyHints;
use crate::format::ClockZone;
use crate::text::{display_width, truncate_end};
use crate::tui::keymap::HintEntry;
use crate::tui::state::Notice;
use crate::tui::theme::Theme;
use panoptes_dash_core::engine::QUOTA_STALE_AFTER;
use panoptes_dash_protocol::{ProviderQuota, QuotaWindow};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};
use std::time::Duration;

/// Maximum width of a notice in the footer.
const NOTICE_WIDTH: usize = 48;
/// Maximum width of an error or warning in the footer.
const ERROR_WIDTH: usize = 45;
const SEP: &str = "  │  ";
const QUOTA_PREFIX: &str = " Quota │ ";
const QUOTA_CONT_PREFIX: &str = "       │ ";
/// Width (in cells) of each horizontal quota progress bar.
const BAR_WIDTH: usize = 5;
/// Maximum number of quota rows the footer may occupy so the tile grid stays visible.
pub const MAX_QUOTA_LINES: usize = 3;
/// Remaining quota percent at or above which the figure is rendered in `success`.
const QUOTA_HEALTHY_PCT: f64 = 50.0;
/// Remaining quota percent below which the figure turns `danger` (between this and
/// [`QUOTA_HEALTHY_PCT`] it is `warning`).
const QUOTA_DANGER_PCT: f64 = 20.0;

/// The dashboard footer.
#[derive(Debug, Clone, Copy)]
pub struct Footer<'a> {
    /// Key hints of the dashboard.
    pub hints: &'a [HintEntry],
    /// Remaining account quotas reported by available providers.
    pub quotas: &'a [ProviderQuota],
    /// When the most recent of `quotas` was read, in milliseconds since the Unix epoch.
    pub quotas_updated_at_ms: Option<u64>,
    /// Time zone of the quota refresh timestamp.
    pub clock: ClockZone,
    /// Current notice (an expired notice hides errors until it is cleared).
    pub notice: Option<&'a Notice>,
    /// Provider errors of the latest poll.
    pub errors: &'a [String],
    /// Warnings collected at startup.
    pub startup_warnings: &'a [String],
    /// Current time, for notice expiry and the age of the quotas.
    pub now_ms: u64,
    /// Colours.
    pub theme: &'a Theme,
}

/// Number of quota rows required to display `quotas` at `width` (capped at [`MAX_QUOTA_LINES`]).
pub fn quota_row_count(
    quotas: &[ProviderQuota],
    quotas_updated_at_ms: Option<u64>,
    clock: ClockZone,
    now_ms: u64,
    width: u16,
) -> usize {
    if quotas.is_empty() || width == 0 {
        return 0;
    }
    let theme = Theme::default();
    build_quota_lines(
        quotas,
        quotas_updated_at_ms,
        clock,
        now_ms,
        usize::from(width),
        &theme,
    )
    .len()
    .min(MAX_QUOTA_LINES)
}

impl Footer<'_> {
    fn message(&self) -> Option<Span<'static>> {
        let t = self.theme;
        match self.notice {
            Some(notice) => notice.is_active(self.now_ms).then(|| {
                Span::styled(
                    truncate_end(&notice.text, NOTICE_WIDTH),
                    t.fg(t.notice_color(notice.is_error())),
                )
            }),
            None => self
                .errors
                .first()
                .or_else(|| self.startup_warnings.first())
                .map(|err| Span::styled(truncate_end(err, ERROR_WIDTH), t.fg(t.error))),
        }
    }

    fn hints_line(&self, width: usize) -> Line<'static> {
        let message = self.message();
        let reserved = message
            .as_ref()
            .map_or(0, |m| display_width(SEP) + display_width(&m.content));
        let mut spans = KeyHints::inline(self.hints, self.theme)
            .prefix(" ")
            .spans(width.saturating_sub(reserved));
        if let Some(message) = message {
            spans.push(Span::raw(SEP));
            spans.push(message);
        }
        Line::from(spans)
    }
}

#[derive(Debug, Clone, Copy)]
enum QuotaFormat {
    Full,
    Compact,
}

impl QuotaFormat {
    fn provider_sep(self) -> &'static str {
        match self {
            Self::Full => SEP,
            Self::Compact => " │ ",
        }
    }
}

fn build_quota_lines(
    quotas: &[ProviderQuota],
    quotas_updated_at_ms: Option<u64>,
    clock: ClockZone,
    now_ms: u64,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    if quotas.is_empty() || width == 0 {
        return Vec::new();
    }
    let prefix_w = display_width(QUOTA_PREFIX);
    if width <= prefix_w {
        return vec![Line::from(Span::styled(
            truncate_end(" Quota", width),
            theme.bold(theme.accent),
        ))];
    }

    let updated_span = quotas_updated_at_ms
        .map(|ts| Span::styled(format!("Updated {}", clock.format_ms(ts)), theme.muted()));

    // Prefer full labels + bars when every provider entry fits on a row; otherwise fall back to
    // compact labels + bars so entries stay readable on narrower terminals.
    let fits_in_full = |quota: &ProviderQuota| {
        let entry = format_quota_entry(quota, QuotaFormat::Full, now_ms, theme);
        prefix_w + spans_width(&entry) <= width
    };
    let fmt = if quotas.iter().all(fits_in_full) {
        QuotaFormat::Full
    } else {
        QuotaFormat::Compact
    };

    let sep = fmt.provider_sep();
    let sep_w = display_width(sep);

    let mut rows: Vec<(Vec<Span<'static>>, usize)> = Vec::new();
    let start_row = |is_first: bool| -> (Vec<Span<'static>>, usize) {
        if is_first {
            (
                vec![
                    Span::styled(" Quota", theme.bold(theme.accent)),
                    Span::styled(" │ ", theme.muted()),
                ],
                prefix_w,
            )
        } else {
            (
                vec![Span::styled(QUOTA_CONT_PREFIX, theme.muted())],
                prefix_w,
            )
        }
    };

    let mut current = start_row(true);
    let mut row_has_entry = false;

    for quota in quotas {
        let entry = format_quota_entry(quota, fmt, now_ms, theme);
        let entry_w = spans_width(&entry);
        let needed = if row_has_entry {
            sep_w + entry_w
        } else {
            entry_w
        };

        if row_has_entry && current.1 + needed > width && rows.len() + 1 < MAX_QUOTA_LINES {
            rows.push(current);
            current = start_row(false);
            row_has_entry = false;
        }

        if row_has_entry {
            if current.1 + sep_w + entry_w <= width {
                current.0.push(Span::styled(sep, theme.muted()));
                current.0.extend(entry);
                current.1 += sep_w + entry_w;
            }
        } else if current.1 + entry_w <= width {
            current.0.extend(entry);
            current.1 += entry_w;
            row_has_entry = true;
        } else {
            let remaining = width.saturating_sub(current.1);
            let plain: String = entry.iter().map(|s| s.content.as_ref()).collect();
            current
                .0
                .push(Span::styled(truncate_end(&plain, remaining), theme.dim()));
            current.1 = width;
            row_has_entry = true;
        }
    }

    if let Some(updated) = updated_span {
        let upd_w = display_width(&updated.content);
        if row_has_entry && current.1 + sep_w + upd_w <= width {
            current.0.push(Span::styled(sep, theme.muted()));
            current.0.push(updated);
        } else if rows.len() + 1 < MAX_QUOTA_LINES && prefix_w + upd_w <= width {
            rows.push(current);
            let mut next = start_row(false);
            next.0.push(updated);
            current = next;
        }
    }

    rows.push(current);
    rows.into_iter()
        .map(|(spans, _)| Line::from(spans))
        .collect()
}

fn format_quota_entry(
    quota: &ProviderQuota,
    fmt: QuotaFormat,
    now_ms: u64,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    match fmt {
        QuotaFormat::Full => {
            spans.push(Span::styled(
                format!("{}: ", quota.label),
                theme.fg(theme.text),
            ));
        }
        QuotaFormat::Compact => {
            spans.push(Span::styled(
                format!("{} ", quota.label),
                theme.fg(theme.text),
            ));
        }
    }
    let mut has_prev = false;
    if let Some(session) = &quota.session {
        let label = match fmt {
            QuotaFormat::Full => "Session ",
            QuotaFormat::Compact => "S:",
        };
        push_window(&mut spans, label, session, theme);
        has_prev = true;
    }
    if let Some(weekly) = &quota.weekly {
        if has_prev {
            let between = match fmt {
                QuotaFormat::Full => " · ",
                QuotaFormat::Compact => " ",
            };
            spans.push(Span::styled(between, theme.muted()));
        }
        let label = match fmt {
            QuotaFormat::Full => "Weekly ",
            QuotaFormat::Compact => "W:",
        };
        push_window(&mut spans, label, weekly, theme);
    }
    if let Some(age) = stale_age(quota, now_ms) {
        let minutes = age.as_secs() / 60;
        spans.push(Span::styled(
            format!(" ({minutes}m old)"),
            theme.fg(theme.warning),
        ));
    }
    spans
}

/// How old the figures of `quota` are, if recent checks could not refresh them.
fn stale_age(quota: &ProviderQuota, now_ms: u64) -> Option<Duration> {
    let age = Duration::from_millis(now_ms.saturating_sub(quota.updated_at_ms?));
    (age >= QUOTA_STALE_AFTER).then_some(age)
}

fn push_window(
    spans: &mut Vec<Span<'static>>,
    label: &'static str,
    window: &QuotaWindow,
    theme: &Theme,
) {
    let pct = window.remaining_percent.clamp(0.0, 100.0);
    let color = quota_color(pct, theme);
    let filled = filled_cells(pct);
    let empty = BAR_WIDTH - filled;

    spans.push(Span::styled(label, theme.dim()));
    if filled > 0 {
        spans.push(Span::styled("█".repeat(filled), theme.fg(color)));
    }
    if empty > 0 {
        spans.push(Span::styled("░".repeat(empty), theme.muted()));
    }
    spans.push(Span::styled(format!(" {pct:.0}%"), theme.bold(color)));
}

/// Number of filled cells in a [`BAR_WIDTH`]-wide horizontal bar for `remaining_percent`.
fn filled_cells(remaining_percent: f64) -> usize {
    let pct = remaining_percent.clamp(0.0, 100.0);
    let step = 100.0 / (BAR_WIDTH as f64);
    let mut filled = 0;
    for i in 0..BAR_WIDTH {
        let threshold = (i as f64 + 0.5) * step;
        if pct >= threshold {
            filled += 1;
        }
    }
    filled
}

fn quota_color(remaining_percent: f64, theme: &Theme) -> Color {
    if remaining_percent < QUOTA_DANGER_PCT {
        theme.danger
    } else if remaining_percent < QUOTA_HEALTHY_PCT {
        theme.warning
    } else {
        theme.success
    }
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| display_width(&s.content)).sum()
}

impl Widget for Footer<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let width = usize::from(area.width);
        let max_quota_rows = usize::from(area.height)
            .saturating_sub(1)
            .min(MAX_QUOTA_LINES);
        let mut lines = if max_quota_rows > 0 && !self.quotas.is_empty() {
            let mut rows = build_quota_lines(
                self.quotas,
                self.quotas_updated_at_ms,
                self.clock,
                self.now_ms,
                width,
                self.theme,
            );
            rows.truncate(max_quota_rows);
            rows
        } else {
            Vec::new()
        };
        lines.push(self.hints_line(width));
        Paragraph::new(lines)
            .style(self.theme.dim())
            .render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::keymap::{DASHBOARD, Placement, hints};
    use crate::tui::state::NOTICE_MS;
    use crate::tui::test_support::{FIXED_NOW_MS, buffer_text, render_widget};

    fn render(
        notice: Option<&Notice>,
        errors: &[String],
        warnings: &[String],
        width: u16,
    ) -> String {
        render_with_quotas(&[], None, notice, errors, warnings, width, 1)
    }

    fn render_with_quotas(
        quotas: &[ProviderQuota],
        quotas_updated_at_ms: Option<u64>,
        notice: Option<&Notice>,
        errors: &[String],
        warnings: &[String],
        width: u16,
        height: u16,
    ) -> String {
        let theme = Theme::default();
        let entries = hints(DASHBOARD, Placement::Footer, |_| false);
        let footer = Footer {
            hints: &entries,
            quotas,
            quotas_updated_at_ms,
            clock: ClockZone::Utc,
            notice,
            errors,
            startup_warnings: warnings,
            now_ms: FIXED_NOW_MS,
            theme: &theme,
        };
        buffer_text(&render_widget(footer, width, height))
    }

    fn row_count(quotas: &[ProviderQuota], width: u16) -> usize {
        let updated = quotas.iter().filter_map(|quota| quota.updated_at_ms).max();
        quota_row_count(quotas, updated, ClockZone::Utc, FIXED_NOW_MS, width)
    }

    fn sample_quotas() -> Vec<ProviderQuota> {
        vec![
            ProviderQuota {
                agent_id: "claude-code".into(),
                label: "Claude".into(),
                session: Some(QuotaWindow {
                    remaining_percent: 86.0,
                    resets_at_ms: None,
                }),
                weekly: Some(QuotaWindow {
                    remaining_percent: 42.0,
                    resets_at_ms: None,
                }),
                updated_at_ms: Some(FIXED_NOW_MS),
            },
            ProviderQuota {
                agent_id: "antigravity".into(),
                label: "Antigravity (Gemini)".into(),
                session: Some(QuotaWindow {
                    remaining_percent: 99.0,
                    resets_at_ms: None,
                }),
                weekly: Some(QuotaWindow {
                    remaining_percent: 12.0,
                    resets_at_ms: None,
                }),
                updated_at_ms: Some(FIXED_NOW_MS),
            },
        ]
    }

    #[test]
    fn hints_only() {
        insta::assert_snapshot!(render(None, &[], &[], 120));
    }

    #[test]
    fn active_notice_keeps_its_room() {
        let notice = Notice::info(
            "Switched to snake-c9 (tmux pane %3)",
            FIXED_NOW_MS,
            NOTICE_MS,
        );
        insta::assert_snapshot!(render(Some(&notice), &[], &[], 120));
    }

    #[test]
    fn expired_notice_hides_errors_until_cleared() {
        let notice = Notice::info("Old notice", 0, 1);
        let out = render(Some(&notice), &["provider failed".into()], &[], 160);
        assert!(!out.contains("Old notice") && !out.contains("provider failed"));
    }

    #[test]
    fn falls_back_to_provider_error_then_startup_warning() {
        let errors = vec!["provider failed".to_string()];
        let warnings = vec!["warn-init".to_string()];
        assert!(render(None, &errors, &warnings, 160).contains("provider failed"));
        assert!(render(None, &[], &warnings, 160).contains("warn-init"));
    }

    #[test]
    fn renders_horizontal_bars_and_refresh_time_above_key_hints() {
        let quotas = sample_quotas();
        let rows = row_count(&quotas, 160);
        assert_eq!(rows, 1);
        let out = render_with_quotas(&quotas, Some(FIXED_NOW_MS), None, &[], &[], 160, 2);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("Quota"));
        assert!(lines[0].contains("Claude: Session ████░ 86% · Weekly ██░░░ 42%"));
        assert!(lines[0].contains("Antigravity (Gemini): Session █████ 99% · Weekly █░░░░ 12%"));
        assert!(lines[0].contains("Updated 22:15:00"));
        assert!(lines[1].contains("q: Quit"));
    }

    #[test]
    fn quotas_that_could_not_be_refreshed_show_their_age() {
        let mut quotas = sample_quotas();
        quotas[0].updated_at_ms = Some(FIXED_NOW_MS - 74_999);
        let out = render_with_quotas(&quotas, Some(FIXED_NOW_MS), None, &[], &[], 160, 2);
        assert!(!out.contains("old"), "{out}");

        quotas[0].updated_at_ms = Some(FIXED_NOW_MS - 190_000);
        for (width, claude) in [
            (160, "Claude: Session ████░ 86% · Weekly ██░░░ 42% (3m old)"),
            (64, "Claude S:████░ 86% W:██░░░ 42% (3m old)"),
        ] {
            let height = u16::try_from(row_count(&quotas, width)).unwrap() + 1;
            let out =
                render_with_quotas(&quotas, Some(FIXED_NOW_MS), None, &[], &[], width, height);
            assert!(out.contains(claude), "{out}");
            assert_eq!(out.matches("old").count(), 1, "{out}");
        }
    }

    #[test]
    fn without_quotas_the_footer_is_one_row_of_key_hints() {
        assert_eq!(row_count(&[], 160), 0);
        let out = render_with_quotas(&[], None, None, &[], &[], 160, 1);
        assert!(out.contains("q: Quit"));
        assert!(!out.contains("Quota") && !out.contains("Updated"));
    }

    #[test]
    fn wraps_multiple_providers_onto_a_second_row_when_narrower() {
        let quotas = sample_quotas();
        let rows = row_count(&quotas, 100);
        assert_eq!(rows, 2);
        let out = render_with_quotas(&quotas, Some(FIXED_NOW_MS), None, &[], &[], 100, 3);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("Claude: Session ████░ 86% · Weekly ██░░░ 42%"));
        assert!(lines[1].contains("Antigravity (Gemini): Session █████ 99% · Weekly █░░░░ 12%"));
        assert!(lines[1].contains("Updated 22:15:00"));
        assert!(lines[2].contains("q: Quit"));
    }

    #[test]
    fn filled_cells_rounds_cleanly_across_percentages() {
        assert_eq!(filled_cells(0.0), 0);
        assert_eq!(filled_cells(9.0), 0);
        assert_eq!(filled_cells(12.0), 1);
        assert_eq!(filled_cells(42.0), 2);
        assert_eq!(filled_cells(60.0), 3);
        assert_eq!(filled_cells(86.0), 4);
        assert_eq!(filled_cells(95.0), 5);
        assert_eq!(filled_cells(100.0), 5);
    }

    #[test]
    fn colors_remaining_quotas_by_threshold() {
        let theme = Theme::default();
        assert_eq!(quota_color(80.0, &theme), theme.success);
        assert_eq!(quota_color(50.0, &theme), theme.success);
        assert_eq!(quota_color(35.0, &theme), theme.warning);
        assert_eq!(quota_color(20.0, &theme), theme.warning);
        assert_eq!(quota_color(19.9, &theme), theme.danger);
        assert_eq!(quota_color(0.0, &theme), theme.danger);
    }
}
