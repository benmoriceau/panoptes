//! Keys of the "hide this session?" dialog.

use crate::tui::action::Action;
use crate::tui::keymap::{CONFIRM, ConfirmCommand, resolve};
use crate::tui::state::ConfirmHideState;
use crossterm::event::KeyEvent;

impl ConfirmHideState {
    /// Asks the app to hide the session, or to close the dialog.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        match resolve(CONFIRM, &key)? {
            ConfirmCommand::Confirm => Some(Action::ConfirmHide),
            ConfirmCommand::Cancel => Some(Action::CloseModal),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::action::Action;
    use crate::tui::state::ConfirmHideState;
    use crate::tui::test_support::{key, sample_sessions};
    use crossterm::event::KeyCode;
    use rstest::rstest;

    #[rstest]
    #[case::y(KeyCode::Char('y'), Some(Action::ConfirmHide))]
    #[case::upper_y(KeyCode::Char('Y'), Some(Action::ConfirmHide))]
    #[case::enter(KeyCode::Enter, Some(Action::ConfirmHide))]
    #[case::n(KeyCode::Char('n'), Some(Action::CloseModal))]
    #[case::upper_n(KeyCode::Char('N'), Some(Action::CloseModal))]
    #[case::esc(KeyCode::Esc, Some(Action::CloseModal))]
    #[case::q(KeyCode::Char('q'), Some(Action::CloseModal))]
    #[case::other(KeyCode::Char('x'), None)]
    fn keys(#[case] code: KeyCode, #[case] expected: Option<Action>) {
        let mut confirm = ConfirmHideState {
            session: sample_sessions()[1].clone(),
        };
        assert_eq!(confirm.handle_key(key(code)), expected);
    }
}
