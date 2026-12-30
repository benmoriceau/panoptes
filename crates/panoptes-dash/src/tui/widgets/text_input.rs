//! Single-line text input with a block cursor: `Name: APIs█`.

use crate::text::split_at_cursor;
use crate::tui::state::TextArea;
use crate::tui::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

/// A labelled one-line input showing the editor's text and cursor.
#[derive(Debug, Clone, Copy)]
pub struct TextInput<'a> {
    /// Text and cursor.
    pub editor: &'a TextArea,
    /// Label before the text.
    pub label: &'a str,
    /// Colours.
    pub theme: &'a Theme,
}

impl TextInput<'_> {
    /// The input as a styled line.
    pub fn line(&self) -> Line<'static> {
        let t = self.theme;
        let text = self.editor.text();
        let cursor = self.editor.cursor().min(self.editor.char_count());
        let (before, under_cursor, after) = match split_at_cursor(text, cursor) {
            (before, "", after) => (before, " ", after),
            parts => parts,
        };
        let text_style = t.bold(t.text);
        Line::from(vec![
            Span::styled(self.label.to_string(), t.bold(t.accent)),
            Span::styled(before.to_string(), text_style),
            Span::styled(under_cursor.to_string(), t.cursor()),
            Span::styled(after.to_string(), text_style),
        ])
    }
}

impl Widget for TextInput<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        self.line().render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::keymap::EditCommand;
    use crate::tui::test_support::{buffer_text, render_widget};

    fn editor(text: &str, left: usize) -> TextArea {
        let mut e = TextArea::single_line(32);
        e.insert_str(text);
        for _ in 0..left {
            e.apply(EditCommand::Left);
        }
        e
    }

    #[test]
    fn cursor_at_end_is_a_trailing_block() {
        let theme = Theme::default();
        let e = editor("APIs", 0);
        let input = TextInput {
            editor: &e,
            label: "Name: ",
            theme: &theme,
        };
        let line = input.line();
        assert_eq!(line.spans[3 - 1].content, " ");
        assert_eq!(line.spans[2].style, theme.cursor());
        insta::assert_snapshot!(buffer_text(&render_widget(input, 20, 1)));
    }

    #[test]
    fn cursor_inside_highlights_the_character() {
        let theme = Theme::default();
        let e = editor("héllo", 4);
        let input = TextInput {
            editor: &e,
            label: "> ",
            theme: &theme,
        };
        let line = input.line();
        assert_eq!(line.spans[1].content, "h");
        assert_eq!(line.spans[2].content, "é");
        assert_eq!(line.spans[3].content, "llo");

        let e = editor("a❤\u{fe0f}b", 2);
        let line = TextInput {
            editor: &e,
            ..input
        }
        .line();
        assert_eq!(line.spans[2].content, "❤\u{fe0f}");
    }
}
