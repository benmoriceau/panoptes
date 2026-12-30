//! Keys of the conversation detail view (the composer, when open, gets them first).

use crate::tui::action::Action;
use crate::tui::keymap::{DETAIL, DetailCommand, resolve};
use crate::tui::state::DetailState;
use crossterm::event::KeyEvent;

impl DetailState {
    /// Scrolls locally; asks the app to close the view, toggle tool calls, open the composer or
    /// the help overlay, or switch to the session's terminal.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        if let Some(composer) = self.composer.as_mut() {
            return composer.handle_key(key);
        }
        let page = self.page_size.max(1);
        match resolve(DETAIL, &key)? {
            DetailCommand::Close => return Some(Action::CloseModal),
            DetailCommand::ToggleTools => return Some(Action::ToggleTools),
            DetailCommand::ComposeMessage => return Some(Action::OpenComposer),
            DetailCommand::SwitchTo => return Some(Action::SwitchTo(self.target.clone())),
            DetailCommand::RestartSession => return Some(Action::OpenRestartSession),
            DetailCommand::SelectModel => return Some(Action::OpenSelectModel),
            DetailCommand::Errors => return Some(Action::OpenErrors),
            DetailCommand::Help => return Some(Action::OpenHelp),
            DetailCommand::ScrollUp => self.scroll_up(1),
            DetailCommand::ScrollDown => self.scroll_down(1),
            DetailCommand::PageUp => self.scroll_up(page),
            DetailCommand::PageDown => self.scroll_down(page),
            DetailCommand::Top => self.scroll_to_top(),
            DetailCommand::Bottom => self.scroll_to_bottom(),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::action::Action;
    use crate::tui::state::{ComposerState, DetailState, LoadTicket};
    use crate::tui::test_support::{endpoint, key, sample_sessions};
    use crossterm::event::KeyCode;
    use rstest::rstest;

    /// Detail view of the working session, scrolled to `scroll` of 20 with pages of 5.
    fn scrolled(scroll: usize) -> DetailState {
        DetailState {
            max_scroll: 20,
            page_size: 5,
            scroll,
            ..DetailState::new(&sample_sessions()[1], LoadTicket(0))
        }
    }

    #[rstest]
    #[case::up(KeyCode::Char('k'), 20, 19, false)]
    #[case::down_to_end_follows(KeyCode::Char('j'), 19, 20, true)]
    #[case::page_up(KeyCode::Char('u'), 20, 15, false)]
    #[case::page_down_to_end(KeyCode::Char('d'), 15, 20, true)]
    #[case::page_down_clamps(KeyCode::PageDown, 18, 20, true)]
    #[case::top(KeyCode::Char('g'), 15, 0, false)]
    #[case::home(KeyCode::Home, 15, 0, false)]
    #[case::bottom(KeyCode::Char('G'), 0, 20, true)]
    fn scroll_keys_scroll_locally(
        #[case] code: KeyCode,
        #[case] from: usize,
        #[case] to: usize,
        #[case] follows: bool,
    ) {
        let mut detail = scrolled(from);
        detail.follow_tail = !follows;
        assert_eq!(detail.handle_key(key(code)), None);
        assert_eq!((detail.scroll, detail.follow_tail), (to, follows));
    }

    #[rstest]
    #[case::esc(KeyCode::Esc, Action::CloseModal)]
    #[case::enter(KeyCode::Enter, Action::CloseModal)]
    #[case::q(KeyCode::Char('q'), Action::CloseModal)]
    #[case::t(KeyCode::Char('t'), Action::ToggleTools)]
    #[case::e(KeyCode::Char('e'), Action::OpenErrors)]
    #[case::question_mark(KeyCode::Char('?'), Action::OpenHelp)]
    #[case::m(KeyCode::Char('m'), Action::OpenComposer)]
    #[case::i(KeyCode::Char('i'), Action::OpenComposer)]
    #[case::s(
        KeyCode::Char('s'),
        Action::SwitchTo(endpoint(crate::tui::test_support::WORKING_ID))
    )]
    fn other_keys_ask_the_app(#[case] code: KeyCode, #[case] expected: Action) {
        assert_eq!(scrolled(0).handle_key(key(code)), Some(expected));
    }

    #[test]
    fn the_open_composer_gets_the_keys_first() {
        let mut detail = scrolled(20);
        detail.composer = Some(ComposerState::default());
        assert_eq!(detail.handle_key(key(KeyCode::Char('q'))), None);
        assert_eq!(detail.composer.as_ref().unwrap().editor.text(), "q");
        assert_eq!(detail.scroll, 20);
    }
}
