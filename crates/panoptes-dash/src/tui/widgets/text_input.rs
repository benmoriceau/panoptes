//! Single-line text input with a block cursor: `Name: APIs█`.

use crate::text::{
    ELLIPSIS, byte_index_for_char, char_width, display_width, take_prefix, take_suffix,
    truncate_end,
};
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
    /// The input as a styled line that fits within `width` display columns while keeping the
    /// cursor visible, adding `…` on each side where text is hidden.
    pub fn line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        if width == 0 {
            return Line::default();
        }
        let text = self.editor.text();
        let cursor = self.editor.cursor().min(self.editor.char_count());
        let split = byte_index_for_char(text, cursor);
        let (before, rest) = text.split_at(split);
        let (under_cursor, under_w, after) = match rest.chars().next() {
            Some(ch) => {
                let (u, a) = rest.split_at(ch.len_utf8());
                (u, char_width(ch), a)
            }
            None => (" ", 1, ""),
        };

        let label_w = display_width(self.label);
        if width < under_w {
            return Line::from(Span::styled(" ", t.cursor()));
        }
        if label_w + under_w > width {
            let shown_label = truncate_end(self.label, width - under_w);
            return Line::from(vec![
                Span::styled(shown_label, t.bold(t.accent)),
                Span::styled(under_cursor.to_string(), t.cursor()),
            ]);
        }

        let text_style = t.bold(t.text);
        let avail = width - label_w - under_w;
        let before_w = display_width(before);
        let after_w = display_width(after);
        if before_w + after_w <= avail {
            return Line::from(vec![
                Span::styled(self.label.to_string(), t.bold(t.accent)),
                Span::styled(before.to_string(), text_style),
                Span::styled(under_cursor.to_string(), t.cursor()),
                Span::styled(after.to_string(), text_style),
            ]);
        }

        let (left_ell, shown_before, shown_after, right_ell) =
            window_around_cursor(before, before_w, after, after_w, avail);
        let mut spans = Vec::with_capacity(6);
        spans.push(Span::styled(self.label.to_string(), t.bold(t.accent)));
        if left_ell {
            spans.push(Span::styled(ELLIPSIS.to_string(), t.muted()));
        }
        if !shown_before.is_empty() {
            spans.push(Span::styled(shown_before, text_style));
        }
        spans.push(Span::styled(under_cursor.to_string(), t.cursor()));
        if !shown_after.is_empty() {
            spans.push(Span::styled(shown_after, text_style));
        }
        if right_ell {
            spans.push(Span::styled(ELLIPSIS.to_string(), t.muted()));
        }
        Line::from(spans)
    }
}

/// Slices `before` and `after` to fit in `avail` columns alongside the cursor, returning
/// `(left_ellipsis, shown_before, shown_after, right_ellipsis)`.
fn window_around_cursor(
    before: &str,
    before_w: usize,
    after: &str,
    after_w: usize,
    avail: usize,
) -> (bool, String, String, bool) {
    if avail == 0 {
        return (false, String::new(), String::new(), false);
    }
    if before_w <= avail / 2 {
        let (shown_after, _) = take_prefix(after, avail - before_w - 1);
        return (false, before.to_string(), shown_after, true);
    }
    if after_w <= avail / 2 {
        let (shown_before, _) = take_suffix(before, avail - after_w - 1);
        return (true, shown_before, after.to_string(), false);
    }
    if avail == 1 {
        return (true, String::new(), String::new(), false);
    }
    let inner = avail - 2;
    let (shown_before, used_left) = take_suffix(before, inner.div_ceil(2));
    let (shown_after, _) = take_prefix(after, inner - used_left);
    (true, shown_before, shown_after, true)
}

