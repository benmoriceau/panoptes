//! The dashboard's model and its pure update functions (the Elm architecture):
//!
//! - [`App::handle_event`] takes an [`AppEvent`]: keys go to the focused component, which turns
//!   them into an [`Action`](super::action::Action); everything else (dashboard updates, ticks,
//!   effect results) is applied directly.
//! - [`App::update`] applies an [`Action`](super::action::Action).
//!
//! Both only change the model and return the [`Effect`]s to perform; nothing here touches the
//! terminal, the disk or the engine, so every behaviour is testable without a terminal.

mod events;
#[cfg(test)]
mod restart_model_tests;
#[cfg(test)]
mod tests;
mod update;

use super::action::{AppEvent, Effect};
use super::keymap::{DASHBOARD, DETAIL, HintEntry, Placement, hints};
use super::state::{
    ActiveTab, AppInfo, ErrorLog, GridView, LoadTicket, Modal, NOTICE_FAILURE_MS, Notice,
    PendingAttachments, SearchQuery, Selection, TabSummary, ViewOptions, endpoint_of, failures,
    tab_index, tab_summaries, visible_sessions,
};
use super::theme::SPINNER_FRAMES;
use crate::group_summaries::GroupSummaryStore;
use crate::session_titles::SessionTitleStore;
use crate::tab_groups::TabGroupStore;
use panoptes_dash_protocol::{DashboardState, ProviderManifest, SessionEndpoint, SessionSnapshot};
use std::collections::HashSet;

/// Everything the dashboard knows.
#[derive(Debug, Clone)]
pub struct App {
    /// Latest dashboard snapshot from the engine.
    pub state: DashboardState,
    /// The user's tab groups.
    pub tab_groups: TabGroupStore,
    /// Persisted per-group control-plane status summaries.
    pub group_summaries: GroupSummaryStore,
    /// Persistent per-session functional title overrides (`titles.json`).
    pub session_titles: SessionTitleStore,
    /// Filters, sort order and detail-view preferences.
    pub view: ViewOptions,
    /// Active tab.
    pub active_tab: ActiveTab,
    /// Selected tile, anchored to its session.
    pub selection: Selection,
    /// Grid scroll and tile geometry of the last frame.
    pub grid: GridView,
    /// The open dialog or detail view.
    pub modal: Modal,
    /// Current transient notice.
    pub notice: Option<Notice>,
    /// The errors of this run.
    pub error_log: ErrorLog,
    /// Animation frame counter.
    pub spinner_idx: usize,
    /// Header and footer information fixed at startup.
    pub info: AppInfo,
    /// Time of the event being handled, in Unix milliseconds.
    pub now_ms: u64,
    /// Newly launched sessions waiting to be discovered (and optionally attached to a tab group).
    pub(super) pending_attachments: PendingAttachments,
    /// Sessions created through this app during the current run.
    pub app_created_sessions: HashSet<SessionEndpoint>,
    /// Ticket of the next conversation load.
    next_ticket: u64,
    /// Ticket of the next session launch.
    next_launch_ticket: u64,
}

impl App {
    /// A dashboard showing `state`, with nothing selected or open yet.
    #[cfg(test)]
    pub fn new(info: AppInfo, state: DashboardState, tab_groups: TabGroupStore) -> Self {
        Self::with_summaries(info, state, tab_groups, GroupSummaryStore::new_in_memory())
    }

    /// A dashboard showing `state` with preloaded persisted group summaries.
    #[cfg(test)]
    pub fn with_summaries(
        info: AppInfo,
        state: DashboardState,
        tab_groups: TabGroupStore,
        group_summaries: GroupSummaryStore,
    ) -> Self {
        Self::with_stores(
            info,
            state,
            tab_groups,
            group_summaries,
            SessionTitleStore::new_in_memory(),
        )
    }

    /// A dashboard showing `state` with preloaded tab groups, group summaries, and session titles.
    pub fn with_stores(
        info: AppInfo,
        mut state: DashboardState,
        tab_groups: TabGroupStore,
        group_summaries: GroupSummaryStore,
        session_titles: SessionTitleStore,
    ) -> Self {
        session_titles.apply_to_sessions(&mut state.sessions);
        let mut app = Self {
            state,
            tab_groups,
            group_summaries,
            session_titles,
            view: ViewOptions::default(),
            active_tab: ActiveTab::All,
            selection: Selection::default(),
            grid: GridView::default(),
            modal: Modal::None,
            notice: None,
            error_log: ErrorLog::default(),
            spinner_idx: 0,
            info,
            now_ms: 0,
            pending_attachments: PendingAttachments::default(),
            app_created_sessions: HashSet::new(),
            next_ticket: 0,
            next_launch_ticket: 0,
        };
        app.sync_selection();
        app
    }

