//! State for the Factory Manager input bar and the Factory blueprint/unit modal.

use super::{FactoryModelState, TextArea};
use crate::factories::{
    DEFAULT_FACTORY_AGENT_ID, FactoryBlueprint, MAX_DOC_PATH_CHARS, MAX_UNIT_ROLE_CHARS,
    MAX_UNIT_TITLE_CHARS, UnitEdit, UnitSpec,
};
use crate::factory_choice::AgentChoice;
use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;
use crate::tui::widgets::detail::composer::{ComposerRows, composer_rows};
use panoptes_dash_core::adapter::ModelChoice;
use panoptes_dash_core::terminal::MAX_MESSAGE_CHARS;
use std::cell::RefCell;

/// Inline message composer rendered below the Summary bar on active Factory tabs.
///
/// Only the Factory Manager receives messages from this input; direct messaging to individual
/// factory units is blocked.
#[derive(Debug, Clone)]
pub struct FactoryInputState {
    /// Whether keyboard input is currently directed to this input box.
    pub focused: bool,
    /// Multi-line message editor.
    pub editor: TextArea,
    /// Validation or delivery error displayed on the box border.
    pub error: Option<String>,
    /// Draft held while delivery is in flight so a failed send restores it.
    pub unsent: Option<String>,
    /// Wrapped rows cached for `(editor.revision(), width)`.
    cache: RefCell<Option<(u64, usize, ComposerRows)>>,
}

impl Default for FactoryInputState {
    fn default() -> Self {
        Self {
            focused: false,
            editor: TextArea::multi_line(MAX_MESSAGE_CHARS),
            error: None,
            unsent: None,
            cache: RefCell::new(None),
        }
    }
}

impl PartialEq for FactoryInputState {
    fn eq(&self, other: &Self) -> bool {
        self.focused == other.focused
            && self.editor == other.editor
            && self.error == other.error
            && self.unsent == other.unsent
    }
}

impl Eq for FactoryInputState {}

impl FactoryInputState {
    /// Returns the wrapped rows cached for `width`, rebuilding them only when text, cursor, or
    /// width changed.
    pub fn cached_rows(&self, width: usize) -> ComposerRows {
        let rev = self.editor.revision();
        if let Some((cached_rev, cached_width, rows)) = self.cache.borrow().as_ref()
            && *cached_rev == rev
            && *cached_width == width
        {
            return rows.clone();
        }
        let rows = composer_rows(self.editor.text(), self.editor.cursor(), width);
        *self.cache.borrow_mut() = Some((rev, width, rows.clone()));
        rows
    }

    /// Restores a failed draft and marks the input focused with `error`.
    pub fn restore_draft(&mut self, draft: &str, error: String) {
        self.editor = TextArea::multi_line(MAX_MESSAGE_CHARS);
        self.editor.insert_str(draft);
        self.error = Some(error);
        self.focused = true;
    }

    /// Unfocuses the input and clears transient error state (e.g. when changing tabs).
    pub fn reset_focus(&mut self) {
        self.focused = false;
        self.error = None;
    }
}

/// Top-level state for [`Modal::Factory`](super::Modal::Factory).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoryModalState {
    /// Currently active sub-view inside the modal.
    pub view: FactoryModalView,
}

impl FactoryModalState {
    /// Opens the blueprint list view, highlighting `selected_idx`.
    pub fn list(selected_idx: usize) -> Self {
        Self {
            view: FactoryModalView::List { selected_idx },
        }
    }

    /// Opens the unit editor directly for an existing blueprint (used when pressing `+` on a
    /// Factory tab).
    pub fn add_unit_to(blueprint: &FactoryBlueprint) -> Self {
        let bp_state = BlueprintEditorState::from_blueprint(blueprint, true);
        let unit_state = UnitEditorState::new();
        Self {
            view: FactoryModalView::UnitEditor {
                blueprint: Box::new(bp_state),
                unit: Box::new(unit_state),
            },
        }
    }
}

/// Views inside [`FactoryModalState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FactoryModalView {
    /// Saved factory blueprints (start, edit, create, delete).
    List {
        /// Highlighted index in `FactoryStore::blueprints()`.
        selected_idx: usize,
    },
    /// Create or edit a factory blueprint.
    BlueprintEditor(Box<BlueprintEditorState>),
    /// Add or edit a unit inside a blueprint.
    UnitEditor {
        /// Parent blueprint editor state preserved while editing a unit.
        blueprint: Box<BlueprintEditorState>,
        /// Unit editor state.
        unit: Box<UnitEditorState>,
    },
    /// Choose what the factory or unit being edited runs on.
    ModelPicker(Box<FactoryModelState>),
}