impl Widget for TextInput<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        self.line(usize::from(area.width)).render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::keymap::EditCommand;
    use crate::tui::test_support::{buffer_text, render_widget};
    use proptest::prelude::*;

    fn editor(text: &str, left: usize) -> TextArea {
        let mut e = TextArea::single_line(200);
        e.insert_str(text);
        for _ in 0..left {
            e.apply(EditCommand::Left);
        }
        e
    }

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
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
        let line = input.line(20);
        assert_eq!(line.spans[2].content, " ");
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
        let line = input.line(20);
        assert_eq!(line.spans[1].content, "h");
        assert_eq!(line.spans[2].content, "é");
        assert_eq!(line.spans[3].content, "llo");
    }

    #[test]
    fn long_text_keeps_cursor_visible_at_start_middle_and_end() {
        let theme = Theme::default();
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";

        let at_start = editor(long, long.len());
        let start_line = TextInput {
            editor: &at_start,
            label: "> ",
            theme: &theme,
        }
        .line(12);
        assert_eq!(line_text(&start_line), "> abcdefghi…");
        assert_eq!(start_line.spans[1].content, "a");
        assert_eq!(start_line.spans[1].style, theme.cursor());

        let at_middle = editor(long, 18);
        let mid_line = TextInput {
            editor: &at_middle,
            label: "> ",
            theme: &theme,
        }
        .line(12);
        let mid_text = line_text(&mid_line);
        assert!(mid_text.starts_with("> …") && mid_text.ends_with('…'));
        assert!(display_width(&mid_text) <= 12);
        let cursor_span = mid_line
            .spans
            .iter()
            .find(|s| s.style == theme.cursor())
            .expect("cursor present");
        assert_eq!(cursor_span.content, "s");

        let at_end = editor(long, 0);
        let end_line = TextInput {
            editor: &at_end,
            label: "> ",
            theme: &theme,
        }
        .line(12);
        assert_eq!(line_text(&end_line), "> …23456789 ");
        let cursor_span = end_line
            .spans
            .iter()
            .find(|s| s.style == theme.cursor())
            .expect("cursor present");
        assert_eq!(cursor_span.content, " ");
    }

    #[test]
    fn wide_cjk_and_emoji_respect_display_width() {
        let theme = Theme::default();
        let wide = "日本語🦀テキスト🚀終わり";
        let len = wide.chars().count();
        for left in [0, len / 2, len] {
            let e = editor(wide, left);
            let line = TextInput {
                editor: &e,
                label: "▶ ",
                theme: &theme,
            }
            .line(14);
            let rendered = line_text(&line);
            assert!(
                display_width(&rendered) <= 14,
                "left={left}: {rendered:?} wider than 14"
            );
            assert!(line.spans.iter().any(|s| s.style == theme.cursor()));
        }
    }

    fn mixed_input() -> impl Strategy<Value = String> {
        proptest::collection::vec(
            prop_oneof![
                Just('a'),
                Just('Z'),
                Just('é'),
                Just('日'),
                Just('語'),
                Just('🦀'),
                Just(' '),
            ],
            0..50,
        )
        .prop_map(|chars| chars.into_iter().collect())
    }

    proptest! {
        #[test]
        fn line_respects_width_and_keeps_cursor(
            text in mixed_input(),
            cursor_pos in 0usize..60,
            width in 1usize..40,
        ) {
            let theme = Theme::default();
            let mut e = TextArea::single_line(200);
            e.insert_str(&text);
            let count = e.char_count();
            for _ in 0..count.saturating_sub(cursor_pos.min(count)) {
                e.apply(EditCommand::Left);
            }
            let input = TextInput {
                editor: &e,
                label: "▶ Name: ",
                theme: &theme,
            };
            let line = input.line(width);
            let rendered = line_text(&line);
            prop_assert!(
                display_width(&rendered) <= width,
                "{rendered:?} ({}) wider than {width}",
                display_width(&rendered)
            );
            prop_assert!(
                line.spans.iter().any(|s| s.style == theme.cursor()),
                "missing cursor in {line:?} for width {width}"
            );
        }
    }
}
