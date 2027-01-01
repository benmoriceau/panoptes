//! The model and effort choice shared by the dialogs that offer one.

use super::TextArea;
use crate::tui::keymap::EditCommand;
use panoptes_dash_core::adapter::ModelChoice;
use panoptes_dash_core::provider_support::process::MAX_MODEL_NAME_LEN;
use panoptes_dash_protocol::ModelOption;

/// A model list with a custom-id input, and the effort level for the highlighted model.
///
/// The levels offered are those the model lists; without one the provider decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPickerState {
    /// Models returned by the provider (`None` while loading).
    pub models: Option<Vec<ModelOption>>,
    /// Label of a first row that stands for "no model chosen", if there is one.
    pub no_choice: Option<&'static str>,
    /// Highlighted row: the "no choice" row, if any, then the models.
    pub row: usize,
    /// Model id typed by the user; overrides the highlighted row when not blank.
    pub custom: TextArea,
    /// Chosen effort level (`None` = the provider's default).
    pub effort: Option<String>,
}

impl ModelPickerState {
    /// A picker that is still loading its models.
    pub fn new(no_choice: Option<&'static str>) -> Self {
        Self {
            models: None,
            no_choice,
            row: 0,
            custom: TextArea::single_line(MAX_MODEL_NAME_LEN),
            effort: None,
        }
    }

    /// Shows the loaded `models`, highlighting `current`: a listed id, or one followed by
    /// `-<level>`, which also selects that level. Returns whether it is listed. Once
    /// models are shown, later lists are ignored: they would reset the chosen row.
    pub fn set_models(&mut self, models: Vec<ModelOption>, current: Option<&str>) -> bool {
        if self.models.as_ref().is_some_and(|shown| !shown.is_empty()) {
            return false;
        }
        let found = current.and_then(|current| find_model(&models, current));
        self.models = Some(models);
        match found {
            Some((index, level)) => {
                self.row = index + self.first_model_row();
                if level.is_some() {
                    self.effort = level;
                }
                true
            }
            None => {
                self.row = 0;
                false
            }
        }
    }

    /// The id typed by the user, if any.
    pub fn typed(&self) -> Option<&str> {
        Some(self.custom.text().trim()).filter(|typed| !typed.is_empty())
    }

    /// Number of rows, including the "no choice" one.
    pub fn row_count(&self) -> usize {
        self.models.as_ref().map_or(0, Vec::len) + self.first_model_row()
    }

    /// The effort levels to choose from, lowest first: none for a typed id or without a model.
    pub fn levels(&self) -> &[String] {
        self.highlighted()
            .map_or(&[], |model| model.effort_levels.as_slice())
    }

    /// The chosen model and effort.
    pub fn choice(&self) -> ModelChoice {
        let listed = || self.highlighted().map(|model| model.id.as_str());
        ModelChoice::new(self.typed().or_else(listed), self.effort.as_deref())
    }

    /// Highlights the next (or previous) row, wrapping around, and drops the typed id.
    pub fn move_row(&mut self, forward: bool) {
        let count = self.row_count();
        if count == 0 {
            return;
        }
        let step = if forward { 1 } else { count - 1 };
        self.row = (self.row + step) % count;
        self.custom.apply(EditCommand::Clear);
        self.keep_effort_if_offered();
    }

    /// Steps through "default" and the levels, wrapping around.
    pub fn step_effort(&mut self, forward: bool) {
        let levels = self.levels();
        let count = levels.len() + 1;
        let now = self
            .effort
            .as_ref()
            .and_then(|effort| levels.iter().position(|level| level == effort))
            .map_or(0, |index| index + 1);
        let next = (now + if forward { 1 } else { count - 1 }) % count;
        self.effort = next.checked_sub(1).map(|index| levels[index].clone());
    }

    /// Inserts typed or pasted text into the custom id.
    pub fn insert(&mut self, text: &str) {
        self.custom.insert_str(text);
        self.keep_effort_if_offered();
    }

    /// Edits the custom id; returns whether anything changed.
    pub fn edit(&mut self, command: EditCommand) -> bool {
        let before = self.custom.revision();
        let handled = self.custom.apply(command);
        if self.custom.revision() != before {
            self.keep_effort_if_offered();
        }
        handled
    }

