//! Starting a session from its dialog, and where a session is launched: its folder, and the
//! Control Plane whose terminal it shares.

use crate::control_plane::worker_registration_prompt;
use crate::tui::action::Effect;
use crate::tui::app::App;
use crate::tui::state::{
    ActiveTab, Modal, NOTICE_MS, NewSessionState, PendingAttachment, find_session,
};
use panoptes_dash_core::terminal::sanitize_message;
use panoptes_dash_protocol::{SessionEndpoint, StartSessionParams};

impl App {
    /// Default working directory for launching a new session: the selected session's cwd, or
    /// the directory the dashboard was launched from.
    pub(super) fn default_launch_cwd(&self) -> Option<String> {
        self.selected_session()
            .and_then(|s| s.cwd)
            .or_else(|| self.info.default_cwd.clone())
    }

    /// Opens the "start new session" dialog, pre-filling the folder from the selected session
    /// or the dashboard's launch directory, and capturing the active group tab (and its control
    /// plane, if any).
    pub(super) fn open_new_session(&mut self) {
        let providers = self.launchable_providers();
        if providers.is_empty() {
            self.warn(
                "No registered provider supports starting sessions",
                NOTICE_MS,
            );
            return;
        }
        let default_cwd = self.default_launch_cwd();
        let target_group = match &self.active_tab {
            ActiveTab::TabGroup(name) => Some(name.clone()),
            ActiveTab::All | ActiveTab::Ungrouped => None,
        };
        let control_plane = target_group
            .as_deref()
            .and_then(|group| self.tab_groups.control_plane_for(group).cloned());
        self.modal = Modal::NewSession(NewSessionState::new(
            providers,
            default_cwd.as_deref(),
            target_group,
            control_plane,
        ));
    }

    /// Validates the "start new session" dialog and emits [`Effect::StartSession`].
    pub(super) fn submit_new_session(&mut self) -> Vec<Effect> {
        let Modal::NewSession(dialog) = &mut self.modal else {
            return Vec::new();
        };
        let Some(provider) = dialog.provider().cloned() else {
            dialog.error = Some("No provider selected".into());
            return Vec::new();
        };
        let cwd = match dialog.cwd.text().trim() {
            "" => None,
            dir if dir.chars().any(char::is_control) => {
                dialog.error = Some("Folder must not contain control characters".into());
                return Vec::new();
            }
            dir => Some(dir.to_string()),
        };
        let live_control_plane = dialog
            .target_group
            .as_deref()
            .and_then(|group| self.tab_groups.control_plane_for(group).cloned());
        let raw_user_prompt = dialog.prompt.text();
        let combined_prompt = match (&dialog.target_group, &live_control_plane) {
            (Some(group), Some(cp)) => {
                Some(worker_registration_prompt(group, cp, Some(raw_user_prompt)))
            }
            _ => {
                if raw_user_prompt.trim().is_empty() {
                    None
                } else {
                    Some(raw_user_prompt.to_string())
                }
            }
        };
        let prompt = match combined_prompt {
            None => None,
            Some(raw) => match sanitize_message(&raw) {
                Ok(clean) => Some(clean.into_string()),
                Err(err) => {
                    dialog.error = Some(err.to_string());
                    return Vec::new();
                }
            },
        };
        let target_group = dialog.target_group.take();
        let display_name = provider.display_name;
        let agent_id = provider.agent_id;
        let co_locate_with = target_group
            .as_deref()
            .and_then(|group| self.open_control_plane_for_group(group, None));
        let ticket = self.take_launch_ticket();
        let known = self
            .state
            .sessions
            .iter()
            .filter(|s| s.agent_id == agent_id)
            .map(|s| s.session_id.clone())
            .collect();
        self.pending_attachments.push(PendingAttachment {
            ticket,
            agent_id: agent_id.clone(),
            group: target_group,
            cwd: cwd.clone().or_else(|| self.info.default_cwd.clone()),
            known,
            created_ms: self.now_ms,
            is_control_plane: false,
        });
        self.modal = Modal::None;
        self.inform(format!("Starting {display_name} session…"), NOTICE_MS);
        vec![Effect::StartSession {
            ticket,
            agent_id,
            display_name,
            params: StartSessionParams {
                cwd,
                prompt,
                model: None,
            },
            co_locate_with,
        }]
    }

    /// Returns the active, open Control Plane endpoint for `group` (if any), excluding
    /// `exclude` so a Control Plane session never co-locates with itself.
    fn open_control_plane_for_group(
        &self,
        group: &str,
        exclude: Option<&SessionEndpoint>,
    ) -> Option<SessionEndpoint> {
        let cp = self.tab_groups.control_plane_for(group)?;
        if exclude == Some(cp) {
            return None;
        }
        let session = find_session(&self.state, cp)?;
        session.status.is_open().then(|| cp.clone())
    }

    /// Returns the active, open Control Plane endpoint for the tab group containing
    /// `endpoint`, excluding `endpoint` itself.
    pub(super) fn co_location_target_for_session(
        &self,
        endpoint: &SessionEndpoint,
    ) -> Option<SessionEndpoint> {
        let group = self
            .tab_groups
            .group_for(&endpoint.agent_id, &endpoint.session_id)?;
        self.open_control_plane_for_group(group, Some(endpoint))
    }
}
