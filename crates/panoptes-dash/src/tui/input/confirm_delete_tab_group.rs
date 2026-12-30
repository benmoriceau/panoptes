//! Keys of the delete-tab-group confirmation dialog.

use crate::tui::action::Action;
use crate::tui::keymap::{CONFIRM, ConfirmCommand, resolve};
use crate::tui::state::ConfirmDeleteTabGroupState;
use crossterm::event::KeyEvent;

impl ConfirmDeleteTabGroupState {
    /// Asks the app to delete the tab group, or to keep it.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        match resolve(CONFIRM, &key)? {
            ConfirmCommand::Confirm => Some(Action::ConfirmDeleteTabGroup),
            ConfirmCommand::Cancel => Some(Action::CancelDeleteTabGroup),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::action::Action;
    use crate::tui::state::ConfirmDeleteTabGroupState;
    use crate::tui::test_support::key;
    use crossterm::event::KeyCode;
    use rstest::rstest;

    #[rstest]
    #[case::y(KeyCode::Char('y'), Some(Action::ConfirmDeleteTabGroup))]
    #[case::upper_y(KeyCode::Char('Y'), Some(Action::ConfirmDeleteTabGroup))]
    #[case::enter(KeyCode::Enter, Some(Action::ConfirmDeleteTabGroup))]
    #[case::n(KeyCode::Char('n'), Some(Action::CancelDeleteTabGroup))]
    #[case::upper_n(KeyCode::Char('N'), Some(Action::CancelDeleteTabGroup))]
    #[case::esc(KeyCode::Esc, Some(Action::CancelDeleteTabGroup))]
    #[case::q(KeyCode::Char('q'), Some(Action::CancelDeleteTabGroup))]
    #[case::other(KeyCode::Char('x'), None)]
    fn keys(#[case] code: KeyCode, #[case] expected: Option<Action>) {
        let mut confirm = ConfirmDeleteTabGroupState {
            name: "Frontend".into(),
            tile_count: 2,
            picker: None,
        };
        assert_eq!(confirm.handle_key(key(code)), expected);
    }
}
