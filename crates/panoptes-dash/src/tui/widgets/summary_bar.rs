//! Control-plane summary header rendered below the tab bar and directly above the tile grid.
//!
//! Displays the persisted status maintained by the active tab group's control plane
//! (orchestrator), or explains that the feature is unavailable when no orchestrator is present.

use crate::commands::summary::NO_ORCHESTRATOR_MESSAGE;
use crate::format::format_relative_age;
use crate::group_summaries::GroupSummaryStore;
use crate::tab_groups::TabGroupStore;
use crate::text::{display_width, truncate_end};
use crate::tui::state::ActiveTab;
use crate::tui::theme::Theme;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot, SessionStatus};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Widget};

/// Message shown when a group has an orchestrator that has not published its first summary yet.
const AWAITING_SUMMARY: &str = "Orchestrator active — awaiting initial status summary…";

/// Compact bordered header displaying the active group's control-plane summary.
#[derive(Debug, Clone, Copy)]
pub struct SummaryBar<'a> {
    /// Currently selected tab.
    pub active_tab: &'a ActiveTab,
    /// User-defined tab groups and their control-plane registrations.
    pub tab_groups: &'a TabGroupStore,
    /// Persisted per-group summaries.
    pub summaries: &'a GroupSummaryStore,
    /// Live sessions (used to check whether the orchestrator is currently closed).
    pub sessions: &'a [SessionSnapshot],
    /// Current time in Unix milliseconds, for relative age formatting.
    pub now_ms: u64,
    /// Colours.
    pub theme: &'a Theme,
}

impl SummaryBar<'_> {
    fn active_control_plane(&self) -> Option<(&str, &SessionEndpoint)> {
        let ActiveTab::TabGroup(group) = self.active_tab else {
            return None;
        };
        let cp = self.tab_groups.control_plane_for(group)?;
        Some((group.as_str(), cp))
    }

    fn is_closed(&self, cp: &SessionEndpoint) -> bool {
        self.sessions
            .iter()
            .find(|s| s.agent_id == cp.agent_id && s.session_id == cp.session_id)
            .is_some_and(|s| s.status == SessionStatus::Close)
    }
}