/// Focused section inside [`BlueprintEditorState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlueprintField {
    /// Blueprint name input.
    #[default]
    Name,
    /// Optional working directory input.
    Directory,
    /// Agent, model and effort of the manager and units.
    RunsOn,
    /// Unit list (add / edit / delete units).
    Units,
    /// Save Blueprint / Save & Start Factory buttons.
    Actions,
}

/// Selected action button inside [`BlueprintEditorState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlueprintActionButton {
    /// Save the blueprint without starting sessions.
    Save,
    /// Save the blueprint and start the factory (manager + units).
    #[default]
    SaveAndStart,
}

/// State of the factory blueprint editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlueprintEditorState {
    /// Original blueprint name when editing an existing blueprint (`None` when creating new).
    pub original_name: Option<String>,
    /// Blueprint name input.
    pub name: TextArea,
    /// Optional working directory input.
    pub cwd: TextArea,
    /// Agent of the manager, and of units without their own.
    pub agent_id: String,
    /// Model and effort on that agent.
    pub model: ModelChoice,
    /// Units defined in this blueprint.
    pub units: Vec<UnitSpec>,
    /// Renamed and removed units, for a running factory to follow.
    pub edits: Vec<UnitEdit>,
    /// Highlighted row in the units list (`0..units.len()` = existing units, `units.len()` = add).
    pub selected_unit: usize,
    /// Highlighted button in the Actions row.
    pub action_btn: BlueprintActionButton,
    /// Currently focused section.
    pub focus: BlueprintField,
    /// Validation error from the last action.
    pub error: Option<String>,
    /// `true` when the unit editor was opened directly from a Factory tab's `+` action.
    pub opened_directly: bool,
}

impl BlueprintEditorState {
    /// Starts a blank blueprint editor pre-filled with `default_cwd`.
    pub fn new(default_cwd: Option<&str>) -> Self {
        let mut cwd = TextArea::single_line(MAX_DOC_PATH_CHARS);
        if let Some(dir) = default_cwd {
            cwd.insert_str(dir);
        }
        Self {
            original_name: None,
            name: TextArea::single_line(MAX_TAB_GROUP_NAME_CHARS),
            cwd,
            agent_id: DEFAULT_FACTORY_AGENT_ID.to_string(),
            model: ModelChoice::default(),
            units: Vec::new(),
            edits: Vec::new(),
            selected_unit: 0,
            action_btn: BlueprintActionButton::SaveAndStart,
            focus: BlueprintField::Name,
            error: None,
            opened_directly: false,
        }
    }

    /// Loads an existing blueprint into the editor.
    pub fn from_blueprint(bp: &FactoryBlueprint, opened_directly: bool) -> Self {
        let mut name = TextArea::single_line(MAX_TAB_GROUP_NAME_CHARS);
        name.insert_str(&bp.name);
        let mut cwd = TextArea::single_line(MAX_DOC_PATH_CHARS);
        if let Some(dir) = bp.cwd.as_deref() {
            cwd.insert_str(dir);
        }
        Self {
            original_name: Some(bp.name.clone()),
            name,
            cwd,
            agent_id: bp.agent_id.clone(),
            model: bp.manager_choice().model,
            units: bp.units.clone(),
            edits: Vec::new(),
            selected_unit: 0,
            action_btn: BlueprintActionButton::SaveAndStart,
            focus: BlueprintField::Name,
            error: None,
            opened_directly,
        }
    }

    /// Builds a [`FactoryBlueprint`] from the editor's current fields.
    pub fn to_blueprint(&self) -> FactoryBlueprint {
        let cwd_text = self.cwd.text().trim();
        FactoryBlueprint {
            name: self.name.text().to_string(),
            cwd: (!cwd_text.is_empty()).then(|| cwd_text.to_string()),
            agent_id: self.agent_id.clone(),
            model: self.model.model.clone(),
            effort: self.model.effort.clone(),
            units: self.units.clone(),
        }
    }

    /// What the factory runs on.
    pub fn choice(&self) -> AgentChoice {
        AgentChoice {
            agent_id: self.agent_id.clone(),
            model: self.model.clone(),
        }
    }

    /// Makes the factory run on `choice`.
    pub fn set_choice(&mut self, choice: AgentChoice) {
        self.agent_id = choice.agent_id;
        self.model = choice.model;
        self.error = None;
    }

