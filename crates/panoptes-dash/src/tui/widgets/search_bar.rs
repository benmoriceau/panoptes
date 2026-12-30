//! The line above the grid while a search narrows it down: the text, how many sessions match,
//! and how to clear it.

use super::key_hints::KeyHints;
use super::text_input::TextInput;
use crate::text::{display_width, split_at_cursor, truncate_end};
use crate::tui::keymap::HintEntry;
use crate::tui::state::{SearchQuery, SearchState};
use crate::tui::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

const LABEL: &str = " Search: ";
/// Columns the text keeps however narrow the terminal is, before the count and the hints.
const MIN_TEXT_WIDTH: usize = 12;

/// The active search.
#[derive(Debug, Clone, Copy)]
pub struct SearchBar<'a> {
    /// The search the grid shows.
    pub query: &'a SearchQuery,
    /// The search input, while it is being typed.
    pub typing: Option<&'a SearchState>,
    /// Sessions shown.
    pub matching: usize,
    /// Sessions the tab would show without the search.
    pub total: usize,
    /// How to keep or clear it.
    pub hints: &'a [HintEntry],
    /// Colours.
    pub theme: &'a Theme,
}

impl SearchBar<'_> {
    /// The text in at most `room` columns, with the cursor while typing.
    fn text_line(&self, room: usize) -> Line<'static> {
        let t = self.theme;
        match self.typing {
            Some(search) => TextInput {
                editor: &search.editor,
                label: "",
                theme: t,
            }
            .line(),
            None => Line::from(Span::styled(
                truncate_end(self.query.text(), room),
                t.bold(t.text),
            )),
        }
    }

    /// Column just after the cursor in the text (0 when it is not being typed).
    fn cursor_end(&self) -> usize {
        self.typing.map_or(0, |search| {
            let editor = &search.editor;
            let (before, under_cursor, _) = split_at_cursor(editor.text(), editor.cursor());
            display_width(before) + display_width(under_cursor).max(1)
        })
    }
}

impl Widget for SearchBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let width = usize::from(area.width);
        let label_width = display_width(LABEL).min(width);
        let free = width.saturating_sub(label_width + MIN_TEXT_WIDTH);

        let count = format!("  {} of {} sessions", self.matching, self.total);
        let hint_room = free.saturating_sub(display_width(&count));
        let mut details = Line::from(Span::styled(count, t.dim()));
        details.extend(
            KeyHints::inline(self.hints, t)
                .prefix("  │  ")
                .spans(hint_room),
        );
        let details_width = details.width().min(free);

        let room = width - label_width - details_width;
        let text = self.text_line(room);
        let text_width = text.width().min(room);
        // The end of a long text, where the cursor is, stays in view.
        let hidden = self.cursor_end().saturating_sub(text_width);

        let part = |x: usize, width: usize| Rect {
            x: area.x + u16::try_from(x).unwrap_or(u16::MAX),
            width: u16::try_from(width).unwrap_or(u16::MAX),
            ..area
        };
        Span::styled(LABEL, t.bold(t.accent)).render(part(0, label_width), buf);
        Paragraph::new(text)
            .scroll((0, u16::try_from(hidden).unwrap_or(u16::MAX)))
            .render(part(label_width, text_width), buf);
        details.render(part(label_width + text_width, details_width), buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::keymap::{DASHBOARD, Placement, SEARCH, hints};
    use crate::tui::test_support::{buffer_text, render_widget};

    fn render(text: &str, typing: bool, width: u16) -> String {
        let theme = Theme::default();
        let query = SearchQuery::new(text);
        let state = SearchState::new(&query);
        let entries = if typing {
            hints(SEARCH, Placement::Footer, |_| false)
        } else {
            hints(DASHBOARD, Placement::SearchBar, |_| false)
        };
        let bar = SearchBar {
            query: &query,
            typing: typing.then_some(&state),
            matching: 2,
            total: 14,
            hints: &entries,
            theme: &theme,
        };
        buffer_text(&render_widget(bar, width, 1))
            .trim_end()
            .to_string()
    }

    #[test]
    fn typing_shows_how_to_keep_and_clear() {
        assert_eq!(
            render("snake", true, 80),
            " Search: snake   2 of 14 sessions  │  Enter: Keep • Esc: Clear search"
        );
    }

    #[test]
    fn a_kept_search_shows_how_to_clear_it() {
        assert_eq!(
            render("snake", false, 80),
            " Search: snake  2 of 14 sessions  │  Esc: Clear search"
        );
    }

    #[test]
    fn narrow_terminals_keep_the_count_and_then_the_hints() {
        assert_eq!(
            render("minesweeper game", false, 42),
            " Search: minesweeper ga…  2 of 14 sessions"
        );
        assert_eq!(render("minesweeper", false, 21), " Search: minesweeper");
    }

    #[test]
    fn a_long_text_scrolls_with_the_cursor() {
        assert_eq!(
            render("one two three four five", true, 47),
            " Search: two three four five   2 of 14 sessions"
        );
    }
}
