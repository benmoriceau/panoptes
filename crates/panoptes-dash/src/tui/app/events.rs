//! Applying what happened outside the user's keys: dashboard updates, the animation tick, and
//! the results of effects.

use super::App;
use crate::factories::FactoryStore;
use crate::tab_groups::TabGroupStore;
use crate::tui::action::Effect;
use crate::tui::state::{
    ComposerState, FactoryModalView, LoadAnswer, LoadTicket, Modal, NOTICE_LONG_MS, NOTICE_MS,
    find_session,
};
use panoptes_dash_protocol::{
    DashboardState, ModelOption, RestartSessionResult, ResumeSessionResult, SessionConversation,
    SessionEndpoint, SetModelResult, StartSessionResult,
};
use std::time::Duration;

/// When the transcript is reloaded once more after a message was delivered, to pick up the
/// session's reaction (the dashboard's own updates reload it too).
pub const RELOAD_AFTER_SEND: Duration = Duration::from_secs(1);

impl App {
    /// A new dashboard state: attaches any newly discovered sessions for pending group
    /// launches, keeps the selection on its session, and reloads the open conversation (one
    /// reload at a time).
    pub(super) fn on_state(&mut self, mut state: DashboardState) -> Vec<Effect> {
        // Before panoptes' own titles are applied, as they hide the names of the launches.
        let discovered = self.pending_attachments.apply_discovered(
            &state.sessions,
            &mut self.tab_groups,
            &mut self.app_created_sessions,
            self.now_ms,
        );
        let mut effects = Vec::new();
        let recorded = discovered.record(&mut self.factories, &mut self.session_titles);
        self.session_titles.apply_to_sessions(&mut state.sessions);
        self.factories
            .apply_to_sessions(&mut state.sessions, &self.tab_groups);
        self.state = state;
        self.ensure_valid_active_tab();
        self.sync_selection();
        if discovered.assigned_any {
            effects.push(self.save_tab_groups());
        }
        if recorded.factories {
            effects.push(self.save_factories());
        }
        if recorded.titles {
            effects.push(Effect::SaveSessionTitles(self.session_titles.clone()));
        }
        if let Some(dir) = self.group_summaries.persist_dir() {
            effects.push(Effect::ReloadGroupSummaries(dir.to_path_buf()));
        }
        if let Some(path) = self.session_titles.persist_path() {
            effects.push(Effect::ReloadSessionTitles(path.to_path_buf()));
        }
        if let Some(path) = self.tab_groups.persist_path() {
            effects.push(Effect::ReloadTabGroups(path.to_path_buf()));
        }
        if let Some(path) = self.factories.persist_path() {
            effects.push(Effect::ReloadFactories(path.to_path_buf()));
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
            Err(err) => self.warn(format!("Switch failed: {err}"), NOTICE_MS),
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
            Err(err) => self.warn(format!("Resume failed: {err}"), NOTICE_LONG_MS),
        }
    }

    /// Once `target` runs on a model the user picked, the effort its factory launched it with
    /// must not follow it there. Returns the save this needs, if any.
    fn forget_launched_model(&mut self, target: &SessionEndpoint) -> Vec<Effect> {
        let forgotten = self.factories.forget_model(target);
        forgotten
            .then(|| self.save_factories())
            .into_iter()
            .collect()
    }

    pub(super) fn on_session_restarted(
        &mut self,
        target: &SessionEndpoint,
        label: &str,
        picked: bool,
        result: Result<RestartSessionResult, String>,
    ) -> Vec<Effect> {
        let changed = picked && result.as_ref().is_ok_and(|restarted| restarted.ok);
        match result {
            Ok(restarted) => {
                let via = restarted
                    .launch
                    .as_deref()
                    .map(|l| format!(" ({l})"))
                    .unwrap_or_default();
                self.inform(format!("Restarted {label}{via}"), NOTICE_LONG_MS);
            }
            Err(err) => self.warn(format!("Restart failed ({label}): {err}"), NOTICE_LONG_MS),
        }
        if changed {
            return self.forget_launched_model(target);
        }
        Vec::new()
    }

