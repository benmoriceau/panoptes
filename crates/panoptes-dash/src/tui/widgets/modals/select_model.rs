//! "Select Model" modal dialog.

use crate::text::truncate_end;
use crate::tui::keymap::{Placement, SELECT_MODEL, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::{BulkScope, ModelApplyMode, SelectModelField, SelectModelState};
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const SIZE: (u16, u16) = (76, 21);
const MIN_AREA: (u16, u16) = (20, 10);
const MIN_INNER: (u16, u16) = (12, 6);
const MAX_VISIBLE_MODELS: usize = 7;

/// Dialog for switching the model of a session (or all eligible sessions in the active tab),
/// either live via `/model` or by restarting with `--model`.
#[derive(Debug, Clone, Copy)]
pub struct SelectModelModal<'a> {
    /// Dialog state.
    pub state: &'a SelectModelState,
    /// Colours.
    pub theme: &'a Theme,
}

impl SelectModelModal<'_> {
    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let s = self.state;
        let mut lines = Vec::new();

        if let Some(current) = &s.current_model {
            lines.push(Line::from(Span::styled(
                truncate_end(&format!("Current model: {current}"), width),
                t.dim(),
            )));
        }

        let model_focused = s.focus == SelectModelField::Model;
        let model_prefix = if model_focused { "▶ " } else { "  " };
        let typed = s.custom_model.text();
        let custom_display = if typed.is_empty() {
            "(pick below or type custom model id)".to_string()
        } else {
            format!("{typed}_")
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("{model_prefix}Model: "),
                if model_focused {
                    t.bold(t.accent)
                } else {
                    t.dim()
                },
            ),
            Span::styled(
                truncate_end(&custom_display, width.saturating_sub(10)),
                if typed.is_empty() {
                    t.muted()
                } else {
                    t.bold(t.text)
                },
            ),
        ]));

        match &s.models {
            None => {
                lines.push(Line::from(Span::styled(
                    truncate_end("  Loading available models…", width),
                    t.muted(),
                )));
            }
            Some(models) if models.is_empty() => {
                lines.push(Line::from(Span::styled(
                    truncate_end("  (no model catalog — type a model id above)", width),
                    t.muted(),
                )));
            }
            Some(models) => {
                let window_start = s
                    .selected_model
                    .saturating_sub(MAX_VISIBLE_MODELS.saturating_sub(1));
                let window_end = (window_start + MAX_VISIBLE_MODELS).min(models.len());
                for (row, m) in models
                    .iter()
                    .enumerate()
                    .take(window_end)
                    .skip(window_start)
                {
                    let is_sel = row == s.selected_model && typed.is_empty();
                    let marker = if is_sel { "▸ " } else { "  " };
                    let text = match &m.display_name {
                        Some(name) => format!("{}  —  {name}", m.id),
                        None => m.id.clone(),
                    };
                    let style = if is_sel {
                        t.bold(t.accent)
                    } else {
                        t.fg(t.text)
                    };
                    lines.push(Line::from(Span::styled(
                        truncate_end(&format!("  {marker}{text}"), width),
                        style,
                    )));
                }
            }
        }

        lines.push(Line::from(""));

        let scope_focused = s.focus == SelectModelField::Scope;
        let scope_prefix = if scope_focused { "▶ " } else { "  " };
        let scope_label = match s.scope {
            BulkScope::Selected => format!("Selected session ({})", s.target.peer_label),
            BulkScope::AllInTab => format!(
                "All {} eligible sessions in '{}'",
                s.tab_session_count, s.tab_label
            ),
        };
        let scope_hint = if s.tab_session_count > 1 {
            "  [←/→/Space]"
        } else {
            ""
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("{scope_prefix}Scope: "),
                if scope_focused {
                    t.bold(t.accent)
                } else {
                    t.dim()
                },
            ),
            Span::styled(
                truncate_end(
                    &format!("{scope_label}{scope_hint}"),
                    width.saturating_sub(10),
                ),
                if scope_focused {
                    t.bold(t.text)
                } else {
                    t.fg(t.text)
                },
            ),
        ]));

        let mode_focused = s.focus == SelectModelField::Mode;
        let mode_prefix = if mode_focused { "▶ " } else { "  " };
        let mode_label = match s.mode {
            ModelApplyMode::Live => "Live switch (/model in terminal)  [←/→/Space]",
            ModelApplyMode::Restart => "Restart session(s) (--model flag)  [←/→/Space]",
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("{mode_prefix}Mode:  "),
                if mode_focused {
                    t.bold(t.accent)
                } else {
                    t.dim()
                },
            ),
            Span::styled(
                truncate_end(mode_label, width.saturating_sub(10)),
                if mode_focused {
                    t.bold(t.text)
                } else {
                    t.fg(t.text)
                },
            ),
        ]));

        if let Some(err) = &s.error {
            lines.push(Line::from(Span::styled(
                truncate_end(err, width),
                t.fg(t.danger),
            )));
        }
        lines.push(Line::from(""));
        let entries = hints(SELECT_MODEL, Placement::Footer, |_| false);
        lines.push(Line::from(KeyHints::bracketed(&entries, t).spans(width)));
        lines
    }
}

impl Widget for SelectModelModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < MIN_AREA.0 || area.height < MIN_AREA.1 {
            return;
        }
        let popup = centered_fixed(SIZE.0, SIZE.1, area);
        let t = self.theme;
        Popup::new(" Select Model ", t.bold(t.accent), t.fg(t.accent)).render(popup, buf);
        let inner = Popup::inner(popup);
        if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
            return;
        }
        Paragraph::new(Text::from(self.lines(usize::from(inner.width)))).render(inner, buf);
    }
}
