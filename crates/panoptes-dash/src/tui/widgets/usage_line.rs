//! One-line context / token / cost summary of a session, degrading gracefully with width.

use crate::format::{context_percent, format_limit_tokens, format_tokens, format_usd};
use crate::text::{char_width, display_width, truncate_end};
use crate::tui::theme::Theme;
use panoptes_dash_protocol::{SessionSnapshot, SessionStatus, SessionUsage};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

/// Cost (USD) from which the cost turns `danger`.
const COST_DANGER_USD: f64 = 20.0;
/// Cost (USD) from which the cost turns `warning`.
const COST_WARNING_USD: f64 = 5.0;

/// Colour for a rounded context-window percentage: 0–24% green, 25–49% yellow, 50–74% orange,
/// 75%+ red; unknown limit stays `info`.
pub fn context_color(theme: &Theme, percent: Option<u64>) -> Color {
    match percent {
        Some(0..25) => theme.success,
        Some(25..50) => theme.warning,
        Some(50..75) => theme.caution,
        Some(_) => theme.danger,
        None => theme.info,
    }
}

/// `Ctx: 175.8k/1M (18%) • Tok: 3.96M • $4.34`, shortened tier by tier to fit the width.
#[derive(Debug, Clone, Copy)]
pub struct UsageLine<'a> {
    session: &'a SessionSnapshot,
    theme: &'a Theme,
}

/// Context figure in its three lengths.
struct ContextTexts {
    short: String,
    with_limit: String,
    full: String,
}

impl ContextTexts {
    fn new(u: &SessionUsage, pct: Option<u64>) -> Self {
        let short = u
            .context_tokens
            .map_or_else(|| "-".to_string(), format_tokens);
        let with_limit = match (u.context_tokens, u.context_limit_tokens) {
            (Some(c), Some(lim)) => format!("{}/{}", format_tokens(c), format_limit_tokens(lim)),
            (Some(c), None) => format_tokens(c),
            (None, Some(lim)) => format!("-/{}", format_limit_tokens(lim)),
            (None, None) => "-".to_string(),
        };
        let full = match pct {
            Some(pct) => format!("{with_limit} ({pct}%)"),
            None => with_limit.clone(),
        };
        Self {
            short,
            with_limit,
            full,
        }
    }
}

impl<'a> UsageLine<'a> {
    /// Usage line of `session`.
    pub fn new(session: &'a SessionSnapshot, theme: &'a Theme) -> Self {
        Self { session, theme }
    }

    /// The styled line for a given width.
    pub fn line(&self, width: usize) -> Line<'static> {
        let muted = self.theme.muted();
        let Some(u) = &self.session.usage else {
            let fallback = if width >= 26 {
                "Ctx: - • Tok: - • $-"
            } else {
                "C:- • T:- • $-"
            };
            return Line::from(Span::styled(truncate_end(fallback, width), muted));
        };

        let pct = context_percent(u.context_tokens, u.context_limit_tokens);
        let (ctx_color, tok_color, cost_color) = self.colors(u, pct);
        let ctx = ContextTexts::new(u, pct);
        let tok = format_tokens(u.total_tokens);
        let cost = u.cost_usd.map_or_else(|| "$-".to_string(), format_usd);

        let tiers = [
            ("Ctx: ", ctx.full.as_str(), " • Tok: "),
            ("Ctx: ", ctx.with_limit.as_str(), " • Tok: "),
            ("Ctx: ", ctx.short.as_str(), " • Tok: "),
            ("C:", ctx.short.as_str(), " • T:"),
        ];
        for (ctx_label, ctx_value, tok_label) in tiers {
            let len = display_width(ctx_label)
                + display_width(ctx_value)
                + display_width(tok_label)
                + display_width(&tok)
                + display_width(" • ")
                + display_width(&cost);
            if len <= width {
                return Line::from(vec![
                    Span::styled(ctx_label, muted),
                    Span::styled(ctx_value.to_string(), self.theme.fg(ctx_color)),
                    Span::styled(tok_label, muted),
                    Span::styled(tok, self.theme.fg(tok_color)),
                    Span::styled(" • ", muted),
                    Span::styled(cost, self.theme.bold(cost_color)),
                ]);
            }
        }

        let parts = [
            (ctx.short.as_str(), self.theme.fg(ctx_color)),
            ("•", muted),
            (tok.as_str(), self.theme.fg(tok_color)),
            ("•", muted),
            (cost.as_str(), self.theme.fg(cost_color)),
        ];
        Line::from(truncate_spans(&parts, width))
    }

    /// Colours of the context, token and cost figures.
    fn colors(&self, u: &SessionUsage, pct: Option<u64>) -> (Color, Color, Color) {
        let t = self.theme;
        if self.session.status == SessionStatus::Close {
            return (t.text_dim, t.text_dim, t.text_dim);
        }
        let ctx = context_color(t, pct);
        let cost = match u.cost_usd {
            Some(c) if c >= COST_DANGER_USD => t.danger,
            Some(c) if c >= COST_WARNING_USD => t.warning,
            Some(_) => t.success,
            None => t.text_muted,
        };
        (ctx, t.text, cost)
    }
}

/// Truncates styled spans to `width` display columns, matching [`truncate_end`] text while
/// preserving each span's style.
fn truncate_spans(parts: &[(&str, Style)], width: usize) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let total: usize = parts.iter().map(|(s, _)| display_width(s)).sum();
    if total <= width {
        return parts
            .iter()
            .map(|(s, style)| Span::styled((*s).to_string(), *style))
            .collect();
    }
    let mut budget = width - 1;
    let mut out = Vec::with_capacity(parts.len());
    for &(text, style) in parts {
        let w = display_width(text);
        if w <= budget {
            out.push(Span::styled(text.to_string(), style));
            budget -= w;
            continue;
        }
        let mut kept = String::new();
        for ch in text.chars() {
            let cw = char_width(ch);
            if cw > budget {
                break;
            }
            kept.push(ch);
            budget -= cw;
        }
        kept.push('…');
        out.push(Span::styled(kept, style));
        break;
    }
    out
}