    /// Handles one event at `now_ms` and returns the effects to perform.
    pub fn handle_event(&mut self, event: AppEvent, now_ms: u64) -> Vec<Effect> {
        self.now_ms = now_ms;
        match event {
            AppEvent::Key(key) => match self.key_action(key) {
                Some(action) => self.update(action),
                None => Vec::new(),
            },
            AppEvent::Paste(text) => {
                self.paste(&text);
                Vec::new()
            }
            AppEvent::Resize => Vec::new(),
            AppEvent::StateUpdated(state) => self.on_state(state),
            AppEvent::Tick => {
                self.on_tick();
                Vec::new()
            }
            AppEvent::SwitchDone { label, result } => {
                self.on_switch_done(&label, result);
                Vec::new()
            }
            AppEvent::DismissDone { label, result } => {
                self.on_dismiss_done(&label, result);
                Vec::new()
            }
            AppEvent::ConversationLoaded {
                target,
                ticket,
                result,
            } => self.on_conversation_loaded(&target, ticket, result),
            AppEvent::MessageSent {
                target,
                label,
                result,
            } => self.on_message_sent(&target, &label, result),
            AppEvent::SessionResumed { label, result } => {
                self.on_session_resumed(&label, result);
                Vec::new()
            }
            AppEvent::SessionRestarted { label, result } => {
                self.on_session_restarted(&label, result);
                Vec::new()
            }
            AppEvent::ModelsLoaded { agent_id, result } => {
                self.on_models_loaded(&agent_id, result);
                Vec::new()
            }
            AppEvent::ModelSet {
                label,
                model,
                result,
            } => {
                self.on_model_set(&label, &model, result);
                Vec::new()
            }
            AppEvent::SessionStarted {
                ticket,
                agent_id,
                display_name,
                result,
            } => self.on_session_started(ticket, &agent_id, &display_name, result),
            AppEvent::TabGroupsSaved(result) => {
                self.on_tab_groups_saved(result);
                Vec::new()
            }
            AppEvent::GroupSummariesLoaded(summaries) => {
                self.group_summaries = summaries;
                Vec::new()
            }
            AppEvent::SessionTitlesLoaded(titles) => {
                self.session_titles = titles;
                self.session_titles
                    .apply_to_sessions(&mut self.state.sessions);
                Vec::new()
            }
        }
    }

    /// Providers that declare `supports_start_session`.
    pub fn launchable_providers(&self) -> Vec<ProviderManifest> {
        self.state
            .providers
            .iter()
            .filter(|p| p.supports_start_session)
            .cloned()
            .collect()
    }

    /// Whether the trailing `+` "New Session" tile is shown in the grid: when a provider can
    /// start sessions, unless the grid lists search results.
    pub fn has_new_session_tile(&self) -> bool {
        !self.view.search.is_active()
            && self
                .state
                .providers
                .iter()
                .any(|p| p.supports_start_session)
    }

    /// Whether the search is shown above the grid: while it is typed, or kept.
    pub fn shows_search(&self) -> bool {
        self.view.search.is_active() || matches!(self.modal, Modal::Search(_))
    }

    /// Number of sessions the active tab would show without the search.
    pub fn count_without_search(&self) -> usize {
        let view = ViewOptions {
            search: SearchQuery::default(),
            ..self.view.clone()
        };
        visible_sessions(
            &self.state,
            &view,
            &self.active_tab,
            &self.tab_groups,
            &self.app_created_sessions,
        )
        .len()
    }

    /// Shows only the sessions matching `text`. The selected session stays selected if it
    /// matches, otherwise the first match is selected.
    pub(super) fn search(&mut self, text: &str) {
        self.view.search = SearchQuery::new(text);
        let visible = self.visible_sessions();
        let still_shown = self
            .selection
            .anchor()
            .is_some_and(|anchor| visible.iter().any(|s| endpoint_of(s) == *anchor));
        if self.view.search.is_active() && !still_shown {
            self.selection.reset();
            self.grid.clear();
        }
        self.sync_selection();
    }

