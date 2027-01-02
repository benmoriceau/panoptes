//! Keys of the dialog that chooses what a Factory Manager or a unit runs on.

use crate::tui::action::Action;
use crate::tui::keymap::{EditCommand, ModelActionCommand, SELECT_MODEL, resolve, typed_char};
use crate::tui::state::{FactoryModalView, FactoryModelField, FactoryModelState};
use crossterm::event::KeyEvent;

/// What a key press did in a dialog opened from a view of the factory dialog.
#[derive(Debug)]
pub enum FactoryDialogOutcome {
    /// The dialog stays open; the action, if any, is for the app.
    Stay(Option<Action>),
    /// The dialog gives way to this view.
    Leave(FactoryModalView),
}

impl FactoryModelState {
    /// Handles a key press.
    pub fn handle_key(&mut self, key: KeyEvent) -> FactoryDialogOutcome {
        use FactoryDialogOutcome::{Leave, Stay};
        match resolve(SELECT_MODEL, &key) {
            Some(ModelActionCommand::Cancel) => return Leave((*self.back).clone()),
            Some(ModelActionCommand::Submit) => match self.confirmed() {
                Ok(editor) => return Leave(editor),
                Err(err) => self.error = Some(err.to_string()),
            },
            Some(ModelActionCommand::NextField) => self.step_field(true),
            Some(ModelActionCommand::PrevField) => self.step_field(false),
            Some(command @ (ModelActionCommand::SelectNext | ModelActionCommand::SelectPrev)) => {
                self.focus = FactoryModelField::Model;
                self.picker
                    .move_row(command == ModelActionCommand::SelectNext);
                self.error = None;
            }
            Some(ModelActionCommand::Edit(edit)) => return Stay(self.edit(edit)),
            None => match (typed_char(&key), self.focus) {
                (Some(ch), FactoryModelField::Model) => self.paste(ch.encode_utf8(&mut [0; 4])),
                (Some(' '), _) => return Stay(self.edit(EditCommand::Right)),
                _ => {}
            },
        }
        Stay(None)
    }

    /// Inserts typed or pasted text into the custom model input.
    pub fn paste(&mut self, text: &str) {
        if self.focus == FactoryModelField::Model {
            self.picker.insert(text);
            self.error = None;
        }
    }

    fn edit(&mut self, edit: EditCommand) -> Option<Action> {
        let step = match edit {
            EditCommand::Left => Some(false),
            EditCommand::Right => Some(true),
            _ => None,
        };
        match (self.focus, step) {
            (FactoryModelField::Agent, Some(forward)) => {
                return self
                    .step_agent(forward)
                    .then_some(Action::LoadFactoryModels);
            }
            (FactoryModelField::Effort, Some(forward)) => self.picker.step_effort(forward),
            (FactoryModelField::Model, _) => {
                self.picker.edit(edit);
            }
            _ => return None,
        }
        self.error = None;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factories::{DEFAULT_FACTORY_AGENT_ID, FactoryError};
    use crate::factory_choice::AgentChoice;
    use crate::tui::state::{BlueprintEditorState, UnitEditorState};
    use crate::tui::test_support::{key, model_option, sample_dashboard};
    use crossterm::event::KeyCode;
    use panoptes_dash_core::adapter::ModelChoice;
    use panoptes_dash_protocol::ProviderManifest;
    use rstest::rstest;

    fn providers(ids: &[&str]) -> Vec<ProviderManifest> {
        let sample = sample_dashboard().providers.remove(0);
        ids.iter()
            .map(|id| ProviderManifest {
                agent_id: (*id).into(),
                ..sample.clone()
            })
            .collect()
    }

    fn unit_dialog(unit: UnitEditorState, ids: &[&str]) -> FactoryModelState {
        let view = FactoryModalView::UnitEditor {
            blueprint: Box::new(BlueprintEditorState::new(None)),
            unit: Box::new(unit),
        };
        FactoryModelState::open(view, &providers(ids)).unwrap()
    }

    fn press(state: &mut FactoryModelState, code: KeyCode) -> FactoryDialogOutcome {
        state.handle_key(key(code))
    }

    /// The unit's choice in the editor that `outcome` returns to.
    fn unit_choice(outcome: FactoryDialogOutcome) -> Option<AgentChoice> {
        match outcome {
            FactoryDialogOutcome::Leave(FactoryModalView::UnitEditor { unit, .. }) => unit.choice(),
            other => panic!("not back in the unit editor: {other:?}"),
        }
    }

    #[rstest]
    #[case::default_offered(&["alpha", DEFAULT_FACTORY_AGENT_ID], DEFAULT_FACTORY_AGENT_ID)]
    #[case::default_not_offered(&["alpha", "beta"], "alpha")]
    #[case::no_providers(&[], DEFAULT_FACTORY_AGENT_ID)]
    fn a_new_unit_starts_on_an_agent_and_needs_a_model(
        #[case] ids: &[&str],
        #[case] expected: &str,
    ) {
        let mut state = unit_dialog(UnitEditorState::new(), ids);
        assert_eq!(state.agent_id(), expected);
        assert_eq!(state.focus, FactoryModelField::Agent);

        let outcome = press(&mut state, KeyCode::Enter);
        assert!(matches!(outcome, FactoryDialogOutcome::Stay(None)));
        let refused = FactoryError::UnitWithoutModel.to_string();
        assert_eq!(state.error, Some(refused));

        press(&mut state, KeyCode::Tab);
        state.paste("my-model");
        assert_eq!(state.error, None);
        let chosen = AgentChoice {
            agent_id: expected.into(),
            model: ModelChoice::new(Some("my-model"), None),
        };
        assert_eq!(unit_choice(press(&mut state, KeyCode::Enter)), Some(chosen));
    }

    #[test]
    fn changing_the_agent_of_a_unit_clears_its_model() {
        let mut unit = UnitEditorState::new();
        unit.set_choice(AgentChoice {
            agent_id: "alpha".into(),
            model: ModelChoice::new(Some("big"), Some("high")),
        });
        let mut state = unit_dialog(unit, &["alpha", "beta"]);
        assert_eq!(state.focus, FactoryModelField::Model);
        state.models_loaded("alpha", vec![model_option("big", &["high"])]);
        press(&mut state, KeyCode::BackTab);
        let outcome = press(&mut state, KeyCode::Right);
        assert!(matches!(
            outcome,
            FactoryDialogOutcome::Stay(Some(Action::LoadFactoryModels))
        ));
        assert_eq!(state.agent_id(), "beta");
        assert_eq!(state.picker.choice(), ModelChoice::default());
        assert_eq!(state.picker.no_choice, Some("(choose a model)"));
        press(&mut state, KeyCode::Enter);
        assert!(state.error.is_some());
    }

    #[test]
    fn the_manager_can_run_on_its_agents_default_model() {
        let view = FactoryModalView::BlueprintEditor(Box::new(BlueprintEditorState::new(None)));
        let mut state = FactoryModelState::open(view, &providers(&["alpha"])).unwrap();
        press(&mut state, KeyCode::BackTab);
        press(&mut state, KeyCode::Left);
        assert_eq!(state.picker.no_choice, Some("(the agent's default)"));
        let FactoryDialogOutcome::Leave(FactoryModalView::BlueprintEditor(editor)) =
            press(&mut state, KeyCode::Enter)
        else {
            panic!("not back in the blueprint editor");
        };
        let chosen = AgentChoice {
            agent_id: "alpha".into(),
            model: ModelChoice::default(),
        };
        assert_eq!(editor.choice(), chosen);
    }
}
