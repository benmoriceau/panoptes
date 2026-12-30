//! Applying what happened outside the user's keys: dashboard updates, the animation tick, and
//! the results of effects.

use super::App;
use crate::tui::action::Effect;
use crate::tui::state::{
    ComposerState, LoadAnswer, LoadTicket, Modal, ModelList, NOTICE_LONG_MS, NOTICE_MS, failures,
    find_session,
};
use panoptes_dash_core::conversation::Conversation;
use panoptes_dash_protocol::{
    DashboardState, ModelOption, RestartSessionResult, ResumeSessionResult, SessionEndpoint,
    SetModelResult, StartSessionResult,
};
use std::time::Duration;

/// When the transcript is reloaded once more after a message was delivered, to pick up the
/// session's reaction (the dashboard's own updates reload it too).
pub const RELOAD_AFTER_SEND: Duration = Duration::from_secs(1);

impl App {
    /// A new dashboard state: attaches any newly discovered sessions for pending group
    /// launches, keeps the selection on its session and an open dialog's whole-tab targets up to
    /// date, and reloads the open conversation (one reload at a time).
    pub(super) fn on_state(&mut self, mut state: DashboardState) -> Vec<Effect> {
        self.session_titles.apply_to_sessions(&mut state.sessions);
        // A provider error is shown while it lasts; one that was over at once can be read later.
        for error in failures(&self.state.errors) {
            if !state.errors.contains(error) {
                self.error_log.push(error.clone(), self.now_ms);
            }
        }
        self.state = state;
        self.ensure_valid_active_tab();
        let discovered = self.pending_attachments.apply_discovered(
            &self.state.sessions,
            &mut self.tab_groups,
            &mut self.app_created_sessions,
            self.now_ms,
        );
        self.sync_selection();
        self.refresh_dialog_targets();
        let mut effects = Vec::new();
        if discovered.assigned_any {
            effects.push(self.save_tab_groups());
        }
        if let Some(dir) = self.group_summaries.persist_dir() {
            effects.push(Effect::ReloadGroupSummaries(dir.to_path_buf()));
        }
        if let Some(path) = self.session_titles.persist_path() {
            effects.push(Effect::ReloadSessionTitles(path.to_path_buf()));
        }
        let Some(detail) = self.modal.detail_mut() else {
            return effects;
        };
        if let Some(live) = find_session(&self.state, &detail.target) {
            detail.last_seen = live.clone();
        }
        if let Some(load) = self.load_conversation(Duration::ZERO, true) {
            effects.push(load);
        }
        effects
    }

    /// Animation tick: next spinner frame, expired notice dropped.
    pub(super) fn on_tick(&mut self) {
        self.advance_spinner();
        if self
            .notice
            .as_ref()
            .is_some_and(|n| !n.is_active(self.now_ms))
        {
            self.notice = None;
        }
    }

    pub(super) fn on_switch_done(&mut self, label: &str, result: Result<String, String>) {
        match result {
            Ok(description) => {
                self.inform(format!("Switched to {label} ({description})"), NOTICE_MS);
            }
            Err(err) => self.fail(format!("Switch failed: {err}")),
        }
    }

    pub(super) fn on_session_resumed(
        &mut self,
        label: &str,
        result: Result<ResumeSessionResult, String>,
    ) {
        match result {
            Ok(resumed) => {
                let via = resumed
                    .launch
                    .as_deref()
                    .map(|l| format!(" ({l})"))
                    .unwrap_or_default();
                self.inform(format!("Resumed {label}{via}"), NOTICE_LONG_MS);
            }
            Err(err) => self.fail(format!("Resume failed: {err}")),
        }
    }

    pub(super) fn on_session_restarted(
        &mut self,
        label: &str,
        result: Result<RestartSessionResult, String>,
    ) {
        match result {
            Ok(restarted) => {
                let via = restarted
                    .launch
                    .as_deref()
                    .map(|l| format!(" ({l})"))
                    .unwrap_or_default();
                self.inform(format!("Restarted {label}{via}"), NOTICE_LONG_MS);
            }
            Err(err) => self.fail(format!("Restart failed ({label}): {err}")),
        }
    }

    pub(super) fn on_models_loaded(
        &mut self,
        agent_id: &str,
        result: Result<Vec<ModelOption>, String>,
    ) {
        let (models, error) = match result {
            Ok(models) => (ModelList::Loaded(models), None),
            Err(err) => (ModelList::Failed, Some(err)),
        };
        match &mut self.modal {
            Modal::RestartSession(dialog) if dialog.agent_id == agent_id => {
                dialog.models = models;
                let max_row = dialog.model_row_count().saturating_sub(1);
                dialog.selected_model = dialog.selected_model.min(max_row);
            }
            Modal::SelectModel(dialog) if dialog.agent_id == agent_id => {
                dialog.selected_model = dialog
                    .current_model
                    .as_deref()
                    .and_then(|current| {
                        let is_current = |m: &ModelOption| m.id.eq_ignore_ascii_case(current);
                        models.options().iter().position(is_current)
                    })
                    .unwrap_or(0);
                dialog.models = models;
            }
            // The dialog that asked for them is closed.
            _ => return,
        }
        if let Some(err) = error {
            self.fail(format!("Cannot load the models: {err}"));
        }
    }

