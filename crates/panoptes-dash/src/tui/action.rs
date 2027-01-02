//! The messages of the Elm-style loop:
//!
//! - an [`AppEvent`] is something that happened (a key, a dashboard update, a tick, the result
//!   of an effect);
//! - an [`Action`] is what the user asked for, produced by the focused component's
//!   `handle_key`;
//! - an [`Effect`] is I/O that [`App::update`](super::app::App::update) asks the event loop to
//!   perform. Its outcome comes back as an [`AppEvent`].

use super::layout::navigation::SpatialDir;
use super::state::LoadTicket;
use crate::factories::{FactoryBlueprint, FactoryStore, UnitSpec};
use crate::group_summaries::GroupSummaryStore;
use crate::session_titles::SessionTitleStore;
use crate::tab_groups::TabGroupStore;
use crossterm::event::{Event, KeyEvent, KeyEventKind};
use panoptes_dash_core::adapter::ReopenOptions;
use panoptes_dash_protocol::{
    DashboardState, ModelOption, RestartSessionResult, ResumeSessionResult, SessionConversation,
    SessionEndpoint, SessionSnapshot, SetModelResult, StartSessionParams, StartSessionResult,
};
use std::path::PathBuf;
use std::time::Duration;

/// Action attempted on a running factory row that only a blueprint supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactoryRowAction {
    /// Edit the blueprint.
    Edit,
    /// Delete the blueprint.
    Delete,
    /// Export the blueprint.
    Export,
}

/// A user intent, produced by a component's `handle_key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Leave the dashboard.
    Quit,
    /// Move the selection to the nearest tile in a direction.
    MoveSelection(SpatialDir),
    /// Previous tab.
    PrevTab,
    /// Next tab.
    NextTab,
    /// Jump to the tab with this one-based number.
    JumpToTab(usize),
    /// Show or hide closed sessions.
    ToggleClosed,
    /// Cycle the status filter.
    CycleFilter,
    /// Toggle stable/priority sort.
    ToggleSort,
    /// Toggle showing only sessions created through the app.
    ToggleAppCreated,
    /// Advance the animation frame.
    Refresh,
    /// Open the selected session's conversation.
    OpenDetail,
    /// Open the selected session's conversation with the message composer.
    ComposeToSelected,
    /// Focus the terminal of the selected session, or resume it if it is closed.
    SwitchToSelected,
    /// Ask to remove the selected session from the dashboard.
    RequestDelete,
    /// Open the "new tab group" dialog.
    OpenNewTabGroup,
    /// Open the "start new session" dialog.
    OpenNewSession,
    /// Launch the session configured in the "start new session" dialog.
    SubmitNewSession,
    /// Open the "assign to tab group" picker on the selected tile.
    OpenAssignTabGroup,
    /// Close the open dialog or detail view.
    CloseModal,
    /// Remove the session of the delete confirmation.
    ConfirmDelete,
    /// Create the tab group named in the "new tab group" dialog.
    SubmitNewTabGroup,
    /// From the picker: open the "new tab group" dialog, assigning the picker's tile.
    NewTabGroupForTarget,
    /// From the picker: assign its tile to a tab group, or unassign it (`None`).
    AssignTabGroup(Option<String>),
    /// From the picker: delete a tab group.
    DeleteTabGroup(String),
    /// From the dashboard: ask to delete the active tab group.
    RequestDeleteTabGroup,
    /// Confirm deleting the active tab group.
    ConfirmDeleteTabGroup,
    /// Show or hide tool calls in the detail view.
    ToggleTools,
    /// Open the composer of the detail view.
    OpenComposer,
    /// Close the composer, keeping the detail view open.
    CloseComposer,
    /// Send the composer's message to the detail view's session.
    SubmitMessage,
    /// Focus the terminal of this session, or resume it if it is closed.
    SwitchTo(SessionEndpoint),
    /// Open the restart-session dialog for the selected session (or detail target).
    OpenRestartSession,
    /// Execute the restart configured in the restart-session dialog.
    SubmitRestartSession,
    /// Open the select-model dialog for the selected session (or detail target).
    OpenSelectModel,
    /// Apply the model configured in the select-model dialog.
    SubmitSelectModel,
    /// Open the factory blueprints modal.
    OpenFactories,
    /// Save the factory blueprint being edited, optionally starting it immediately.
    SaveFactoryBlueprint {
        /// Whether to start the factory right after saving.
        start_after: bool,
    },
    /// Add a unit to a running factory, not to its blueprint.
    AddFactoryUnit {
        /// The factory's name.
        factory: String,
        /// The unit, as entered.
        unit: UnitSpec,
    },
    /// Open the agent, model and effort dialog for the factory editor shown.
    OpenFactoryModelPicker,
    /// Load the models of the agent just chosen in that dialog.
    LoadFactoryModels,
    /// Start a factory from the named blueprint. Asks for its name and folder first if the
    /// blueprint has a factory, or a tab has its name.
    StartBlueprint(String),
    /// Start a factory from `blueprint`, as entered in that dialog.
    CreateFactory {
        /// Name of the blueprint.
        blueprint: String,
        /// Name of the factory and its tab.
        name: String,
        /// Folder of its sessions, blank for the current one.
        folder: String,
    },
    /// Start the sessions that the named factory is missing.
    StartMissing(String),
    /// Say how to do to a factory in the list what only its blueprint allows.
    ExplainFactoryRow(FactoryRowAction),
    /// Export the named blueprint to `folder`.
    ExportBlueprint {
        /// Blueprint name.
        blueprint: String,
        /// Target folder path (may start with `~`).
        folder: String,
    },
    /// Import a blueprint from `file`, optionally under a new name.
    ImportBlueprint {
        /// Source JSON file path (may start with `~`).
        file: String,
        /// Optional new blueprint name.
        name: Option<String>,
    },
    /// Delete the named factory blueprint.
    DeleteFactoryBlueprint(String),
    /// Unfocus the Factory Manager input bar.
    BlurFactoryInput,
    /// Send the message in the Factory Manager input bar to the active factory's manager.
    SubmitFactoryMessage,
}

