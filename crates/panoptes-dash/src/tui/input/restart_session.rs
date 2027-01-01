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
                RestartField::Effort => {
                    if c == ' ' {
                        self.picker.step_effort(true);
                        self.error = None;
                    }
                }
                RestartField::Scope => {
                    if c == ' ' && self.tab_session_count > 1 {
                        self.scope = self.scope.toggle();
                        self.error = None;
                    }
                }
                RestartField::Model => {
                    let mut buf = [0u8; 4];
                    self.picker.insert(c.encode_utf8(&mut buf));
                    self.error = None;
                }
            }
        }
        None
    }

    /// Inserts pasted text into the optional custom model input.
    pub fn paste(&mut self, text: &str) {
        if self.focus == RestartField::Model {
            self.picker.insert(text);
            self.error = None;
        }
    }

    fn apply_command(&mut self, command: ModelActionCommand) -> Option<Action> {
        match command {
            ModelActionCommand::Cancel => return Some(Action::CloseModal),
            ModelActionCommand::Submit => return Some(Action::SubmitRestartSession),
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
                    self.focus = RestartField::Model;
                    self.picker
                        .move_row(command == ModelActionCommand::SelectNext);
                    self.error = None;
                }
            }
            ModelActionCommand::Edit(edit) => match self.focus {
                RestartField::Effort => {
                    if matches!(edit, EditCommand::Left | EditCommand::Right) {
                        self.picker.step_effort(edit == EditCommand::Right);
                        self.error = None;
                    }
                }
                RestartField::Scope => {
                    if matches!(edit, EditCommand::Left | EditCommand::Right)
                        && self.tab_session_count > 1
                    {
                        self.scope = self.scope.toggle();
                        self.error = None;
                    }
                }
                RestartField::Model => {
                    if self.picker.edit(edit) {
                        self.error = None;
                    }
                }
            },
        }
        None
    }
}
