//! Keys of the help overlay.

use crate::tui::action::Action;
use crate::tui::keymap::{HELP, HelpCommand, resolve};
use crate::tui::state::HelpState;
use crossterm::event::KeyEvent;

impl HelpState {
    /// Scrolls locally; asks the app to close the overlay.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        let page = self.page_size.max(1);
        match resolve(HELP, &key)? {
            HelpCommand::Close => return Some(Action::CloseHelp),
            HelpCommand::ScrollDown => self.scroll_down(1),
            HelpCommand::ScrollUp => self.scroll_up(1),
            HelpCommand::PageDown => self.scroll_down(page),
            HelpCommand::PageUp => self.scroll_up(page),
            HelpCommand::Top => self.scroll = 0,
            HelpCommand::Bottom => self.scroll = self.max_scroll,
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::action::Action;
    use crate::tui::state::HelpState;
    use crate::tui::test_support::key;
    use crossterm::event::KeyCode;
    use rstest::rstest;

    #[rstest]
    #[case::down(KeyCode::Down, 3, 4)]
    #[case::down_at_the_end(KeyCode::Char('j'), 20, 20)]
    #[case::up_at_the_top(KeyCode::Char('k'), 0, 0)]
    #[case::page_down(KeyCode::PageDown, 3, 8)]
    #[case::page_down_clamps(KeyCode::Char('d'), 18, 20)]
    #[case::page_up(KeyCode::Char('u'), 8, 3)]
    #[case::top(KeyCode::Home, 15, 0)]
    #[case::bottom(KeyCode::Char('G'), 0, 20)]
    fn scroll_keys_scroll_locally(#[case] code: KeyCode, #[case] from: usize, #[case] to: usize) {
        let mut help = HelpState {
            scroll: from,
            max_scroll: 20,
            page_size: 5,
            ..HelpState::default()
        };
        assert_eq!(help.handle_key(key(code)), None);
        assert_eq!(help.scroll, to);
    }

    #[rstest]
    #[case::question_mark(KeyCode::Char('?'))]
    #[case::esc(KeyCode::Esc)]
    #[case::q(KeyCode::Char('q'))]
    fn closing_keys(#[case] code: KeyCode) {
        assert_eq!(
            HelpState::default().handle_key(key(code)),
            Some(Action::CloseHelp)
        );
    }
}
