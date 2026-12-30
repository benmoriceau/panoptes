//! "Restart Session(s)" modal dialog.

use crate::text::truncate_end;
use crate::tui::keymap::{Placement, RESTART_SESSION, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::{ModelList, RestartField, RestartSessionState};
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

/// Dialog for restarting a session (or all eligible open sessions in the active tab), optionally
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

        let scope_label = s.scope_label();
        let scope_focused = s.focus == RestartField::Scope;
        let scope_prefix = if scope_focused { "▶ " } else { "  " };
        let toggle_hint = if s.can_toggle_scope() {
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
            ModelList::Loading => {
                lines.push(Line::from(Span::styled(
                    truncate_end("  Loading available models…", width),
                    t.muted(),
                )));
            }
            models => {
                let failed = *models == ModelList::Failed;
                let models = models.options();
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
                if failed {
                    lines.push(Line::from(Span::styled(
                        truncate_end("  (cannot load the models — type a model id above)", width),
                        t.fg(t.danger),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{buffer_text, dialog_text, models, render_widget, target};

    /// The dialog for `sess-1`, on a tab with three open sessions that can be restarted.
    fn dialog() -> RestartSessionState {
        let in_tab = ["sess-1", "sess-2", "sess-3"].map(target).to_vec();
        RestartSessionState::new(target("sess-1"), "in 'Backend'".into(), in_tab)
    }

    fn draw(state: &RestartSessionState, width: u16, height: u16) -> Buffer {
        let theme = Theme::default();
        let modal = RestartSessionModal {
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
    fn offers_the_models_and_the_whole_tab() {
        let mut state = dialog();
        state.toggle_scope();
        state.models = ModelList::Loaded(models(4));
        insta::assert_snapshot!(dialog_text(&draw(&state, SIZE.0, SIZE.1)));
    }

    #[test]
    fn a_restart_without_the_models_keeps_the_current_one() {
        let mut state = dialog();
        state.models = ModelList::Failed;
        assert_eq!(state.chosen_model(), None);
        insta::assert_snapshot!(dialog_text(&draw(&state, SIZE.0, SIZE.1)));
    }

    #[test]
    fn a_long_list_scrolls_to_the_highlighted_model() {
        let mut state = dialog();
        state.focus = RestartField::Model;
        state.models = ModelList::Loaded(models(9));
        state.selected_model = 7;
        insta::assert_snapshot!(dialog_text(&draw(&state, SIZE.0, SIZE.1)));
    }

    #[test]
    fn a_typed_model_replaces_the_highlight_and_an_error_the_explanation() {
        let mut state = dialog();
        state.tab_targets.clear();
        state.focus = RestartField::Model;
        state.models = ModelList::Loaded(models(2));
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
        for (width, height) in [(MIN_AREA.0 - 1, 19), (74, MIN_AREA.1 - 1)] {
            assert_eq!(buffer_text(&draw(&dialog(), width, height)).trim(), "");
        }
    }
}