    /// Moves focus forward across blueprint fields.
    pub fn next_field(&mut self) {
        self.focus = match self.focus {
            BlueprintField::Name => BlueprintField::Directory,
            BlueprintField::Directory => BlueprintField::RunsOn,
            BlueprintField::RunsOn => BlueprintField::Units,
            BlueprintField::Units => BlueprintField::Actions,
            BlueprintField::Actions => BlueprintField::Name,
        };
    }

    /// Moves focus backward across blueprint fields.
    pub fn prev_field(&mut self) {
        self.focus = match self.focus {
            BlueprintField::Name => BlueprintField::Actions,
            BlueprintField::Directory => BlueprintField::Name,
            BlueprintField::RunsOn => BlueprintField::Directory,
            BlueprintField::Units => BlueprintField::RunsOn,
            BlueprintField::Actions => BlueprintField::Units,
        };
    }

    /// Number of rows in the units list (existing units plus `+ Add unit`).
    pub fn unit_row_count(&self) -> usize {
        self.units.len() + 1
    }

    /// Moves the unit highlight down/up within bounds.
    pub fn step_unit(&mut self, forward: bool) {
        let max = self.unit_row_count().saturating_sub(1);
        self.selected_unit = if forward {
            (self.selected_unit + 1).min(max)
        } else {
            self.selected_unit.saturating_sub(1)
        };
    }

    /// Replaces the unit at `index`, which exists.
    pub fn replace_unit(&mut self, index: usize, unit: UnitSpec) {
        let before = std::mem::replace(&mut self.units[index], unit);
        let now = &self.units[index].title;
        if before.title != *now {
            self.edits.push(UnitEdit::Renamed {
                from: before.title,
                to: now.clone(),
            });
        }
        self.selected_unit = index;
    }

    /// Removes the highlighted unit, if one is.
    pub fn remove_selected_unit(&mut self) {
        if self.selected_unit < self.units.len() {
            let removed = self.units.remove(self.selected_unit);
            self.edits.push(UnitEdit::Removed(removed.title));
            self.error = None;
        }
    }

    /// Toggles the focused action button.
    pub fn toggle_action_btn(&mut self) {
        self.action_btn = match self.action_btn {
            BlueprintActionButton::Save => BlueprintActionButton::SaveAndStart,
            BlueprintActionButton::SaveAndStart => BlueprintActionButton::Save,
        };
    }
}

/// Focused field inside [`UnitEditorState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnitField {
    /// Tile title for the unit.
    #[default]
    Title,
    /// Multi-line role description.
    Role,
    /// Agent, model and effort of this unit.
    RunsOn,
    /// Optional document path input (press Enter to attach).
    DocumentInput,
    /// List of already attached documents (selectable for removal).
    DocumentList,
    /// `Work in sub-unit` checkbox (enables sub-agents).
    WorkInSubUnit,
    /// Save Unit button.
    Save,
}

/// State of the add/edit unit dialog inside a factory blueprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitEditorState {
    /// Index in `BlueprintEditorState::units` when editing an existing unit.
    pub editing_index: Option<usize>,
    /// Unit title (used as tile title).
    pub title: TextArea,
    /// Unit role description.
    pub role: TextArea,
    /// Path input for attaching a document.
    pub doc_input: TextArea,
    /// Attached document paths.
    pub attached_documents: Vec<String>,
    /// Highlighted index in `attached_documents`.
    pub selected_doc: usize,
    /// Whether this unit enables sub-agents.
    pub work_in_sub_unit: bool,
    /// The unit's own agent (`None` = all of the blueprint's choice).
    pub agent_id: Option<String>,
    /// Model and effort on that agent.
    pub model: ModelChoice,
    /// Currently focused field.
    pub focus: UnitField,
    /// Validation error from the last save/attach attempt.
    pub error: Option<String>,
}

impl Default for UnitEditorState {
    fn default() -> Self {
        Self::new()
    }
}

impl UnitEditorState {
    /// Starts an empty unit editor.
    pub fn new() -> Self {
        Self {
            editing_index: None,
            title: TextArea::single_line(MAX_UNIT_TITLE_CHARS),
            role: TextArea::multi_line(MAX_UNIT_ROLE_CHARS),
            doc_input: TextArea::single_line(MAX_DOC_PATH_CHARS),
            attached_documents: Vec::new(),
            selected_doc: 0,
            work_in_sub_unit: false,
            agent_id: None,
            model: ModelChoice::default(),
            focus: UnitField::Title,
            error: None,
        }
    }

