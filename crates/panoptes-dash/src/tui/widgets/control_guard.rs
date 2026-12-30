//! Last pass over a frame: no control character, nor any invisible one that reorders or disguises
//! text, is ever sent to the terminal.
//!
//! The engine cleans the text of sessions, transcripts and plugins before the app sees it. This
//! covers whatever does not come from there, such as error text. ratatui drops control characters
//! from the text of spans, but writes the symbols that a widget puts into a cell as they are, so an
//! escape sequence in one would reach the terminal.

use panoptes_dash_core::display_text::{has_unsafe_chars, is_unsafe_char};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;

/// Removes those characters from every cell, which is left blank if it holds nothing else.
/// Render it after everything else.
#[derive(Debug, Clone, Copy)]
pub struct ControlGuard;

impl Widget for ControlGuard {
    fn render(self, area: Rect, buf: &mut Buffer) {
        for position in area.intersection(buf.area).positions() {
            let cell = &mut buf[position];
            if has_unsafe_chars(cell.symbol()) {
                // An invisible character shares the cell of the letter before it.
                let kept = cell.symbol().replace(is_unsafe_char, "");
                cell.set_symbol(if kept.is_empty() { " " } else { &kept });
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
        Line::styled("é日 ]0;x  2J 🔗", bold).render(area, &mut buf);
        for (x, control) in [(3, "\x1b"), (8, "\x07"), (9, "\u{9b}"), (12, "\x7f")] {
            buf[(x, 0)].set_symbol(control);
        }
        assert!(has_unsafe_chars(buf[(3, 0)].symbol()));

        ControlGuard.render(area, &mut buf);
        assert_eq!(buffer_text(&buf), "é日 ]0;x  2J 🔗\n");
        assert_eq!(buf[(3, 0)].modifier, Modifier::BOLD);
    }

    #[test]
    fn ratatui_drops_the_control_characters_of_spans() {
        let area = Rect::new(0, 0, 24, 1);
        let mut buf = Buffer::empty(area);
        Line::raw("é日\x1b]0;x\x07\u{9b}2J\x7f🔗").render(area, &mut buf);
        assert_eq!(buffer_text(&buf), "é日]0;x2J🔗\n");
    }

    #[test]
    fn removes_invisible_characters_and_keeps_the_letters_they_follow() {
        let area = Rect::new(0, 0, 14, 1);
        let mut buf = Buffer::empty(area);
        Line::raw("ab\u{202E}c\u{200B}d\u{2069} 👩\u{200D}💻 e\u{301}f").render(area, &mut buf);
        assert!(
            buffer_text(&buf).contains('\u{202E}'),
            "ratatui filters them now"
        );

        ControlGuard.render(area, &mut buf);
        assert_eq!(buffer_text(&buf).trim_end(), "abcd 👩\u{200D}💻 e\u{301}f");
    }
}
