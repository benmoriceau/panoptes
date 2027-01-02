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
mod factory;
mod factory_model;
#[cfg(test)]
mod tests;
mod update;

use super::action::{AppEvent, Effect};
use super::state::{
    ActiveTab, AppInfo, FactoryInputState, GridView, LoadTicket, Modal, Notice, Selection,
    TabSummary, ViewOptions, tab_index, tab_summaries, visible_sessions,
};
use super::theme::SPINNER_FRAMES;
use crate::factories::FactoryStore;
use crate::factory_choice::can_join_factory;
use crate::group_summaries::GroupSummaryStore;
use crate::pending::PendingAttachments;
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
    /// Saved factory blueprints and active factory instances (`factories.json`).
    pub factories: FactoryStore,
    /// Inline input bar below the Summary section on active Factory tabs.
    pub factory_input: FactoryInputState,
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
    /// Ticket of the next blueprint export or read.
    next_transfer_ticket: u64,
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
            FactoryStore::new_in_memory(),
        )
    }

    /// A dashboard showing `state` with preloaded tab groups, group summaries, session titles,
    /// and factories.
    pub fn with_stores(
        info: AppInfo,
        mut state: DashboardState,
        tab_groups: TabGroupStore,
        group_summaries: GroupSummaryStore,
        session_titles: SessionTitleStore,
        factories: FactoryStore,
    ) -> Self {
        session_titles.apply_to_sessions(&mut state.sessions);
        factories.apply_to_sessions(&mut state.sessions, &tab_groups);
        let mut app = Self {
            state,
            tab_groups,
            group_summaries,
            session_titles,
            factories,
            factory_input: FactoryInputState::default(),
            view: ViewOptions::default(),
            active_tab: ActiveTab::All,
            selection: Selection::default(),
            grid: GridView::default(),
            modal: Modal::None,
            notice: None,
            spinner_idx: 0,
            info,
            now_ms: 0,
            pending_attachments: PendingAttachments::default(),
            app_created_sessions: HashSet::new(),
            next_ticket: 0,
            next_launch_ticket: 0,
            next_transfer_ticket: 0,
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
            AppEvent::SessionRestarted {
                target,
                label,
                picked,
                result,
            } => self.on_session_restarted(&target, &label, picked, result),
            AppEvent::ModelsLoaded { agent_id, result } => {
                self.on_models_loaded(&agent_id, result);
                Vec::new()
            }
            AppEvent::ModelSet {
                target,
                label,
                model,
                result,
            } => self.on_model_set(&target, &label, &model, result),
            AppEvent::SessionStarted {
                ticket,
                agent_id,
                display_name,
                folder,
                result,
            } => self.on_session_started(ticket, &agent_id, &display_name, folder, result),
            AppEvent::TabGroupsSaved(result) => {
                self.on_tab_groups_saved(result);
                Vec::new()
            }
            AppEvent::FactoriesSaved(result) => {
                self.on_factories_saved(result);
                Vec::new()
            }
            AppEvent::TabGroupsLoaded(tab_groups) => {
                self.take_over_saved(Some(&tab_groups), None);
                Vec::new()
            }
            AppEvent::FactoriesLoaded(factories) => {
                self.take_over_saved(None, Some(&factories));
                Vec::new()
            }
            AppEvent::BlueprintExported {
                ticket,
                blueprint,
                result,
            } => {
                self.on_blueprint_exported(ticket, &blueprint, result);
                Vec::new()
            }
            AppEvent::BlueprintRead {
                ticket,
                name,
                result,
            } => self.on_blueprint_read(ticket, name, result),
            AppEvent::GroupSummariesLoaded(summaries) => {
                self.group_summaries = summaries;
                Vec::new()
            }
            AppEvent::SessionTitlesLoaded(titles) => {
                self.session_titles = titles;
                self.session_titles
                    .apply_to_sessions(&mut self.state.sessions);
                self.factories
                    .apply_to_sessions(&mut self.state.sessions, &self.tab_groups);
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

    /// Agents a factory can run on.
    pub fn factory_providers(&self) -> Vec<ProviderManifest> {
        let mut providers = self.state.providers.clone();
        providers.retain(can_join_factory);
        providers
    }

    /// Whether the trailing `+` "New Session" tile is shown in the grid.
    pub fn has_new_session_tile(&self) -> bool {
        self.state
            .providers
            .iter()
            .any(|p| p.supports_start_session)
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
            &self.factories,
            &self.app_created_sessions,
        )
    }

    /// Canonical factory group name when the active tab is a Factory tab.
    pub fn active_factory_name(&self) -> Option<&str> {
        match &self.active_tab {
            ActiveTab::TabGroup(name) if self.factories.is_factory(name) => Some(name.as_str()),
            _ => None,
        }
    }

    /// Index of the active tab in the tab bar.
    pub fn active_tab_index(&self) -> usize {
        tab_index(&self.tab_groups, &self.active_tab)
    }

    /// Switches tab, selecting its first tile and scrolling to the top when it changes.
    pub fn set_active_tab(&mut self, tab: ActiveTab) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.factory_input.reset_focus();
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

    /// Shows an error notice for `ttl_ms`.
    fn warn(&mut self, text: impl Into<String>, ttl_ms: u64) {
        self.notice = Some(Notice::error(text, self.now_ms, ttl_ms));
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

    /// Allocates the ticket of a blueprint export or import read.
    pub(super) fn take_transfer_ticket(&mut self) -> u64 {
        let ticket = self.next_transfer_ticket;
        self.next_transfer_ticket += 1;
        ticket
    }

    /// The ticket the next conversation load will get.
    fn peek_ticket(&self) -> LoadTicket {
        LoadTicket(self.next_ticket)
    }

    /// Effect saving the tab groups as they are now.
    fn save_tab_groups(&mut self) -> Effect {
        self.tab_groups.note_changes();
        Effect::SaveTabGroups(self.tab_groups.clone())
    }

    /// Effect saving the factory store as it is now.
    fn save_factories(&mut self) -> Effect {
        self.factories.note_changes();
        Effect::SaveFactories(self.factories.clone())
    }
}
