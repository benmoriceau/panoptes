//! The one overlay open over the tile grid, and the state of each dialog.
//!
//! Exactly one of the dialogs or the detail view can be open: [`Modal`] makes two open at
//! once (or a composer without a detail view) unrepresentable. The help overlay holds what it
//! covers, so that closing it returns there.

use super::{DetailState, HelpState, SearchState, TextArea};
use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;
use panoptes_dash_core::provider_support::process::MAX_MODEL_NAME_LEN;
use panoptes_dash_core::terminal::MAX_MESSAGE_CHARS;
use panoptes_dash_protocol::{ModelOption, ProviderManifest, SessionEndpoint, SessionSnapshot};

/// Maximum length of a working-directory input in the "Start New Session" modal.
pub const MAX_CWD_CHARS: usize = 512;

/// What is drawn over the tile grid and receives the keys.
#[derive(Debug, Clone, Default)]
pub enum Modal {
    /// Nothing: the grid has the focus.
    #[default]
    None,
    /// The "start new session" dialog.
    NewSession(NewSessionState),
    /// The "new tab group" name dialog.
    NewTabGroup(NewTabGroupState),
    /// The "assign tile to tab group" picker.
    AssignTabGroup(AssignTabGroupState),
    /// "Hide this session from the dashboard?"
    ConfirmHide(Box<ConfirmHideState>),
    /// "Delete this tab group?"
    ConfirmDeleteTabGroup(ConfirmDeleteTabGroupState),
    /// "Restart session(s)" dialog.
    RestartSession(RestartSessionState),
    /// "Select model" dialog.
    SelectModel(SelectModelState),
    /// The conversation detail view (with its optional message composer).
    Detail(Box<DetailState>),
    /// The search being typed, above the grid.
    Search(SearchState),
    /// The help overlay, over the grid or the detail view.
    Help(Box<HelpState>),
}

impl Modal {
    /// The detail view, if it is open (the help overlay may cover it).
    pub fn detail(&self) -> Option<&DetailState> {
        match self {
            Modal::Detail(detail) => Some(detail),
            Modal::Help(help) => help.behind.detail(),
            _ => None,
        }
    }

    /// The detail view, mutably, if it is open (the help overlay may cover it).
    pub fn detail_mut(&mut self) -> Option<&mut DetailState> {
        match self {
            Modal::Detail(detail) => Some(detail),
            Modal::Help(help) => help.behind.detail_mut(),
            _ => None,
        }
    }
}

/// A session a tab group, restart or model dialog acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignTarget {
    /// Agent id of the session.
    pub agent_id: String,
    /// Session id.
    pub session_id: String,
    /// Short label used in notices (peer name or id prefix).
    pub peer_label: String,
}

impl AssignTarget {
    /// Whether `other` is the same session, whatever its label.
    fn is_same_session(&self, other: &Self) -> bool {
        self.agent_id == other.agent_id && self.session_id == other.session_id
    }
}

/// Focused field in [`NewTabGroupState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NewTabGroupField {
    /// Group name text input.
    #[default]
    Name,
    /// Toggle to launch a control-plane session for the new group.
    ControlPlane,
    /// Provider selector for the control-plane session (only when enabled).
    Agent,
    /// Working directory input for the control-plane session (only when enabled).
    Directory,
}

/// The "new tab group" dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTabGroupState {
    /// The name being typed.
    pub editor: TextArea,
    /// Whether to start a control-plane session for this group upon creation.
    pub start_control_plane: bool,
    /// Launchable providers (`supports_start_session == true`), in display order.
    pub providers: Vec<ProviderManifest>,
    /// Highlighted provider index into `providers`.
    pub selected_provider: usize,
    /// Working directory input for the control-plane session.
    pub cwd: TextArea,
    /// Currently focused field.
    pub focus: NewTabGroupField,
    /// Validation error from the last create attempt.
    pub error: Option<String>,
    /// Session to assign to the tab group once it is created.
    pub assign_on_create: Option<AssignTarget>,
}

