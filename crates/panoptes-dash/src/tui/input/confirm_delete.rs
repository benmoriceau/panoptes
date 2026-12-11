//! Keys of the delete confirmation dialog.

use crate::tui::action::Action;
use crate::tui::keymap::{CONFIRM_DELETE, ConfirmCommand, resolve};
use crate::tui::state::ConfirmDeleteState;
use crossterm::event::KeyEvent;

impl ConfirmDeleteState {
    /// Asks the app to remove the session, or to close the dialog.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        match resolve(CONFIRM_DELETE, &key)? {
            ConfirmCommand::Confirm => Some(Action::ConfirmDelete),
            ConfirmCommand::Cancel => Some(Action::CloseModal),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::action::Action;
    use crate::tui::state::ConfirmDeleteState;
    use crate::tui::test_support::{key, sample_sessions};
    use crossterm::event::KeyCode;
    use rstest::rstest;

    #[rstest]
    #[case::y(KeyCode::Char('y'), Some(Action::ConfirmDelete))]
    #[case::upper_y(KeyCode::Char('Y'), Some(Action::ConfirmDelete))]
    #[case::enter(KeyCode::Enter, Some(Action::ConfirmDelete))]
    #[case::n(KeyCode::Char('n'), Some(Action::CloseModal))]
    #[case::upper_n(KeyCode::Char('N'), Some(Action::CloseModal))]
    #[case::esc(KeyCode::Esc, Some(Action::CloseModal))]
    #[case::q(KeyCode::Char('q'), Some(Action::CloseModal))]
    #[case::other(KeyCode::Char('x'), None)]
    fn keys(#[case] code: KeyCode, #[case] expected: Option<Action>) {
        let mut confirm = ConfirmDeleteState {
            session: sample_sessions()[1].clone(),
        };
        assert_eq!(confirm.handle_key(key(code)), expected);
    }
}
