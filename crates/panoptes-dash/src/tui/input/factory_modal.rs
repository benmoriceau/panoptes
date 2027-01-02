//! Keys and paste handling for [`FactoryModalState`].

use super::factory_model::FactoryDialogOutcome;
use super::paste_into;
use crate::factories::{FactoryStore, UnitSpec};
use crate::tui::action::{Action, FactoryRowAction};
use crate::tui::keymap::{
    BlueprintEditorCommand, EditCommand, FACTORY_BLUEPRINT, FACTORY_LIST, FACTORY_UNIT,
    FactoryListCommand, UnitEditorCommand, resolve, typed_char,
};
use crate::tui::state::{
    BlueprintActionButton, BlueprintEditorState, BlueprintField, BlueprintFileState,
    FactoryModalState, FactoryModalView, FactoryRow, UnitEditorState, UnitField,
};
use crossterm::event::KeyEvent;

/// What a key press in the dialog leads to.
enum Transition {
    None,
    Action(Action),
    ToView(FactoryModalView),
}

impl FactoryModalState {
    /// Handles a key press inside the factory modal, returning an [`Action`] when the app must
    /// persist, start, delete, or close.
    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        rows: &[FactoryRow<'_>],
        default_cwd: Option<&str>,
    ) -> Option<Action> {
        let transition = match &mut self.view {
            FactoryModalView::List {
                selected_idx,
                error,
            } => {
                *error = None;
                let row = rows.get(*selected_idx);
                match resolve(FACTORY_LIST, &key) {
                    Some(FactoryListCommand::Close) => Transition::Action(Action::CloseModal),
                    Some(FactoryListCommand::SelectNext) => {
                        *selected_idx = (*selected_idx + 1).min(rows.len().saturating_sub(1));
                        Transition::None
                    }
                    Some(FactoryListCommand::SelectPrev) => {
                        *selected_idx = selected_idx.saturating_sub(1);
                        Transition::None
                    }
                    Some(FactoryListCommand::NewBlueprint) => new_blueprint(default_cwd),
                    Some(FactoryListCommand::EditBlueprint) => match row {
                        Some(FactoryRow::Blueprint(bp)) => {
                            Transition::ToView(FactoryModalView::BlueprintEditor(Box::new(
                                BlueprintEditorState::from_blueprint(bp),
                            )))
                        }
                        Some(FactoryRow::Factory(..)) => {
                            Transition::Action(Action::ExplainFactoryRow(FactoryRowAction::Edit))
                        }
                        None => Transition::None,
                    },
                    Some(FactoryListCommand::ExportBlueprint) => match row {
                        Some(FactoryRow::Blueprint(bp)) => {
                            let back = FactoryModalView::List {
                                selected_idx: *selected_idx,
                                error: None,
                            };
                            Transition::ToView(FactoryModalView::BlueprintFile(Box::new(
                                BlueprintFileState::export(&bp.name, default_cwd, back),
                            )))
                        }
                        Some(FactoryRow::Factory(..)) => {
                            Transition::Action(Action::ExplainFactoryRow(FactoryRowAction::Export))
                        }
                        None => Transition::None,
                    },
                    Some(FactoryListCommand::ImportBlueprint) => {
                        let back = FactoryModalView::List {
                            selected_idx: *selected_idx,
                            error: None,
                        };
                        Transition::ToView(FactoryModalView::BlueprintFile(Box::new(
                            BlueprintFileState::import(back),
                        )))
                    }
                    Some(FactoryListCommand::Start) => match row {
                        Some(FactoryRow::Blueprint(bp)) => {
                            Transition::Action(Action::StartBlueprint(bp.name.clone()))
                        }
                        Some(FactoryRow::Factory(factory, _)) => {
                            Transition::Action(Action::StartMissing(factory.group.clone()))
                        }
                        None => new_blueprint(default_cwd),
                    },
                    Some(FactoryListCommand::DeleteBlueprint) => match row {
                        Some(FactoryRow::Blueprint(bp)) => {
                            Transition::Action(Action::DeleteFactoryBlueprint(bp.name.clone()))
                        }
                        Some(FactoryRow::Factory(..)) => {
                            Transition::Action(Action::ExplainFactoryRow(FactoryRowAction::Delete))
                        }
                        None => Transition::None,
                    },
                    None => Transition::None,
                }
            }
            FactoryModalView::BlueprintEditor(bp) => match resolve(FACTORY_BLUEPRINT, &key) {
                Some(BlueprintEditorCommand::Cancel) => {
                    Transition::ToView(FactoryModalState::list(0).view)
                }
                Some(BlueprintEditorCommand::NextField) => {
                    bp.next_field();
                    Transition::None
                }
                Some(BlueprintEditorCommand::PrevField) => {
                    bp.prev_field();
                    Transition::None
                }
                Some(BlueprintEditorCommand::Save) => {
                    Transition::Action(Action::SaveFactoryBlueprint { start_after: false })
                }
                Some(BlueprintEditorCommand::SaveAndStart) => {
                    Transition::Action(Action::SaveFactoryBlueprint { start_after: true })
                }
                Some(BlueprintEditorCommand::AddUnit) => {
                    let parent = bp.clone();
                    Transition::ToView(FactoryModalView::UnitEditor {
                        blueprint: parent,
                        unit: Box::new(UnitEditorState::new()),
                    })
                }
                Some(BlueprintEditorCommand::DeleteUnit) => {
                    if bp.focus == BlueprintField::Units {
                        bp.remove_selected_unit();
                    }
                    Transition::None
                }
                Some(BlueprintEditorCommand::Activate) => match bp.focus {
                    BlueprintField::Name => {
                        bp.next_field();
                        Transition::None
                    }
                    BlueprintField::Directory => {
                        bp.next_field();
                        Transition::None
                    }
                    BlueprintField::RunsOn => Transition::Action(Action::OpenFactoryModelPicker),
                    BlueprintField::Units => {
                        let unit = if let Some(existing) = bp.units.get(bp.selected_unit) {
                            UnitEditorState::from_unit(bp.selected_unit, existing)
                        } else {
                            UnitEditorState::new()
                        };
                        Transition::ToView(FactoryModalView::UnitEditor {
                            blueprint: bp.clone(),
                            unit: Box::new(unit),
                        })
                    }
                    BlueprintField::Actions => Transition::Action(Action::SaveFactoryBlueprint {
                        start_after: bp.action_btn == BlueprintActionButton::SaveAndStart,
                    }),
                },
                Some(BlueprintEditorCommand::Edit(cmd)) => match bp.focus {
                    BlueprintField::Name => {
                        if bp.name.apply(cmd) {
                            bp.error = None;
                        }
                        Transition::None
                    }
                    BlueprintField::Directory => {
                        if bp.cwd.apply(cmd) {
                            bp.error = None;
                        }
                        Transition::None
                    }
                    BlueprintField::RunsOn => Transition::None,
                    BlueprintField::Units => {
                        match cmd {
                            EditCommand::Down => bp.step_unit(true),
                            EditCommand::Up => bp.step_unit(false),
                            _ => {}
                        }
                        Transition::None
                    }
                    BlueprintField::Actions => {
                        if matches!(cmd, EditCommand::Left | EditCommand::Right) {
                            bp.toggle_action_btn();
                        }
                        Transition::None
                    }
                },
                None => {
                    if let Some(ch) = typed_char(&key) {
                        match bp.focus {
                            BlueprintField::Name => {
                                let mut buf = [0u8; 4];
                                if bp.name.insert_str(ch.encode_utf8(&mut buf)) > 0 {
                                    bp.error = None;
                                }
                            }
                            BlueprintField::Directory => {
                                let mut buf = [0u8; 4];
                                if bp.cwd.insert_str(ch.encode_utf8(&mut buf)) > 0 {
                                    bp.error = None;
                                }
                            }
                            BlueprintField::RunsOn => {
                                if ch == ' ' {
                                    return Some(Action::OpenFactoryModelPicker);
                                }
                            }
                            BlueprintField::Units => match ch {
                                'j' => bp.step_unit(true),
                                'k' => bp.step_unit(false),
                                'a' => {
                                    return self.open_add_unit();
                                }
                                'd' | 'x' => bp.remove_selected_unit(),
                                ' ' => {
                                    let unit =
                                        if let Some(existing) = bp.units.get(bp.selected_unit) {
                                            UnitEditorState::from_unit(bp.selected_unit, existing)
                                        } else {
                                            UnitEditorState::new()
                                        };
                                    return self.switch_to_unit_editor(unit);
                                }
                                _ => {}
                            },
                            BlueprintField::Actions => match ch {
                                'h' | 'l' | ' ' => bp.toggle_action_btn(),
                                's' => {
                                    return Some(Action::SaveFactoryBlueprint {
                                        start_after: false,
                                    });
                                }
                                _ => {}
                            },
                        }
                    }
                    Transition::None
                }
            },
            FactoryModalView::UnitEditor { blueprint, unit } => match resolve(FACTORY_UNIT, &key) {
                Some(UnitEditorCommand::Cancel) => {
                    if blueprint.factory.is_some() {
                        Transition::Action(Action::CloseModal)
                    } else {
                        Transition::ToView(FactoryModalView::BlueprintEditor(blueprint.clone()))
                    }
                }
                Some(UnitEditorCommand::NextField) => {
                    unit.next_field();
                    Transition::None
                }
                Some(UnitEditorCommand::PrevField) => {
                    unit.prev_field();
                    Transition::None
                }
                Some(UnitEditorCommand::Newline) => {
                    if unit.focus == UnitField::Role {
                        unit.role.insert_str("\n");
                        unit.error = None;
                    }
                    Transition::None
                }
                Some(UnitEditorCommand::RemoveDoc) => {
                    if unit.focus == UnitField::DocumentList {
                        unit.remove_selected_doc();
                    }
                    Transition::None
                }
                Some(UnitEditorCommand::Save) => save_unit(blueprint, unit),
                Some(UnitEditorCommand::Activate) => match unit.focus {
                    UnitField::DocumentInput => {
                        if unit.doc_input.text().trim().is_empty() {
                            unit.next_field();
                        } else {
                            unit.attach_current_doc();
                        }
                        Transition::None
                    }
                    UnitField::RunsOn => Transition::Action(Action::OpenFactoryModelPicker),
                    UnitField::WorkInSubUnit => {
                        unit.work_in_sub_unit = !unit.work_in_sub_unit;
                        Transition::None
                    }
                    UnitField::Role => {
                        unit.role.insert_str("\n");
                        unit.error = None;
                        Transition::None
                    }
                    UnitField::Title | UnitField::DocumentList => {
                        unit.next_field();
                        Transition::None
                    }
                    UnitField::Save => save_unit(blueprint, unit),
                },
                Some(UnitEditorCommand::Edit(cmd)) => match unit.focus {
                    UnitField::Title => {
                        if unit.title.apply(cmd) {
                            unit.error = None;
                        }
                        Transition::None
                    }
                    UnitField::Role => {
                        let changed = match (cmd, unit.role_wrap_width) {
                            (EditCommand::Up, Some(width)) => {
                                unit.role.move_vertical_wrapped(true, width);
                                false
                            }
                            (EditCommand::Down, Some(width)) => {
                                unit.role.move_vertical_wrapped(false, width);
                                false
                            }
                            _ => unit.role.apply(cmd),
                        };
                        if changed {
                            unit.error = None;
                        }
                        Transition::None
                    }
                    UnitField::DocumentInput => {
                        if unit.doc_input.apply(cmd) {
                            unit.error = None;
                        }
                        Transition::None
                    }
                    UnitField::DocumentList => {
                        match cmd {
                            EditCommand::Down => {
                                if !unit.attached_documents.is_empty() {
                                    unit.selected_doc = (unit.selected_doc + 1)
                                        .min(unit.attached_documents.len() - 1);
                                }
                            }
                            EditCommand::Up => {
                                unit.selected_doc = unit.selected_doc.saturating_sub(1);
                            }
                            EditCommand::DeleteBack | EditCommand::DeleteForward => {
                                unit.remove_selected_doc();
                            }
                            _ => {}
                        }
                        Transition::None
                    }
                    UnitField::WorkInSubUnit => {
                        if matches!(cmd, EditCommand::Left | EditCommand::Right) {
                            unit.work_in_sub_unit = !unit.work_in_sub_unit;
                        }
                        Transition::None
                    }
                    UnitField::RunsOn | UnitField::Save => Transition::None,
                },
                None => {
                    if let Some(ch) = typed_char(&key) {
                        match unit.focus {
                            UnitField::Title => {
                                let mut buf = [0u8; 4];
                                if unit.title.insert_str(ch.encode_utf8(&mut buf)) > 0 {
                                    unit.error = None;
                                }
                            }
                            UnitField::Role => {
                                let mut buf = [0u8; 4];
                                if unit.role.insert_str(ch.encode_utf8(&mut buf)) > 0 {
                                    unit.error = None;
                                }
                            }
                            UnitField::DocumentInput => {
                                let mut buf = [0u8; 4];
                                if unit.doc_input.insert_str(ch.encode_utf8(&mut buf)) > 0 {
                                    unit.error = None;
                                }
                            }
                            UnitField::DocumentList => match ch {
                                'j' => {
                                    if !unit.attached_documents.is_empty() {
                                        unit.selected_doc = (unit.selected_doc + 1)
                                            .min(unit.attached_documents.len() - 1);
                                    }
                                }
                                'k' => {
                                    unit.selected_doc = unit.selected_doc.saturating_sub(1);
                                }
                                'd' | 'x' => {
                                    unit.remove_selected_doc();
                                }
                                _ => {}
                            },
                            UnitField::WorkInSubUnit => {
                                if matches!(ch, ' ' | 'x' | 'X' | 'h' | 'l') {
                                    unit.work_in_sub_unit = !unit.work_in_sub_unit;
                                }
                            }
                            UnitField::RunsOn => {
                                if ch == ' ' {
                                    return Some(Action::OpenFactoryModelPicker);
                                }
                            }
                            UnitField::Save => {}
                        }
                    }
                    Transition::None
                }
            },
            FactoryModalView::ModelPicker(picker) => match picker.handle_key(key) {
                FactoryDialogOutcome::Stay(Some(action)) => Transition::Action(action),
                FactoryDialogOutcome::Stay(None) => Transition::None,
                FactoryDialogOutcome::Leave(view) => Transition::ToView(view),
            },
            FactoryModalView::NewFactory(dialog) => match dialog.handle_key(key) {
                FactoryDialogOutcome::Stay(Some(action)) => Transition::Action(action),
                FactoryDialogOutcome::Stay(None) => Transition::None,
                FactoryDialogOutcome::Leave(view) => Transition::ToView(view),
            },
            FactoryModalView::BlueprintFile(dialog) => match dialog.handle_key(key) {
                FactoryDialogOutcome::Stay(Some(action)) => Transition::Action(action),
                FactoryDialogOutcome::Stay(None) => Transition::None,
                FactoryDialogOutcome::Leave(view) => Transition::ToView(view),
            },
        };

        match transition {
            Transition::None => None,
            Transition::Action(action) => Some(action),
            Transition::ToView(view) => {
                self.view = view;
                None
            }
        }
    }

