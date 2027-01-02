//! Key and paste handling. Each interactive component owns
//! `handle_key(&mut self, KeyEvent) -> Option<Action>`: it resolves the key against its
//! [`keymap`](super::keymap) table, applies purely local changes itself (editing text, moving
//! a highlight, scrolling), and returns an [`Action`] for anything the app must decide.

mod assign_tab_group;
mod blueprint_file;
mod composer;
mod confirm_delete;
mod confirm_delete_tab_group;
mod dashboard;
mod detail;
mod factory_input;
mod factory_modal;
mod factory_model;
mod new_factory;
mod new_session;
mod new_tab_group;
mod restart_session;
mod select_model;

use super::action::Action;
use super::app::App;
use super::keymap::{GLOBAL, resolve};
use super::state::{Modal, TextArea, factory_rows};
use crossterm::event::KeyEvent;

/// Pastes `text` into `editor`. Reports dropped characters in `error` when the limit is
/// exceeded; otherwise clears `error` when anything was inserted.
pub(super) fn paste_into(
    editor: &mut TextArea,
    error: &mut Option<String>,
    field_label: &str,
    text: &str,
) {
    let outcome = editor.insert_str_checked(text);
    if outcome.dropped > 0 {
        let limit = editor.max_chars();
        let verb = if outcome.dropped == 1 { "was" } else { "were" };
        *error = Some(format!(
            "{field_label} is limited to {limit} characters: {} {verb} not pasted",
            outcome.dropped
        ));
    } else if outcome.inserted > 0 {
        *error = None;
    }
}

impl App {
    /// Routes a key to the focused component: `Ctrl+C` quits from anywhere; otherwise the
    /// open dialog or detail view gets it, or else the tile grid.
    pub fn key_action(&mut self, key: KeyEvent) -> Option<Action> {
        if resolve(GLOBAL, &key).is_some() {
            return Some(Action::Quit);
        }
        match &mut self.modal {
            Modal::None => {
                if self.factory_input.focused && self.active_factory_name().is_some() {
                    self.factory_input.handle_key(key)
                } else {
                    dashboard::handle_key(key)
                }
            }
            Modal::NewSession(dialog) => dialog.handle_key(key),
            Modal::NewTabGroup(dialog) => dialog.handle_key(key),
            Modal::AssignTabGroup(picker) => picker.handle_key(key),
            Modal::ConfirmDelete(confirm) => confirm.handle_key(key),
            Modal::ConfirmDeleteTabGroup(confirm) => confirm.handle_key(key),
            Modal::RestartSession(dialog) => dialog.handle_key(key),
            Modal::SelectModel(dialog) => dialog.handle_key(key),
            Modal::Factory(modal) => {
                let rows = factory_rows(&self.factories, &self.tab_groups);
                modal.handle_key(key, &rows, self.info.default_cwd.as_deref())
            }
            Modal::Detail(detail) => detail.handle_key(key),
        }
    }

    /// Inserts pasted text into the focused text input (the tab group name, the new-session
    /// dialog, factory editor, manager input bar, or the message composer); ignored when no text
    /// input has the focus.
    pub fn paste(&mut self, text: &str) {
        match &mut self.modal {
            Modal::None => {
                if self.factory_input.focused && self.active_factory_name().is_some() {
                    self.factory_input.paste(text);
                }
            }
            Modal::NewSession(dialog) => dialog.paste(text),
            Modal::NewTabGroup(dialog) => dialog.paste(text),
            Modal::RestartSession(dialog) => dialog.paste(text),
            Modal::SelectModel(dialog) => dialog.paste(text),
            Modal::Factory(modal) => modal.paste(text),
            Modal::Detail(detail) => {
                if let Some(composer) = detail.composer.as_mut() {
                    composer.paste(text);
                }
            }
            Modal::AssignTabGroup(_)
            | Modal::ConfirmDelete(_)
            | Modal::ConfirmDeleteTabGroup(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::action::Effect;
    use crate::tui::state::{ConfirmDeleteState, Modal};
    use crate::tui::test_support::{WORKING_ID, sample_sessions};
    use crate::tui::test_support::{app, ctrl, key, open_detail, press, select};
    use crossterm::event::KeyCode;

    #[test]
    fn ctrl_c_quits_from_the_grid() {
        assert_eq!(press(&mut app(), ctrl('c')), [Effect::Quit]);
    }

    #[test]
    fn ctrl_c_quits_even_with_a_dialog_open() {
        let mut app = app();
        app.modal = Modal::ConfirmDelete(Box::new(ConfirmDeleteState {
            session: sample_sessions()[1].clone(),
        }));
        assert_eq!(press(&mut app, ctrl('c')), [Effect::Quit]);
    }

    #[test]
    fn open_dialog_blocks_grid_navigation() {
        let mut app = app();
        select(&mut app, 1);
        app.modal = Modal::ConfirmDelete(Box::new(ConfirmDeleteState {
            session: sample_sessions()[1].clone(),
        }));
        press(&mut app, key(KeyCode::Right));
        assert_eq!(app.selection.index(), 1);
        assert!(matches!(app.modal, Modal::ConfirmDelete(_)));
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
