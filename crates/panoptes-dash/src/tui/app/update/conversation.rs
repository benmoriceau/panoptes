//! Opening the detail view on a conversation, and sending a message from its composer.

use crate::tui::action::Effect;
use crate::tui::app::App;
use crate::tui::peers::short_peer_label;
use crate::tui::state::{ComposerState, DetailState, Modal, NOTICE_MS, find_session};
use panoptes_dash_core::error::SendError;
use panoptes_dash_core::terminal::{ensure_sendable, sanitize_message};
use std::time::Duration;

impl App {
    /// Opens the detail view on the selected session tile (or the "start new session" dialog
    /// when the `+` tile is selected and `!compose`), loading the conversation.
    pub(super) fn open_detail_on_selection(&mut self, compose: bool) -> Vec<Effect> {
        if !compose && self.is_new_session_selected() {
            self.open_new_session();
            return Vec::new();
        }
        let Some(session) = self.selected_session() else {
            return Vec::new();
        };
        self.modal = Modal::Detail(Box::new(DetailState::new(&session, self.peek_ticket())));
        let effects = self
            .load_conversation(Duration::ZERO, false)
            .into_iter()
            .collect();
        if compose {
            self.open_composer();
        }
        effects
    }

    /// Opens the composer if the detail view's session can receive messages, otherwise
    /// explains why not.
    pub(super) fn open_composer(&mut self) {
        let Some(detail) = self.modal.detail() else {
            return;
        };
        let check = find_session(&self.state, &detail.target)
            .ok_or(SendError::NotFound)
            .and_then(ensure_sendable);
        match check {
            Ok(()) => {
                if let Some(detail) = self.modal.detail_mut() {
                    detail.composer = Some(ComposerState::default());
                }
            }
            Err(err) => self.fail(format!("Cannot send message: {err}")),
        }
    }

    /// Validates the composer's message and its recipient; on success the composer closes and
    /// the message is sent. A recipient that left the dashboard is an error: the message never
    /// goes to another session.
    pub(super) fn submit_message(&mut self) -> Vec<Effect> {
        let Some(detail) = self.modal.detail_mut() else {
            return Vec::new();
        };
        let Some(composer) = detail.composer.as_mut() else {
            return Vec::new();
        };
        let session = find_session(&self.state, &detail.target);
        let checked = sanitize_message(composer.editor.text()).and_then(|message| {
            let session = session.ok_or(SendError::NotFound)?;
            ensure_sendable(session)?;
            Ok((message, short_peer_label(session)))
        });
        let (message, label) = match checked {
            Ok(checked) => checked,
            Err(err) => {
                composer.error = Some(err.to_string());
                return Vec::new();
            }
        };
        detail.unsent = Some(composer.editor.text().to_string());
        detail.composer = None;
        detail.follow_tail = true;
        let target = detail.target.clone();
        self.inform(format!("Sending message to {label}…"), NOTICE_MS);
        vec![Effect::SendMessage {
            target,
            label,
            message: message.into_string(),
        }]
    }
}
