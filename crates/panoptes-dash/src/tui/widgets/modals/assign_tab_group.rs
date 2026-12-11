//! "Assign Tile to Group" picker.

use crate::tab_groups::TabGroupStore;
use crate::text::truncate_end;
use crate::tui::keymap::{ASSIGN_TAB_GROUP, AssignCommand, Placement, hints, keys_for};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::AssignTabGroupState;
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

const WIDTH: u16 = 64;
const MIN_AREA: (u16, u16) = (16, 8);
const MIN_INNER: (u16, u16) = (10, 5);
/// Number of groups reachable with a digit key.
const NUMBERED_GROUPS: usize = 9;

/// Lists "no tab group", every tab group and "create new tab group" for one tile.
#[derive(Debug, Clone, Copy)]
pub struct AssignTabGroupModal<'a> {
    /// Picker state (its options are the listed tab groups).
    pub state: &'a AssignTabGroupState,
    /// Tab groups (for the tile's current tab group and the badge colours).
    pub groups: &'a TabGroupStore,
    /// Colours.
    pub theme: &'a Theme,
}

impl AssignTabGroupModal<'_> {
    fn current_group(&self) -> Option<&str> {
        let target = &self.state.target;
        self.groups.group_for(&target.agent_id, &target.session_id)
    }

    fn summary_lines(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let tile = format!(
            "{} · {}",
            self.state.target.peer_label, self.state.session_title
        );
        let current = match self.current_group() {
            Some(g) => {
                let color = self
                    .groups
                    .group_index(g)
                    .map_or(t.badge_fallback, |i| t.tab_group_color(i));
                Span::styled(format!("[{g}]"), t.bold(color))
            }
            None => Span::styled("(Ungrouped)", t.dim()),
        };
        vec![
            Line::from(vec![
                Span::styled("Tile: ", t.muted()),
                Span::styled(truncate_end(&tile, width.saturating_sub(6)), t.bold(t.text)),
            ]),
            Line::from(vec![Span::styled("Current: ", t.muted()), current]),
            Line::from(""),
        ]
    }

    fn option(&self, index: usize, text: &str, idle_style: Style, width: usize) -> Line<'static> {
        let text = truncate_end(text, width.saturating_sub(3));
        if index == self.state.selected_idx {
            Line::from(Span::styled(format!("▶ {text}"), self.theme.selected()))
        } else {
            Line::from(Span::styled(format!("  {text}"), idle_style))
        }
    }

    fn option_lines(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let current = self.current_group();
        let names = &self.state.options;
        let mut lines = Vec::with_capacity(names.len() + 2);

        let unassign_keys = keys_for(ASSIGN_TAB_GROUP, AssignCommand::Unassign);
        let check = if current.is_none() { " ✓" } else { "" };
        lines.push(self.option(
            0,
            &format!("[{unassign_keys}] (No group / Ungrouped){check}"),
            t.dim(),
            width,
        ));

        for (idx, name) in names.iter().enumerate() {
            let key = if idx < NUMBERED_GROUPS {
                format!("[{}] ", idx + 1)
            } else {
                "    ".to_string()
            };
            let check = if current == Some(name.as_str()) {
                " ✓"
            } else {
                ""
            };
            lines.push(self.option(
                idx + 1,
                &format!("{key}[{name}]{check}"),
                t.bold(t.tab_group_color(idx)),
                width,
            ));
        }

        let new_keys = keys_for(ASSIGN_TAB_GROUP, AssignCommand::NewTabGroup);
        lines.push(self.option(
            names.len() + 1,
            &format!("[{new_keys}]   + Create new group…"),
            t.bold(t.success),
            width,
        ));
        lines
    }
}

impl Widget for AssignTabGroupModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < MIN_AREA.0 || area.height < MIN_AREA.1 {
            return;
        }
        let group_count = u16::try_from(self.state.options.len()).unwrap_or(u16::MAX);
        let height = group_count.saturating_add(10).clamp(11, 22);
        let popup = centered_fixed(WIDTH, height, area);
        let t = self.theme;
        Popup::new(" Assign Tile to Group ", t.bold(t.accent), t.fg(t.accent)).render(popup, buf);
        let inner = Popup::inner(popup);
        if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
            return;
        }

        let width = usize::from(inner.width);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .split(inner);
        Paragraph::new(self.summary_lines(width)).render(chunks[0], buf);

        let list_height = usize::from(chunks[1].height);
        let first = (self.state.selected_idx + 1).saturating_sub(list_height);
        let visible: Vec<Line<'static>> = self
            .option_lines(width)
            .into_iter()
            .skip(first)
            .take(list_height)
            .collect();
        Paragraph::new(visible).render(chunks[1], buf);

        let entries = hints(ASSIGN_TAB_GROUP, Placement::Footer, |_| false);
        KeyHints::bracketed(&entries, t)
            .separator("  ")
            .dimmed()
            .render(chunks[2], buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::AssignTarget;
    use crate::tui::test_support::{buffer_text, render_widget};

    fn state(selected_idx: usize) -> AssignTabGroupState {
        AssignTabGroupState {
            target: AssignTarget {
                agent_id: "agent-alpha".into(),
                session_id: "s1".into(),
                peer_label: "minesweeper-b0".into(),
            },
            session_title: "Build minesweeper CLI game".into(),
            options: Vec::new(),
            selected_idx,
        }
    }

    fn render(state: &AssignTabGroupState, groups: &TabGroupStore, height: u16) -> String {
        let theme = Theme::default();
        let mut state = state.clone();
        state.set_options(groups.groups().to_vec());
        let modal = AssignTabGroupModal {
            state: &state,
            groups,
            theme: &theme,
        };
        buffer_text(&render_widget(modal, 70, height))
    }

    #[test]
    fn without_groups_offers_creating_one() {
        insta::assert_snapshot!(render(&state(1), &TabGroupStore::new_in_memory(), 16));
    }

    #[test]
    fn marks_current_group_and_selection() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Core").unwrap();
        groups.create_group("Ops").unwrap();
        groups
            .assign_session("agent-alpha", "s1", Some("Ops"))
            .unwrap();
        insta::assert_snapshot!(render(&state(1), &groups, 16));
    }

    #[test]
    fn long_lists_scroll_to_the_selection() {
        let mut groups = TabGroupStore::new_in_memory();
        for i in 0..12 {
            groups.create_group(&format!("G{i}")).unwrap();
        }
        let out = render(&state(13), &groups, 14);
        assert!(out.contains("▶ [n]   + Create new group…"), "{out}");
        assert!(!out.contains("(No group / Ungrouped)"));
        assert!(out.contains("    [G11]"));
    }
}
