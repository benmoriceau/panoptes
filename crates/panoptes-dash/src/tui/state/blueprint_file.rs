//! State of the dialog that exports a blueprint to a folder or imports one from a file.

use super::factory::FactoryModalView;
use super::text_area::TextArea;
use crate::factories::MAX_DOC_PATH_CHARS;
use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;

/// Whether the dialog is exporting a blueprint or importing one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlueprintFileMode {
    /// Export the named blueprint to `<folder>/<name>.blueprint.json`.
    Export {
        /// Canonical name of the blueprint being exported.
        blueprint: String,
    },
    /// Import a blueprint from a JSON file, optionally under a new name.
    Import,
}

/// Focused input of [`BlueprintFileState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlueprintFileField {
    /// Folder (export) or file path (import).
    #[default]
    Path,
    /// Optional blueprint name override (import only).
    Name,
}

/// Dialog asking for a folder to export to, or a file (and optional name) to import from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlueprintFileState {
    /// Export or import.
    pub mode: BlueprintFileMode,
    /// Folder path (export) or file path (import).
    pub path: TextArea,
    /// Optional replacement blueprint name (import only).
    pub name: TextArea,
    /// The input that has the focus.
    pub focus: BlueprintFileField,
    /// Validation or I/O error shown in the dialog.
    pub error: Option<String>,
    /// Ticket of the in-flight export or read effect, if any.
    pub pending_ticket: Option<u64>,
    /// The factory modal view to return to on cancel or completion.
    pub back: Box<FactoryModalView>,
}

impl BlueprintFileState {
    /// Opens the export dialog for `blueprint`, pre-filling `default_folder` if available.
    pub fn export(blueprint: &str, default_folder: Option<&str>, back: FactoryModalView) -> Self {
        let mut path = TextArea::single_line(MAX_DOC_PATH_CHARS);
        if let Some(dir) = default_folder {
            path.insert_str(dir);
        }
        Self {
            mode: BlueprintFileMode::Export {
                blueprint: blueprint.to_string(),
            },
            path,
            name: TextArea::single_line(MAX_TAB_GROUP_NAME_CHARS),
            focus: BlueprintFileField::Path,
            error: None,
            pending_ticket: None,
            back: Box::new(back),
        }
    }

    /// Opens the import dialog with empty file and optional name inputs.
    pub fn import(back: FactoryModalView) -> Self {
        Self {
            mode: BlueprintFileMode::Import,
            path: TextArea::single_line(MAX_DOC_PATH_CHARS),
            name: TextArea::single_line(MAX_TAB_GROUP_NAME_CHARS),
            focus: BlueprintFileField::Path,
            error: None,
            pending_ticket: None,
            back: Box::new(back),
        }
    }

    /// Whether an export or read effect is currently in flight.
    pub fn is_busy(&self) -> bool {
        self.pending_ticket.is_some()
    }

    /// Whether this dialog is in import mode.
    pub fn is_import(&self) -> bool {
        matches!(self.mode, BlueprintFileMode::Import)
    }

    /// Moves focus to the other input (no-op when exporting, which has only one input).
    pub fn switch_field(&mut self) {
        if self.is_import() {
            self.focus = match self.focus {
                BlueprintFileField::Path => BlueprintFileField::Name,
                BlueprintFileField::Name => BlueprintFileField::Path,
            };
        }
    }

    /// The input that currently has focus.
    pub fn focused(&mut self) -> &mut TextArea {
        if self.is_import() && self.focus == BlueprintFileField::Name {
            &mut self.name
        } else {
            &mut self.path
        }
    }
}
