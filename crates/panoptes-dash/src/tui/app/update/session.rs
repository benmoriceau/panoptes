//! Switching to a session's terminal, which resumes a closed session, and hiding a session.

use crate::tui::action::Effect;
use crate::tui::app::App;
use crate::tui::peers::short_peer_label;
use crate::tui::state::{Modal, NOTICE_MS, endpoint_of, find_session, resumes_on_switch};
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot, SessionStatus};

impl App {
    pub(super) fn switch_to_selection(&mut self) -> Vec<Effect> {
        match self.selected_session() {
            Some(session) => self.switch_effect(session),
            None => Vec::new(),
        }
    }

    /// Focuses `endpoint`'s terminal (or resumes it), if the session is still on the dashboard.
    pub(super) fn switch_to(&mut self, endpoint: &SessionEndpoint) -> Vec<Effect> {
        match find_session(&self.state, endpoint).cloned() {
            Some(session) => self.switch_effect(session),
            None => {
                self.fail("Switch failed: session not found");
                Vec::new()
            }
        }
    }

    /// Focuses an open session's terminal; resumes a closed one when its provider can.
    fn switch_effect(&mut self, session: SessionSnapshot) -> Vec<Effect> {
        let label = short_peer_label(&session);
        if resumes_on_switch(&self.state, &session) {
            let target = endpoint_of(&session);
            let co_locate_with = self.co_location_target_for_session(&target);
            self.inform(format!("Resuming {label}…"), NOTICE_MS);
            return vec![Effect::ResumeSession {
                target,
                label,
                co_locate_with,
            }];
        }
        if session.status == SessionStatus::Close {
            self.fail(format!(
                "Switch failed: {label} is closed and {} cannot resume sessions",
                session.agent_display_name
            ));
            return Vec::new();
        }
        self.inform(format!("Switching to {label}…"), NOTICE_MS);
        vec![Effect::SwitchSession {
            session: Box::new(session),
            label,
        }]
    }

    pub(super) fn confirm_hide(&mut self) -> Vec<Effect> {
        let Modal::ConfirmHide(confirm) = &self.modal else {
            return Vec::new();
        };
        let effect = Effect::DismissSession {
            endpoint: endpoint_of(&confirm.session),
            label: short_peer_label(&confirm.session),
        };
        self.modal = Modal::None;
        vec![effect]
    }
}
