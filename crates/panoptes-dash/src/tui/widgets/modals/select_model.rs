//! "Select Model" modal dialog.

use crate::text::truncate_end;
use crate::tui::keymap::{Placement, SELECT_MODEL, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::{BulkScope, ModelApplyMode, SelectModelField, SelectModelState};
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::model_picker::{ModelPicker, PickerFocus};
use crate::tui::widgets::popup::Popup;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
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
    /// The lines above and below the model picker.
    fn lines(&self, width: usize) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
        let t = self.theme;
        let s = self.state;
        let mut lines = Vec::new();

        if let Some(current) = &s.current_model {
            lines.push(Line::from(Span::styled(
                truncate_end(&format!("Current model: {current}"), width),
                t.dim(),
            )));
        }

        let head = std::mem::take(&mut lines);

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
                format!("{scope_prefix}Scope:  "),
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
                format!("{mode_prefix}Mode:   "),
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
        (head, lines)
    }

    fn picker(&self) -> ModelPicker<'_> {
        ModelPicker {
            state: &self.state.picker,
            focus: match self.state.focus {
                SelectModelField::Model => Some(PickerFocus::Model),
                SelectModelField::Effort => Some(PickerFocus::Effort),
                _ => None,
            },
            placeholder: "(pick below or type custom model id)",
            max_rows: MAX_VISIBLE_MODELS,
            theme: self.theme,
        }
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
        let (head, tail) = self.lines(usize::from(inner.width));
        let picker = self.picker();
        let [above, middle, below] = Layout::vertical([
            Constraint::Length(u16::try_from(head.len()).unwrap_or(u16::MAX)),
            Constraint::Length(picker.height()),
            Constraint::Fill(1),
        ])
        .areas(inner);
        Paragraph::new(Text::from(head)).render(above, buf);
        picker.render(middle, buf);
        Paragraph::new(Text::from(tail)).render(below, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::AssignTarget;
    use crate::tui::test_support::{buffer_text, model_option, render_widget};

    #[test]
    fn the_picker_sits_between_the_current_model_and_the_scope() {
        let target = AssignTarget {
            agent_id: "a".into(),
            session_id: "s1".into(),
            peer_label: "worker".into(),
        };
        let mode = ModelApplyMode::Live;
        let mut state =
            SelectModelState::new(target, Some("opus".into()), "All".into(), 2, mode, true);
        state
            .picker
            .set_models(vec![model_option("opus", &["low", "high"])], Some("opus"));
        state.step_effort(true);
        let theme = Theme::default();
        let modal = SelectModelModal {
            state: &state,
            theme: &theme,
        };
        insta::assert_snapshot!(buffer_text(&render_widget(modal, 80, 24)));
    }
}
