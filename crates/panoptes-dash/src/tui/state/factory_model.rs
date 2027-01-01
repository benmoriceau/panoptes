//! State of the dialog that chooses what a factory, or one of its units, runs on.

use super::{FactoryModalView, ModelPickerState};
use crate::factories::FactoryError;
use crate::factory_choice::{AgentChoice, checked_model};
use crate::tui::keymap::EditCommand;
use panoptes_dash_protocol::ProviderManifest;

/// Focused field of [`FactoryModelState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FactoryModelField {
    /// Agent, stepped with the arrow keys.
    Agent,
    /// Model list and custom id.
    #[default]
    Model,
    /// Effort level.
    Effort,
}

/// One agent to choose from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentEntry {
    /// Provider `agent_id`, or `None` for "same as the blueprint".
    pub agent_id: Option<String>,
    /// What the dialog shows.
    pub label: String,
}

/// Agent, model and effort being chosen, and the editor they return to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoryModelState {
    /// Agents to choose from; never empty.
    pub agents: Vec<AgentEntry>,
    /// Index of the chosen agent.
    pub agent: usize,
    /// Model and effort of that agent.
    pub picker: ModelPickerState,
    /// Focused field.
    pub focus: FactoryModelField,
    /// Why the last confirmation was refused.
    pub error: Option<String>,
    /// The editor the dialog was opened from.
    pub back: Box<FactoryModalView>,
}

impl FactoryModelState {
    /// The dialog for the editor `back`, offering `providers` and the agent already chosen even
    /// if it is not one of them. `None` if `back` is not an editor.
    pub fn open(back: FactoryModalView, providers: &[ProviderManifest]) -> Option<Self> {
        let (current, inherited) = match &back {
            FactoryModalView::BlueprintEditor(bp) => (Some(bp.choice()), None),
            FactoryModalView::UnitEditor { blueprint, unit } => {
                let inherited = blueprint.choice().label(providers);
                let label = format!("Same as {}: {inherited}", blueprint.owner());
                (unit.choice(), Some(label))
            }
            FactoryModalView::List { .. }
            | FactoryModalView::ModelPicker(_)
            | FactoryModalView::NewFactory(_) => return None,
        };
        let mut agents: Vec<AgentEntry> = inherited
            .map(|label| AgentEntry {
                agent_id: None,
                label,
            })
            .into_iter()
            .chain(providers.iter().map(|provider| AgentEntry {
                agent_id: Some(provider.agent_id.clone()),
                label: provider.display_name.clone(),
            }))
            .collect();
        let chosen = current.as_ref().map(|choice| choice.agent_id.clone());
        let agent = match agents.iter().position(|entry| entry.agent_id == chosen) {
            Some(index) => index,
            None => {
                agents.push(AgentEntry {
                    label: chosen.clone().unwrap_or_default(),
                    agent_id: chosen,
                });
                agents.len() - 1
            }
        };
        let mut picker = empty_picker();
        if let Some(choice) = current {
            // Kept as typed text until the model list arrives.
            picker.insert(choice.model.model.as_deref().unwrap_or_default());
            picker.effort = choice.model.effort;
        }
        let focus = if agents[agent].agent_id.is_some() {
            FactoryModelField::Model
        } else {
            FactoryModelField::Agent
        };
        Some(Self {
            agents,
            agent,
            picker,
            focus,
            error: None,
            back: Box::new(back),
        })
    }

    /// The chosen agent, or `None` for "same as the blueprint".
    pub fn agent_id(&self) -> Option<&str> {
        self.agents[self.agent].agent_id.as_deref()
    }

    /// Chooses the next (or previous) agent, wrapping around, and forgets the model and effort.
    /// Returns whether the agent changed.
    pub fn step_agent(&mut self, forward: bool) -> bool {
        let count = self.agents.len();
        if count < 2 {
            return false;
        }
        self.agent = (self.agent + if forward { 1 } else { count - 1 }) % count;
        self.picker = empty_picker();
        self.error = None;
        true
    }

    /// Shows the models of `agent_id`, unless another agent was chosen meanwhile or its models
    /// are shown already. The typed model becomes the highlighted one if it is listed.
    pub fn models_loaded(
        &mut self,
        agent_id: &str,
        models: Vec<panoptes_dash_protocol::ModelOption>,
    ) {
        if self.agent_id() != Some(agent_id) || self.picker.models.is_some() {
            return;
        }
        let typed = self.picker.typed().map(str::to_string);
        if self.picker.set_models(models, typed.as_deref()) {
            self.picker.custom.apply(EditCommand::Clear);
        }
    }

    /// Moves the focus to the next (or previous) field; "same as the blueprint" has only one.
    pub fn step_field(&mut self, forward: bool) {
        use FactoryModelField::{Agent, Effort, Model};
        self.focus = match (self.focus, forward) {
            _ if self.agent_id().is_none() => Agent,
            (Agent, true) | (Effort, false) => Model,
            (Model, true) | (Agent, false) => Effort,
            (Effort, true) | (Model, false) => Agent,
        };
    }

    /// The editor with the choice made here.
    ///
    /// # Errors
    /// A malformed model or effort.
    pub fn confirmed(&self) -> Result<FactoryModalView, FactoryError> {
        let chosen = self.picker.choice();
        let model = checked_model(chosen.model.as_deref(), chosen.effort.as_deref())?;
        let choice = self.agent_id().map(|agent_id| AgentChoice {
            agent_id: agent_id.to_string(),
            model,
        });
        let mut view = (*self.back).clone();
        match (&mut view, choice) {
            (FactoryModalView::BlueprintEditor(bp), Some(choice)) => bp.set_choice(choice),
            (FactoryModalView::UnitEditor { unit, .. }, choice) => unit.set_choice(choice),
            _ => {}
        }
        Ok(view)
    }
}

fn empty_picker() -> ModelPickerState {
    ModelPickerState::new(Some("(the agent's default)"))
}