    fn first_model_row(&self) -> usize {
        usize::from(self.no_choice.is_some())
    }

    fn highlighted(&self) -> Option<&ModelOption> {
        if self.typed().is_some() {
            return None;
        }
        let index = self.row.checked_sub(self.first_model_row())?;
        self.models.as_ref()?.get(index)
    }

    fn keep_effort_if_offered(&mut self) {
        let levels = self.levels();
        if !self.effort.as_ref().is_some_and(|e| levels.contains(e)) {
            self.effort = None;
        }
    }
}

/// Where `current` is in `models`, with its level if `current` names one.
fn find_model(models: &[ModelOption], current: &str) -> Option<(usize, Option<String>)> {
    let exact = models
        .iter()
        .position(|m| m.id.eq_ignore_ascii_case(current));
    if let Some(index) = exact {
        return Some((index, None));
    }
    models.iter().enumerate().find_map(|(index, model)| {
        let level = model
            .effort_levels
            .iter()
            .find(|level| format!("{}-{level}", model.id).eq_ignore_ascii_case(current))?;
        Some((index, Some(level.clone())))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::model_option;
    use rstest::rstest;

    fn models() -> Vec<ModelOption> {
        vec![
            model_option("opus", &["low", "high", "max"]),
            model_option("sonnet", &["low", "high"]),
            model_option("haiku", &[]),
        ]
    }

    fn picker(no_choice: Option<&'static str>) -> ModelPickerState {
        let mut picker = ModelPickerState::new(no_choice);
        picker.set_models(models(), None);
        picker
    }

    #[rstest]
    #[case::exact("Sonnet", Some("sonnet"), None)]
    #[case::with_level("opus-high", Some("opus"), Some("high"))]
    #[case::unknown_level("sonnet-max", None, None)]
    #[case::unknown("gpt", None, None)]
    fn the_current_model_is_highlighted(
        #[case] current: &str,
        #[case] model: Option<&str>,
        #[case] effort: Option<&str>,
    ) {
        let mut picker = ModelPickerState::new(Some("(none)"));
        let found = picker.set_models(models(), Some(current));
        assert_eq!(found, model.is_some());
        assert_eq!(picker.choice(), ModelChoice::new(model, effort));
    }

    #[test]
    fn effort_steps_through_default_and_the_levels_both_ways() {
        let mut picker = picker(None);
        let mut seen = Vec::new();
        for _ in 0..4 {
            picker.step_effort(true);
            seen.push(picker.effort.clone().unwrap_or_default());
        }
        assert_eq!(seen, ["low", "high", "max", ""]);
        picker.step_effort(false);
        assert_eq!(picker.effort.as_deref(), Some("max"));
    }

    #[test]
    fn changing_model_keeps_only_a_level_the_new_one_has() {
        let mut picker = picker(None);
        picker.effort = Some("high".into());
        picker.move_row(true);
        assert_eq!(
            picker.choice(),
            ModelChoice::new(Some("sonnet"), Some("high"))
        );
        picker.move_row(false);
        picker.effort = Some("max".into());
        picker.move_row(true);
        assert_eq!(picker.choice(), ModelChoice::new(Some("sonnet"), None));
    }

    #[test]
    fn a_typed_id_or_no_model_has_no_effort() {
        let mut picker = picker(Some("(none)"));
        picker.step_effort(true);
        assert_eq!(picker.choice(), ModelChoice::default());

        picker.move_row(true);
        picker.step_effort(true);
        picker.insert("my-model");
        picker.step_effort(true);
        assert!(picker.levels().is_empty());
        assert_eq!(picker.choice(), ModelChoice::new(Some("my-model"), None));

        picker.move_row(false);
        assert_eq!(picker.typed(), None);
    }

    #[test]
    fn a_second_model_list_keeps_the_picked_row() {
        let mut picker = ModelPickerState::new(Some("(none)"));
        picker.set_models(models(), None);
        picker.move_row(true);
        picker.step_effort(false);
        let picked = picker.choice();
        assert!(picked.model.is_some() && picked.effort.is_some());
        picker.set_models(models(), None);
        assert_eq!(picker.choice(), picked);
    }
}
