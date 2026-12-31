//! Keys and paste of the inline Factory Manager message input bar.

use crate::tui::action::Action;
use crate::tui::keymap::{COMPOSER, ComposerCommand, resolve, typed_char};
use crate::tui::state::FactoryInputState;
use crossterm::event::KeyEvent;

const INDENT: &str = "    ";

impl FactoryInputState {
    /// Edits the message locally; asks the app to send it to the Factory Manager or unfocus.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        match resolve(COMPOSER, &key) {
            Some(ComposerCommand::Cancel) => return Some(Action::BlurFactoryInput),
            Some(ComposerCommand::Newline) => self.insert("\n"),
            Some(ComposerCommand::Indent) => self.insert(INDENT),
            Some(ComposerCommand::Submit) => {
                if self.editor.prev_char() != Some('\\') {
                    return Some(Action::SubmitFactoryMessage);
                }
                self.editor.replace_prev_char('\n');
                self.error = None;
            }
            Some(ComposerCommand::Edit(command)) => {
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

    /// Inserts pasted text into the manager input bar.
    pub fn paste(&mut self, text: &str) {
        self.insert(text);
    }

    fn insert(&mut self, text: &str) {
        if self.editor.insert_str(text) > 0 {
            self.error = None;
        }
    }
}
