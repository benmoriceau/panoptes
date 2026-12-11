//! Keys and paste of the message composer inside the detail view.

use crate::tui::action::Action;
use crate::tui::keymap::{COMPOSER, ComposerCommand, resolve, typed_char};
use crate::tui::state::ComposerState;
use crossterm::event::KeyEvent;

/// Text inserted by the indent key.
const INDENT: &str = "    ";

impl ComposerState {
    /// Edits the message locally; asks the app to send it or to close the composer.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        match resolve(COMPOSER, &key) {
            Some(ComposerCommand::Cancel) => return Some(Action::CloseComposer),
            Some(ComposerCommand::Newline) => self.insert("\n"),
            Some(ComposerCommand::Indent) => self.insert(INDENT),
            Some(ComposerCommand::Submit) => {
                if self.editor.prev_char() != Some('\\') {
                    return Some(Action::SubmitMessage);
                }
                // `\` + Enter continues the message on a new line.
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

    /// Inserts pasted text in one go (line endings normalised, control characters other than
    /// newlines and tabs dropped).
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
    use crate::tui::action::Action;
    use crate::tui::state::ComposerState;
    use crate::tui::test_support::{ctrl, key, key_with};
    use crossterm::event::{KeyCode, KeyModifiers};

    fn type_into(composer: &mut ComposerState, text: &str) {
        for ch in text.chars() {
            assert_eq!(composer.handle_key(key(KeyCode::Char(ch))), None);
        }
    }

    #[test]
    fn enter_asks_to_send_and_esc_to_close() {
        let mut composer = ComposerState::default();
        assert_eq!(
            composer.handle_key(key(KeyCode::Enter)),
            Some(Action::SubmitMessage)
        );
        assert_eq!(
            composer.handle_key(key(KeyCode::Esc)),
            Some(Action::CloseComposer)
        );
    }

    #[test]
    fn newline_keys_and_backslash_enter() {
        let mut composer = ComposerState::default();
        type_into(&mut composer, "one");
        composer.handle_key(ctrl('j'));
        type_into(&mut composer, "two\\");
        assert_eq!(composer.handle_key(key(KeyCode::Enter)), None);
        composer.handle_key(key_with(KeyCode::Enter, KeyModifiers::SHIFT));
        composer.handle_key(key_with(KeyCode::Enter, KeyModifiers::ALT));
        assert_eq!(composer.editor.text(), "one\ntwo\n\n\n");
    }

    #[test]
    fn paste_normalises_line_endings_and_drops_controls() {
        let mut composer = ComposerState::default();
        composer.paste("Line four\r\nLine five\x1b[201~\rend\t!");
        assert_eq!(composer.editor.text(), "Line four\nLine five[201~\nend\t!");
    }

    #[test]
    fn tab_indents() {
        let mut composer = ComposerState::default();
        composer.handle_key(key(KeyCode::Tab));
        assert_eq!(composer.editor.text(), "    ");
    }

    #[test]
    fn line_navigation_and_clearing() {
        let mut composer = ComposerState::default();
        type_into(&mut composer, "ab");
        composer.handle_key(ctrl('j'));
        type_into(&mut composer, "cd");
        composer.handle_key(key(KeyCode::Up));
        type_into(&mut composer, "X");
        assert_eq!(composer.editor.text(), "abX\ncd");
        composer.handle_key(ctrl('a'));
        type_into(&mut composer, "<");
        composer.handle_key(ctrl('e'));
        type_into(&mut composer, ">");
        assert_eq!(composer.editor.text(), "<abX>\ncd");
        composer.handle_key(ctrl('u'));
        assert_eq!(composer.editor.text(), "");
    }

    #[test]
    fn ctrl_w_deletes_the_previous_word() {
        let mut composer = ComposerState::default();
        type_into(&mut composer, "Run cargo test now");
        composer.handle_key(ctrl('w'));
        assert_eq!(composer.editor.text(), "Run cargo test ");
        composer.handle_key(key(KeyCode::Backspace));
        assert_eq!(composer.editor.text(), "Run cargo test");
    }

    #[test]
    fn editing_clears_the_error() {
        let mut composer = ComposerState::with_draft("x", Some("boom".into()));
        type_into(&mut composer, "y");
        assert_eq!(composer.error, None);
    }
}