impl NewTabGroupState {
    /// An empty dialog, optionally assigning `target` to the created tab group, with
    /// launchable `providers` and an optional pre-filled working directory for the control-plane
    /// session.
    pub fn new(
        assign_on_create: Option<AssignTarget>,
        providers: Vec<ProviderManifest>,
        default_cwd: Option<&str>,
    ) -> Self {
        let mut cwd = TextArea::single_line(MAX_CWD_CHARS);
        if let Some(dir) = default_cwd {
            cwd.insert_str(dir);
        }
        Self {
            editor: TextArea::single_line(MAX_TAB_GROUP_NAME_CHARS),
            start_control_plane: false,
            providers,
            selected_provider: 0,
            cwd,
            focus: NewTabGroupField::Name,
            error: None,
            assign_on_create,
        }
    }

    /// The currently selected provider manifest for the control-plane session, if any.
    pub fn provider(&self) -> Option<&ProviderManifest> {
        self.providers.get(self.selected_provider)
    }

    /// Toggles the control-plane option; refuses with an inline error when no launchable
    /// provider is registered.
    pub fn toggle_control_plane(&mut self) {
        if self.start_control_plane {
            self.start_control_plane = false;
            self.error = None;
            if matches!(
                self.focus,
                NewTabGroupField::Agent | NewTabGroupField::Directory
            ) {
                self.focus = NewTabGroupField::ControlPlane;
            }
        } else if self.providers.is_empty() {
            self.error = Some("No registered provider supports starting sessions".into());
        } else {
            self.start_control_plane = true;
            self.error = None;
        }
    }

    /// Moves focus to the next active field in tab order.
    pub fn next_field(&mut self) {
        self.focus = match (self.focus, self.start_control_plane) {
            (NewTabGroupField::Name, _) => NewTabGroupField::ControlPlane,
            (NewTabGroupField::ControlPlane, false) => NewTabGroupField::Name,
            (NewTabGroupField::ControlPlane, true) => NewTabGroupField::Agent,
            (NewTabGroupField::Agent, true) => NewTabGroupField::Directory,
            (NewTabGroupField::Directory, true)
            | (NewTabGroupField::Agent | NewTabGroupField::Directory, false) => {
                NewTabGroupField::Name
            }
        };
    }

    /// Moves focus to the previous active field in tab order.
    pub fn prev_field(&mut self) {
        self.focus = match (self.focus, self.start_control_plane) {
            (NewTabGroupField::Name, false) => NewTabGroupField::ControlPlane,
            (NewTabGroupField::Name, true) => NewTabGroupField::Directory,
            (NewTabGroupField::ControlPlane, _) => NewTabGroupField::Name,
            (NewTabGroupField::Agent, _) => NewTabGroupField::ControlPlane,
            (NewTabGroupField::Directory, true) => NewTabGroupField::Agent,
            (NewTabGroupField::Directory, false) => NewTabGroupField::ControlPlane,
        };
    }

    /// Moves the provider selection forward or backward, wrapping around.
    pub fn step_provider(&mut self, forward: bool) {
        let len = self.providers.len();
        if len == 0 {
            return;
        }
        self.selected_provider = if forward {
            (self.selected_provider + 1) % len
        } else {
            (self.selected_provider + len - 1) % len
        };
        self.error = None;
    }

    /// Selects the one-based provider number (`1..=providers.len()`).
    pub fn select_provider_number(&mut self, number: usize) {
        if let Some(idx) = number.checked_sub(1)
            && idx < self.providers.len()
        {
            self.selected_provider = idx;
            self.error = None;
        }
    }
}

/// The "assign tile to tab group" picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignTabGroupState {
    /// Session being assigned.
    pub target: AssignTarget,
    /// Its title, shown in the dialog.
    pub session_title: String,
    /// The tab groups offered, in tab order (refreshed when one is deleted).
    pub options: Vec<String>,
    /// Highlighted row: `0` = no tab group, `1..=n` = `options`, `n + 1` = create a new one.
    pub selected_idx: usize,
}