    /// Loads an existing unit into the editor.
    pub fn from_unit(index: usize, unit: &UnitSpec) -> Self {
        let mut title = TextArea::single_line(MAX_UNIT_TITLE_CHARS);
        title.insert_str(&unit.title);
        let mut role = TextArea::multi_line(MAX_UNIT_ROLE_CHARS);
        role.insert_str(&unit.role);
        Self {
            editing_index: Some(index),
            title,
            role,
            doc_input: TextArea::single_line(MAX_DOC_PATH_CHARS),
            attached_documents: unit.attached_documents.clone(),
            selected_doc: 0,
            work_in_sub_unit: unit.work_in_sub_unit,
            agent_id: unit.agent_id.clone(),
            model: ModelChoice::new(unit.model.as_deref(), unit.effort.as_deref()),
            focus: UnitField::Title,
            error: None,
        }
    }

    /// Builds a [`UnitSpec`] from the editor's current fields.
    pub fn to_unit(&self) -> UnitSpec {
        UnitSpec {
            title: self.title.text().to_string(),
            role: self.role.text().to_string(),
            attached_documents: self.attached_documents.clone(),
            work_in_sub_unit: self.work_in_sub_unit,
            agent_id: self.agent_id.clone(),
            model: self.model.model.clone(),
            effort: self.model.effort.clone(),
        }
    }

    /// What the unit runs on, or `None` for the blueprint's choice.
    pub fn choice(&self) -> Option<AgentChoice> {
        self.to_unit().own_choice()
    }

    /// Makes the unit run on `choice`, or on the blueprint's.
    pub fn set_choice(&mut self, choice: Option<AgentChoice>) {
        (self.agent_id, self.model) = match choice {
            Some(choice) => (Some(choice.agent_id), choice.model),
            None => (None, ModelChoice::default()),
        };
        self.error = None;
    }

    /// Moves focus forward across unit editor fields (skipping empty document list).
    pub fn next_field(&mut self) {
        self.focus = match self.focus {
            UnitField::Title => UnitField::Role,
            UnitField::Role => UnitField::RunsOn,
            UnitField::RunsOn => UnitField::DocumentInput,
            UnitField::DocumentInput => {
                if self.attached_documents.is_empty() {
                    UnitField::WorkInSubUnit
                } else {
                    UnitField::DocumentList
                }
            }
            UnitField::DocumentList => UnitField::WorkInSubUnit,
            UnitField::WorkInSubUnit => UnitField::Save,
            UnitField::Save => UnitField::Title,
        };
    }

    /// Moves focus backward across unit editor fields (skipping empty document list).
    pub fn prev_field(&mut self) {
        self.focus = match self.focus {
            UnitField::Title => UnitField::Save,
            UnitField::Role => UnitField::Title,
            UnitField::RunsOn => UnitField::Role,
            UnitField::DocumentInput => UnitField::RunsOn,
            UnitField::DocumentList => UnitField::DocumentInput,
            UnitField::WorkInSubUnit => {
                if self.attached_documents.is_empty() {
                    UnitField::DocumentInput
                } else {
                    UnitField::DocumentList
                }
            }
            UnitField::Save => UnitField::WorkInSubUnit,
        };
    }

    /// Attaches the trimmed document path from `doc_input` if non-empty and not duplicated.
    pub fn attach_current_doc(&mut self) -> bool {
        let trimmed = self.doc_input.text().trim();
        if trimmed.is_empty() {
            return false;
        }
        if trimmed.chars().any(char::is_control) {
            self.error = Some("Document path must not contain control characters".into());
            return false;
        }
        let path = trimmed.to_string();
        if !self.attached_documents.iter().any(|d| d == &path) {
            self.attached_documents.push(path);
            self.selected_doc = self.attached_documents.len().saturating_sub(1);
        }
        self.doc_input = TextArea::single_line(MAX_DOC_PATH_CHARS);
        self.error = None;
        true
    }

    /// Removes the currently selected document from `attached_documents`.
    pub fn remove_selected_doc(&mut self) -> bool {
        if self.attached_documents.is_empty() {
            return false;
        }
        let idx = self.selected_doc.min(self.attached_documents.len() - 1);
        self.attached_documents.remove(idx);
        if self.attached_documents.is_empty() {
            self.selected_doc = 0;
            if self.focus == UnitField::DocumentList {
                self.focus = UnitField::DocumentInput;
            }
        } else {
            self.selected_doc = self.selected_doc.min(self.attached_documents.len() - 1);
        }
        self.error = None;
        true
    }
}
