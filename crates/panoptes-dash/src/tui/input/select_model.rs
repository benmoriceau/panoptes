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
                    self.picker.insert(c.encode_utf8(&mut buf));
                    self.error = None;
                }
                SelectModelField::Effort => {
                    if c == ' ' {
                        self.step_effort(true);
                        self.error = None;
                    }
                }
                SelectModelField::Scope => {
                    if c == ' ' && self.tab_session_count > 1 {
                        self.scope = self.scope.toggle();
                        self.error = None;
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
            self.picker.insert(text);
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
            ModelActionCommand::SelectNext | ModelActionCommand::SelectPrev => {
                if self.picker.row_count() > 0 {
                    self.focus = SelectModelField::Model;
                    self.picker
                        .move_row(command == ModelActionCommand::SelectNext);
                    self.error = None;
                }
            }
            ModelActionCommand::Edit(edit) => match self.focus {
                SelectModelField::Model => {
                    if self.picker.edit(edit) {
                        self.error = None;
                    }
                }
                SelectModelField::Effort => {
                    if matches!(edit, EditCommand::Left | EditCommand::Right) {
                        self.step_effort(edit == EditCommand::Right);
                        self.error = None;
                    }
                }
                SelectModelField::Scope => {
                    if matches!(edit, EditCommand::Left | EditCommand::Right)
                        && self.tab_session_count > 1
                    {
                        self.scope = self.scope.toggle();
                        self.error = None;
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