impl AssignTabGroupState {
    /// Number of rows: "no tab group", every option, "create new".
    pub fn row_count(&self) -> usize {
        self.options.len() + 2
    }

    /// Replaces the offered tab groups, keeping the highlight in range.
    pub fn set_options(&mut self, options: Vec<String>) {
        self.options = options;
        self.selected_idx = self.selected_idx.min(self.row_count() - 1);
    }
}

/// The "hide session" confirmation dialog.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfirmHideState {
    /// The session to hide, as it was when the dialog opened.
    pub session: SessionSnapshot,
}

/// The delete-tab-group confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmDeleteTabGroupState {
    /// Name of the tab group to delete.
    pub name: String,
    /// Number of currently loaded sessions assigned to this tab group.
    pub tile_count: usize,
    /// The picker the question was asked from: it is shown again afterwards.
    pub picker: Option<AssignTabGroupState>,
}

/// Scope of a restart or model-selection action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BulkScope {
    /// Only the selected session, open or closed.
    #[default]
    Selected,
    /// Every eligible open session in the active tab. Closed sessions are left closed, the
    /// selected one included.
    AllInTab,
}

impl BulkScope {
    /// Toggles between single-session and all-in-tab scope.
    pub fn toggle(self) -> Self {
        match self {
            Self::Selected => Self::AllInTab,
            Self::AllInTab => Self::Selected,
        }
    }

    /// The sessions this scope covers, out of the `selected` one and the eligible ones `in_tab`.
    fn targets<'a>(
        self,
        selected: &'a AssignTarget,
        in_tab: &'a [AssignTarget],
    ) -> &'a [AssignTarget] {
        match self {
            Self::Selected => std::slice::from_ref(selected),
            Self::AllInTab => in_tab,
        }
    }

    /// Whether the scope can be toggled: always back to the selected session, but to the whole
    /// tab only when that covers another session than the selected one.
    fn can_toggle(self, selected: &AssignTarget, in_tab: &[AssignTarget]) -> bool {
        self == Self::AllInTab || in_tab.iter().any(|t| !t.is_same_session(selected))
    }

    /// Text of this scope in a dialog, with the number of sessions it covers. `place` says where
    /// the whole tab scope finds them.
    fn label(self, selected: &AssignTarget, in_tab: &[AssignTarget], place: &str) -> String {
        match (self, in_tab.len()) {
            (Self::Selected, _) => format!("Selected session ({})", selected.peer_label),
            (Self::AllInTab, 0) => format!("No eligible open session {place}"),
            (Self::AllInTab, 1) => format!("1 eligible open session {place}"),
            (Self::AllInTab, n) => format!("All {n} eligible open sessions {place}"),
        }
    }
}

/// How a model change is applied to live sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModelApplyMode {
    /// Type `/model <model>` into the live terminal without restarting.
    #[default]
    Live,
    /// Stop and restart the session with `--model=<model>`.
    Restart,
}

impl ModelApplyMode {
    /// Toggles between live `/model` and restart `--model`.
    pub fn toggle(self) -> Self {
        match self {
            Self::Live => Self::Restart,
            Self::Restart => Self::Live,
        }
    }
}

/// The models a dialog offers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ModelList {
    /// The provider has not answered yet.
    #[default]
    Loading,
    /// What the provider offers, which can be nothing.
    Loaded(Vec<ModelOption>),
    /// The provider could not say. The notice tells why.
    Failed,
}

impl ModelList {
    /// The models that can be picked: none unless they are loaded.
    pub fn options(&self) -> &[ModelOption] {
        match self {
            Self::Loaded(models) => models,
            Self::Loading | Self::Failed => &[],
        }
    }
}

/// Focused field in [`RestartSessionState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RestartField {
    /// Single session vs all sessions in tab.
    #[default]
    Scope,
    /// Optional model override (pick from list or type custom id).
    Model,
}

