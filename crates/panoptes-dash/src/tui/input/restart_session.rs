//! Keys of the "restart session(s)" dialog.

use crate::tui::action::Action;
use crate::tui::keymap::{EditCommand, ModelActionCommand, RESTART_SESSION, resolve};
use crate::tui::state::{RestartField, RestartSessionState};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

impl RestartSessionState {
    /// Handles a key press inside the restart dialog.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        if let Some(command) = resolve(RESTART_SESSION, &key) {
            return self.apply_command(command);
        }
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return None;
        }
        if let KeyCode::Char(c) = key.code {
            match self.focus {
                RestartField::Scope => {
                    if c == ' ' {
                        self.toggle_scope();
                    }
                }
                RestartField::Model => {
                    let mut buf = [0u8; 4];
                    self.custom_model.insert_str(c.encode_utf8(&mut buf));
                    self.error = None;
                }
            }
        }
        None
    }

    /// Inserts pasted text into the optional custom model input.
    pub fn paste(&mut self, text: &str) {
        if self.focus == RestartField::Model {
            self.custom_model.insert_str(text);
            self.error = None;
        }
    }

    fn apply_command(&mut self, command: ModelActionCommand) -> Option<Action> {
        match command {
            ModelActionCommand::Cancel => return Some(Action::CloseModal),
            ModelActionCommand::Submit => return Some(Action::SubmitRestartSession),
            ModelActionCommand::NextField | ModelActionCommand::PrevField => {
                self.focus = self.focus.next();
                self.error = None;
            }
            ModelActionCommand::SelectNext => {
                let count = self.model_row_count();
                if count > 0 {
                    self.focus = RestartField::Model;
                    self.selected_model = (self.selected_model + 1) % count;
                    self.custom_model.apply(EditCommand::Clear);
                    self.error = None;
                }
            }
            ModelActionCommand::SelectPrev => {
                let count = self.model_row_count();
                if count > 0 {
                    self.focus = RestartField::Model;
                    self.selected_model = self.selected_model.checked_sub(1).unwrap_or(count - 1);
                    self.custom_model.apply(EditCommand::Clear);
                    self.error = None;
                }
            }
            ModelActionCommand::Edit(edit) => match self.focus {
                RestartField::Scope => {
                    if matches!(edit, EditCommand::Left | EditCommand::Right) {
                        self.toggle_scope();
                    }
                }
                RestartField::Model => {
                    if self.custom_model.apply(edit) {
                        self.error = None;
                    }
                }
            },
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::ModelList;
    use crate::tui::test_support::{ctrl, key, key_with, models, target};
    use rstest::rstest;

    /// The dialog for `sess-1`, on a tab where another session can be restarted too.
    fn dialog() -> RestartSessionState {
        let in_tab = ["sess-1", "sess-2"].map(target).to_vec();
        let mut dialog = RestartSessionState::new(target("sess-1"), "in 'All'".into(), in_tab);
        dialog.models = ModelList::Loaded(models(2));
        dialog
    }

    /// The dialog with the model field focused and showing an error.
    fn editing() -> RestartSessionState {
        let mut dialog = dialog();
        dialog.focus = RestartField::Model;
        dialog.error = Some("an error".into());
        dialog
    }

    fn press(dialog: &mut RestartSessionState, keys: &[KeyCode]) {
        for code in keys {
            assert_eq!(dialog.handle_key(key(*code)), None, "{code:?}");
        }
    }

    #[test]
    fn enter_asks_to_restart_and_esc_to_close() {
        let mut dialog = dialog();
        assert_eq!(
            dialog.handle_key(key(KeyCode::Enter)),
            Some(Action::SubmitRestartSession)
        );
        assert_eq!(
            dialog.handle_key(key(KeyCode::Esc)),
            Some(Action::CloseModal)
        );
    }

    #[rstest]
    #[case::next(KeyCode::Tab)]
    #[case::previous(KeyCode::BackTab)]
    fn tab_goes_back_and_forth_between_the_two_fields(#[case] code: KeyCode) {
        let mut dialog = dialog();
        dialog.error = Some("an error".into());
        press(&mut dialog, &[code]);
        assert_eq!((dialog.focus, &dialog.error), (RestartField::Model, &None));
        press(&mut dialog, &[code]);
        assert_eq!(dialog.focus, RestartField::Scope);
    }

    #[rstest]
    #[case::space(KeyCode::Char(' '))]
    #[case::left(KeyCode::Left)]
    #[case::right(KeyCode::Right)]
    fn the_scope_field_toggles_the_scope(#[case] code: KeyCode) {
        let mut dialog = dialog();
        press(&mut dialog, &[code]);
        assert_eq!(dialog.targets(), ["sess-1", "sess-2"].map(target));
        press(&mut dialog, &[code]);
        assert_eq!(dialog.targets(), [target("sess-1")]);
    }

    #[test]
    fn other_keys_do_nothing_in_the_scope_field() {
        let mut dialog = dialog();
        let before = dialog.clone();
        press(
            &mut dialog,
            &[
                KeyCode::Char('x'),
                KeyCode::Backspace,
                KeyCode::Home,
                KeyCode::F(5),
            ],
        );
        dialog.paste("opus");
        assert_eq!(dialog, before);
    }

    #[test]
    fn arrows_choose_a_model_from_any_field_and_wrap_around() {
        let mut dialog = dialog();
        dialog.error = Some("an error".into());
        press(&mut dialog, &[KeyCode::Down]);
        assert_eq!((dialog.focus, &dialog.error), (RestartField::Model, &None));
        assert_eq!(dialog.chosen_model().as_deref(), Some("demo-model-1"));
        press(&mut dialog, &[KeyCode::Down, KeyCode::Down]);
        assert_eq!(dialog.chosen_model(), None, "back on \"keep current\"");

        dialog.focus = RestartField::Scope;
        press(&mut dialog, &[KeyCode::Up]);
        assert_eq!(dialog.focus, RestartField::Model);
        assert_eq!(dialog.chosen_model().as_deref(), Some("demo-model-2"));
        press(&mut dialog, &[KeyCode::Up]);
        assert_eq!(dialog.chosen_model().as_deref(), Some("demo-model-1"));
    }

    #[rstest]
    #[case::loading(ModelList::Loading)]
    #[case::failed(ModelList::Failed)]
    fn arrows_keep_the_only_row_without_models(#[case] models: ModelList) {
        let mut dialog = dialog();
        dialog.models = models;
        press(&mut dialog, &[KeyCode::Down, KeyCode::Up]);
        assert_eq!(dialog.selected_model, 0);
        assert_eq!(dialog.chosen_model(), None);
    }

    #[test]
    fn a_typed_model_wins_until_an_arrow_clears_it() {
        let mut dialog = editing();
        press(
            &mut dialog,
            &"opux".chars().map(KeyCode::Char).collect::<Vec<_>>(),
        );
        press(&mut dialog, &[KeyCode::Backspace, KeyCode::Char('s')]);
        assert_eq!(dialog.chosen_model().as_deref(), Some("opus"));
        assert_eq!(dialog.error, None);

        press(&mut dialog, &[KeyCode::Down]);
        assert_eq!(dialog.custom_model.text(), "");
        assert_eq!(dialog.chosen_model().as_deref(), Some("demo-model-1"));
    }

    #[test]
    fn pasting_and_editing_clear_the_error() {
        let mut dialog = editing();
        dialog.paste("opus");
        assert_eq!((dialog.custom_model.text(), &dialog.error), ("opus", &None));

        dialog.error = Some("an error".into());
        assert_eq!(dialog.handle_key(ctrl('u')), None);
        assert_eq!((dialog.custom_model.text(), &dialog.error), ("", &None));
    }

    #[test]
    fn unbound_keys_with_a_modifier_type_nothing() {
        let mut dialog = editing();
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            dialog.handle_key(key_with(KeyCode::Char('x'), modifiers));
        }
        assert_eq!(dialog.custom_model.text(), "");
        assert!(dialog.error.is_some());
    }
}
