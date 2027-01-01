//! Keys of the dialog that names another factory and chooses its folder.

use super::factory_model::FactoryDialogOutcome;
use crate::tui::action::Action;
use crate::tui::keymap::{NEW_FACTORY, NewFactoryCommand, resolve, typed_char};
use crate::tui::state::NewFactoryState;
use crossterm::event::KeyEvent;

impl NewFactoryState {
    /// Handles a key press.
    pub fn handle_key(&mut self, key: KeyEvent) -> FactoryDialogOutcome {
        match resolve(NEW_FACTORY, &key) {
            Some(NewFactoryCommand::Back) => {
                return FactoryDialogOutcome::Leave((*self.back).clone());
            }
            Some(NewFactoryCommand::Start) => {
                return FactoryDialogOutcome::Stay(Some(Action::CreateFactory {
                    blueprint: self.blueprint.clone(),
                    name: self.name.text().to_string(),
                    folder: self.folder.text().to_string(),
                }));
            }
            Some(NewFactoryCommand::SwitchField) => self.switch_field(),
            Some(NewFactoryCommand::Edit(edit)) => {
                if self.focused().apply(edit) {
                    self.error = None;
                }
            }
            None => {
                if let Some(ch) = typed_char(&key) {
                    self.paste(ch.encode_utf8(&mut [0; 4]));
                }
            }
        }
        FactoryDialogOutcome::Stay(None)
    }

    /// Inserts typed or pasted text into the focused input.
    pub fn paste(&mut self, text: &str) {
        if self.focused().insert_str(text) > 0 {
            self.error = None;
        }
    }
}
