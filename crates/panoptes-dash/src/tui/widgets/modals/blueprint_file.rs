//! Dialog that exports a factory blueprint to a folder or imports one from a JSON file.

use super::factory::{error_lines, field_line};
use crate::text::truncate_end;
use crate::tui::keymap::{BLUEPRINT_FILE, Placement, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::{BlueprintFileField, BlueprintFileMode, BlueprintFileState};
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const EXPORT_SIZE: (u16, u16) = (70, 10);
const IMPORT_SIZE: (u16, u16) = (70, 11);
const MIN_INNER: (u16, u16) = (12, 5);
const EXPORT_NOTE: &str = "Writes <name>.blueprint.json; existing files are not overwritten.";
const IMPORT_NOTE: &str = "Saves the blueprint without starting any sessions.";

/// Renders [`BlueprintFileState`].
#[derive(Debug, Clone, Copy)]
pub struct BlueprintFileModal<'a> {
    /// Dialog state.
    pub state: &'a BlueprintFileState,
    /// Colours.
    pub theme: &'a Theme,
}

impl Widget for BlueprintFileModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let (t, state) = (self.theme, self.state);
        let is_import = state.is_import();
        let size = if is_import { IMPORT_SIZE } else { EXPORT_SIZE };
        let popup = centered_fixed(size.0, size.1, area);
        let inner = Popup::inner(popup);
        if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
            return;
        }
        let width = usize::from(inner.width);
        let (title, intro, note) = match &state.mode {
            BlueprintFileMode::Export { blueprint } => (
                " ❖ Export Factory Blueprint ",
                format!("Export blueprint '{blueprint}' as JSON:"),
                EXPORT_NOTE,
            ),
            BlueprintFileMode::Import => (
                " ❖ Import Factory Blueprint ",
                "Import a factory blueprint from a JSON file:".to_string(),
                IMPORT_NOTE,
            ),
        };

        let mut lines = vec![
            Line::from(Span::styled(truncate_end(&intro, width), t.dim())),
            Line::from(""),
        ];
        let busy = state.is_busy();
        if is_import {
            lines.push(field_line(
                t,
                !busy && state.focus == BlueprintFileField::Path,
                "File:  ",
                &state.path,
                "(path to .blueprint.json)",
                width,
            ));
            lines.push(field_line(
                t,
                !busy && state.focus == BlueprintFileField::Name,
                "Name:  ",
                &state.name,
                "(optional; default from file)",
                width,
            ));
        } else {
            lines.push(field_line(
                t,
                !busy,
                "Folder:",
                &state.path,
                "(existing folder)",
                width,
            ));
        }
        lines.push(Line::from(""));

        if busy {
            let status = if is_import {
                "Reading blueprint file…"
            } else {
                "Exporting blueprint…"
            };
            lines.push(Line::from(Span::styled(
                truncate_end(status, width),
                t.fg(t.accent_soft),
            )));
        } else if let Some(error) = &state.error {
            lines.extend(error_lines(t, error, width, 2));
        } else {
            lines.push(Line::from(Span::styled(
                truncate_end(note, width),
                t.muted(),
            )));
        }

        let hint_row = usize::from(inner.height).saturating_sub(1);
        lines.resize(hint_row, Line::from(""));
        let mut entries = hints(BLUEPRINT_FILE, Placement::Footer, |_| is_import);
        if !is_import {
            entries.retain(|entry| entry.label != "Field");
        }
        lines.push(Line::from(KeyHints::bracketed(&entries, t).spans(width)));

        Popup::new(title, t.bold(t.accent_soft), t.fg(t.accent_soft)).render(popup, buf);
        Paragraph::new(Text::from(lines)).render(inner, buf);
    }
}