/// I/O requested by [`App::update`](super::app::App::update), performed by the event loop.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Stop the event loop.
    Quit,
    /// Bring `session`'s terminal to the front; answers [`AppEvent::SwitchDone`].
    SwitchSession {
        /// The session (its PID locates the terminal).
        session: Box<SessionSnapshot>,
        /// Short label for notices.
        label: String,
    },
    /// Hide a session for the rest of this run; answers [`AppEvent::DismissDone`].
    DismissSession {
        /// The session.
        endpoint: SessionEndpoint,
        /// Short label for notices.
        label: String,
    },
    /// Load a conversation after `delay`; answers [`AppEvent::ConversationLoaded`].
    LoadConversation {
        /// Whose conversation.
        target: SessionEndpoint,
        /// Identifies the answer.
        ticket: LoadTicket,
        /// Wait this long first (zero: load now).
        delay: Duration,
    },
    /// Type a sanitized message into a session's terminal; answers [`AppEvent::MessageSent`].
    SendMessage {
        /// Recipient.
        target: SessionEndpoint,
        /// Short label for notices.
        label: String,
        /// Sanitized message text.
        message: String,
    },
    /// Reopen a closed session through its provider; answers [`AppEvent::SessionResumed`].
    ResumeSession {
        /// The closed session.
        target: SessionEndpoint,
        /// Short label for notices.
        label: String,
        /// What to resume it with.
        reopen: ReopenOptions,
        /// Optional open Control Plane session to co-locate the new shell with.
        co_locate_with: Option<SessionEndpoint>,
    },
    /// Restart a session through its provider (stopping any live process and reopening it,
    /// optionally with a new model); answers [`AppEvent::SessionRestarted`].
    RestartSession {
        /// The session to restart.
        target: SessionEndpoint,
        /// Short label for notices.
        label: String,
        /// Optional model and effort to pass when reopening.
        reopen: ReopenOptions,
        /// Whether the user picked a model or effort for it.
        picked: bool,
        /// Optional open Control Plane session to co-locate the reopened shell with.
        co_locate_with: Option<SessionEndpoint>,
    },
    /// Load available models for `agent_id`; answers [`AppEvent::ModelsLoaded`].
    LoadModels {
        /// Provider `agent_id`.
        agent_id: String,
    },
    /// Switch the model of a live session; answers [`AppEvent::ModelSet`].
    SetModel {
        /// Target session.
        target: SessionEndpoint,
        /// Short label for notices.
        label: String,
        /// Model id or alias.
        model: String,
        /// Effort level for it, if chosen.
        effort: Option<String>,
    },
    /// Launch a new coding-agent session through a provider; answers [`AppEvent::SessionStarted`].
    StartSession {
        /// Launch ticket matching any pending tab-group attachment.
        ticket: u64,
        /// Target provider `agent_id`.
        agent_id: String,
        /// Human-readable provider name for notices.
        display_name: String,
        /// Validated launch parameters.
        params: StartSessionParams,
        /// Optional open Control Plane session to co-locate the new shell with.
        co_locate_with: Option<SessionEndpoint>,
    },
    /// Write the tab groups to disk; answers [`AppEvent::TabGroupsSaved`] (saves run in order,
    /// and a save is skipped when a newer one is already waiting).
    SaveTabGroups(TabGroupStore),
    /// Write the factory store to disk; answers [`AppEvent::FactoriesSaved`].
    SaveFactories(FactoryStore),
    /// Write `blueprint` to `<folder>/<name>.blueprint.json`; answers [`AppEvent::BlueprintExported`].
    ExportBlueprint {
        /// Identifies the dialog request so stale results are ignored.
        ticket: u64,
        /// Blueprint to write.
        blueprint: Box<FactoryBlueprint>,
        /// Target folder path.
        folder: PathBuf,
    },
    /// Read a blueprint JSON file from disk; answers [`AppEvent::BlueprintRead`].
    ReadBlueprint {
        /// Identifies the dialog request so stale results are ignored.
        ticket: u64,
        /// Source JSON file path.
        file: PathBuf,
        /// Optional replacement name to apply on import.
        name: Option<String>,
    },
    /// Read the tab groups at a path again, in order with their saves; answers
    /// [`AppEvent::TabGroupsLoaded`] unless the file is missing or damaged.
    ReloadTabGroups(PathBuf),
    /// Read the factory store at a path again, in order with its saves; answers
    /// [`AppEvent::FactoriesLoaded`] unless the file is missing or damaged.
    ReloadFactories(PathBuf),
    /// Write the session title overrides to disk.
    SaveSessionTitles(SessionTitleStore),
    /// Reload persisted group summaries from `dir`; answers [`AppEvent::GroupSummariesLoaded`].
    ReloadGroupSummaries(PathBuf),
    /// Reload persisted session title overrides from `path`; answers [`AppEvent::SessionTitlesLoaded`].
    ReloadSessionTitles(PathBuf),
    /// Remove the persisted summary file for a deleted tab group.
    DeleteGroupSummary {
        /// Summaries directory.
        dir: PathBuf,
        /// Canonical group name whose summary file should be removed.
        group: String,
    },
}

