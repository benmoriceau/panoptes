//! Dialog that names another factory and chooses its folder.

use super::factory::field_line;
use crate::text::{truncate_end, wrap_text_lines};
use crate::tui::keymap::{NEW_FACTORY, Placement, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::{NewFactoryField, NewFactoryState};
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const SIZE: (u16, u16) = (70, 11);
const MIN_INNER: (u16, u16) = (12, 5);
const FOLDER_NOTE: &str = "Factories in one folder change the same files.";

/// Renders [`NewFactoryState`].
#[derive(Debug, Clone, Copy)]
pub struct NewFactoryModal<'a> {
    /// Dialog state.
    pub state: &'a NewFactoryState,
    /// Colours.
    pub theme: &'a Theme,
}

impl Widget for NewFactoryModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let (t, state) = (self.theme, self.state);
        let popup = centered_fixed(SIZE.0, SIZE.1, area);
        let inner = Popup::inner(popup);
        if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
            return;
        }
        let width = usize::from(inner.width);
        let intro = format!("Another factory from the blueprint '{}'", state.blueprint);
        let (note, style) = match &state.error {
            Some(error) => (error.as_str(), t.bold(t.danger)),
            None => (FOLDER_NOTE, t.muted()),
        };
        let mut lines = vec![
            Line::from(Span::styled(truncate_end(&intro, width), t.dim())),
            Line::from(""),
            field_line(
                t,
                state.focus == NewFactoryField::Name,
                "Name:  ",
                &state.name,
                "(name of its tab)",
                width,
            ),
            field_line(
                t,
                state.focus == NewFactoryField::Folder,
                "Folder:",
                &state.folder,
                "(current directory)",
                width,
            ),
            Line::from(""),
        ];
        let note = wrap_text_lines(note, width);
        lines.extend(
            note.into_iter()
                .take(2)
                .map(|line| Line::from(Span::styled(line, style))),
        );
        lines.resize(8, Line::from(""));
        let entries = hints(NEW_FACTORY, Placement::Footer, |_| false);
        lines.push(Line::from(KeyHints::bracketed(&entries, t).spans(width)));
        Popup::new(
            " ❖ Start Another Factory ",
            t.bold(t.accent_soft),
            t.fg(t.accent_soft),
        )
        .render(popup, buf);
        Paragraph::new(Text::from(lines)).render(inner, buf);
    }
}
