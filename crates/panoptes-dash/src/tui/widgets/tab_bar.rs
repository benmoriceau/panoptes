//! Group tabs (`1: All (4)  2: Ungrouped (3)  3: Frontend (1)`), scrolling around the active tab
//! when they do not fit, followed by tab-related key hints.

use super::key_hints::KeyHints;
use crate::text::{display_width, truncate_end};
use crate::tui::keymap::HintEntry;
use crate::tui::state::{ActiveTab, TabSummary};
use crate::tui::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Widget};

/// Number of tabs reachable with a digit key.
const NUMBERED_TABS: usize = 9;

/// The tab bar.
#[derive(Debug, Clone, Copy)]
pub struct TabBar<'a> {
    /// Tabs with their session counts.
    pub tabs: &'a [TabSummary],
    /// Index of the active tab.
    pub active: usize,
    /// Hints shown after the tabs when there is room.
    pub hints: &'a [HintEntry],
    /// Colours.
    pub theme: &'a Theme,
}

impl TabBar<'_> {
    fn chip(&self, idx: usize, summary: &TabSummary) -> (String, Style) {
        let t = self.theme;
        let prefix = if summary.is_factory { "❖ " } else { "" };
        let label = if idx < NUMBERED_TABS {
            format!(
                " {}: {prefix}{} ({}) ",
                idx + 1,
                summary.tab.label(),
                summary.count
            )
        } else {
            format!(" {prefix}{} ({}) ", summary.tab.label(), summary.count)
        };
        let style = if idx == self.active {
            t.selected()
        } else if summary.has_waiting {
            t.bold(t.danger)
        } else if matches!(summary.tab, ActiveTab::TabGroup(_)) {
            t.bold(t.tab_group_color(idx.saturating_sub(2)))
        } else {
            t.dim()
        };
        (label, style)
    }
}

/// Range of chips `[start, end)` to show: everything when it fits, otherwise a window grown
/// alternately right and left around `active` while it fits (with `‹ ` / ` ›` markers).
pub fn visible_window(widths: &[usize], active: usize, avail: usize) -> (usize, usize) {
    let len = widths.len();
    let total = 1 + widths.iter().sum::<usize>() + len.saturating_sub(1);
    if total <= avail {
        return (0, len);
    }
    let cost = |lo: usize, hi: usize| -> usize {
        let left_pad = if lo > 0 { 2 } else { 1 };
        let right_pad = if hi < len { 2 } else { 0 };
        let chips: usize = widths[lo..hi].iter().sum();
        left_pad + chips + (hi - lo).saturating_sub(1) + right_pad
    };

    let (mut lo, mut hi) = (active, (active + 1).min(len));
    let mut grow_right = true;
    loop {
        let can_right = hi < len;
        let can_left = lo > 0;
        let right_fits = can_right && cost(lo, hi + 1) <= avail;
        if (grow_right || !can_left) && right_fits {
            hi += 1;
        } else if can_left && cost(lo - 1, hi) <= avail {
            lo -= 1;
        } else if right_fits {
            hi += 1;
        } else {
            break;
        }
        grow_right = !grow_right;
    }
    (lo, hi)
}

impl Widget for TabBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let block = Block::default()
            .borders(Borders::BOTTOM)
            .border_style(self.theme.muted());
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width == 0 || inner.height == 0 || self.tabs.is_empty() {
            return;
        }

        let chips: Vec<(String, Style)> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(idx, summary)| self.chip(idx, summary))
            .collect();
        let widths: Vec<usize> = chips.iter().map(|(text, _)| display_width(text)).collect();
        let avail = usize::from(inner.width);
        let (start, end) = visible_window(&widths, self.active, avail);
        let marker = self.theme.bold(self.theme.accent);

        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut used = if start > 0 {
            spans.push(Span::styled("‹ ", marker));
            2
        } else {
            spans.push(Span::raw(" "));
            1
        };
        for (pos, idx) in (start..end).enumerate() {
            if pos > 0 {
                spans.push(Span::raw(" "));
                used += 1;
            }
            let (text, style) = &chips[idx];
            let room = avail.saturating_sub(used + if end < chips.len() { 2 } else { 0 });
            let fitted = if idx == self.active && widths[idx] > room {
                truncate_end(text, room)
            } else {
                text.clone()
            };
            used += display_width(&fitted);
            spans.push(Span::styled(fitted, *style));
        }

        if end < chips.len() {
            spans.push(Span::styled(" ›", marker));
        } else {
            let hints = KeyHints::inline(self.hints, self.theme)
                .prefix("  │  ")
                .dimmed()
                .spans(avail.saturating_sub(used));
            spans.extend(hints);
        }
        Paragraph::new(Line::from(spans)).render(inner, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::keymap::{DASHBOARD, Placement, hints};
    use crate::tui::test_support::{buffer_text, render_widget};
    use rstest::rstest;

    fn summaries() -> Vec<TabSummary> {
        let tab = |tab, count, has_waiting| TabSummary {
            tab,
            count,
            has_waiting,
            is_factory: false,
        };
        vec![
            tab(ActiveTab::All, 4, true),
            tab(ActiveTab::Ungrouped, 3, false),
            tab(ActiveTab::TabGroup("Frontend".into()), 1, true),
            tab(ActiveTab::TabGroup("Backend".into()), 0, false),
            tab(ActiveTab::TabGroup("ExtraLongGroup".into()), 0, false),
            tab(ActiveTab::TabGroup("AnotherGroup".into()), 0, false),
        ]
    }

    fn render(tabs: &[TabSummary], active: usize, width: u16) -> String {
        let theme = Theme::default();
        let entries = hints(DASHBOARD, Placement::TabBar, |_| false);
        let bar = TabBar {
            tabs,
            active,
            hints: &entries,
            theme: &theme,
        };
        buffer_text(&render_widget(bar, width, 2))
    }

    #[test]
    fn all_tabs_and_hints_fit_on_a_wide_terminal() {
        insta::assert_snapshot!(render(&summaries()[..4], 0, 140));
    }

    #[test]
    fn hints_are_dropped_before_tabs() {
        insta::assert_snapshot!(render(&summaries()[..4], 1, 80));
    }

    #[test]
    fn overflow_scrolls_around_the_active_tab() {
        insta::assert_snapshot!(render(&summaries(), 2, 38));
    }

    #[test]
    fn active_chip_is_truncated_when_alone_too_wide() {
        insta::assert_snapshot!(render(&summaries(), 4, 14));
    }

    #[rstest]
    #[case::everything_fits(&[5, 5, 5], 0, 20, (0, 3))]
    #[case::grows_right_first(&[5, 5, 5, 5], 0, 14, (0, 2))]
    #[case::grows_right_then_left(&[5, 5, 5, 5, 5], 2, 20, (2, 5))]
    #[case::grows_left_at_the_end(&[5, 5, 5, 5, 5], 4, 20, (2, 5))]
    #[case::only_active(&[10, 10, 10], 1, 12, (1, 2))]
    fn visible_window_cases(
        #[case] widths: &[usize],
        #[case] active: usize,
        #[case] avail: usize,
        #[case] expected: (usize, usize),
    ) {
        assert_eq!(visible_window(widths, active, avail), expected);
    }
}
