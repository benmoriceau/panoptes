//! Key and paste handling. Each interactive component owns
//! `handle_key(&mut self, KeyEvent) -> Option<Action>`: it resolves the key against its
//! [`keymap`](super::keymap) table, applies purely local changes itself (editing text, moving
//! a highlight, scrolling), and returns an [`Action`] for anything the app must decide.

mod assign_tab_group;
mod composer;
mod confirm_delete_tab_group;
mod confirm_hide;
mod dashboard;
mod detail;
mod help;
mod new_session;
mod new_tab_group;
mod restart_session;
mod search;
mod select_model;

use super::action::Action;
use super::app::App;
use super::keymap::{GLOBAL, resolve};
use super::state::Modal;
use crossterm::event::KeyEvent;

impl App {
    /// Routes a key to the focused component: `Ctrl+C` quits from anywhere; otherwise the
    /// open dialog or detail view gets it, or else the tile grid.
    pub fn key_action(&mut self, key: KeyEvent) -> Option<Action> {
        if resolve(GLOBAL, &key).is_some() {
            return Some(Action::Quit);
        }
        match &mut self.modal {
            Modal::None => dashboard::handle_key(key),
            Modal::NewSession(dialog) => dialog.handle_key(key),
            Modal::NewTabGroup(dialog) => dialog.handle_key(key),
            Modal::AssignTabGroup(picker) => picker.handle_key(key),
            Modal::ConfirmHide(confirm) => confirm.handle_key(key),
            Modal::ConfirmDeleteTabGroup(confirm) => confirm.handle_key(key),
            Modal::RestartSession(dialog) => dialog.handle_key(key),
            Modal::SelectModel(dialog) => dialog.handle_key(key),
            Modal::Detail(detail) => detail.handle_key(key),
            Modal::Search(search) => search.handle_key(key),
            Modal::Help(help) => help.handle_key(key),
        }
    }

    /// Inserts pasted text into the focused text input (the tab group name, the new-session
    /// dialog, the search, or the message composer); ignored when no text input has the focus.
    pub fn paste(&mut self, text: &str) {
        match &mut self.modal {
            Modal::NewSession(dialog) => dialog.paste(text),
            Modal::NewTabGroup(dialog) => dialog.paste(text),
            Modal::RestartSession(dialog) => dialog.paste(text),
            Modal::SelectModel(dialog) => dialog.paste(text),
            Modal::Detail(detail) => {
                if let Some(composer) = detail.composer.as_mut() {
                    composer.paste(text);
                }
            }
            Modal::Search(search) => {
                let Action::Search(text) = search.paste(text) else {
                    return;
                };
                self.search(&text);
            }
            Modal::None
            | Modal::AssignTabGroup(_)
            | Modal::ConfirmHide(_)
            | Modal::ConfirmDeleteTabGroup(_)
            | Modal::Help(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::action::{Action, Effect};
    use crate::tui::app::App;
    use crate::tui::state::{ConfirmHideState, Modal};
    use crate::tui::test_support::{WORKING_ID, sample_sessions};
    use crate::tui::test_support::{act, app, ctrl, key, key_with, open_detail, press, select};
    use crossterm::event::{KeyCode, KeyModifiers};

    #[test]
    fn ctrl_c_quits_from_the_grid() {
        assert_eq!(press(&mut app(), ctrl('c')), [Effect::Quit]);
    }

    #[test]
    fn ctrl_c_quits_even_with_a_dialog_open() {
        let mut app = app();
        app.modal = Modal::ConfirmHide(Box::new(ConfirmHideState {
            session: sample_sessions()[1].clone(),
        }));
        assert_eq!(press(&mut app, ctrl('c')), [Effect::Quit]);
    }

    /// Characters typed with `AltGr` or `Option` reach the app as the character itself, at most
    /// with `Shift`: every text input takes them.
    #[test]
    fn text_inputs_take_characters_typed_with_altgr_or_option() {
        const TYPED: &str = "€@[\\]{}|~øÅ";
        let type_into = |app: &mut App| {
            for ch in TYPED.chars() {
                let modifiers = if ch.is_uppercase() {
                    KeyModifiers::SHIFT
                } else {
                    KeyModifiers::NONE
                };
                press(app, key_with(KeyCode::Char(ch), modifiers));
            }
        };

        let mut app = app();
        act(&mut app, Action::OpenNewTabGroup);
        type_into(&mut app);
        assert!(matches!(&app.modal, Modal::NewTabGroup(d) if d.editor.text() == TYPED));

        act(&mut app, Action::OpenNewSession);
        press(&mut app, key(KeyCode::BackTab)); // Prompt
        type_into(&mut app);
        assert!(matches!(&app.modal, Modal::NewSession(d) if d.prompt.text() == TYPED));

        act(&mut app, Action::CloseModal);
        act(&mut app, Action::OpenRestartSession);
        press(&mut app, key(KeyCode::Tab)); // Model
        type_into(&mut app);
        assert!(matches!(&app.modal, Modal::RestartSession(d) if d.custom_model.text() == TYPED));

        act(&mut app, Action::CloseModal);
        act(&mut app, Action::OpenSelectModel);
        type_into(&mut app);
        assert!(matches!(&app.modal, Modal::SelectModel(d) if d.custom_model.text() == TYPED));

        act(&mut app, Action::CloseModal);
        open_detail(&mut app, WORKING_ID);
        act(&mut app, Action::OpenComposer);
        type_into(&mut app);
        let composer = app.modal.detail().unwrap().composer.as_ref().unwrap();
        assert_eq!(composer.editor.text(), TYPED);

        act(&mut app, Action::CloseModal);
        act(&mut app, Action::OpenSearch);
        type_into(&mut app);
        assert!(matches!(&app.modal, Modal::Search(s) if s.editor.text() == TYPED));
    }

    #[test]
    fn open_dialog_blocks_grid_navigation() {
        let mut app = app();
        select(&mut app, 1);
        app.modal = Modal::ConfirmHide(Box::new(ConfirmHideState {
            session: sample_sessions()[1].clone(),
        }));
        press(&mut app, key(KeyCode::Right));
        assert_eq!(app.selection.index(), 1);
        assert!(matches!(app.modal, Modal::ConfirmHide(_)));
    }

    #[test]
    fn paste_without_a_text_input_is_ignored() {
        let mut app = app();
        app.paste("hello");
        assert!(matches!(app.modal, Modal::None));
        open_detail(&mut app, WORKING_ID);
        app.paste("hello");
        assert!(app.modal.detail().unwrap().composer.is_none());
    }
}
