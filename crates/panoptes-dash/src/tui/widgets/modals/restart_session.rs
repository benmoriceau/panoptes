//! "Restart Session(s)" modal dialog.

use crate::text::truncate_end;
use crate::tui::keymap::{Placement, RESTART_SESSION, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::{BulkScope, RestartField, RestartSessionState};
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const SIZE: (u16, u16) = (74, 19);
const MIN_AREA: (u16, u16) = (20, 10);
const MIN_INNER: (u16, u16) = (12, 6);
const MAX_VISIBLE_MODELS: usize = 6;

/// Dialog for restarting a session (or all eligible sessions in the active tab), optionally
/// switching to a new model on restart.
#[derive(Debug, Clone, Copy)]
pub struct RestartSessionModal<'a> {
    /// Dialog state.
    pub state: &'a RestartSessionState,
    /// Colours.
    pub theme: &'a Theme,
}

impl RestartSessionModal<'_> {
    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let s = self.state;
        let mut lines = Vec::new();

        let scope_label = match s.scope {
            BulkScope::Selected => format!("Selected session ({})", s.target.peer_label),
            BulkScope::AllInTab => format!(
                "All {} eligible sessions in '{}'",
                s.tab_session_count, s.tab_label
            ),
        };
        let scope_focused = s.focus == RestartField::Scope;
        let scope_prefix = if scope_focused { "▶ " } else { "  " };
        let toggle_hint = if s.tab_session_count > 1 {
            "  [←/→/Space to toggle]"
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
                    &format!("{scope_label}{toggle_hint}"),
                    width.saturating_sub(10),
                ),
                if scope_focused {
                    t.bold(t.text)
                } else {
                    t.fg(t.text)
                },
            ),
        ]));
        lines.push(Line::from(""));

        let model_focused = s.focus == RestartField::Model;
        let model_prefix = if model_focused { "▶ " } else { "  " };
        let typed = s.custom_model.text();
        let custom_display = if typed.is_empty() {
            "(optional — type model id or pick below)".to_string()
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
            Some(models) => {
                let total = models.len() + 1;
                let window_start = s
                    .selected_model
                    .saturating_sub(MAX_VISIBLE_MODELS.saturating_sub(1));
                let window_end = (window_start + MAX_VISIBLE_MODELS).min(total);
                for row in window_start..window_end {
                    let is_sel = row == s.selected_model && typed.is_empty();
                    let marker = if is_sel { "▸ " } else { "  " };
                    let text = if row == 0 {
                        "(keep current / default model)".to_string()
                    } else {
                        let m = &models[row - 1];
                        match &m.display_name {
                            Some(name) => format!("{}  —  {name}", m.id),
                            None => m.id.clone(),
                        }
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
        if let Some(err) = &s.error {
            lines.push(Line::from(Span::styled(
                truncate_end(err, width),
                t.fg(t.danger),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                truncate_end(
                    "Stops live CLI process (SIGTERM) and resumes with the latest binary.",
                    width,
                ),
                t.dim(),
            )));
        }
        lines.push(Line::from(""));
        let entries = hints(RESTART_SESSION, Placement::Footer, |_| false);
        lines.push(Line::from(KeyHints::bracketed(&entries, t).spans(width)));
        lines
    }
}

impl Widget for RestartSessionModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < MIN_AREA.0 || area.height < MIN_AREA.1 {
            return;
        }
        let popup = centered_fixed(SIZE.0, SIZE.1, area);
        let t = self.theme;
        Popup::new(" Restart Session ", t.bold(t.accent), t.fg(t.accent)).render(popup, buf);
        let inner = Popup::inner(popup);
        if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
            return;
        }
        Paragraph::new(Text::from(self.lines(usize::from(inner.width)))).render(inner, buf);
    }
}
