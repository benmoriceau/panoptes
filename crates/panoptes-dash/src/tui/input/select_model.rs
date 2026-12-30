//! Keys of the "select model" dialog.

use crate::tui::action::Action;
use crate::tui::keymap::{EditCommand, ModelActionCommand, SELECT_MODEL, resolve};
use crate::tui::state::{SelectModelField, SelectModelState};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

impl SelectModelState {
    /// Handles a key press inside the select-model dialog.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        if let Some(command) = resolve(SELECT_MODEL, &key) {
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
                SelectModelField::Model => {
                    let mut buf = [0u8; 4];
                    self.custom_model.insert_str(c.encode_utf8(&mut buf));
                    self.error = None;
                }
                SelectModelField::Scope => {
                    if c == ' ' {
                        self.toggle_scope();
                    }
                }
                SelectModelField::Mode => {
                    if c == ' ' {
                        self.mode = self.mode.toggle();
                        self.error = None;
                    }
                }
            }
        }
        None
    }

    /// Inserts pasted text into the custom model input.
    pub fn paste(&mut self, text: &str) {
        if self.focus == SelectModelField::Model {
            self.custom_model.insert_str(text);
            self.error = None;
        }
    }

    fn apply_command(&mut self, command: ModelActionCommand) -> Option<Action> {
        match command {
            ModelActionCommand::Cancel => return Some(Action::CloseModal),
            ModelActionCommand::Submit => return Some(Action::SubmitSelectModel),
            ModelActionCommand::NextField => {
                self.focus = self.focus.next();
                self.error = None;
            }
            ModelActionCommand::PrevField => {
                self.focus = self.focus.prev();
                self.error = None;
            }
            ModelActionCommand::SelectNext => {
                let len = self.models.options().len();
                if len > 0 {
                    self.focus = SelectModelField::Model;
                    self.selected_model = (self.selected_model + 1) % len;
                    self.custom_model.apply(EditCommand::Clear);
                    self.error = None;
                }
            }
            ModelActionCommand::SelectPrev => {
                let len = self.models.options().len();
                if len > 0 {
                    self.focus = SelectModelField::Model;
                    self.selected_model = self.selected_model.checked_sub(1).unwrap_or(len - 1);
                    self.custom_model.apply(EditCommand::Clear);
                    self.error = None;
                }
            }
            ModelActionCommand::Edit(edit) => match self.focus {
                SelectModelField::Model => {
                    if self.custom_model.apply(edit) {
                        self.error = None;
                    }
                }
                SelectModelField::Scope => {
                    if matches!(edit, EditCommand::Left | EditCommand::Right) {
                        self.toggle_scope();
                    }
                }
                SelectModelField::Mode => {
                    if matches!(edit, EditCommand::Left | EditCommand::Right) {
                        self.mode = self.mode.toggle();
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
    use crate::tui::state::ModelApplyMode;
    use crate::tui::state::ModelList;
    use crate::tui::test_support::{ctrl, key, key_with, models, target};
    use rstest::rstest;

    /// The dialog for `sess-1`, on a tab where another session can switch models live and be
    /// restarted too.
    fn dialog() -> SelectModelState {
        let in_tab = ["sess-1", "sess-2"].map(target).to_vec();
        let mut dialog = SelectModelState::new(
            target("sess-1"),
            None,
            "in 'All'".into(),
            in_tab.clone(),
            in_tab,
            ModelApplyMode::Live,
        );
        dialog.models = ModelList::Loaded(models(3));
        dialog
    }

    /// The dialog with `focus` focused and showing an error.
    fn focused(focus: SelectModelField) -> SelectModelState {
        let mut dialog = dialog();
        dialog.focus = focus;
        dialog.error = Some("an error".into());
        dialog
    }

    fn press(dialog: &mut SelectModelState, keys: &[KeyCode]) {
        for code in keys {
            assert_eq!(dialog.handle_key(key(*code)), None, "{code:?}");
        }
    }

    #[test]
    fn enter_asks_to_apply_and_esc_to_close() {
        let mut dialog = dialog();
        assert_eq!(
            dialog.handle_key(key(KeyCode::Enter)),
            Some(Action::SubmitSelectModel)
        );
        assert_eq!(
            dialog.handle_key(key(KeyCode::Esc)),
            Some(Action::CloseModal)
        );
    }

    #[test]
    fn tab_and_shift_tab_cycle_through_the_fields() {
        use SelectModelField::{Mode, Model, Scope};
        let mut dialog = focused(Model);
        for expected in [Scope, Mode, Model] {
            press(&mut dialog, &[KeyCode::Tab]);
            assert_eq!((dialog.focus, &dialog.error), (expected, &None));
        }
        dialog.error = Some("an error".into());
        for expected in [Mode, Scope, Model] {
            press(&mut dialog, &[KeyCode::BackTab]);
            assert_eq!((dialog.focus, &dialog.error), (expected, &None));
        }
    }

    #[rstest]
    #[case::space(KeyCode::Char(' '))]
    #[case::left(KeyCode::Left)]
    #[case::right(KeyCode::Right)]
    fn the_scope_and_mode_fields_toggle(#[case] code: KeyCode) {
        let mut dialog = focused(SelectModelField::Scope);
        press(&mut dialog, &[code]);
        assert_eq!(dialog.targets(), ["sess-1", "sess-2"].map(target));
        assert_eq!(dialog.error, None);
        press(&mut dialog, &[code]);
        assert_eq!(dialog.targets(), [target("sess-1")]);

        let mut dialog = focused(SelectModelField::Mode);
        press(&mut dialog, &[code]);
        assert_eq!(
            (dialog.mode, &dialog.error),
            (ModelApplyMode::Restart, &None)
        );
        press(&mut dialog, &[code]);
        assert_eq!(dialog.mode, ModelApplyMode::Live);
    }

    #[rstest]
    #[case::scope(SelectModelField::Scope)]
    #[case::mode(SelectModelField::Mode)]
    fn other_keys_do_nothing_outside_the_model_field(#[case] focus: SelectModelField) {
        let mut dialog = focused(focus);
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
        let mut dialog = focused(SelectModelField::Mode);
        press(&mut dialog, &[KeyCode::Down]);
        assert_eq!(
            (dialog.focus, &dialog.error),
            (SelectModelField::Model, &None)
        );
        assert_eq!(dialog.chosen_model().as_deref(), Some("demo-model-2"));
        press(&mut dialog, &[KeyCode::Down, KeyCode::Down]);
        assert_eq!(dialog.chosen_model().as_deref(), Some("demo-model-1"));

        dialog.focus = SelectModelField::Scope;
        press(&mut dialog, &[KeyCode::Up]);
        assert_eq!(dialog.focus, SelectModelField::Model);
        assert_eq!(dialog.chosen_model().as_deref(), Some("demo-model-3"));
    }

    #[rstest]
    #[case::loading(ModelList::Loading)]
    #[case::failed(ModelList::Failed)]
    #[case::empty(ModelList::Loaded(Vec::new()))]
    fn arrows_do_nothing_without_models(#[case] models: ModelList) {
        let mut dialog = focused(SelectModelField::Scope);
        dialog.models = models;
        let before = dialog.clone();
        press(&mut dialog, &[KeyCode::Down, KeyCode::Up]);
        assert_eq!(dialog, before);
        assert_eq!(dialog.chosen_model(), None);
    }

    #[test]
    fn a_typed_model_wins_until_an_arrow_clears_it() {
        let mut dialog = focused(SelectModelField::Model);
        press(
            &mut dialog,
            &"opux".chars().map(KeyCode::Char).collect::<Vec<_>>(),
        );
        press(&mut dialog, &[KeyCode::Backspace, KeyCode::Char('s')]);
        assert_eq!(dialog.chosen_model().as_deref(), Some("opus"));
        assert_eq!(dialog.error, None);

        press(&mut dialog, &[KeyCode::Up]);
        assert_eq!(dialog.custom_model.text(), "");
        assert_eq!(dialog.chosen_model().as_deref(), Some("demo-model-3"));
    }

    #[test]
    fn pasting_and_editing_clear_the_error() {
        let mut dialog = focused(SelectModelField::Model);
        dialog.paste("opus");
        assert_eq!((dialog.custom_model.text(), &dialog.error), ("opus", &None));

        dialog.error = Some("an error".into());
        assert_eq!(dialog.handle_key(ctrl('u')), None);
        assert_eq!((dialog.custom_model.text(), &dialog.error), ("", &None));
    }

    #[test]
    fn unbound_keys_with_a_modifier_type_nothing() {
        let mut dialog = focused(SelectModelField::Model);
        for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
            dialog.handle_key(key_with(KeyCode::Char('x'), modifiers));
        }
        assert_eq!(dialog.custom_model.text(), "");
        assert!(dialog.error.is_some());
    }
}
