//! Applying what happened outside the user's keys: dashboard updates, the animation tick, and
//! the results of effects.

use super::App;
use crate::tui::action::Effect;
use crate::tui::state::{
    ComposerState, LoadAnswer, LoadTicket, NOTICE_LONG_MS, NOTICE_MS, find_session,
};
use panoptes_dash_protocol::{
    DashboardState, ResumeSessionResult, SessionConversation, SessionEndpoint, StartSessionResult,
};
use std::time::Duration;

/// When the transcript is reloaded once more after a message was delivered, to pick up the
/// session's reaction (the dashboard's own updates reload it too).
pub const RELOAD_AFTER_SEND: Duration = Duration::from_secs(1);

impl App {
    /// A new dashboard state: keeps the selection on its session, and reloads the open
    /// conversation (one reload at a time).
    pub(super) fn on_state(&mut self, state: DashboardState) -> Vec<Effect> {
        self.state = state;
        self.ensure_valid_active_tab();
        self.sync_selection();
        let Some(detail) = self.modal.detail_mut() else {
            return Vec::new();
        };
        if let Some(live) = find_session(&self.state, &detail.target) {
            detail.last_seen = live.clone();
        }
        self.load_conversation(Duration::ZERO, true)
            .into_iter()
            .collect()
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
                self.warn(format!("Send failed: {err}"), NOTICE_LONG_MS);
                Vec::new()
            }
        }
    }

    pub(super) fn on_tab_groups_saved(&mut self, result: Result<(), String>) {
        if let Err(err) = result {
            self.warn(format!("Could not save tab groups: {err}"), NOTICE_LONG_MS);
        }
    }

    pub(super) fn on_session_started(
        &mut self,
        display_name: &str,
        result: Result<StartSessionResult, String>,
    ) {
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
            }
            Err(err) => self.warn(format!("Start session failed: {err}"), NOTICE_LONG_MS),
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
