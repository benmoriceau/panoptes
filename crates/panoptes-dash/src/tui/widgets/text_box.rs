//! Multi-line text box widget with character counter, wrapping, and scroll indicators.

use crate::text::truncate_end;
use crate::tui::state::TextArea;
use crate::tui::theme::Theme;
use crate::tui::widgets::detail::composer::{ComposerRow, composer_rows, composer_text_width};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Widget};

/// A labelled multi-line editor box that wraps text and scrolls to keep the cursor visible.
#[derive(Debug, Clone, Copy)]
pub struct TextBox<'a> {
    /// Text, cursor and length limit.
    pub editor: &'a TextArea,
    /// Label shown on the top border (e.g. `"Role"`).
    pub label: &'a str,
    /// Shown while the editor is empty.
    pub placeholder: &'a str,
    /// Whether this box has keyboard focus.
    pub focused: bool,
    /// Colours.
    pub theme: &'a Theme,
}

impl TextBox<'_> {
    fn row_line(&self, row: &ComposerRow) -> Line<'static> {
        let t = self.theme;
        let mut spans = Vec::with_capacity(3);
        if !row.before.is_empty() {
            spans.push(Span::styled(row.before.clone(), t.fg(t.text)));
        }
        if let Some(cursor) = &row.cursor {
            let style = if self.focused {
                t.cursor()
            } else {
                t.fg(t.text)
            };
            spans.push(Span::styled(cursor.clone(), style));
        }
        if !row.after.is_empty() {
            spans.push(Span::styled(row.after.clone(), t.fg(t.text)));
        }
        Line::from(spans)
    }

    fn placeholder_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        if self.focused {
            Line::from(vec![
                Span::styled(" ", t.cursor()),
                Span::styled(
                    truncate_end(self.placeholder, width.saturating_sub(1)),
                    t.muted(),
                ),
            ])
        } else {
            Line::from(Span::styled(
                truncate_end(self.placeholder, width),
                t.muted(),
            ))
        }
    }
}