    /// Inserts pasted text into whichever text field has focus.
    pub fn paste(&mut self, text: &str) {
        match &mut self.view {
            FactoryModalView::List { .. } => {}
            FactoryModalView::ModelPicker(picker) => picker.paste(text),
            FactoryModalView::NewFactory(dialog) => dialog.paste(text),
            FactoryModalView::BlueprintFile(dialog) => dialog.paste(text),
            FactoryModalView::BlueprintEditor(bp) => match bp.focus {
                BlueprintField::Name => paste_into(&mut bp.name, &mut bp.error, "Name", text),
                BlueprintField::Directory => paste_into(&mut bp.cwd, &mut bp.error, "Folder", text),
                BlueprintField::RunsOn | BlueprintField::Units | BlueprintField::Actions => {}
            },
            FactoryModalView::UnitEditor { unit, .. } => match unit.focus {
                UnitField::Title => paste_into(&mut unit.title, &mut unit.error, "Title", text),
                UnitField::Role => paste_into(&mut unit.role, &mut unit.error, "Role", text),
                UnitField::DocumentInput => {
                    paste_into(&mut unit.doc_input, &mut unit.error, "Document path", text)
                }
                UnitField::RunsOn
                | UnitField::DocumentList
                | UnitField::WorkInSubUnit
                | UnitField::Save => {}
            },
        }
    }

