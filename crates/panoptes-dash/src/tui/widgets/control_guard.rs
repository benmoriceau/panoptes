//! Last pass over a frame: no control character is ever sent to the terminal.
//!
//! The engine cleans the text of sessions, transcripts and plugins before the app sees it. This
//! covers whatever does not come from there, such as error text: ratatui writes the symbols of
//! spans as they are, so an escape sequence in one would reach the terminal.

use panoptes_dash_core::display_text::has_control_chars;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;

/// Blanks every cell holding a control character. Render it after everything else.
#[derive(Debug, Clone, Copy)]
pub struct ControlGuard;

impl Widget for ControlGuard {
    fn render(self, area: Rect, buf: &mut Buffer) {
        for position in area.intersection(buf.area).positions() {
            let cell = &mut buf[position];
            if has_control_chars(cell.symbol()) {
                cell.set_symbol(" ");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::buffer_text;
    use ratatui::style::{Modifier, Style};
    use ratatui::text::Line;

    #[test]
    fn blanks_control_characters_and_keeps_everything_else() {
        let area = Rect::new(0, 0, 24, 1);
        let mut buf = Buffer::empty(area);
        let bold = Style::new().add_modifier(Modifier::BOLD);
        Line::styled("é日\x1b]0;x\x07\u{9b}2J\x7f🔗", bold).render(area, &mut buf);
        assert!(
            buffer_text(&buf).contains('\x1b'),
            "ratatui filters them now"
        );

        ControlGuard.render(area, &mut buf);
        assert_eq!(buffer_text(&buf), "é日 ]0;x  2J 🔗\n");
        assert_eq!(buf[(3, 0)].modifier, Modifier::BOLD);
    }
}
