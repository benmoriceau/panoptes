//! Keys of the dialog that chooses what a factory or a unit runs on.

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
                if self.agent_id().is_some() {
                    self.focus = FactoryModelField::Model;
                    self.picker
                        .move_row(command == ModelActionCommand::SelectNext);
                    self.error = None;
                }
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