/// Something that happened: input, a dashboard update, the animation tick, or the result of
/// an [`Effect`].
#[derive(Debug, Clone, PartialEq)]
pub enum AppEvent {
    /// A key press.
    Key(KeyEvent),
    /// Bracketed-paste text.
    Paste(String),
    /// The terminal was resized (the next frame is laid out for the new size).
    Resize,
    /// The engine published a new dashboard state.
    StateUpdated(DashboardState),
    /// Animation tick: spinner frame, notice expiry.
    Tick,
    /// [`Effect::SwitchSession`] finished: what was focused, or why it failed.
    SwitchDone {
        /// Short label of the session.
        label: String,
        /// Description of the focused terminal, or the error.
        result: Result<String, String>,
    },
    /// [`Effect::DismissSession`] finished.
    DismissDone {
        /// Short label of the session.
        label: String,
        /// The error, if the engine could not be told.
        result: Result<(), String>,
    },
    /// [`Effect::LoadConversation`] finished.
    ConversationLoaded {
        /// Whose conversation.
        target: SessionEndpoint,
        /// The ticket of the request.
        ticket: LoadTicket,
        /// The conversation, or the error.
        result: Result<SessionConversation, String>,
    },
    /// [`Effect::SendMessage`] finished.
    MessageSent {
        /// Recipient.
        target: SessionEndpoint,
        /// Short label of the recipient.
        label: String,
        /// How the message was delivered (e.g. `tmux %3`), or the error.
        result: Result<Option<String>, String>,
    },
    /// [`Effect::ResumeSession`] finished.
    SessionResumed {
        /// Short label of the session.
        label: String,
        /// The launch outcome, or the error.
        result: Result<ResumeSessionResult, String>,
    },
    /// [`Effect::RestartSession`] finished.
    SessionRestarted {
        /// The session.
        target: SessionEndpoint,
        /// Short label of the session.
        label: String,
        /// Whether the user picked a model or effort for it.
        picked: bool,
        /// The restart outcome, or the error.
        result: Result<RestartSessionResult, String>,
    },
    /// [`Effect::LoadModels`] finished.
    ModelsLoaded {
        /// Provider `agent_id`.
        agent_id: String,
        /// Available models, or error text.
        result: Result<Vec<ModelOption>, String>,
    },
    /// [`Effect::SetModel`] finished.
    ModelSet {
        /// The session.
        target: SessionEndpoint,
        /// Short label of the session.
        label: String,
        /// Selected model id.
        model: String,
        /// The outcome, or the error.
        result: Result<SetModelResult, String>,
    },
    /// [`Effect::StartSession`] finished.
    SessionStarted {
        /// Launch ticket from [`Effect::StartSession`].
        ticket: u64,
        /// Target provider `agent_id`.
        agent_id: String,
        /// Human-readable provider name.
        display_name: String,
        /// Where it was launched, with symbolic links followed.
        folder: Option<String>,
        /// The launch outcome, or the error.
        result: Result<StartSessionResult, String>,
    },
    /// [`Effect::SaveTabGroups`] finished, with what the file has now.
    TabGroupsSaved(Result<TabGroupStore, String>),
    /// [`Effect::ReloadTabGroups`] finished.
    TabGroupsLoaded(TabGroupStore),
    /// [`Effect::SaveFactories`] finished, with what the file has now.
    FactoriesSaved(Result<FactoryStore, String>),
    /// [`Effect::ReloadFactories`] finished.
    FactoriesLoaded(FactoryStore),
    /// [`Effect::ExportBlueprint`] finished with the written path or error text.
    BlueprintExported {
        /// Ticket from [`Effect::ExportBlueprint`].
        ticket: u64,
        /// Name of the exported blueprint.
        blueprint: String,
        /// Destination file path, or the error.
        result: Result<PathBuf, String>,
    },
    /// [`Effect::ReadBlueprint`] finished with the decoded blueprint or error text.
    BlueprintRead {
        /// Ticket from [`Effect::ReadBlueprint`].
        ticket: u64,
        /// Optional replacement name entered by the user.
        name: Option<String>,
        /// Decoded blueprint, or the error.
        result: Result<FactoryBlueprint, String>,
    },
    /// [`Effect::ReloadGroupSummaries`] finished.
    GroupSummariesLoaded(GroupSummaryStore),
    /// [`Effect::ReloadSessionTitles`] finished.
    SessionTitlesLoaded(SessionTitleStore),
}

