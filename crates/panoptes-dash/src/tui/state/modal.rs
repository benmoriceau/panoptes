//! The one overlay open over the tile grid, and the state of each dialog.
//!
//! Exactly one of the dialogs or the detail view can be open: [`Modal`] makes two open at
//! once (or a composer without a detail view) unrepresentable.

use super::{DetailState, TextArea};
use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;
use panoptes_dash_core::terminal::MAX_MESSAGE_CHARS;
use panoptes_dash_protocol::{ProviderManifest, SessionSnapshot};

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
    /// "Remove this session from the dashboard?"
    ConfirmDelete(Box<ConfirmDeleteState>),
    /// "Delete this tab group?"
    ConfirmDeleteTabGroup(ConfirmDeleteTabGroupState),
    /// The conversation detail view (with its optional message composer).
    Detail(Box<DetailState>),
}

impl Modal {
    /// The detail view, if it is open.
    pub fn detail(&self) -> Option<&DetailState> {
        match self {
            Modal::Detail(detail) => Some(detail),
            _ => None,
        }
    }

    /// The detail view, mutably, if it is open.
    pub fn detail_mut(&mut self) -> Option<&mut DetailState> {
        match self {
            Modal::Detail(detail) => Some(detail),
            _ => None,
        }
    }
}

/// The session a tab group dialog acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignTarget {
    /// Agent id of the session.
    pub agent_id: String,
    /// Session id.
    pub session_id: String,
    /// Short label used in notices (peer name or id prefix).
    pub peer_label: String,
}

/// The "new tab group" name dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTabGroupState {
    /// The name being typed.
    pub editor: TextArea,
    /// Validation error from the last create attempt.
    pub error: Option<String>,
    /// Session to assign to the tab group once it is created.
    pub assign_on_create: Option<AssignTarget>,
}

impl NewTabGroupState {
    /// An empty dialog, optionally assigning `target` to the created tab group.
    pub fn new(assign_on_create: Option<AssignTarget>) -> Self {
        Self {
            editor: TextArea::single_line(MAX_TAB_GROUP_NAME_CHARS),
            error: None,
            assign_on_create,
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

/// The delete confirmation dialog.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfirmDeleteState {
    /// The session to remove, as it was when the dialog opened.
    pub session: SessionSnapshot,
}

/// The delete-tab-group confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmDeleteTabGroupState {
    /// Name of the tab group to delete.
    pub name: String,
    /// Number of currently loaded sessions assigned to this tab group.
    pub tile_count: usize,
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
    /// Validation error from the last submit attempt.
    pub error: Option<String>,
}

impl NewSessionState {
    /// Creates a new dialog with `providers`, an optional pre-filled working directory, and an
    /// optional tab group to attach the launched session to.
    pub fn new(
        providers: Vec<ProviderManifest>,
        default_cwd: Option<&str>,
        target_group: Option<String>,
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