    fn open_add_unit(&mut self) -> Option<Action> {
        let FactoryModalView::BlueprintEditor(bp) = &self.view else {
            return None;
        };
        let parent = bp.clone();
        self.view = FactoryModalView::UnitEditor {
            blueprint: parent,
            unit: Box::new(UnitEditorState::new()),
        };
        None
    }

    fn switch_to_unit_editor(&mut self, unit: UnitEditorState) -> Option<Action> {
        let FactoryModalView::BlueprintEditor(bp) = &self.view else {
            return None;
        };
        let parent = bp.clone();
        self.view = FactoryModalView::UnitEditor {
            blueprint: parent,
            unit: Box::new(unit),
        };
        None
    }
}

fn new_blueprint(default_cwd: Option<&str>) -> Transition {
    Transition::ToView(FactoryModalView::BlueprintEditor(Box::new(
        BlueprintEditorState::new(default_cwd),
    )))
}

/// Takes the unit over into its blueprint, or asks the app to add it to the running factory.
fn save_unit(blueprint: &mut BlueprintEditorState, unit: &mut UnitEditorState) -> Transition {
    let checked = match checked_unit(blueprint, unit) {
        Ok(checked) => checked,
        Err(msg) => {
            unit.error = Some(msg);
            return Transition::None;
        }
    };
    if let Some(factory) = &blueprint.factory {
        return Transition::Action(Action::AddFactoryUnit {
            factory: factory.clone(),
            unit: checked,
        });
    }
    if let Some(idx) = unit.editing_index
        && idx < blueprint.units.len()
    {
        blueprint.replace_unit(idx, checked);
    } else {
        blueprint.units.push(checked);
        blueprint.selected_unit = blueprint.units.len().saturating_sub(1);
    }
    blueprint.error = None;
    Transition::ToView(FactoryModalView::BlueprintEditor(Box::new(
        blueprint.clone(),
    )))
}

