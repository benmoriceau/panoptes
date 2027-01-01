//! Keys and paste handling for [`FactoryModalState`].

use super::factory_model::FactoryModelOutcome;
use crate::factories::FactoryStore;
use crate::tui::action::Action;
use crate::tui::keymap::{
    BlueprintEditorCommand, EditCommand, FACTORY_BLUEPRINT, FACTORY_LIST, FACTORY_UNIT,
    FactoryListCommand, UnitEditorCommand, resolve, typed_char,
};
use crate::tui::state::{
    BlueprintActionButton, BlueprintEditorState, BlueprintField, FactoryModalState,
    FactoryModalView, UnitEditorState, UnitField,
};
use crossterm::event::KeyEvent;

impl FactoryModalState {
    /// Handles a key press inside the factory modal, returning an [`Action`] when the app must
    /// persist, start, delete, or close.
    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        store: &FactoryStore,
        default_cwd: Option<&str>,
    ) -> Option<Action> {
        enum Transition {
            None,
            Action(Action),
            ToView(FactoryModalView),
        }

        let transition = match &mut self.view {
            FactoryModalView::List { selected_idx } => {
                let blueprints = store.blueprints();
                match resolve(FACTORY_LIST, &key) {
                    Some(FactoryListCommand::Close) => Transition::Action(Action::CloseModal),
                    Some(FactoryListCommand::SelectNext) => {
                        if !blueprints.is_empty() {
                            *selected_idx = (*selected_idx + 1).min(blueprints.len() - 1);
                        }
                        Transition::None
                    }
                    Some(FactoryListCommand::SelectPrev) => {
                        *selected_idx = selected_idx.saturating_sub(1);
                        Transition::None
                    }
                    Some(FactoryListCommand::NewBlueprint) => {
                        Transition::ToView(FactoryModalView::BlueprintEditor(Box::new(
                            BlueprintEditorState::new(default_cwd),
                        )))
                    }
                    Some(FactoryListCommand::EditBlueprint) => {
                        if let Some(bp) = blueprints.get(*selected_idx) {
                            Transition::ToView(FactoryModalView::BlueprintEditor(Box::new(
                                BlueprintEditorState::from_blueprint(bp, false),
                            )))
                        } else {
                            Transition::None
                        }
                    }
                    Some(FactoryListCommand::Start) => {
                        if let Some(bp) = blueprints.get(*selected_idx) {
                            Transition::Action(Action::StartFactory(bp.name.clone()))
                        } else {
                            Transition::ToView(FactoryModalView::BlueprintEditor(Box::new(
                                BlueprintEditorState::new(default_cwd),
                            )))
                        }
                    }
                    Some(FactoryListCommand::DeleteBlueprint) => {
                        if let Some(bp) = blueprints.get(*selected_idx) {
                            Transition::Action(Action::DeleteFactoryBlueprint(bp.name.clone()))
                        } else {
                            Transition::None
                        }
                    }
                    None => Transition::None,
                }
            }
            FactoryModalView::BlueprintEditor(bp) => match resolve(FACTORY_BLUEPRINT, &key) {
                Some(BlueprintEditorCommand::Cancel) => {
                    Transition::ToView(FactoryModalView::List { selected_idx: 0 })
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
                    if bp.focus == BlueprintField::Units && bp.selected_unit < bp.units.len() {
                        bp.units.remove(bp.selected_unit);
                        bp.selected_unit = bp.selected_unit.min(bp.units.len());
                        bp.error = None;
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
                                'd' | 'x' => {
                                    if bp.selected_unit < bp.units.len() {
                                        bp.units.remove(bp.selected_unit);
                                        bp.selected_unit = bp.selected_unit.min(bp.units.len());
                                        bp.error = None;
                                    }
                                }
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
                    if blueprint.opened_directly {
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
                Some(UnitEditorCommand::Save) => match save_unit_into(blueprint, unit) {
                    Ok(direct) => {
                        if direct {
                            Transition::Action(Action::SaveFactoryBlueprint { start_after: false })
                        } else {
                            Transition::ToView(FactoryModalView::BlueprintEditor(blueprint.clone()))
                        }
                    }
                    Err(msg) => {
                        unit.error = Some(msg);
                        Transition::None
                    }
                },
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
                    UnitField::Save => match save_unit_into(blueprint, unit) {
                        Ok(direct) => {
                            if direct {
                                Transition::Action(Action::SaveFactoryBlueprint {
                                    start_after: false,
                                })
                            } else {
                                Transition::ToView(FactoryModalView::BlueprintEditor(
                                    blueprint.clone(),
                                ))
                            }
                        }
                        Err(msg) => {
                            unit.error = Some(msg);
                            Transition::None
                        }
                    },
                },
                Some(UnitEditorCommand::Edit(cmd)) => match unit.focus {
                    UnitField::Title => {
                        if unit.title.apply(cmd) {
                            unit.error = None;
                        }
                        Transition::None
                    }
                    UnitField::Role => {
                        if unit.role.apply(cmd) {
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
                FactoryModelOutcome::Stay(Some(action)) => Transition::Action(action),
                FactoryModelOutcome::Stay(None) => Transition::None,
                FactoryModelOutcome::Leave(view) => Transition::ToView(view),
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
            FactoryModalView::BlueprintEditor(bp) => match bp.focus {
                BlueprintField::Name => {
                    if bp.name.insert_str(text) > 0 {
                        bp.error = None;
                    }
                }
                BlueprintField::Directory => {
                    if bp.cwd.insert_str(text) > 0 {
                        bp.error = None;
                    }
                }
                BlueprintField::RunsOn | BlueprintField::Units | BlueprintField::Actions => {}
            },
            FactoryModalView::UnitEditor { unit, .. } => match unit.focus {
                UnitField::Title => {
                    if unit.title.insert_str(text) > 0 {
                        unit.error = None;
                    }
                }
                UnitField::Role => {
                    if unit.role.insert_str(text) > 0 {
                        unit.error = None;
                    }
                }
                UnitField::DocumentInput => {
                    if unit.doc_input.insert_str(text) > 0 {
                        unit.error = None;
                    }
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

fn save_unit_into(
    blueprint: &mut BlueprintEditorState,
    unit: &mut UnitEditorState,
) -> Result<bool, String> {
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
    if let Some(idx) = unit.editing_index
        && idx < blueprint.units.len()
    {
        blueprint.units[idx] = validated;
        blueprint.selected_unit = idx;
    } else {
        blueprint.units.push(validated);
        blueprint.selected_unit = blueprint.units.len().saturating_sub(1);
    }
    blueprint.error = None;
    Ok(blueprint.opened_directly)
}
