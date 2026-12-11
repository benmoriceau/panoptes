//! Keys and paste of the "new tab group" dialog.

use crate::tui::action::Action;
use crate::tui::keymap::{NEW_TAB_GROUP, NewTabGroupCommand, resolve, typed_char};
use crate::tui::state::NewTabGroupState;
use crossterm::event::KeyEvent;

impl NewTabGroupState {
    /// Edits the name locally; asks the app to create the tab group or close the dialog.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        match resolve(NEW_TAB_GROUP, &key) {
            Some(NewTabGroupCommand::Create) => return Some(Action::SubmitNewTabGroup),
            Some(NewTabGroupCommand::Cancel) => return Some(Action::CloseModal),
            Some(NewTabGroupCommand::Edit(command)) => {
                if self.editor.apply(command) {
                    self.error = None;
                }
            }
            None => {
                if let Some(ch) = typed_char(&key) {
                    let mut buf = [0u8; 4];
                    self.insert(ch.encode_utf8(&mut buf));
                }
            }
        }
        None
    }

    /// Inserts pasted text in one go, without control characters (newlines included).
    pub fn paste(&mut self, text: &str) {
        self.insert(text);
    }

    fn insert(&mut self, text: &str) {
        if self.editor.insert_str(text) > 0 {
            self.error = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;
    use crate::tui::action::Action;
    use crate::tui::state::NewTabGroupState;
    use crate::tui::test_support::{ctrl, key};
    use crossterm::event::KeyCode;

    fn type_into(dialog: &mut NewTabGroupState, text: &str) {
        for ch in text.chars() {
            assert_eq!(dialog.handle_key(key(KeyCode::Char(ch))), None);
        }
    }

    #[test]
    fn enter_asks_to_create_and_esc_to_close() {
        let mut dialog = NewTabGroupState::new(None);
        assert_eq!(
            dialog.handle_key(key(KeyCode::Enter)),
            Some(Action::SubmitNewTabGroup)
        );
        assert_eq!(
            dialog.handle_key(key(KeyCode::Esc)),
            Some(Action::CloseModal)
        );
    }

    #[test]
    fn cursor_editing_keys() {
        let mut dialog = NewTabGroupState::new(None);
        type_into(&mut dialog, "Old");
        dialog.handle_key(ctrl('u'));
        type_into(&mut dialog, "APIs");
        for code in [KeyCode::Left, KeyCode::Backspace] {
            dialog.handle_key(key(code));
        }
        type_into(&mut dialog, "I");
        dialog.handle_key(key(KeyCode::End));
        type_into(&mut dialog, "!");
        for code in [KeyCode::Backspace, KeyCode::Home, KeyCode::Delete] {
            dialog.handle_key(key(code));
        }
        type_into(&mut dialog, "A");
        assert_eq!(dialog.editor.text(), "APIs");
    }

    #[test]
    fn editing_clears_the_error() {
        let mut dialog = NewTabGroupState::new(None);
        dialog.error = Some("Group name cannot be empty".into());
        type_into(&mut dialog, "x");
        assert_eq!(dialog.error, None);
    }

    #[test]
    fn name_length_is_limited() {
        let mut dialog = NewTabGroupState::new(None);
        type_into(&mut dialog, &"x".repeat(40));
        assert_eq!(dialog.editor.char_count(), MAX_TAB_GROUP_NAME_CHARS);
    }

    #[test]
    fn paste_drops_control_characters() {
        let mut dialog = NewTabGroupState::new(None);
        dialog.paste("Core\tTeam\n");
        assert_eq!(dialog.editor.text(), "CoreTeam");
    }
}