impl Widget for TextBox<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < 4 || area.height < 3 {
            return;
        }
        let t = self.theme;
        let used = self.editor.char_count();
        let max = self.editor.max_chars();
        let (marker, label_style, border_style) = if self.focused {
            ("▶ ", t.bold(t.accent), t.fg(t.accent))
        } else {
            (" ", t.dim(), t.muted())
        };
        let counter_style = if used >= max {
            t.bold(t.warning)
        } else {
            t.muted()
        };
        let title = Line::from(vec![
            Span::styled(format!("{marker}{}: ", self.label), label_style),
            Span::styled(format!("{used}/{max} "), counter_style),
        ]);

        let width = composer_text_width(area.width);
        let view_h = usize::from(area.height.saturating_sub(2));
        let cursor = if self.focused {
            self.editor.cursor()
        } else {
            0
        };
        let wrapped = composer_rows(self.editor.text(), cursor, width);
        let scroll = if self.focused {
            (wrapped.cursor_row + 1).saturating_sub(view_h)
        } else {
            0
        };
        let above = scroll;
        let below = if wrapped.empty {
            0
        } else {
            wrapped.rows.len().saturating_sub(scroll + view_h)
        };

        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border_style)
            .title(title);

        let indicator = match (above > 0, below > 0) {
            (true, true) => Some(format!(" ↑ {above}  ↓ {below} ")),
            (true, false) => Some(format!(" ↑ {above} ")),
            (false, true) => Some(format!(" ↓ {below} ")),
            (false, false) => None,
        };
        if let Some(text) = indicator {
            block = block
                .title_bottom(Line::from(Span::styled(text, t.fg(t.accent_soft))).right_aligned());
        }

        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let lines: Vec<Line<'static>> = if wrapped.empty {
            vec![self.placeholder_line(width)]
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
    use crate::tui::keymap::EditCommand;
    use crate::tui::test_support::{buffer_text, render_widget};

    fn box_with(text: &str, max: usize, left: usize) -> TextArea {
        let mut e = TextArea::multi_line(max);
        e.insert_str(text);
        for _ in 0..left {
            e.apply(EditCommand::Left);
        }
        e
    }

    #[test]
    fn empty_box_shows_placeholder_and_counter() {
        let theme = Theme::default();
        let e = TextArea::multi_line(2000);
        let focused = buffer_text(&render_widget(
            TextBox {
                editor: &e,
                label: "Role",
                placeholder: "(describe role)",
                focused: true,
                theme: &theme,
            },
            40,
            5,
        ));
        assert!(focused.contains("▶ Role: 0/2000"));
        assert!(focused.contains("(describe role)"));

        let unfocused = buffer_text(&render_widget(
            TextBox {
                editor: &e,
                label: "Role",
                placeholder: "(describe role)",
                focused: false,
                theme: &theme,
            },
            40,
            5,
        ));
        assert!(unfocused.contains(" Role: 0/2000"));
        assert!(!unfocused.contains("▶"));
    }

    #[test]
    fn focused_scrolls_to_cursor_and_reports_hidden_rows() {
        let theme = Theme::default();
        let lines = (1..=10)
            .map(|i| format!("Line {i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let total_chars = lines.chars().count();

        // Cursor at start: shows lines 01..03 and ↓ 7.
        let at_start = box_with(&lines, 2000, total_chars);
        let start_out = buffer_text(&render_widget(
            TextBox {
                editor: &at_start,
                label: "Role",
                placeholder: "",
                focused: true,
                theme: &theme,
            },
            30,
            5,
        ));
        assert!(start_out.contains("Line 01") && start_out.contains("Line 03"));
        assert!(start_out.contains("↓ 7") && !start_out.contains("↑"));

        // Cursor in middle (on Line 06): shows ↑ 3 and ↓ 4.
        let at_mid = box_with(&lines, 2000, total_chars - 42);
        let mid_out = buffer_text(&render_widget(
            TextBox {
                editor: &at_mid,
                label: "Role",
                placeholder: "",
                focused: true,
                theme: &theme,
            },
            30,
            5,
        ));
        assert!(mid_out.contains("Line 06"));
        assert!(mid_out.contains("↑ 3") && mid_out.contains("↓ 4"));

        // Cursor at end: shows lines 08..10 and ↑ 7.
        let at_end = box_with(&lines, 2000, 0);
        let end_out = buffer_text(&render_widget(
            TextBox {
                editor: &at_end,
                label: "Role",
                placeholder: "",
                focused: true,
                theme: &theme,
            },
            30,
            5,
        ));
        assert!(end_out.contains("Line 08") && end_out.contains("Line 10"));
        assert!(end_out.contains("↑ 7") && !end_out.contains("↓"));

        // Unfocused always shows from the top even when cursor is at the end.
        let unfocused_out = buffer_text(&render_widget(
            TextBox {
                editor: &at_end,
                label: "Role",
                placeholder: "",
                focused: false,
                theme: &theme,
            },
            30,
            5,
        ));
        assert!(unfocused_out.contains("Line 01") && unfocused_out.contains("Line 03"));
        assert!(unfocused_out.contains("↓ 7") && !unfocused_out.contains("↑"));
    }

    #[test]
    fn counter_turns_warning_colour_when_full() {
        let theme = Theme::default();
        let full = box_with("12345", 5, 0);
        let buf = render_widget(
            TextBox {
                editor: &full,
                label: "Role",
                placeholder: "",
                focused: true,
                theme: &theme,
            },
            30,
            5,
        );
        let warning_cells = (0..30).filter(|&x| buf[(x, 0)].fg == theme.warning).count();
        assert!(warning_cells >= "5/5".len());
    }

    #[test]
    fn tabs_render_as_spaces_in_buffer_without_altering_stored_text() {
        let theme = Theme::default();
        let e = box_with("a\tb", 100, 1);
        let buf = render_widget(
            TextBox {
                editor: &e,
                label: "Role",
                placeholder: "",
                focused: true,
                theme: &theme,
            },
            20,
            4,
        );
        let rendered = buffer_text(&buf);
        assert!(!rendered.contains('\t'), "{rendered:?}");
        assert!(rendered.contains("a b"), "{rendered:?}");
        assert_eq!(e.text(), "a\tb");
    }
}