impl Widget for SummaryBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < 4 || area.height < 3 {
            return;
        }
        let t = self.theme;
        let active_cp = self.active_control_plane();

        let (title_text, title_style, border_style) = match active_cp {
            Some((group, _)) => {
                let color = self
                    .tab_groups
                    .group_index(group)
                    .map_or(t.accent, |idx| t.tab_group_color(idx));
                let max_title = usize::from(area.width).saturating_sub(4);
                let raw = format!(" Summary · ★ {group} ");
                (truncate_end(&raw, max_title), t.bold(color), t.fg(color))
            }
            None => (" Summary ".to_string(), t.bold(t.text_dim), t.muted()),
        };

        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border_style)
            .title(Span::styled(title_text.clone(), title_style));

        let (body_text, body_style) = match active_cp {
            Some((group, cp)) => match self.summaries.get(group) {
                Some(entry) => {
                    let closed = if self.is_closed(cp) { " · closed" } else { "" };
                    let age = format_relative_age(self.now_ms, entry.updated_at_ms);
                    let meta = format!(" updated {age}{closed} ");
                    let avail_right =
                        usize::from(area.width).saturating_sub(2 + display_width(&title_text) + 1);
                    if display_width(&meta) <= avail_right {
                        block = block
                            .title_top(Line::from(Span::styled(meta, t.muted())).right_aligned());
                    }
                    (entry.summary.as_str(), t.fg(t.text))
                }
                None => (AWAITING_SUMMARY, t.dim()),
            },
            None => (NO_ORCHESTRATOR_MESSAGE, t.muted()),
        };

        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let avail = usize::from(inner.width).saturating_sub(1);
        let fitted = truncate_end(body_text, avail);
        let line = Line::from(vec![Span::raw(" "), Span::styled(fitted, body_style)]);
        Paragraph::new(line).render(inner, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{FIXED_NOW_MS, buffer_text, render_widget, sample_sessions};

    fn cp() -> SessionEndpoint {
        SessionEndpoint {
            agent_id: "agent-alpha".into(),
            session_id: "cp-01".into(),
        }
    }

    fn render(
        active_tab: &ActiveTab,
        tab_groups: &TabGroupStore,
        summaries: &GroupSummaryStore,
        width: u16,
    ) -> String {
        let theme = Theme::default();
        let sessions = sample_sessions();
        let widget = SummaryBar {
            active_tab,
            tab_groups,
            summaries,
            sessions: &sessions,
            now_ms: FIXED_NOW_MS,
            theme: &theme,
        };
        buffer_text(&render_widget(widget, width, 3))
    }

    #[test]
    fn without_orchestrator_shows_unavailable_message() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Solo").unwrap();
        let summaries = GroupSummaryStore::new_in_memory();

        let rendered = render(
            &ActiveTab::TabGroup("Solo".into()),
            &groups,
            &summaries,
            100,
        );
        insta::assert_snapshot!(rendered);
        assert!(rendered.contains("Summary"));
        assert!(rendered.contains(NO_ORCHESTRATOR_MESSAGE));
    }

    #[test]
    fn all_tab_shows_unavailable_message() {
        let groups = TabGroupStore::new_in_memory();
        let summaries = GroupSummaryStore::new_in_memory();

        let rendered = render(&ActiveTab::All, &groups, &summaries, 100);
        assert!(rendered.contains("Summary"));
        assert!(rendered.contains(NO_ORCHESTRATOR_MESSAGE));
    }

    #[test]
    fn orchestrator_without_summary_shows_awaiting_placeholder() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Backend").unwrap();
        groups.set_control_plane("Backend", Some(cp())).unwrap();
        let summaries = GroupSummaryStore::new_in_memory();

        let rendered = render(
            &ActiveTab::TabGroup("Backend".into()),
            &groups,
            &summaries,
            100,
        );
        insta::assert_snapshot!(rendered);
        assert!(rendered.contains("Summary · ★ Backend"));
        assert!(rendered.contains(AWAITING_SUMMARY));
    }

    #[test]
    fn orchestrator_with_persisted_summary_shows_text_and_age() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Backend").unwrap();
        groups.set_control_plane("Backend", Some(cp())).unwrap();
        let mut summaries = GroupSummaryStore::new_in_memory();
        summaries
            .set(
                "Backend",
                "Coordinating 2 workers: auth refactor active, API tests queued",
                FIXED_NOW_MS - 120_000,
                Some(cp()),
            )
            .unwrap();

        let rendered = render(
            &ActiveTab::TabGroup("Backend".into()),
            &groups,
            &summaries,
            100,
        );
        insta::assert_snapshot!(rendered);
        assert!(rendered.contains("Summary · ★ Backend"));
        assert!(rendered.contains("Coordinating 2 workers"));
        assert!(rendered.contains("updated 2m ago"));
    }

    #[test]
    fn narrow_width_truncates_cleanly_inside_borders() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Backend").unwrap();
        groups.set_control_plane("Backend", Some(cp())).unwrap();
        let mut summaries = GroupSummaryStore::new_in_memory();
        summaries
            .set(
                "Backend",
                "日本語のサマリー🦀がとても長いのでボーダーを越えないこと",
                FIXED_NOW_MS,
                Some(cp()),
            )
            .unwrap();

        let theme = Theme::default();
        let sessions = sample_sessions();
        let buf = render_widget(
            SummaryBar {
                active_tab: &ActiveTab::TabGroup("Backend".into()),
                tab_groups: &groups,
                summaries: &summaries,
                sessions: &sessions,
                now_ms: FIXED_NOW_MS,
                theme: &theme,
            },
            32,
            3,
        );
        assert_eq!(buf[(31, 1)].symbol(), "│");
    }
}