impl Widget for UsageLine<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        self.line(usize::from(area.width)).render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{SessionBuilder, buffer_text, render_widget, usage};
    use rstest::rstest;

    fn session(usage: Option<SessionUsage>, status: SessionStatus) -> SessionSnapshot {
        let builder = SessionBuilder::new("s").status(status);
        match usage {
            Some(u) => builder.usage(u).build(),
            None => builder.build(),
        }
    }

    fn text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[rstest]
    #[case::full(50)]
    #[case::without_percent(36)]
    #[case::short_context(30)]
    #[case::compact_labels(28)]
    #[case::ultra_compact(20)]
    fn tiers_by_width(#[case] width: u16) {
        let theme = Theme::default();
        let s = session(
            Some(usage(700_000, 1_000_000, 2_000_000, 6.0)),
            SessionStatus::Idle,
        );
        let buf = render_widget(UsageLine::new(&s, &theme), width, 1);
        insta::assert_snapshot!(format!("usage_line_width_{width}"), buffer_text(&buf));
    }

    #[rstest]
    #[case::wide(30, "Ctx: - • Tok: - • $-")]
    #[case::narrow(20, "C:- • T:- • $-")]
    fn without_usage_shows_placeholders(#[case] width: usize, #[case] expected: &str) {
        let theme = Theme::default();
        let s = session(None, SessionStatus::Idle);
        assert_eq!(text(&UsageLine::new(&s, &theme).line(width)), expected);
    }

    #[rstest]
    #[case::zero(Some(0), |t: &Theme| t.success)]
    #[case::top_green(Some(24), |t: &Theme| t.success)]
    #[case::start_yellow(Some(25), |t: &Theme| t.warning)]
    #[case::top_yellow(Some(49), |t: &Theme| t.warning)]
    #[case::start_orange(Some(50), |t: &Theme| t.caution)]
    #[case::top_orange(Some(74), |t: &Theme| t.caution)]
    #[case::start_red(Some(75), |t: &Theme| t.danger)]
    #[case::full_red(Some(100), |t: &Theme| t.danger)]
    #[case::over_full_red(Some(130), |t: &Theme| t.danger)]
    #[case::unknown_limit(None, |t: &Theme| t.info)]
    fn context_color_bands(#[case] pct: Option<u64>, #[case] expected: fn(&Theme) -> Color) {
        let theme = Theme::default();
        assert_eq!(context_color(&theme, pct), expected(&theme));
    }

    #[test]
    fn rounded_percent_drives_context_color() {
        let theme = Theme::default();
        // 24.6% rounds half-up to 25% and must be yellow to match the shown number.
        let s = session(
            Some(usage(246_000, 1_000_000, 500_000, 1.0)),
            SessionStatus::Idle,
        );
        let line = UsageLine::new(&s, &theme).line(50);
        assert!(text(&line).contains("(25%)"));
        assert_eq!(line.spans[1].style.fg, Some(theme.warning));
    }

    #[test]
    fn high_usage_and_cost_are_danger_coloured() {
        let theme = Theme::default();
        let s = session(
            Some(usage(900_000, 1_000_000, 2_000_000, 25.0)),
            SessionStatus::Idle,
        );
        let line = UsageLine::new(&s, &theme).line(50);
        assert!(text(&line).contains("900.0k/1M (90%)"));
        assert_eq!(line.spans[1].style.fg, Some(theme.danger));
        assert_eq!(line.spans[5].style.fg, Some(theme.danger));
    }

    #[test]
    fn medium_usage_and_cost_use_caution_and_warning_colours() {
        let theme = Theme::default();
        let s = session(
            Some(usage(700_000, 1_000_000, 2_000_000, 6.0)),
            SessionStatus::Idle,
        );
        let line = UsageLine::new(&s, &theme).line(36);
        assert!(text(&line).contains("700.0k/1M") && !text(&line).contains("70%"));
        assert_eq!(line.spans[1].style.fg, Some(theme.caution));
        assert_eq!(line.spans[5].style.fg, Some(theme.warning));
    }

    #[test]
    fn closed_sessions_are_dimmed() {
        let theme = Theme::default();
        let s = session(
            Some(usage(900_000, 1_000_000, 2_000_000, 25.0)),
            SessionStatus::Close,
        );
        let line = UsageLine::new(&s, &theme).line(50);
        assert_eq!(line.spans[1].style.fg, Some(theme.text_dim));
        assert_eq!(line.spans[5].style.fg, Some(theme.text_dim));
    }

    #[test]
    fn ultra_compact_fallback_fits_the_width_and_colours_context_and_cost_separately() {
        let theme = Theme::default();
        // 10% context (green) with $25 cost (red).
        let s = session(
            Some(usage(100_000, 1_000_000, 2_000_000, 25.0)),
            SessionStatus::Idle,
        );
        let line = UsageLine::new(&s, &theme).line(20);
        let out = text(&line);
        assert!(!out.starts_with("C:"));
        assert!(display_width(&out) <= 20);
        assert_eq!(line.spans[0].style.fg, Some(theme.success));
        assert_eq!(line.spans.last().unwrap().style.fg, Some(theme.danger));

        // Truncated ultra-compact keeps the context colour and fits within the narrower width.
        let narrow = UsageLine::new(&s, &theme).line(14);
        assert!(display_width(&text(&narrow)) <= 14);
        assert_eq!(narrow.spans[0].style.fg, Some(theme.success));
    }
}
