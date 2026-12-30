//! "Delete Group?" confirmation dialog.

use crate::text::truncate_end;
use crate::tui::keymap::{CONFIRM, Placement, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::ConfirmDeleteTabGroupState;
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const SIZE: (u16, u16) = (66, 11);
const MIN_AREA: (u16, u16) = (12, 6);
const MIN_INNER: (u16, u16) = (8, 3);

/// Asks before deleting a tab group and moving its tiles back to `Ungrouped`.
#[derive(Debug, Clone, Copy)]
pub struct ConfirmDeleteTabGroupModal<'a> {
    /// Dialog state (group name and attached tile count).
    pub state: &'a ConfirmDeleteTabGroupState,
    /// Colours.
    pub theme: &'a Theme,
}

impl ConfirmDeleteTabGroupModal<'_> {
    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let s = self.state;
        let tiles_line = match s.tile_count {
            0 => "Tiles:  0 sessions".to_string(),
            1 => "Tiles:  1 session will move to Ungrouped".to_string(),
            n => format!("Tiles:  {n} sessions will move to Ungrouped"),
        };
        let entries = hints(CONFIRM, Placement::Footer, |_| false);
        vec![
            Line::from(Span::styled(
                truncate_end("Delete this tab group?", width),
                t.bold(t.text),
            )),
            Line::from(""),
            Line::from(Span::styled(
                truncate_end(&format!("Group:  {}", s.name), width),
                t.fg(t.accent),
            )),
            Line::from(Span::styled(truncate_end(&tiles_line, width), t.fg(t.text))),
            Line::from(""),
            Line::from(Span::styled(
                truncate_end("Non-destructive: running sessions stay untouched.", width),
                t.dim(),
            )),
            Line::from(Span::styled(
                truncate_end("All tiles in this group move back to Ungrouped.", width),
                t.muted(),
            )),
            Line::from(""),
            Line::from(KeyHints::bracketed(&entries, t).spans(width)),
        ]
    }
}

impl Widget for ConfirmDeleteTabGroupModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < MIN_AREA.0 || area.height < MIN_AREA.1 {
            return;
        }
        let popup = centered_fixed(SIZE.0, SIZE.1, area);
        let t = self.theme;
        Popup::new(" Delete Group? ", t.bold(t.danger), t.fg(t.danger)).render(popup, buf);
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
    use crate::tui::test_support::{buffer_text, render_widget};
    use rstest::rstest;

    #[rstest]
    #[case::standard(80, 16, 2)]
    #[case::empty(80, 16, 0)]
    #[case::compact(40, 14, 1)]
    fn renders_group_summary_and_choices(
        #[case] width: u16,
        #[case] height: u16,
        #[case] tile_count: usize,
    ) {
        let theme = Theme::default();
        let state = ConfirmDeleteTabGroupState {
            name: "Frontend".into(),
            tile_count,
            picker: None,
        };
        let modal = ConfirmDeleteTabGroupModal {
            state: &state,
            theme: &theme,
        };
        insta::assert_snapshot!(
            format!("confirm_delete_tab_group_{width}x{height}_{tile_count}"),
            buffer_text(&render_widget(modal, width, height))
        );
    }

    #[test]
    fn too_small_area_draws_nothing() {
        let theme = Theme::default();
        let state = ConfirmDeleteTabGroupState {
            name: "Frontend".into(),
            tile_count: 1,
            picker: None,
        };
        let modal = ConfirmDeleteTabGroupModal {
            state: &state,
            theme: &theme,
        };
        assert_eq!(buffer_text(&render_widget(modal, 11, 6)).trim(), "");
    }
}
