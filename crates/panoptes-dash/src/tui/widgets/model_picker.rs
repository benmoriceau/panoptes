//! The model list with its custom-id input, and the effort levels of the highlighted model.

use crate::text::{truncate_end, truncate_start};
use crate::tui::state::ModelPickerState;
use crate::tui::theme::Theme;
use panoptes_dash_protocol::ModelOption;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

/// The part of the picker that has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerFocus {
    /// The model list and custom id.
    Model,
    /// The effort level.
    Effort,
}

/// Draws a [`ModelPickerState`].
#[derive(Debug, Clone, Copy)]
pub struct ModelPicker<'a> {
    /// What to draw.
    pub state: &'a ModelPickerState,
    /// The focused part, if any.
    pub focus: Option<PickerFocus>,
    /// Shown in the custom-id input while it is empty.
    pub placeholder: &'a str,
    /// Most models listed at a time.
    pub max_rows: usize,
    /// Colours.
    pub theme: &'a Theme,
}

impl ModelPicker<'_> {
    /// Number of lines the picker takes.
    pub fn height(&self) -> u16 {
        let rows = match &self.state.models {
            Some(_) => self.state.row_count().clamp(1, self.max_rows),
            None => 1,
        };
        u16::try_from(rows + 2).unwrap_or(u16::MAX)
    }

    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let mut lines = vec![self.input_line(width)];
        lines.extend(self.model_lines(width));
        lines.push(self.effort_line(width));
        lines
    }

    fn input_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        let typed = self.state.custom.text();
        let room = width.saturating_sub(10);
        let (shown, style) = if typed.is_empty() {
            (truncate_end(self.placeholder, room), t.muted())
        } else {
            (truncate_start(&format!("{typed}_"), room), t.bold(t.text))
        };
        Line::from(vec![
            self.label("Model:  ", PickerFocus::Model),
            Span::styled(shown, style),
        ])
    }

    fn model_lines(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let s = self.state;
        let note = |text| {
            vec![Line::from(Span::styled(
                truncate_end(text, width),
                t.muted(),
            ))]
        };
        let Some(models) = &s.models else {
            return note("  Loading available models…");
        };
        if s.row_count() == 0 {
            return note("  (no model catalog — type a model id above)");
        }
        let rows = s
            .no_choice
            .map(str::to_string)
            .into_iter()
            .chain(models.iter().map(model_label));
        let first = (s.row + 1).saturating_sub(self.max_rows);
        rows.enumerate()
            .skip(first)
            .take(self.max_rows)
            .map(|(row, text)| {
                let selected = row == s.row && s.typed().is_none();
                let (marker, style) = if selected {
                    ("▸ ", t.bold(t.accent))
                } else {
                    ("  ", t.fg(t.text))
                };
                Line::from(Span::styled(
                    truncate_end(&format!("  {marker}{text}"), width),
                    style,
                ))
            })
            .collect()
    }

    fn effort_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        let s = self.state;
        let (text, style) = match (&s.effort, s.levels()) {
            (None, []) if s.choice().model.is_none() => ("(pick a model first)".into(), t.muted()),
            (None, []) => ("not adjustable for this model".into(), t.muted()),
            (chosen, levels) => (effort_text(chosen.as_deref(), levels), t.fg(t.text)),
        };
        Line::from(vec![
            self.label("Effort: ", PickerFocus::Effort),
            Span::styled(truncate_end(&text, width.saturating_sub(10)), style),
        ])
    }

    fn label(&self, text: &str, part: PickerFocus) -> Span<'static> {
        let t = self.theme;
        if self.focus == Some(part) {
            Span::styled(format!("▶ {text}"), t.bold(t.accent))
        } else {
            Span::styled(format!("  {text}"), t.dim())
        }
    }
}

fn model_label(model: &ModelOption) -> String {
    match &model.display_name {
        Some(name) => format!("{}  —  {name}", model.id),
        None => model.id.clone(),
    }
}

/// `default · [low] · high`, with the chosen level in brackets.
fn effort_text(chosen: Option<&str>, levels: &[String]) -> String {
    // A level set elsewhere for an unlisted model is still shown.
    let unlisted = chosen.filter(|chosen| !levels.iter().any(|level| level == chosen));
    std::iter::once(None)
        .chain(levels.iter().map(|level| Some(level.as_str())))
        .chain(unlisted.map(Some))
        .map(|level| {
            let name = level.unwrap_or("default");
            if level == chosen {
                format!("[{name}]")
            } else {
                name.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

impl Widget for ModelPicker<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        Paragraph::new(Text::from(self.lines(usize::from(area.width)))).render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{buffer_text, model_option, render_widget};

    fn draw(state: &ModelPickerState, focus: Option<PickerFocus>) -> String {
        let theme = Theme::default();
        let picker = ModelPicker {
            state,
            focus,
            placeholder: "(pick below or type an id)",
            max_rows: 3,
            theme: &theme,
        };
        buffer_text(&render_widget(picker, 50, picker.height()))
    }

    fn loaded(no_choice: Option<&'static str>) -> ModelPickerState {
        let mut state = ModelPickerState::new(no_choice);
        let models = vec![
            model_option("opus", &["low", "high"]),
            model_option("haiku", &[]),
        ];
        state.set_models(models, None);
        state
    }

    #[test]
    fn a_model_with_levels_shows_them_with_the_chosen_one_marked() {
        let mut state = loaded(None);
        state.step_effort(true);
        insta::assert_snapshot!(draw(&state, Some(PickerFocus::Effort)));
    }

    #[test]
    fn a_model_without_levels_says_so() {
        let mut state = loaded(None);
        state.move_row(true);
        insta::assert_snapshot!(draw(&state, Some(PickerFocus::Model)));
    }

    #[test]
    fn no_choice_loading_and_an_empty_catalog() {
        insta::assert_snapshot!("no_choice_row", draw(&loaded(Some("(keep current)")), None));
        insta::assert_snapshot!("loading", draw(&ModelPickerState::new(None), None));
        let mut empty = ModelPickerState::new(None);
        empty.set_models(Vec::new(), None);
        insta::assert_snapshot!("empty_catalog", draw(&empty, None));
    }

    #[test]
    fn long_typed_model_id_shows_its_end() {
        let mut state = loaded(None);
        state.insert("very-long-custom-model-identifier-v2-2027-01-02-final");
        let rendered = draw(&state, Some(PickerFocus::Model));
        let first_line = rendered.lines().next().unwrap();
        assert!(first_line.contains("…"), "{first_line}");
        assert!(first_line.contains("final_"), "{first_line}");
    }
}
