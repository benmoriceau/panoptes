//! The message composer box: multi-line, display-width wrapped text with a block cursor.

use crate::format::StatusKind;
use crate::text::{char_width, truncate_end};
use crate::tui::keymap::{COMPOSER, ComposerCommand, primary_key};
use crate::tui::state::ComposerState;
use crate::tui::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Widget};

/// Narrowest wrap width of the composer text.
pub(crate) const MIN_WIDTH: usize = 4;

/// Narrowest text width inside the composer box.
const MIN_BOX_TEXT_WIDTH: usize = 8;

/// Width the composer text is wrapped to inside a box `box_width` columns wide (borders
/// excluded).
pub fn composer_text_width(box_width: u16) -> usize {
    usize::from(box_width.saturating_sub(2)).max(MIN_BOX_TEXT_WIDTH)
}

/// One visual row of the composer: text before the cursor, the cursor cell, text after it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComposerRow {
    /// Text before the cursor (or the whole row).
    pub before: String,
    /// The character under the cursor (`" "` at a line end), if the cursor is on this row.
    pub cursor: Option<String>,
    /// Text after the cursor.
    pub after: String,
}

impl ComposerRow {
    fn push(&mut self, ch: char) {
        if self.cursor.is_some() {
            self.after.push(ch);
        } else {
            self.before.push(ch);
        }
    }
}

/// Wrapped composer content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerRows {
    /// Visual rows.
    pub rows: Vec<ComposerRow>,
    /// Row holding the cursor.
    pub cursor_row: usize,
    /// Whether the text is empty (a placeholder is shown after the cursor).
    pub empty: bool,
}

/// Wraps `text` into rows of at most `width` display columns (hard-wrapping, newlines kept),
/// placing the cursor at character index `cursor`.
pub fn composer_rows(text: &str, cursor: usize, width: usize) -> ComposerRows {
    let width = width.max(MIN_WIDTH);
    let mut rows = Vec::new();
    let mut row = ComposerRow::default();
    let mut col = 0;
    let mut cursor_row = 0;
    let mut cursor_placed = false;

    for (idx, ch) in text.chars().enumerate() {
        let at_cursor = idx == cursor;
        if ch == '\n' {
            if at_cursor {
                if col >= width {
                    // A full row has no room for the cursor cell.
                    rows.push(std::mem::take(&mut row));
                }
                row.cursor = Some(" ".into());
                cursor_row = rows.len();
                cursor_placed = true;
            }
            rows.push(std::mem::take(&mut row));
            col = 0;
            continue;
        }
        let (shown, w) = if ch == '\t' {
            (' ', 1)
        } else {
            (ch, char_width(ch))
        };
        if col > 0 && col + w > width {
            rows.push(std::mem::take(&mut row));
            col = 0;
        }
        if at_cursor {
            row.cursor = Some(shown.to_string());
            cursor_row = rows.len();
            cursor_placed = true;
        } else {
            row.push(shown);
        }
        col += w;
    }

    if !cursor_placed {
        if col >= width {
            rows.push(std::mem::take(&mut row));
        }
        row.cursor = Some(" ".into());
        cursor_row = rows.len();
    }
    rows.push(row);
    ComposerRows {
        rows,
        cursor_row,
        empty: text.is_empty(),
    }
}

/// The bordered composer box. Uses the wrap cached by the layout step when it matches the box
/// width.
#[derive(Debug, Clone, Copy)]
pub struct MessageComposer<'a> {
    /// Text, cursor and error.
    pub composer: &'a ComposerState,
    /// Display category of the target session (plain working queues the message).
    pub kind: StatusKind,
    /// Colours.
    pub theme: &'a Theme,
}

impl MessageComposer<'_> {
    fn row_line(&self, row: &ComposerRow) -> Line<'static> {
        let t = self.theme;
        let mut spans = Vec::with_capacity(3);
        if !row.before.is_empty() {
            spans.push(Span::styled(row.before.clone(), t.fg(t.text)));
        }
        if let Some(cursor) = &row.cursor {
            spans.push(Span::styled(cursor.clone(), t.cursor()));
        }
        if !row.after.is_empty() {
            spans.push(Span::styled(row.after.clone(), t.fg(t.text)));
        }
        Line::from(spans)
    }

    fn placeholder(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        let text = format!(
            "Type follow-up instruction… ({} to send, {} for newline)",
            primary_key(COMPOSER, ComposerCommand::Submit),
            primary_key(COMPOSER, ComposerCommand::Newline),
        );
        Line::from(vec![
            Span::styled(" ", t.cursor()),
            Span::styled(truncate_end(&text, width.saturating_sub(1)), t.muted()),
        ])
    }
}

