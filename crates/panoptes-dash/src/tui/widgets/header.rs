//! Two-line header: title, status counters, cost, providers, filter/sort and refresh info.

use crate::format::{ClockZone, StatusKind, format_interval, format_usd};
use crate::tui::state::{SortMode, StatusFilter};
use crate::tui::theme::Theme;
use panoptes_dash_protocol::DashboardState;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

/// The dashboard header.
#[derive(Debug, Clone, Copy)]
pub struct HeaderBar<'a> {
    /// Dashboard snapshot (counts, providers, costs, update time).
    pub state: &'a DashboardState,
    /// Active status filter.
    pub filter: StatusFilter,
    /// Active sort mode.
    pub sort: SortMode,
    /// Whether only sessions created through the app are shown.
    pub app_created_only: bool,
    /// Poll interval.
    pub interval_ms: u64,
    /// Time zone of the "Updated" clock.
    pub clock: ClockZone,
    /// Colours.
    pub theme: &'a Theme,
}

const SEP: &str = "  │  ";

impl HeaderBar<'_> {
    fn status_counter(&self, kind: StatusKind, label: &str, count: usize) -> Span<'static> {
        let style = self.theme.status_kind(kind);
        let text = format!("{} {label}: {count}", style.icon);
        if kind == StatusKind::Close {
            Span::styled(text, self.theme.fg(style.color))
        } else {
            Span::styled(text, self.theme.bold(style.color))
        }
    }

    fn counters_line(&self) -> Line<'static> {
        let t = self.theme;
        let state = self.state;
        let linked = if state.groups.is_empty() {
            String::new()
        } else {
            format!(" · {} linked grp", state.groups.len())
        };
        let mut spans = vec![Span::styled(" ⚡ PANOPTES ", t.bold(t.accent))];
        if self.app_created_only {
            spans.push(Span::styled("[app-only] ", t.bold(t.accent)));
        }
        spans.extend([
            Span::raw(" │ "),
            Span::styled(
                format!("Total: {}{linked}", state.counts.total),
                ratatui::style::Style::default().add_modifier(ratatui::style::Modifier::BOLD),
            ),
        ]);
        let plain_working = state
            .counts
            .working
            .saturating_sub(state.counts.waiting_on_command);
        let mut counters = vec![
            (
                StatusKind::WaitingForInput,
                "waiting for input",
                state.counts.waiting_for_input,
            ),
            (StatusKind::Working, "working", plain_working),
        ];
        if state.counts.waiting_on_command > 0 {
            counters.push((
                StatusKind::WaitingOnCommand,
                "on command",
                state.counts.waiting_on_command,
            ));
        }
        counters.extend([
            (StatusKind::Idle, "idle", state.counts.idle),
            (StatusKind::Close, "close", state.counts.close),
        ]);
        for (kind, label, count) in counters {
            spans.push(Span::raw("  "));
            spans.push(self.status_counter(kind, label, count));
        }
        let costs: Vec<f64> = state
            .sessions
            .iter()
            .filter_map(|s| s.usage.as_ref().and_then(|u| u.cost_usd))
            .collect();
        if !costs.is_empty() {
            spans.push(Span::raw(SEP));
            spans.push(Span::styled(
                format!("Est: {}", format_usd(costs.iter().sum())),
                t.bold(t.success),
            ));
        }
        Line::from(spans)
    }

    fn info_line(&self) -> Line<'static> {
        let t = self.theme;
        let providers = if self.state.providers.is_empty() {
            "none".to_string()
        } else {
            self.state
                .providers
                .iter()
                .map(|p| p.display_name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        Line::from(vec![
            Span::styled(format!(" Providers: {providers}"), t.dim()),
            Span::raw(SEP),
            Span::styled(
                format!("Filter: {}", self.filter.label()),
                t.fg(t.accent_soft),
            ),
            Span::raw(SEP),
            Span::styled(format!("Sort: {}", self.sort.label()), t.fg(t.accent_soft)),
            Span::raw(SEP),
            Span::styled(
                format!(
                    "Updated {} · every {}",
                    self.clock.format_ms(self.state.generated_at_ms),
                    format_interval(self.interval_ms)
                ),
                t.muted(),
            ),
        ])
    }
}

impl Widget for HeaderBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        Paragraph::new(vec![self.counters_line(), self.info_line()]).render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{buffer_text, render_widget, sample_dashboard};

    fn header<'a>(state: &'a DashboardState, theme: &'a Theme) -> HeaderBar<'a> {
        HeaderBar {
            state,
            filter: StatusFilter::All,
            sort: SortMode::Stable,
            app_created_only: false,
            interval_ms: 1000,
            clock: ClockZone::Utc,
            theme,
        }
    }

    #[test]
    fn renders_app_only_mode_badge_when_enabled() {
        let theme = Theme::default();
        let state = sample_dashboard();
        let bar = HeaderBar {
            app_created_only: true,
            ..header(&state, &theme)
        };
        let rendered = buffer_text(&render_widget(bar, 80, 2));
        assert!(rendered.contains("[app-only]"), "got:\n{rendered}");
    }

    #[test]
    fn renders_counters_cost_and_info() {
        let theme = Theme::default();
        let state = sample_dashboard();
        let buf = render_widget(header(&state, &theme), 160, 2);
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[test]
    fn renders_filter_sort_and_sub_second_interval() {
        let theme = Theme::default();
        let state = DashboardState {
            generated_at_ms: 1_700_000_000_000,
            ..DashboardState::default()
        };
        let bar = HeaderBar {
            filter: StatusFilter::Working,
            sort: SortMode::Priority,
            interval_ms: 500,
            ..header(&state, &theme)
        };
        let buf = render_widget(bar, 160, 2);
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[test]
    fn renders_on_command_counter_and_subtracts_it_from_working() {
        let theme = Theme::default();
        let mut state = sample_dashboard();
        state.counts.working = 3;
        state.counts.waiting_on_command = 2;

        let wide = buffer_text(&render_widget(header(&state, &theme), 160, 2));
        insta::assert_snapshot!("renders_on_command_counter", wide);
        assert!(wide.contains("⚙ working: 1"), "got:\n{wide}");
        assert!(wide.contains("◷ on command: 2"), "got:\n{wide}");

        // At 80 columns, `on command` stays visible without clipping.
        let narrow = buffer_text(&render_widget(header(&state, &theme), 80, 2));
        assert!(narrow.contains("◷ on command: 2"), "got:\n{narrow}");
    }
}
