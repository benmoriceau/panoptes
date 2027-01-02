//! Keys and paste of the "new tab group" dialog.

use super::paste_into;
use crate::tui::action::Action;
use crate::tui::keymap::{EditCommand, NEW_TAB_GROUP, NewTabGroupCommand, resolve, typed_char};
use crate::tui::state::{NewTabGroupField, NewTabGroupState};
use crossterm::event::KeyEvent;

impl NewTabGroupState {
    /// Edits the name or control-plane options locally; asks the app to create the tab group or
    /// close the dialog.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Action> {
        match resolve(NEW_TAB_GROUP, &key) {
            Some(NewTabGroupCommand::Create) => return Some(Action::SubmitNewTabGroup),
            Some(NewTabGroupCommand::Cancel) => return Some(Action::CloseModal),
            Some(NewTabGroupCommand::NextField) => self.next_field(),
            Some(NewTabGroupCommand::PrevField) => self.prev_field(),
            Some(NewTabGroupCommand::Edit(command)) => match self.focus {
                NewTabGroupField::Name => {
                    if self.editor.apply(command) {
                        self.error = None;
                    }
                }
                NewTabGroupField::ControlPlane => {
                    if matches!(command, EditCommand::Left | EditCommand::Right) {
                        self.toggle_control_plane();
                    }
                }
                NewTabGroupField::Agent => match command {
                    EditCommand::Left => self.step_provider(false),
                    EditCommand::Right => self.step_provider(true),
                    _ => {}
                },
                NewTabGroupField::Directory => {
                    if self.cwd.apply(command) {
                        self.error = None;
                    }
                }
            },
            None => {
                if let Some(ch) = typed_char(&key) {
                    match self.focus {
                        NewTabGroupField::Name | NewTabGroupField::Directory => {
                            let mut buf = [0u8; 4];
                            self.insert(ch.encode_utf8(&mut buf));
                        }
                        NewTabGroupField::ControlPlane => {
                            if matches!(ch, ' ' | 'x' | 'X' | 'h' | 'l') {
                                self.toggle_control_plane();
                            }
                        }
                        NewTabGroupField::Agent => match ch {
                            'h' => self.step_provider(false),
                            'l' | ' ' => self.step_provider(true),
                            '1'..='9' => {
                                if let Some(d) = ch.to_digit(10) {
                                    self.select_provider_number(usize::try_from(d).unwrap_or(0));
                                }
                            }
                            _ => {}
                        },
                    }
                }
            }
        }
        None
    }

    /// Inserts pasted text into the focused text field, without control characters (newlines
    /// included), reporting how many characters were dropped if the length limit was exceeded.
    /// Ignored while a toggle or provider selector has focus.
    pub fn paste(&mut self, text: &str) {
        match self.focus {
            NewTabGroupField::Name => paste_into(&mut self.editor, &mut self.error, "Name", text),
            NewTabGroupField::Directory => {
                paste_into(&mut self.cwd, &mut self.error, "Folder", text)
            }
            NewTabGroupField::ControlPlane | NewTabGroupField::Agent => {}
        }
    }

    fn insert(&mut self, text: &str) {
        let editor = match self.focus {
            NewTabGroupField::Name => &mut self.editor,
            NewTabGroupField::Directory => &mut self.cwd,
            NewTabGroupField::ControlPlane | NewTabGroupField::Agent => return,
        };
        if editor.insert_str(text) > 0 {
            self.error = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;
    use crate::tui::action::Action;
    use crate::tui::state::{NewTabGroupField, NewTabGroupState};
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

    fn type_into(dialog: &mut NewTabGroupState, text: &str) {
        for ch in text.chars() {
            assert_eq!(dialog.handle_key(key(KeyCode::Char(ch))), None);
        }
    }

    #[test]
    fn enter_asks_to_create_and_esc_to_close() {
        let mut dialog = NewTabGroupState::new(None, providers(), None);
        assert_eq!(
            dialog.handle_key(key(KeyCode::Enter)),
            Some(Action::SubmitNewTabGroup)
        );
        assert_eq!(
            dialog.handle_key(key(KeyCode::Esc)),
            Some(Action::CloseModal)
        );
    }

    #[test]
    fn cursor_editing_keys() {
        let mut dialog = NewTabGroupState::new(None, providers(), None);
        type_into(&mut dialog, "Old");
        dialog.handle_key(ctrl('u'));
        type_into(&mut dialog, "APIs");
        for code in [KeyCode::Left, KeyCode::Backspace] {
            dialog.handle_key(key(code));
        }
        type_into(&mut dialog, "I");
        dialog.handle_key(key(KeyCode::End));
        type_into(&mut dialog, "!");
        for code in [KeyCode::Backspace, KeyCode::Home, KeyCode::Delete] {
            dialog.handle_key(key(code));
        }
        type_into(&mut dialog, "A");
        assert_eq!(dialog.editor.text(), "APIs");
    }

    #[test]
    fn editing_clears_the_error() {
        let mut dialog = NewTabGroupState::new(None, providers(), None);
        dialog.error = Some("Group name cannot be empty".into());
        type_into(&mut dialog, "x");
        assert_eq!(dialog.error, None);
    }

    #[test]
    fn name_length_is_limited() {
        let mut dialog = NewTabGroupState::new(None, providers(), None);
        type_into(&mut dialog, &"x".repeat(40));
        assert_eq!(dialog.editor.char_count(), MAX_TAB_GROUP_NAME_CHARS);
    }

    #[test]
    fn paste_drops_control_characters() {
        let mut dialog = NewTabGroupState::new(None, providers(), None);
        dialog.paste("Core\tTeam\n");
        assert_eq!(dialog.editor.text(), "CoreTeam");
        assert_eq!(dialog.error, None);
    }

    #[test]
    fn paste_reports_dropped_characters_over_and_at_limit() {
        let mut dialog = NewTabGroupState::new(None, providers(), None);
        // Exact limit: no error.
        dialog.paste(&"a".repeat(MAX_TAB_GROUP_NAME_CHARS));
        assert_eq!(dialog.editor.char_count(), MAX_TAB_GROUP_NAME_CHARS);
        assert_eq!(dialog.error, None);

        // Typing at the limit sets no error.
        type_into(&mut dialog, "x");
        assert_eq!(dialog.error, None);

        // Pasting into a full field sets the error.
        dialog.paste("more");
        assert_eq!(
            dialog.error.as_deref(),
            Some("Name is limited to 32 characters: 4 were not pasted")
        );

        // Over-limit paste from empty keeps the error instead of clearing it.
        let mut d2 = NewTabGroupState::new(None, providers(), None);
        d2.paste(&"b".repeat(MAX_TAB_GROUP_NAME_CHARS + 7));
        assert_eq!(d2.editor.char_count(), MAX_TAB_GROUP_NAME_CHARS);
        assert_eq!(
            d2.error.as_deref(),
            Some("Name is limited to 32 characters: 7 were not pasted")
        );
    }

    #[test]
    fn control_plane_toggle_reveals_agent_and_directory_fields() {
        let mut dialog = NewTabGroupState::new(None, providers(), Some("/tmp/repo"));
        assert_eq!(dialog.focus, NewTabGroupField::Name);
        assert!(!dialog.start_control_plane);

        // When disabled, Tab cycles Name <-> ControlPlane only.
        dialog.handle_key(key(KeyCode::Tab));
        assert_eq!(dialog.focus, NewTabGroupField::ControlPlane);
        dialog.handle_key(key(KeyCode::Tab));
        assert_eq!(dialog.focus, NewTabGroupField::Name);

        // Enable control plane with Space.
        dialog.handle_key(key(KeyCode::Tab));
        dialog.handle_key(key(KeyCode::Char(' ')));
        assert!(dialog.start_control_plane);

        // Now Tab steps through Agent and Directory.
        dialog.handle_key(key(KeyCode::Tab));
        assert_eq!(dialog.focus, NewTabGroupField::Agent);
        dialog.handle_key(key(KeyCode::Right));
        assert_eq!(dialog.selected_provider, 1);
        dialog.handle_key(key(KeyCode::Char('1')));
        assert_eq!(dialog.selected_provider, 0);

        dialog.handle_key(key(KeyCode::Tab));
        assert_eq!(dialog.focus, NewTabGroupField::Directory);
        dialog.handle_key(ctrl('u'));
        dialog.paste("/tmp/other");
        assert_eq!(dialog.cwd.text(), "/tmp/other");

        dialog.handle_key(key(KeyCode::Tab));
        assert_eq!(dialog.focus, NewTabGroupField::Name);
    }

    #[test]
    fn toggling_control_plane_without_providers_shows_error() {
        let mut dialog = NewTabGroupState::new(None, Vec::new(), None);
        dialog.handle_key(key(KeyCode::Tab));
        dialog.handle_key(key(KeyCode::Char(' ')));
        assert!(!dialog.start_control_plane);
        assert!(
            dialog
                .error
                .as_deref()
                .is_some_and(|e| e.contains("No registered provider"))
        );
    }
}
