//! Keys and paste handling for [`BlueprintFileState`].

use super::factory_model::FactoryDialogOutcome;
use super::paste_into;
use crate::tui::action::Action;
use crate::tui::keymap::{BLUEPRINT_FILE, BlueprintFileCommand, resolve, typed_char};
use crate::tui::state::{BlueprintFileField, BlueprintFileMode, BlueprintFileState};
use crossterm::event::KeyEvent;

impl BlueprintFileState {
    /// Handles a key press; ignores submit and editing while an I/O effect is in flight.
    pub fn handle_key(&mut self, key: KeyEvent) -> FactoryDialogOutcome {
        match resolve(BLUEPRINT_FILE, &key) {
            Some(BlueprintFileCommand::Back) => {
                return FactoryDialogOutcome::Leave((*self.back).clone());
            }
            _ if self.is_busy() => return FactoryDialogOutcome::Stay(None),
            Some(BlueprintFileCommand::Submit) => {
                let action = match &self.mode {
                    BlueprintFileMode::Export { blueprint } => Action::ExportBlueprint {
                        blueprint: blueprint.clone(),
                        folder: self.path.text().to_string(),
                    },
                    BlueprintFileMode::Import => {
                        let name = self.name.text().trim();
                        let name = (!name.is_empty()).then(|| name.to_string());
                        Action::ImportBlueprint {
                            file: self.path.text().to_string(),
                            name,
                        }
                    }
                };
                return FactoryDialogOutcome::Stay(Some(action));
            }
            Some(BlueprintFileCommand::SwitchField) => self.switch_field(),
            Some(BlueprintFileCommand::Edit(edit)) => {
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
        if self.is_busy() {
            return;
        }
        match (&self.mode, self.focus) {
            (BlueprintFileMode::Export { .. }, _) => {
                paste_into(&mut self.path, &mut self.error, "Folder", text);
            }
            (BlueprintFileMode::Import, BlueprintFileField::Path) => {
                paste_into(&mut self.path, &mut self.error, "File", text);
            }
            (BlueprintFileMode::Import, BlueprintFileField::Name) => {
                paste_into(&mut self.name, &mut self.error, "Name", text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;
    use crate::tui::state::FactoryModalState;
    use crate::tui::test_support::key;
    use crossterm::event::KeyCode;

    #[test]
    fn busy_ignores_second_enter_and_edits_but_allows_esc() {
        let mut dialog =
            BlueprintFileState::export("Acme", Some("/tmp"), FactoryModalState::list(0).view);
        dialog.pending_ticket = Some(1);
        assert!(matches!(
            dialog.handle_key(key(KeyCode::Enter)),
            FactoryDialogOutcome::Stay(None)
        ));
        dialog.paste("/other");
        assert_eq!(dialog.path.text(), "/tmp");
        assert!(matches!(
            dialog.handle_key(key(KeyCode::Esc)),
            FactoryDialogOutcome::Leave(_)
        ));
    }

    #[test]
    fn import_paste_reports_overlong_name() {
        let mut dialog = BlueprintFileState::import(FactoryModalState::list(0).view);
        dialog.handle_key(key(KeyCode::Tab));
        assert_eq!(dialog.focus, BlueprintFileField::Name);
        dialog.paste(&"n".repeat(MAX_TAB_GROUP_NAME_CHARS + 4));
        assert_eq!(dialog.name.char_count(), MAX_TAB_GROUP_NAME_CHARS);
        assert_eq!(
            dialog.error.as_deref(),
            Some("Name is limited to 32 characters: 4 were not pasted")
        );
    }
}
