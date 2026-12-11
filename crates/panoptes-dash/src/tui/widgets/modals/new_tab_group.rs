//! "New Group" name dialog.

use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;
use crate::text::truncate_end;
use crate::tui::keymap::{NEW_TAB_GROUP, Placement, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::NewTabGroupState;
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use crate::tui::widgets::text_input::TextInput;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const SIZE: (u16, u16) = (58, 10);
const MIN_AREA: (u16, u16) = (16, 7);
const MIN_INNER: (u16, u16) = (10, 5);

/// Asks for a group name, optionally assigning a tile to the new group.
#[derive(Debug, Clone, Copy)]
pub struct NewTabGroupModal<'a> {
    /// Dialog state.
    pub state: &'a NewTabGroupState,
    /// Colours.
    pub theme: &'a Theme,
}

impl NewTabGroupModal<'_> {
    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let subtitle = match &self.state.assign_on_create {
            Some(target) => format!("Create a group tab and assign {}:", target.peer_label),
            None => "Create a new group tab:".to_string(),
        };
        let status = match &self.state.error {
            Some(err) => Line::from(Span::styled(truncate_end(err, width), t.bold(t.danger))),
            None => Line::from(Span::styled(
                format!(
                    "{}/{MAX_TAB_GROUP_NAME_CHARS} chars (All/Ungrouped reserved)",
                    self.state.editor.char_count()
                ),
                t.muted(),
            )),
        };
        let entries = hints(NEW_TAB_GROUP, Placement::Footer, |_| false);
        let input = TextInput {
            editor: &self.state.editor,
            label: "Name: ",
            theme: t,
        };
        vec![
            Line::from(Span::styled(truncate_end(&subtitle, width), t.dim())),
            Line::from(""),
            input.line(),
            Line::from(""),
            status,
            Line::from(""),
            Line::from(KeyHints::bracketed(&entries, t).spans(width)),
        ]
    }
}

impl Widget for NewTabGroupModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < MIN_AREA.0 || area.height < MIN_AREA.1 {
            return;
        }
        let popup = centered_fixed(SIZE.0, SIZE.1, area);
        let t = self.theme;
        let title = if self.state.assign_on_create.is_some() {
            " New Group & Assign "
        } else {
            " New Group "
        };
        Popup::new(title, t.bold(t.accent_soft), t.fg(t.accent_soft)).render(popup, buf);
        let inner = Popup::inner(popup);
        if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
            return;
        }
        Paragraph::new(Text::from(self.lines(usize::from(inner.width)))).render(inner, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::AssignTarget;
    use crate::tui::test_support::{buffer_text, render_widget};

    fn render(state: &NewTabGroupState) -> String {
        let theme = Theme::default();
        buffer_text(&render_widget(
            NewTabGroupModal {
                state,
                theme: &theme,
            },
            64,
            12,
        ))
    }

    #[test]
    fn empty_dialog_shows_character_budget() {
        insta::assert_snapshot!(render(&NewTabGroupState::new(None)));
    }

    #[test]
    fn validation_error_replaces_the_budget() {
        let mut state = NewTabGroupState::new(None);
        state.editor.insert_str("All");
        state.error = Some("'All' and 'Ungrouped' are reserved tab names".into());
        insta::assert_snapshot!(render(&state));
    }

    #[test]
    fn assign_on_create_names_the_tile() {
        let state = NewTabGroupState::new(Some(AssignTarget {
            agent_id: "agent-alpha".into(),
            session_id: "s".into(),
            peer_label: "minesweeper-b0".into(),
        }));
        insta::assert_snapshot!(render(&state));
    }
}