impl AppEvent {
    /// The event for a terminal event, if the dashboard reacts to it (key releases reported by
    /// some terminals, focus changes and mouse events are ignored).
    pub fn from_terminal(event: Event) -> Option<Self> {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => Some(AppEvent::Key(key)),
            Event::Paste(text) => Some(AppEvent::Paste(text)),
            Event::Resize(..) => Some(AppEvent::Resize),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEventState, KeyModifiers};

    #[test]
    fn terminal_key_presses_paste_and_resize_become_events() {
        let press = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        assert_eq!(
            AppEvent::from_terminal(Event::Key(press)),
            Some(AppEvent::Key(press))
        );
        assert_eq!(
            AppEvent::from_terminal(Event::Paste("x".into())),
            Some(AppEvent::Paste("x".into()))
        );
        assert_eq!(
            AppEvent::from_terminal(Event::Resize(80, 24)),
            Some(AppEvent::Resize)
        );
    }

    #[test]
    fn key_releases_and_focus_changes_are_ignored() {
        let release = KeyEvent {
            code: KeyCode::Char('q'),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Release,
            state: KeyEventState::NONE,
        };
        assert_eq!(AppEvent::from_terminal(Event::Key(release)), None);
        assert_eq!(AppEvent::from_terminal(Event::FocusGained), None);
    }

    #[test]
    fn key_repeats_count_as_presses() {
        let repeat = KeyEvent {
            kind: KeyEventKind::Repeat,
            ..KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)
        };
        assert_eq!(
            AppEvent::from_terminal(Event::Key(repeat)),
            Some(AppEvent::Key(repeat))
        );
    }
}