    /// Whether the trailing `+` "New Session" tile is currently selected.
    pub fn is_new_session_selected(&self) -> bool {
        let visible = self.visible_sessions();
        let has_new = self.has_new_session_tile();
        has_new
            && self
                .selection
                .resolve(&visible, true)
                .is_some_and(|index| index == visible.len())
    }

    /// Sessions shown on the active tab, in display order.
    pub fn visible_sessions(&self) -> Vec<SessionSnapshot> {
        visible_sessions(
            &self.state,
            &self.view,
            &self.active_tab,
            &self.tab_groups,
            &self.app_created_sessions,
        )
    }

    /// The selected session (the anchored one, or the one now at the selection's position),
    /// or `None` when the `+` tile is selected or no session is visible.
    pub fn selected_session(&self) -> Option<SessionSnapshot> {
        let mut visible = self.visible_sessions();
        let index = self
            .selection
            .resolve(&visible, self.has_new_session_tile())?;
        (index < visible.len()).then(|| visible.swap_remove(index))
    }

    /// Re-derives the selection's index after the visible list may have changed.
    pub fn sync_selection(&mut self) {
        let visible = self.visible_sessions();
        self.selection.sync(&visible, self.has_new_session_tile());
    }

    /// Per-tab session counts.
    pub fn tab_summaries(&self) -> Vec<TabSummary> {
        tab_summaries(
            &self.state,
            &self.view,
            &self.tab_groups,
            &self.app_created_sessions,
        )
    }

    /// Index of the active tab in the tab bar.
    pub fn active_tab_index(&self) -> usize {
        tab_index(&self.tab_groups, &self.active_tab)
    }

    /// Switches tab, selecting its first tile and scrolling to the top when it changes.
    pub fn set_active_tab(&mut self, tab: ActiveTab) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.selection.reset();
            self.grid.clear();
            self.sync_selection();
        }
    }

    /// Falls back to `Ungrouped` when the active tab group was deleted.
    pub fn ensure_valid_active_tab(&mut self) {
        if !self.active_tab.exists_in(&self.tab_groups) {
            self.set_active_tab(ActiveTab::Ungrouped);
        }
    }

    /// Advances the spinner animation by one frame.
    pub fn advance_spinner(&mut self) {
        self.spinner_idx = (self.spinner_idx + 1) % SPINNER_FRAMES.len();
    }

    /// Shows an informational notice for `ttl_ms`.
    fn inform(&mut self, text: impl Into<String>, ttl_ms: u64) {
        self.notice = Some(Notice::info(text, self.now_ms, ttl_ms));
    }

    /// Says for `ttl_ms` why a key does nothing here.
    fn warn(&mut self, text: impl Into<String>, ttl_ms: u64) {
        self.notice = Some(Notice::error(text, self.now_ms, ttl_ms));
    }

    /// Reports that something failed, and keeps the error for later.
    fn fail(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.error_log.push(text.clone(), self.now_ms);
        self.notice = Some(Notice::error(text, self.now_ms, NOTICE_FAILURE_MS));
    }

    /// The hint of the key that lists the errors, to show after an error. Empty when none are
    /// listed, or when the open view does not have the key.
    pub fn error_hints(&self) -> Vec<HintEntry> {
        let listed = !(failures(&self.state.errors).next().is_none()
            && self.error_log.is_empty()
            && self.info.startup_warnings.is_empty());
        match &self.modal {
            _ if !listed => Vec::new(),
            Modal::None => hints(DASHBOARD, Placement::Message, |_| false),
            Modal::Detail(detail) if detail.composer.is_none() => {
                hints(DETAIL, Placement::Message, |_| false)
            }
            _ => Vec::new(),
        }
    }

    /// Allocates the ticket of a conversation load.
    fn take_ticket(&mut self) -> LoadTicket {
        let ticket = LoadTicket(self.next_ticket);
        self.next_ticket += 1;
        ticket
    }

    /// Allocates the ticket of a session launch.
    fn take_launch_ticket(&mut self) -> u64 {
        let ticket = self.next_launch_ticket;
        self.next_launch_ticket += 1;
        ticket
    }

    /// The ticket the next conversation load will get.
    fn peek_ticket(&self) -> LoadTicket {
        LoadTicket(self.next_ticket)
    }

    /// Effect saving the tab groups as they are now.
    fn save_tab_groups(&self) -> Effect {
        Effect::SaveTabGroups(self.tab_groups.clone())
    }
}