    pub(super) fn on_models_loaded(
        &mut self,
        agent_id: &str,
        result: Result<Vec<ModelOption>, String>,
    ) {
        let models = result.unwrap_or_default();
        match &mut self.modal {
            Modal::RestartSession(dialog) if dialog.agent_id == agent_id => {
                dialog.picker.set_models(models, None);
            }
            Modal::SelectModel(dialog) if dialog.agent_id == agent_id => {
                dialog
                    .picker
                    .set_models(models, dialog.current_model.as_deref());
            }
            Modal::Factory(modal) => {
                if let FactoryModalView::ModelPicker(dialog) = &mut modal.view {
                    dialog.models_loaded(agent_id, models);
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_model_set(
        &mut self,
        target: &SessionEndpoint,
        label: &str,
        model: &str,
        result: Result<SetModelResult, String>,
    ) -> Vec<Effect> {
        let changed = result.as_ref().is_ok_and(|set| set.ok);
        match result {
            Ok(set) => {
                let via = set
                    .detail
                    .as_deref()
                    .map(|d| format!(" ({d})"))
                    .unwrap_or_default();
                self.inform(format!("Switched {label} to {model}{via}"), NOTICE_LONG_MS);
            }
            Err(err) => self.warn(
                format!("Model switch failed ({label}): {err}"),
                NOTICE_LONG_MS,
            ),
        }
        if changed {
            return self.forget_launched_model(target);
        }
        Vec::new()
    }

    pub(super) fn on_dismiss_done(&mut self, label: &str, result: Result<(), String>) {
        match result {
            Ok(()) => self.inform(format!("Removed {label} from dashboard"), NOTICE_MS),
            Err(err) => self.warn(format!("Remove failed: {err}"), NOTICE_MS),
        }
    }

    /// Shows a loaded conversation if it is the newest answer for the open detail view, then
    /// starts the reload queued meanwhile, if any.
    pub(super) fn on_conversation_loaded(
        &mut self,
        target: &SessionEndpoint,
        ticket: LoadTicket,
        result: Result<SessionConversation, String>,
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
                if self
                    .active_factory_name()
                    .and_then(|name| self.tab_groups.control_plane_for(name))
                    .is_some_and(|cp| cp == target)
                {
                    self.factory_input.unsent = None;
                }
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
                } else if self
                    .active_factory_name()
                    .and_then(|name| self.tab_groups.control_plane_for(name))
                    .is_some_and(|cp| cp == target)
                    && let Some(draft) = self.factory_input.unsent.take()
                {
                    self.factory_input.restore_draft(&draft, err.clone());
                }
                self.warn(format!("Send failed: {err}"), NOTICE_LONG_MS);
                Vec::new()
            }
        }
    }

    pub(super) fn on_tab_groups_saved(&mut self, result: Result<TabGroupStore, String>) {
        match result {
            Ok(saved) => self.take_over_saved(Some(&saved), None),
            Err(err) => self.warn(format!("Could not save tab groups: {err}"), NOTICE_LONG_MS),
        }
    }

    pub(super) fn on_factories_saved(&mut self, result: Result<FactoryStore, String>) {
        match result {
            Ok(saved) => self.take_over_saved(None, Some(&saved)),
            Err(err) => self.warn(format!("Could not save factories: {err}"), NOTICE_LONG_MS),
        }
    }

    /// Takes over what other processes have saved. The same row stays highlighted in the factory
    /// list.
    pub(super) fn take_over_saved(
        &mut self,
        tab_groups: Option<&TabGroupStore>,
        factories: Option<&FactoryStore>,
    ) {
        let highlighted = self.highlighted_factory_row();
        if let Some(saved) = tab_groups {
            self.tab_groups.take_over(saved);
        }
        if let Some(saved) = factories {
            self.factories.take_over(saved);
        }
        self.factories
            .apply_to_sessions(&mut self.state.sessions, &self.tab_groups);
        self.ensure_valid_active_tab();
        self.sync_selection();
        self.highlight_factory_row(highlighted);
    }

    pub(super) fn on_session_started(
        &mut self,
        ticket: u64,
        agent_id: &str,
        display_name: &str,
        folder: Option<String>,
        result: Result<StartSessionResult, String>,
    ) -> Vec<Effect> {
        self.pending_attachments.set_resolved_cwd(ticket, folder);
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
                    let mut effects = Vec::new();
                    let mut factory_changed = false;
                    let mut titled = false;
                    let assigned = if let Some(p) = pending {
                        if let Some(expected) = p.expected_title.as_deref()
                            && panoptes_dash_protocol::title::validate_session_title(expected)
                                .is_ok()
                            && self.session_titles.set(&endpoint, expected).is_ok()
                        {
                            titled = true;
                        }
                        if let Some(group) = p.group.as_deref() {
                            if let Some(unit_title) = p.factory_unit.as_deref() {
                                factory_changed = self.factories.bind_unit_session(
                                    group,
                                    unit_title,
                                    endpoint.clone(),
                                );
                            }
                            if p.is_control_plane {
                                factory_changed |= self.factories.bind_manager(group, &endpoint);
                            }
                            factory_changed |=
                                self.factories
                                    .record_model(group, &endpoint, &p.factory_model);
                            self.tab_groups.contains_group(group)
                                && self.tab_groups.group_for(agent_id, &session_id).is_none()
                                && if p.is_control_plane {
                                    self.tab_groups
                                        .set_control_plane(group, Some(endpoint))
                                        .is_ok()
                                } else {
                                    self.tab_groups
                                        .assign_session(agent_id, &session_id, Some(group))
                                        .is_ok()
                                }
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if factory_changed || titled {
                        self.session_titles
                            .apply_to_sessions(&mut self.state.sessions);
                        self.factories
                            .apply_to_sessions(&mut self.state.sessions, &self.tab_groups);
                    }
                    self.sync_selection();
                    if assigned {
                        effects.push(self.save_tab_groups());
                    }
                    if factory_changed {
                        effects.push(self.save_factories());
                    }
                    if titled {
                        effects.push(Effect::SaveSessionTitles(self.session_titles.clone()));
                    }
                    return effects;
                }
                Vec::new()
            }
            Err(err) => {
                self.pending_attachments.take_by_ticket(ticket);
                self.warn(format!("Start session failed: {err}"), NOTICE_LONG_MS);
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