impl Widget for MessageComposer<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let color = if self.composer.error.is_some() {
            t.danger
        } else {
            t.success
        };
        let title = match self.kind {
            StatusKind::Working => " ✉ Send Instruction (queues into working session) ",
            StatusKind::WaitingForInput => " ✉ Answer Question ",
            _ => " ✉ Send Instruction ",
        };
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(t.fg(color))
            .title(Span::styled(title, t.bold(color)));
        if let Some(err) = &self.composer.error {
            let max = usize::from(area.width.saturating_sub(6));
            block = block.title_bottom(Span::styled(
                format!(" ⚠ {} ", truncate_end(err, max)),
                t.bold(t.danger),
            ));
        }
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let width = composer_text_width(area.width);
        let editor = &self.composer.editor;
        let fresh;
        let wrapped = match self.composer.cached_rows(width) {
            Some(rows) => rows,
            None => {
                fresh = composer_rows(editor.text(), editor.cursor(), width);
                &fresh
            }
        };
        let view_h = usize::from(inner.height);
        let scroll = (wrapped.cursor_row + 1).saturating_sub(view_h);
        let lines: Vec<Line<'static>> = if wrapped.empty {
            vec![self.placeholder(width)]
        } else {
            wrapped
                .rows
                .iter()
                .skip(scroll)
                .take(view_h)
                .map(|row| self.row_line(row))
                .collect()
        };
        Paragraph::new(Text::from(lines)).render(inner, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::display_width;
    use crate::tui::test_support::{buffer_text, render_widget};
    use proptest::prelude::*;

    fn joined(rows: &ComposerRows) -> Vec<String> {
        rows.rows
            .iter()
            .map(|r| {
                format!(
                    "{}{}{}",
                    r.before,
                    r.cursor.as_deref().unwrap_or(""),
                    r.after
                )
            })
            .collect()
    }

    fn composer(text: &str) -> ComposerState {
        let mut c = ComposerState::default();
        c.editor.insert_str(text);
        c
    }

    #[test]
    fn empty_text_has_a_single_cursor_row() {
        let rows = composer_rows("", 0, 20);
        assert!(rows.empty);
        assert_eq!(rows.cursor_row, 0);
        assert_eq!(rows.rows[0].cursor.as_deref(), Some(" "));
    }

    #[test]
    fn newlines_split_rows_and_cursor_on_newline_is_a_space() {
        let rows = composer_rows("ab\ncd", 2, 20);
        assert_eq!(joined(&rows), vec!["ab ", "cd"]);
        assert_eq!(rows.cursor_row, 0);
    }

    #[test]
    fn long_text_hard_wraps_and_cursor_follows() {
        let rows = composer_rows("abcdefghij", 10, 4);
        assert_eq!(joined(&rows), vec!["abcd", "efgh", "ij "]);
        assert_eq!(rows.cursor_row, 2);
    }

    #[test]
    fn full_last_row_moves_the_end_cursor_down() {
        let rows = composer_rows("abcd", 4, 4);
        assert_eq!(joined(&rows), vec!["abcd", " "]);
        assert_eq!(rows.cursor_row, 1);
    }

    #[test]
    fn cursor_on_newline_after_a_full_row_wraps() {
        let rows = composer_rows("abcd\nx", 4, 4);
        assert_eq!(joined(&rows), vec!["abcd", " ", "x"]);
        assert_eq!(rows.cursor_row, 1);
    }

    #[test]
    fn cursor_inside_text_highlights_that_character() {
        let rows = composer_rows("hello", 1, 20);
        assert_eq!(rows.rows[0].before, "h");
        assert_eq!(rows.rows[0].cursor.as_deref(), Some("e"));
        assert_eq!(rows.rows[0].after, "llo");
    }

    #[test]
    fn wide_characters_wrap_by_display_width() {
        let rows = composer_rows("日本語テキスト", 7, 6);
        assert_eq!(joined(&rows), vec!["日本語", "テキス", "ト "]);
    }

    #[test]
    fn tabs_render_as_one_column_space_and_keep_cursor_visible() {
        let on_tab = composer_rows("a\tb", 1, 20);
        assert_eq!(on_tab.rows[0].before, "a");
        assert_eq!(on_tab.rows[0].cursor.as_deref(), Some(" "));
        assert_eq!(on_tab.rows[0].after, "b");

        let wrapped = composer_rows("ab\tcd", 5, 4);
        assert_eq!(joined(&wrapped), vec!["ab c", "d "]);
        assert!(joined(&wrapped).iter().all(|r| !r.contains('\t')));
    }

    proptest! {
        #[test]
        fn rows_never_exceed_the_width(text in "[a-z日本 \t\n]{0,60}", width in 4usize..30, cursor in 0usize..70) {
            let count = text.chars().count();
            let rows = composer_rows(&text, cursor.min(count), width);
            for row in joined(&rows) {
                prop_assert!(!row.contains('\t'), "raw tab in {row:?}");
                prop_assert!(display_width(&row) <= width, "{row:?} wider than {width}");
            }
            prop_assert!(rows.cursor_row < rows.rows.len());
        }
    }

    #[test]
    fn renders_placeholder_when_empty() {
        let theme = Theme::default();
        let state = ComposerState::default();
        let widget = MessageComposer {
            composer: &state,
            kind: StatusKind::Idle,
            theme: &theme,
        };
        insta::assert_snapshot!(buffer_text(&render_widget(widget, 80, 4)));
    }

    #[test]
    fn working_session_title_and_error_footer() {
        let theme = Theme::default();
        let mut state = composer("Please also add tests");
        state.error = Some("message is empty".into());
        let widget = MessageComposer {
            composer: &state,
            kind: StatusKind::Working,
            theme: &theme,
        };
        insta::assert_snapshot!(buffer_text(&render_widget(widget, 60, 4)));
    }

    #[test]
    fn waiting_on_command_uses_plain_send_instruction_title() {
        let theme = Theme::default();
        let state = composer("check status");
        let widget = MessageComposer {
            composer: &state,
            kind: StatusKind::WaitingOnCommand,
            theme: &theme,
        };
        let out = buffer_text(&render_widget(widget, 60, 4));
        assert!(out.contains("✉ Send Instruction"), "got:\n{out}");
        assert!(!out.contains("queues"), "got:\n{out}");
    }

    #[test]
    fn scrolls_to_keep_the_cursor_visible() {
        let theme = Theme::default();
        let state = composer("one\ntwo\nthree\nfour");
        let widget = MessageComposer {
            composer: &state,
            kind: StatusKind::Idle,
            theme: &theme,
        };
        let out = buffer_text(&render_widget(widget, 30, 4));
        assert!(out.contains("three") && out.contains("four"));
        assert!(!out.contains("one"));
    }
}
