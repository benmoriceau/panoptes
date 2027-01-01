//! Dialog that chooses the agent, model and effort of a factory or a unit.

use crate::text::truncate_end;
use crate::tui::keymap::{Placement, SELECT_MODEL, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::{FactoryModalView, FactoryModelField, FactoryModelState};
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::model_picker::{ModelPicker, PickerFocus};
use crate::tui::widgets::popup::Popup;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const SIZE: (u16, u16) = (78, 19);
const MIN_INNER: (u16, u16) = (12, 6);
const MAX_VISIBLE_MODELS: usize = 8;

/// Renders [`FactoryModelState`].
#[derive(Debug, Clone, Copy)]
pub struct FactoryModelModal<'a> {
    /// Dialog state.
    pub state: &'a FactoryModelState,
    /// Colours.
    pub theme: &'a Theme,
}

impl FactoryModelModal<'_> {
    fn agent_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        let focused = self.state.focus == FactoryModelField::Agent;
        let (marker, style) = if focused {
            ("▶ ", t.bold(t.accent))
        } else {
            ("  ", t.dim())
        };
        let label = &self.state.agents[self.state.agent].label;
        Line::from(vec![
            Span::styled(format!("{marker}Agent:  "), style),
            Span::styled(truncate_end(label, width.saturating_sub(10)), t.fg(t.text)),
        ])
    }

    fn footer(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let error = self.state.error.as_deref().unwrap_or_default();
        let entries = hints(SELECT_MODEL, Placement::Footer, |_| false);
        vec![
            Line::from(Span::styled(truncate_end(error, width), t.bold(t.danger))),
            Line::from(KeyHints::bracketed(&entries, t).spans(width)),
        ]
    }

    fn title(&self) -> &'static str {
        match *self.state.back {
            FactoryModalView::UnitEditor { .. } => " ❖ What This Unit Runs On ",
            _ => " ❖ What This Factory Runs On ",
        }
    }
}

impl Widget for FactoryModelModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let popup = centered_fixed(SIZE.0, SIZE.1, area);
        let inner = Popup::inner(popup);
        if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
            return;
        }
        Popup::new(self.title(), t.bold(t.accent_soft), t.fg(t.accent_soft)).render(popup, buf);
        let width = usize::from(inner.width);
        let picker = ModelPicker {
            state: &self.state.picker,
            focus: match self.state.focus {
                FactoryModelField::Agent => None,
                FactoryModelField::Model => Some(PickerFocus::Model),
                FactoryModelField::Effort => Some(PickerFocus::Effort),
            },
            placeholder: "(pick below or type custom model id)",
            max_rows: MAX_VISIBLE_MODELS,
            theme: t,
        };
        let shown = self.state.agent_id().is_some();
        let [agent, _, models, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(if shown { picker.height() } else { 0 }),
            Constraint::Length(2),
        ])
        .areas(inner);
        Paragraph::new(self.agent_line(width)).render(agent, buf);
        if shown {
            picker.render(models, buf);
        }
        Paragraph::new(Text::from(self.footer(width))).render(footer, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::{BlueprintEditorState, UnitEditorState};
    use crate::tui::test_support::{
        AGENT_ID, buffer_text, model_option, render_widget, sample_dashboard,
    };

    fn draw(state: &FactoryModelState) -> String {
        let theme = Theme::default();
        buffer_text(&render_widget(
            FactoryModelModal {
                state,
                theme: &theme,
            },
            80,
            24,
        ))
    }

    fn unit_dialog() -> FactoryModelState {
        let mut blueprint = BlueprintEditorState::new(None);
        blueprint.agent_id = AGENT_ID.into();
        let view = FactoryModalView::UnitEditor {
            blueprint: Box::new(blueprint),
            unit: Box::new(UnitEditorState::new()),
        };
        FactoryModelState::open(view, &sample_dashboard().providers).unwrap()
    }

    #[test]
    fn a_new_unit_starts_on_the_blueprints_choice() {
        insta::assert_snapshot!(draw(&unit_dialog()));
    }

    #[test]
    fn an_agent_offers_its_models_and_levels() {
        let mut state = unit_dialog();
        state.step_agent(true);
        state.step_field(true);
        state.models_loaded(
            AGENT_ID,
            vec![
                model_option("big", &["low", "high"]),
                model_option("small", &[]),
            ],
        );
        state.picker.move_row(true);
        state.picker.step_effort(true);
        insta::assert_snapshot!(draw(&state));
    }
}