/// Attaches the document still being typed, then validates the unit and its title's uniqueness.
fn checked_unit(
    blueprint: &BlueprintEditorState,
    unit: &mut UnitEditorState,
) -> Result<UnitSpec, String> {
    if !unit.doc_input.text().trim().is_empty() && !unit.attach_current_doc() {
        return Err(unit
            .error
            .clone()
            .unwrap_or_else(|| "Invalid document path".into()));
    }
    let validated = FactoryStore::validate_unit(&unit.to_unit()).map_err(|e| e.to_string())?;
    let dup = blueprint
        .units
        .iter()
        .enumerate()
        .find(|(idx, existing)| {
            Some(*idx) != unit.editing_index
                && existing.title.eq_ignore_ascii_case(&validated.title)
        })
        .map(|(_, existing)| existing.title.clone());
    if let Some(existing) = dup {
        return Err(format!("Unit '{existing}' already exists in this factory"));
    }
    Ok(validated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factories::{MAX_UNIT_ROLE_CHARS, MAX_UNIT_TITLE_CHARS};
    use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;
    use crate::tui::test_support::key;
    use crossterm::event::KeyCode;

    fn unit_modal(focus: UnitField) -> FactoryModalState {
        let mut unit = UnitEditorState::new();
        unit.focus = focus;
        FactoryModalState {
            view: FactoryModalView::UnitEditor {
                blueprint: Box::new(BlueprintEditorState::new(None)),
                unit: Box::new(unit),
            },
        }
    }

    fn unit_ref(modal: &FactoryModalState) -> &UnitEditorState {
        let FactoryModalView::UnitEditor { unit, .. } = &modal.view else {
            panic!("not unit editor");
        };
        unit
    }

    #[test]
    fn unit_role_paste_reports_dropped_chars_and_keeps_error() {
        let mut modal = unit_modal(UnitField::Role);
        // Exactly at the limit: no error.
        modal.paste(&"a".repeat(MAX_UNIT_ROLE_CHARS));
        assert_eq!(unit_ref(&modal).role.char_count(), MAX_UNIT_ROLE_CHARS);
        assert_eq!(unit_ref(&modal).error, None);

        // Typing at the limit sets no error.
        modal.handle_key(key(KeyCode::Char('x')), &[], None);
        assert_eq!(unit_ref(&modal).error, None);

        // Pasting into a full field reports all dropped characters.
        modal.paste(&"b".repeat(12));
        assert_eq!(
            unit_ref(&modal).error.as_deref(),
            Some("Role is limited to 2000 characters: 12 were not pasted")
        );

        // Partial overflow paste into an empty role keeps its error instead of clearing it.
        let mut fresh = unit_modal(UnitField::Role);
        fresh.paste(&"c".repeat(MAX_UNIT_ROLE_CHARS + 340));
        assert_eq!(unit_ref(&fresh).role.char_count(), MAX_UNIT_ROLE_CHARS);
        assert_eq!(
            unit_ref(&fresh).error.as_deref(),
            Some("Role is limited to 2000 characters: 340 were not pasted")
        );
    }

    #[test]
    fn unit_title_and_blueprint_name_pastes_report_truncation() {
        let mut modal = unit_modal(UnitField::Title);
        modal.paste(&"t".repeat(MAX_UNIT_TITLE_CHARS + 1));
        assert_eq!(
            unit_ref(&modal).error.as_deref(),
            Some("Title is limited to 64 characters: 1 was not pasted")
        );

        let mut bp_modal = FactoryModalState {
            view: FactoryModalView::BlueprintEditor(Box::new(BlueprintEditorState::new(None))),
        };
        bp_modal.paste(&"n".repeat(MAX_TAB_GROUP_NAME_CHARS + 5));
        let FactoryModalView::BlueprintEditor(bp) = &bp_modal.view else {
            panic!("not blueprint editor");
        };
        assert_eq!(
            bp.error.as_deref(),
            Some("Name is limited to 32 characters: 5 were not pasted")
        );
    }
}