impl RestartField {
    /// Next field.
    pub fn next(self) -> Self {
        match self {
            Self::Scope => Self::Model,
            Self::Model => Self::Scope,
        }
    }
}

/// The "restart session(s)" dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartSessionState {
    /// Primary session being acted on.
    pub target: AssignTarget,
    /// Provider `agent_id` whose models are loaded.
    pub agent_id: String,
    /// Where the whole-tab scope finds its sessions: `in 'All'`, or `matching "api" in 'All'`
    /// while a search limits it.
    pub tab_place: String,
    /// Open sessions in the active tab that can be restarted. The app keeps them up to date
    /// while the dialog is open.
    pub tab_targets: Vec<AssignTarget>,
    /// Single session or all eligible open sessions in tab.
    pub scope: BulkScope,
    /// Currently focused field.
    pub focus: RestartField,
    /// Models returned by the provider.
    pub models: ModelList,
    /// Highlighted row in the model list (`0` = keep default / custom input, `1..=n` = `models`).
    pub selected_model: usize,
    /// Optional custom model name typed by the user.
    pub custom_model: TextArea,
    /// Inline validation error.
    pub error: Option<String>,
}

impl RestartSessionState {
    /// Creates a restart dialog for `target`.
    pub fn new(target: AssignTarget, tab_place: String, tab_targets: Vec<AssignTarget>) -> Self {
        let agent_id = target.agent_id.clone();
        Self {
            target,
            agent_id,
            tab_place,
            tab_targets,
            scope: BulkScope::Selected,
            focus: RestartField::Scope,
            models: ModelList::default(),
            selected_model: 0,
            custom_model: TextArea::single_line(MAX_MODEL_NAME_LEN),
            error: None,
        }
    }

    /// The sessions that submitting the dialog restarts.
    pub fn targets(&self) -> &[AssignTarget] {
        self.scope.targets(&self.target, &self.tab_targets)
    }

    /// Text of the chosen scope, with the number of sessions it covers.
    pub fn scope_label(&self) -> String {
        self.scope
            .label(&self.target, &self.tab_targets, &self.tab_place)
    }

    /// Whether the scope can be toggled now.
    pub fn can_toggle_scope(&self) -> bool {
        self.scope.can_toggle(&self.target, &self.tab_targets)
    }

    /// Toggles the scope, or says why there is nothing to toggle to.
    pub fn toggle_scope(&mut self) {
        if self.can_toggle_scope() {
            self.scope = self.scope.toggle();
            self.error = None;
        } else {
            self.error = Some(self.nothing_in_tab());
        }
    }

    /// Why the whole-tab scope is not available.
    pub fn nothing_in_tab(&self) -> String {
        format!("No other open session {} can be restarted", self.tab_place)
    }

    /// Number of rows in the model list: row 0 is "(keep current / custom)", followed by models.
    pub fn model_row_count(&self) -> usize {
        self.models.options().len() + 1
    }

    /// Returns the chosen model override, if any.
    pub fn chosen_model(&self) -> Option<String> {
        let typed = self.custom_model.text().trim();
        if !typed.is_empty() {
            return Some(typed.to_string());
        }
        self.selected_model
            .checked_sub(1)
            .and_then(|idx| self.models.options().get(idx))
            .map(|m| m.id.clone())
    }
}

/// Focused field in [`SelectModelState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectModelField {
    /// Pick from the model list or type a custom model id.
    #[default]
    Model,
    /// Single session vs all sessions in tab.
    Scope,
    /// Live `/model` vs Restart `--model`.
    Mode,
}

impl SelectModelField {
    /// Next field.
    pub fn next(self) -> Self {
        match self {
            Self::Model => Self::Scope,
            Self::Scope => Self::Mode,
            Self::Mode => Self::Model,
        }
    }

    /// Previous field.
    pub fn prev(self) -> Self {
        match self {
            Self::Model => Self::Mode,
            Self::Scope => Self::Model,
            Self::Mode => Self::Scope,
        }
    }
}

