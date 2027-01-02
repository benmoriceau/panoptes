//! Keys of the dialog that names another factory and chooses its folder.

use super::factory_model::FactoryDialogOutcome;
use super::paste_into;
use crate::tui::action::Action;
use crate::tui::keymap::{NEW_FACTORY, NewFactoryCommand, resolve, typed_char};
use crate::tui::state::{NewFactoryField, NewFactoryState};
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
                if let Some(ch) = typed_char(&key)
                    && self.focused().insert_str(ch.encode_utf8(&mut [0; 4])) > 0
                {
                    self.error = None;
                }
            }
        }
        FactoryDialogOutcome::Stay(None)
    }

    /// Inserts pasted text into the focused input, reporting dropped characters when cut.
    pub fn paste(&mut self, text: &str) {
        match self.focus {
            NewFactoryField::Name => paste_into(&mut self.name, &mut self.error, "Name", text),
            NewFactoryField::Folder => {
                paste_into(&mut self.folder, &mut self.error, "Folder", text)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factories::FactoryBlueprint;
    use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;
    use crate::tui::state::FactoryModalState;
    use crate::tui::test_support::key;
    use crossterm::event::KeyCode;

    fn dialog(initial_name: &str) -> NewFactoryState {
        let bp = FactoryBlueprint::new("Acme", None);
        NewFactoryState::new(&bp, initial_name, FactoryModalState::list(0).view)
    }

    #[test]
    fn paste_reports_dropped_chars_while_typing_at_limit_does_not() {
        let mut d = dialog("");
        // Exactly at the limit: no error.
        d.paste(&"a".repeat(MAX_TAB_GROUP_NAME_CHARS));
        assert_eq!(d.name.char_count(), MAX_TAB_GROUP_NAME_CHARS);
        assert_eq!(d.error, None);

        // Typing at the limit sets no error.
        d.handle_key(key(KeyCode::Char('z')));
        assert_eq!(d.error, None);

        // Pasting into a full field sets the error.
        d.paste("extra");
        assert_eq!(
            d.error.as_deref(),
            Some("Name is limited to 32 characters: 5 were not pasted")
        );

        // Pasting over the limit into an empty field keeps the error.
        let mut d2 = dialog("");
        d2.paste(&"b".repeat(MAX_TAB_GROUP_NAME_CHARS + 3));
        assert_eq!(d2.name.char_count(), MAX_TAB_GROUP_NAME_CHARS);
        assert_eq!(
            d2.error.as_deref(),
            Some("Name is limited to 32 characters: 3 were not pasted")
        );
    }
}
