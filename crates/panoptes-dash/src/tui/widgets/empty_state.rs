//! Placeholder shown when no session matches the active tab and filters.

use crate::tui::keymap::{DASHBOARD, DashboardCommand, hint_keys, keys_for, primary_key};
use crate::tui::state::{ActiveTab, SearchQuery, StatusFilter};
use crate::tui::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Widget, Wrap};

/// Explains why the grid is empty and which keys help.
#[derive(Debug, Clone, Copy)]
pub struct EmptyState<'a> {
    /// Active tab.
    pub tab: &'a ActiveTab,
    /// Active status filter.
    pub filter: StatusFilter,
    /// Whether closed sessions are hidden.
    pub hide_closed: bool,
    /// Whether only sessions created through the app are shown.
    pub app_created_only: bool,
    /// The search.
    pub search: &'a SearchQuery,
    /// Colours.
    pub theme: &'a Theme,
}

impl EmptyState<'_> {
    fn message(&self) -> String {
        let filters = if self.app_created_only {
            format!(
                "(filter: {}, hide_closed: {}, app_only: true)",
                self.filter.label(),
                self.hide_closed
            )
        } else {
            format!(
                "(filter: {}, hide_closed: {})",
                self.filter.label(),
                self.hide_closed
            )
        };
        if self.search.is_active() {
            let clear = primary_key(DASHBOARD, DashboardCommand::ClearSearch);
            return format!(
                "No session in {} matches the search \"{}\" {filters}.\n\nPress {clear} to clear \
                 the search. It looks at the title, folder, id, peer name and agent of the \
                 sessions that the tab and the filters show.",
                self.tab.label(),
                self.search.text(),
            );
        }
        let tabs = hint_keys(DASHBOARD, "Tabs");
        let assign = keys_for(DASHBOARD, DashboardCommand::AssignTabGroup);
        let start = primary_key(DASHBOARD, DashboardCommand::NewSession);
        if self.app_created_only {
            let toggle = keys_for(DASHBOARD, DashboardCommand::ToggleAppCreated);
            return format!(
                "No app-created sessions in {} {filters}.\n\nPress {start} to start a new \
                 session here, or press {toggle} to show all sessions.",
                self.tab.label(),
            );
        }
        match self.tab {
            ActiveTab::All => format!(
                "No matching agent sessions right now {filters}.\n\nPress {start} to start a \
                 session here, start one in another terminal tab, or attach a 3rd-party plugin via \
                 --plugin."
            ),
            ActiveTab::Ungrouped => format!(
                "No matching agent sessions in Ungrouped {filters}.\n\nAll matching tiles are \
                 assigned to groups. Press {tabs} or {jump} to switch tabs, or {assign} on any \
                 tile to unassign it.",
                jump = hint_keys(DASHBOARD, "Jump"),
            ),
            ActiveTab::TabGroup(name) => format!(
                "No matching agent sessions in group '{name}' {filters}.\n\nPress {tabs} or 1 to \
                 return to All, select a tile, and press {assign} to assign it to '{name}'."
            ),
        }
    }
}

impl Widget for EmptyState<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(format!(" Sessions · {} ", self.tab.label()))
            .border_style(self.theme.muted());
        Paragraph::new(self.message())
            .block(block)
            .style(self.theme.dim())
            .wrap(Wrap { trim: true })
            .render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{buffer_text, render_widget};
    use rstest::rstest;

    #[rstest]
    #[case::all(ActiveTab::All)]
    #[case::ungrouped(ActiveTab::Ungrouped)]
    #[case::group(ActiveTab::TabGroup("EmptyTab".into()))]
    fn explains_the_empty_tab(#[case] tab: ActiveTab) {
        let theme = Theme::default();
        let widget = EmptyState {
            tab: &tab,
            filter: StatusFilter::OpenOnly,
            hide_closed: true,
            app_created_only: false,
            search: &SearchQuery::default(),
            theme: &theme,
        };
        let buf = render_widget(widget, 80, 8);
        insta::assert_snapshot!(format!("empty_state_{}", tab.label()), buffer_text(&buf));
    }

    #[test]
    fn explains_app_only_empty_state() {
        let theme = Theme::default();
        let widget = EmptyState {
            tab: &ActiveTab::All,
            filter: StatusFilter::All,
            hide_closed: false,
            app_created_only: true,
            search: &SearchQuery::default(),
            theme: &theme,
        };
        let rendered = buffer_text(&render_widget(widget, 90, 8));
        assert!(rendered.contains("No app-created sessions in All"));
        assert!(rendered.contains("app_only: true"));
        assert!(rendered.contains("press a to show all sessions"));
    }

    #[test]
    fn explains_a_search_without_match() {
        let theme = Theme::default();
        let widget = EmptyState {
            tab: &ActiveTab::TabGroup("Ops".into()),
            filter: StatusFilter::Idle,
            hide_closed: false,
            app_created_only: true,
            search: &SearchQuery::new("snake"),
            theme: &theme,
        };
        insta::assert_snapshot!(buffer_text(&render_widget(widget, 80, 8)));
    }
}