/// The "select model" dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectModelState {
    /// Primary session being acted on.
    pub target: AssignTarget,
    /// Provider `agent_id` whose models are loaded.
    pub agent_id: String,
    /// Current model reported on the session, if known.
    pub current_model: Option<String>,
    /// Where the whole-tab scope finds its sessions: `in 'All'`, or `matching "api" in 'All'`
    /// while a search limits it.
    pub tab_place: String,
    /// Open sessions in the active tab whose model can be switched live. The app keeps them and
    /// `tab_restart_targets` up to date while the dialog is open.
    pub tab_live_targets: Vec<AssignTarget>,
    /// Open sessions in the active tab that can be restarted.
    pub tab_restart_targets: Vec<AssignTarget>,
    /// Single session or all eligible open sessions in tab.
    pub scope: BulkScope,
    /// Live `/model` switch or restart with `--model`.
    pub mode: ModelApplyMode,
    /// Currently focused field.
    pub focus: SelectModelField,
    /// Models returned by the provider.
    pub models: ModelList,
    /// Highlighted index in `models`.
    pub selected_model: usize,
    /// Optional custom model name typed by the user (overrides list selection when non-empty).
    pub custom_model: TextArea,
    /// Inline validation error.
    pub error: Option<String>,
}

impl SelectModelState {
    /// Creates a select-model dialog for `target`.
    pub fn new(
        target: AssignTarget,
        current_model: Option<String>,
        tab_place: String,
        tab_live_targets: Vec<AssignTarget>,
        tab_restart_targets: Vec<AssignTarget>,
        default_mode: ModelApplyMode,
    ) -> Self {
        let agent_id = target.agent_id.clone();
        Self {
            target,
            agent_id,
            current_model,
            tab_place,
            tab_live_targets,
            tab_restart_targets,
            scope: BulkScope::Selected,
            mode: default_mode,
            focus: SelectModelField::Model,
            models: ModelList::default(),
            selected_model: 0,
            custom_model: TextArea::single_line(MAX_MODEL_NAME_LEN),
            error: None,
        }
    }

    /// Eligible open sessions in the active tab for the chosen mode.
    fn tab_targets(&self) -> &[AssignTarget] {
        match self.mode {
            ModelApplyMode::Live => &self.tab_live_targets,
            ModelApplyMode::Restart => &self.tab_restart_targets,
        }
    }

    /// The sessions that submitting the dialog switches or restarts.
    pub fn targets(&self) -> &[AssignTarget] {
        self.scope.targets(&self.target, self.tab_targets())
    }

    /// Text of the chosen scope, with the number of sessions it covers in the chosen mode.
    pub fn scope_label(&self) -> String {
        self.scope
            .label(&self.target, self.tab_targets(), &self.tab_place)
    }

    /// Whether the scope can be toggled now.
    pub fn can_toggle_scope(&self) -> bool {
        self.scope.can_toggle(&self.target, self.tab_targets())
    }

    /// Toggles the scope, or says why there is nothing to toggle to.
    pub fn toggle_scope(&mut self) {
        if self.can_toggle_scope() {
            self.scope = self.scope.toggle();
            self.error = None;
        } else {
            self.error = Some(self.nothing_in_tab());
        }
    }

    /// Why the whole-tab scope is not available in the chosen mode.
    pub fn nothing_in_tab(&self) -> String {
        let action = match self.mode {
            ModelApplyMode::Live => "switch models live",
            ModelApplyMode::Restart => "be restarted",
        };
        format!("No other open session {} can {action}", self.tab_place)
    }

    /// Returns the chosen model id (typed custom text wins, otherwise the highlighted list item).
    pub fn chosen_model(&self) -> Option<String> {
        let typed = self.custom_model.text().trim();
        if !typed.is_empty() {
            return Some(typed.to_string());
        }
        self.models
            .options()
            .get(self.selected_model)
            .map(|m| m.id.clone())
    }
}

