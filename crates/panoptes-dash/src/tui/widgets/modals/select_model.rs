//! "Select Model" modal dialog.

use crate::text::truncate_end;
use crate::tui::keymap::{Placement, SELECT_MODEL, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::{ModelApplyMode, ModelList, SelectModelField, SelectModelState};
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

/// Dialog for switching the model of a session (or all eligible open sessions in the active tab),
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
            ModelList::Loading => {
                lines.push(Line::from(Span::styled(
                    truncate_end("  Loading available models…", width),
                    t.muted(),
                )));
            }
            ModelList::Failed => {
                lines.push(Line::from(Span::styled(
                    truncate_end("  (cannot load the models — type a model id above)", width),
                    t.fg(t.danger),
                )));
            }
            ModelList::Loaded(models) if models.is_empty() => {
                lines.push(Line::from(Span::styled(
                    truncate_end("  (no model catalog — type a model id above)", width),
                    t.muted(),
                )));
            }
            ModelList::Loaded(models) => {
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
        let scope_label = s.scope_label();
        let scope_hint = if s.can_toggle_scope() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{buffer_text, dialog_text, models, render_widget, target};

    /// The dialog for `sess-1`, on a tab with three open sessions that can switch models live, two
    /// of which can be restarted.
    fn dialog() -> SelectModelState {
        let live = ["sess-1", "sess-2", "sess-3"].map(target).to_vec();
        let restart = ["sess-1", "sess-2"].map(target).to_vec();
        SelectModelState::new(
            target("sess-1"),
            Some("demo-model-2".into()),
            "in 'Backend'".into(),
            live,
            restart,
            ModelApplyMode::Live,
        )
    }

    fn draw(state: &SelectModelState, width: u16, height: u16) -> Buffer {
        let theme = Theme::default();
        let modal = SelectModelModal {
            state,
            theme: &theme,
        };
        render_widget(modal, width, height)
    }

    #[test]
    fn opens_on_the_selected_session_while_models_load() {
        insta::assert_snapshot!(dialog_text(&draw(&dialog(), SIZE.0, SIZE.1)));
    }

    #[test]
    fn offers_the_models_and_a_live_switch_of_the_whole_tab() {
        let mut state = dialog();
        state.focus = SelectModelField::Scope;
        state.toggle_scope();
        state.models = ModelList::Loaded(models(4));
        state.selected_model = 1;
        insta::assert_snapshot!(dialog_text(&draw(&state, SIZE.0, SIZE.1)));
    }

    #[test]
    fn a_long_list_scrolls_and_a_restart_covers_the_sessions_that_can() {
        let mut state = dialog();
        state.focus = SelectModelField::Mode;
        state.toggle_scope();
        state.mode = ModelApplyMode::Restart;
        state.models = ModelList::Loaded(models(9));
        state.selected_model = 8;
        insta::assert_snapshot!(dialog_text(&draw(&state, SIZE.0, SIZE.1)));
    }

    #[test]
    fn says_that_the_models_cannot_be_loaded() {
        let mut state = dialog();
        state.models = ModelList::Failed;
        insta::assert_snapshot!(dialog_text(&draw(&state, SIZE.0, SIZE.1)));
    }

    #[test]
    fn an_empty_catalog_asks_for_a_model_id_and_errors_are_shown() {
        let mut state = dialog();
        state.current_model = None;
        state.tab_live_targets.clear();
        state.models = ModelList::Loaded(Vec::new());
        state.custom_model.insert_str("-opus");
        state.error = Some("model name must not start with '-'".into());
        insta::assert_snapshot!(dialog_text(&draw(&state, SIZE.0, SIZE.1)));
    }

    #[test]
    fn long_lines_are_cut_on_a_narrow_terminal() {
        let mut state = dialog();
        state.toggle_scope();
        state.models = ModelList::Loaded(models(2));
        insta::assert_snapshot!(dialog_text(&draw(&state, 34, SIZE.1)));
    }

    #[test]
    fn too_small_area_draws_nothing() {
        for (width, height) in [(MIN_AREA.0 - 1, 21), (76, MIN_AREA.1 - 1)] {
            assert_eq!(buffer_text(&draw(&dialog(), width, height)).trim(), "");
        }
    }
}
