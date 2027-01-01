//! State of the dialog that names another factory and chooses its folder.

use super::factory::FactoryModalView;
use super::text_area::TextArea;
use crate::factories::{FactoryBlueprint, MAX_DOC_PATH_CHARS};
use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;

/// Focused input of [`NewFactoryState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NewFactoryField {
    /// Name of the factory and its tab.
    #[default]
    Name,
    /// Folder its sessions run in.
    Folder,
}

/// What to start from a blueprint that has a factory already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFactoryState {
    /// Name of the blueprint.
    pub blueprint: String,
    /// Name input.
    pub name: TextArea,
    /// Folder input.
    pub folder: TextArea,
    /// The input that has the focus.
    pub focus: NewFactoryField,
    /// Why the last attempt was refused.
    pub error: Option<String>,
    /// The view to return to.
    pub back: Box<FactoryModalView>,
}

impl NewFactoryState {
    /// The dialog for `blueprint`, suggesting `name` and the blueprint's folder.
    pub fn new(blueprint: &FactoryBlueprint, name: &str, back: FactoryModalView) -> Self {
        let mut dialog = Self {
            blueprint: blueprint.name.clone(),
            name: TextArea::single_line(MAX_TAB_GROUP_NAME_CHARS),
            folder: TextArea::single_line(MAX_DOC_PATH_CHARS),
            focus: NewFactoryField::Name,
            error: None,
            back: Box::new(back),
        };
        dialog.name.insert_str(name);
        dialog
            .folder
            .insert_str(blueprint.cwd.as_deref().unwrap_or_default());
        dialog
    }

    /// Moves the focus to the other input.
    pub fn switch_field(&mut self) {
        self.focus = match self.focus {
            NewFactoryField::Name => NewFactoryField::Folder,
            NewFactoryField::Folder => NewFactoryField::Name,
        };
    }

    /// The input that has the focus.
    pub fn focused(&mut self) -> &mut TextArea {
        match self.focus {
            NewFactoryField::Name => &mut self.name,
            NewFactoryField::Folder => &mut self.folder,
        }
    }
}