/// Focused field in [`NewSessionState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NewSessionField {
    /// Provider selector (e.g. built-in or plugin providers).
    #[default]
    Agent,
    /// Working directory input.
    Directory,
    /// Optional initial prompt input.
    Prompt,
}

impl NewSessionField {
    /// Next field in tab order.
    pub fn next(self) -> Self {
        match self {
            Self::Agent => Self::Directory,
            Self::Directory => Self::Prompt,
            Self::Prompt => Self::Agent,
        }
    }

    /// Previous field in tab order.
    pub fn prev(self) -> Self {
        match self {
            Self::Agent => Self::Prompt,
            Self::Directory => Self::Agent,
            Self::Prompt => Self::Directory,
        }
    }
}

/// The "start new session" dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSessionState {
    /// Launchable providers (`supports_start_session == true`), in display order.
    pub providers: Vec<ProviderManifest>,
    /// Highlighted provider index into `providers`.
    pub selected_provider: usize,
    /// Working directory input.
    pub cwd: TextArea,
    /// Optional initial prompt input.
    pub prompt: TextArea,
    /// Currently focused field.
    pub focus: NewSessionField,
    /// Tab group the new session will be attached to, if started from a group tab.
    pub target_group: Option<String>,
    /// Control-plane session of `target_group`, if one is registered (registration instructions
    /// will be appended automatically on submit).
    pub control_plane: Option<SessionEndpoint>,
    /// Validation error from the last submit attempt.
    pub error: Option<String>,
}

impl NewSessionState {
    /// Creates a new dialog with `providers`, an optional pre-filled working directory, an
    /// optional tab group to attach the launched session to, and that group's control plane if
    /// any.
    pub fn new(
        providers: Vec<ProviderManifest>,
        default_cwd: Option<&str>,
        target_group: Option<String>,
        control_plane: Option<SessionEndpoint>,
    ) -> Self {
        let mut cwd = TextArea::single_line(MAX_CWD_CHARS);
        if let Some(dir) = default_cwd {
            cwd.insert_str(dir);
        }
        Self {
            providers,
            selected_provider: 0,
            cwd,
            prompt: TextArea::single_line(MAX_MESSAGE_CHARS),
            focus: NewSessionField::Agent,
            target_group,
            control_plane,
            error: None,
        }
    }

    /// The currently selected provider manifest, if any.
    pub fn provider(&self) -> Option<&ProviderManifest> {
        self.providers.get(self.selected_provider)
    }

    /// Moves the provider selection by `delta` (`-1` or `+1`), wrapping around.
    pub fn step_provider(&mut self, forward: bool) {
        let len = self.providers.len();
        if len == 0 {
            return;
        }
        self.selected_provider = if forward {
            (self.selected_provider + 1) % len
        } else {
            (self.selected_provider + len - 1) % len
        };
        self.error = None;
    }

    /// Selects the one-based provider number (`1..=providers.len()`).
    pub fn select_provider_number(&mut self, number: usize) {
        if let Some(idx) = number.checked_sub(1)
            && idx < self.providers.len()
        {
            self.selected_provider = idx;
            self.error = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picker(selected_idx: usize) -> AssignTabGroupState {
        AssignTabGroupState {
            target: AssignTarget {
                agent_id: "a".into(),
                session_id: "s".into(),
                peer_label: "s".into(),
            },
            session_title: "t".into(),
            options: vec!["A".into(), "B".into()],
            selected_idx,
        }
    }

    #[test]
    fn set_options_keeps_the_highlight_in_range() {
        let mut state = picker(3);
        state.set_options(vec!["A".into()]);
        assert_eq!((state.row_count(), state.selected_idx), (3, 2));
    }

    #[test]
    fn only_the_detail_variant_exposes_a_detail_view() {
        assert!(Modal::None.detail().is_none());
        assert!(Modal::AssignTabGroup(picker(0)).detail_mut().is_none());
    }
}
