//! Keys and paste of the "start new session" dialog.

use crate::tui::action::Action;
use crate::tui::keymap::{EditCommand, NEW_SESSION, NewSessionCommand, resolve, typed_char};
use crate::tui::state::{NewSessionField, NewSessionState};
use crossterm::event::KeyEvent;

impl NewSessionState {
    /// Updates provider selection, field focus or text locally; asks the app to launch the
    /// session or close the dialog.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        match resolve(NEW_SESSION, &key) {
            Some(NewSessionCommand::Submit) => return Some(Action::SubmitNewSession),
            Some(NewSessionCommand::Cancel) => return Some(Action::CloseModal),
            Some(NewSessionCommand::NextField) => self.focus = self.focus.next(),
            Some(NewSessionCommand::PrevField) => self.focus = self.focus.prev(),
            Some(NewSessionCommand::Edit(cmd)) => match self.focus {
                NewSessionField::Agent => match cmd {
                    EditCommand::Left => self.step_provider(false),
                    EditCommand::Right => self.step_provider(true),
                    _ => {}
                },
                NewSessionField::Directory => {
                    if self.cwd.apply(cmd) {
                        self.error = None;
                    }
                }
                NewSessionField::Prompt => {
                    if self.prompt.apply(cmd) {
                        self.error = None;
                    }
                }
            },
            None => {
                if let Some(ch) = typed_char(&key) {
                    match self.focus {
                        NewSessionField::Agent => match ch {
                            'h' => self.step_provider(false),
                            'l' | ' ' => self.step_provider(true),
                            '1'..='9' => {
                                if let Some(d) = ch.to_digit(10) {
                                    self.select_provider_number(usize::try_from(d).unwrap_or(0));
                                }
                            }
                            _ => {}
                        },
                        NewSessionField::Directory | NewSessionField::Prompt => {
                            let mut buf = [0u8; 4];
                            self.insert(ch.encode_utf8(&mut buf));
                        }
                    }
                }
            }
        }
        None
    }

    /// Pastes text into the focused text field; ignored while the Agent selector has focus.
    pub fn paste(&mut self, text: &str) {
        self.insert(text);
    }

    fn insert(&mut self, text: &str) {
        let editor = match self.focus {
            NewSessionField::Agent => return,
            NewSessionField::Directory => &mut self.cwd,
            NewSessionField::Prompt => &mut self.prompt,
        };
        if editor.insert_str(text) > 0 {
            self.error = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::action::Action;
    use crate::tui::state::{NewSessionField, NewSessionState};
    use crate::tui::test_support::{ctrl, key};
    use crossterm::event::KeyCode;
    use panoptes_dash_protocol::{PROTOCOL_VERSION, ProviderManifest};

    fn providers() -> Vec<ProviderManifest> {
        vec![
            ProviderManifest {
                agent_id: "agent-alpha".into(),
                display_name: "Agent Alpha".into(),
                protocol_version: PROTOCOL_VERSION.into(),
                supports_poll: true,
                supports_push: false,
                supports_send_message: true,
                supports_start_session: true,
                supports_resume_session: false,
                supports_restart_session: false,
                supports_model_selection: false,
                supports_set_title: false,
                supports_subagent_block: false,
            },
            ProviderManifest {
                agent_id: "agent-beta".into(),
                display_name: "Agent Beta".into(),
                protocol_version: PROTOCOL_VERSION.into(),
                supports_poll: true,
                supports_push: false,
                supports_send_message: true,
                supports_start_session: true,
                supports_resume_session: false,
                supports_restart_session: false,
                supports_model_selection: false,
                supports_set_title: false,
                supports_subagent_block: false,
            },
        ]
    }

    #[test]
    fn cycles_providers_fields_and_edits_inputs() {
        let mut dialog = NewSessionState::new(providers(), Some("/tmp/init"), None, None);
        assert_eq!(dialog.selected_provider, 0);
        assert_eq!(dialog.focus, NewSessionField::Agent);

        dialog.handle_key(key(KeyCode::Right));
        assert_eq!(dialog.selected_provider, 1);
        dialog.handle_key(key(KeyCode::Char('1')));
        assert_eq!(dialog.selected_provider, 0);
        dialog.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(dialog.selected_provider, 1);

        dialog.handle_key(key(KeyCode::Tab));
        assert_eq!(dialog.focus, NewSessionField::Directory);
        dialog.handle_key(ctrl('u'));
        dialog.paste("/tmp/new");
        assert_eq!(dialog.cwd.text(), "/tmp/new");

        dialog.handle_key(key(KeyCode::Tab));
        assert_eq!(dialog.focus, NewSessionField::Prompt);
        for ch in "Run tests".chars() {
            dialog.handle_key(key(KeyCode::Char(ch)));
        }
        assert_eq!(dialog.prompt.text(), "Run tests");

        assert_eq!(
            dialog.handle_key(key(KeyCode::Enter)),
            Some(Action::SubmitNewSession)
        );
        assert_eq!(
            dialog.handle_key(key(KeyCode::Esc)),
            Some(Action::CloseModal)
        );
    }

    #[test]
    fn paste_is_ignored_on_agent_field() {
        let mut dialog = NewSessionState::new(providers(), Some("/tmp/init"), None, None);
        dialog.paste("ignored");
        assert_eq!(dialog.cwd.text(), "/tmp/init");
        assert_eq!(dialog.prompt.text(), "");
    }
}
