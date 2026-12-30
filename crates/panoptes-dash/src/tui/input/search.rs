//! Keys and paste of the search being typed.

use crate::tui::action::Action;
use crate::tui::keymap::{SEARCH, SearchCommand, resolve, typed_char};
use crate::tui::state::SearchState;
use crossterm::event::KeyEvent;

impl SearchState {
    /// Edits the text locally; asks the app to apply every change to the grid, and to keep or
    /// clear the search.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        let changed = match resolve(SEARCH, &key) {
            Some(SearchCommand::Keep) => return Some(Action::CloseModal),
            Some(SearchCommand::Clear) => return Some(Action::ClearSearch),
            Some(SearchCommand::Edit(command)) => self.editor.apply(command),
            None => typed_char(&key)
                .is_some_and(|ch| self.editor.insert_str(ch.encode_utf8(&mut [0; 4])) > 0),
        };
        changed.then(|| self.search())
    }

    /// Inserts pasted text, without control characters, and asks the app to apply it.
    pub fn paste(&mut self, text: &str) -> Action {
        self.editor.insert_str(text);
        self.search()
    }

    fn search(&self) -> Action {
        Action::Search(self.editor.text().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::SearchQuery;
    use crate::tui::test_support::{ctrl, key};
    use crossterm::event::KeyCode;

    fn typing(text: &str) -> SearchState {
        SearchState::new(&SearchQuery::new(text))
    }

    fn search_for(text: &str) -> Option<Action> {
        Some(Action::Search(text.into()))
    }

    #[test]
    fn every_edit_is_applied_at_once() {
        let mut search = typing("sn");
        assert_eq!(
            search.handle_key(key(KeyCode::Char('?'))),
            search_for("sn?")
        );
        assert_eq!(search.handle_key(key(KeyCode::Backspace)), search_for("sn"));
        assert_eq!(search.handle_key(ctrl('u')), search_for(""));
        assert_eq!(search.handle_key(key(KeyCode::Backspace)), None);
    }

    #[test]
    fn enter_keeps_and_esc_clears() {
        let mut search = typing("sn");
        assert_eq!(
            search.handle_key(key(KeyCode::Enter)),
            Some(Action::CloseModal)
        );
        assert_eq!(
            search.handle_key(key(KeyCode::Esc)),
            Some(Action::ClearSearch)
        );
    }

    #[test]
    fn pasted_text_loses_its_newlines() {
        assert_eq!(
            Some(typing("a ").paste("b\nc")),
            search_for("abc"),
            "a search starts without the spaces around it"
        );
    }
}