    pub(super) fn on_model_set(
        &mut self,
        label: &str,
        model: &str,
        result: Result<SetModelResult, String>,
    ) {
        match result {
            Ok(set) => {
                let via = set
                    .detail
                    .as_deref()
                    .map(|d| format!(" ({d})"))
                    .unwrap_or_default();
                self.inform(format!("Switched {label} to {model}{via}"), NOTICE_LONG_MS);
            }
            Err(err) => self.fail(format!("Model switch failed ({label}): {err}")),
        }
    }

    pub(super) fn on_dismiss_done(&mut self, label: &str, result: Result<(), String>) {
        match result {
            Ok(()) => self.inform(format!("{label} is hidden for this run"), NOTICE_MS),
            Err(err) => self.fail(format!("Could not hide the session: {err}")),
        }
    }

    /// Shows a loaded conversation if it is the newest answer for the open detail view, then
    /// starts the reload queued meanwhile, if any.
    pub(super) fn on_conversation_loaded(
        &mut self,
        target: &SessionEndpoint,
        ticket: LoadTicket,
        result: Result<Conversation, String>,
    ) -> Vec<Effect> {
        let Some(detail) = self.modal.detail_mut() else {
            return Vec::new();
        };
        if detail.target != *target {
            return Vec::new();
        }
        if detail.loads.answered(ticket) == LoadAnswer::Apply {
            match result {
                Ok(conversation) => detail.set_conversation(conversation),
                Err(err) => detail.set_error(err),
            }
        }
        if detail.loads.take_queued() {
            return self
                .load_conversation(Duration::ZERO, false)
                .into_iter()
                .collect();
        }
        Vec::new()
    }

    /// Reports a delivery. After a success the open transcript is reloaded now and once more
    /// shortly after; after a failure the message goes back into the composer.
    pub(super) fn on_message_sent(
        &mut self,
        target: &SessionEndpoint,
        label: &str,
        result: Result<Option<String>, String>,
    ) -> Vec<Effect> {
        let on_target = self
            .modal
            .detail()
            .is_some_and(|detail| detail.target == *target);
        match result {
            Ok(delivery) => {
                let via = delivery.map(|d| format!(" ({d})")).unwrap_or_default();
                self.inform(format!("Sent message to {label}{via}"), NOTICE_LONG_MS);
                let Some(detail) = self.modal.detail_mut().filter(|_| on_target) else {
                    return Vec::new();
                };
                detail.unsent = None;
                [Duration::ZERO, RELOAD_AFTER_SEND]
                    .into_iter()
                    .filter_map(|delay| self.load_conversation(delay, false))
                    .collect()
            }
            Err(err) => {
                if on_target
                    && let Some(detail) = self.modal.detail_mut()
                    && detail.composer.is_none()
                    && let Some(draft) = detail.unsent.take()
                {
                    detail.composer = Some(ComposerState::with_draft(&draft, Some(err.clone())));
                }
                self.fail(format!("Send failed: {err}"));
                Vec::new()
            }
        }
    }

    pub(super) fn on_tab_groups_saved(&mut self, result: Result<(), String>) {
        if let Err(err) = result {
            self.fail(format!("Could not save tab groups: {err}"));
        }
    }

    pub(super) fn on_session_started(
        &mut self,
        ticket: u64,
        agent_id: &str,
        display_name: &str,
        result: Result<StartSessionResult, String>,
    ) -> Vec<Effect> {
        match result {
            Ok(started) => {
                let via = started
                    .launch
                    .as_deref()
                    .map(|l| format!(" ({l})"))
                    .unwrap_or_default();
                self.inform(
                    format!("Started {display_name} session{via}"),
                    NOTICE_LONG_MS,
                );
                if let Some(session_id) = started.session_id {
                    let endpoint = SessionEndpoint {
                        agent_id: agent_id.to_string(),
                        session_id: session_id.clone(),
                    };
                    self.app_created_sessions.insert(endpoint.clone());
                    let pending = self.pending_attachments.take_by_ticket(ticket);
                    let assigned = pending
                        .and_then(|p| p.group.map(|g| (g, p.is_control_plane)))
                        .is_some_and(|(group, is_control_plane)| {
                            self.tab_groups.contains_group(&group)
                                && self.tab_groups.group_for(agent_id, &session_id).is_none()
                                && if is_control_plane {
                                    self.tab_groups
                                        .set_control_plane(&group, Some(endpoint))
                                        .is_ok()
                                } else {
                                    self.tab_groups
                                        .assign_session(agent_id, &session_id, Some(&group))
                                        .is_ok()
                                }
                        });
                    self.sync_selection();
                    self.refresh_dialog_targets();
                    if assigned {
                        return vec![self.save_tab_groups()];
                    }
                }
                Vec::new()
            }
            Err(err) => {
                self.pending_attachments.take_by_ticket(ticket);
                self.fail(format!("Start session failed: {err}"));
                Vec::new()
            }
        }
    }

    /// Starts a load of the open conversation after `delay`. With `coalesce`, a load is not
    /// started while others are in flight; one is queued instead.
    pub(super) fn load_conversation(&mut self, delay: Duration, coalesce: bool) -> Option<Effect> {
        let detail = self.modal.detail_mut()?;
        if coalesce && !detail.loads.may_start() {
            return None;
        }
        detail.loads.started();
        let target = detail.target.clone();
        Some(Effect::LoadConversation {
            target,
            ticket: self.take_ticket(),
            delay,
        })
    }
}
