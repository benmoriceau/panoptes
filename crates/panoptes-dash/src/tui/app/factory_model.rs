//! [`App`]: choosing what a factory or a unit runs on.

use super::App;
use crate::tui::action::Effect;
use crate::tui::state::{FactoryModalView, FactoryModelState, Modal};

impl App {
    /// Opens the agent, model and effort dialog over the factory editor shown.
    pub(super) fn open_factory_model_picker(&mut self) -> Vec<Effect> {
        let providers = self.launchable_providers();
        let Modal::Factory(modal) = &mut self.modal else {
            return Vec::new();
        };
        let Some(picker) = FactoryModelState::open(modal.view.clone(), &providers) else {
            return Vec::new();
        };
        modal.view = FactoryModalView::ModelPicker(Box::new(picker));
        self.load_factory_models()
    }

    /// Loads the models of the agent chosen in that dialog.
    pub(super) fn load_factory_models(&self) -> Vec<Effect> {
        let Modal::Factory(modal) = &self.modal else {
            return Vec::new();
        };
        let FactoryModalView::ModelPicker(picker) = &modal.view else {
            return Vec::new();
        };
        picker
            .agent_id()
            .map(|agent_id| Effect::LoadModels {
                agent_id: agent_id.to_string(),
            })
            .into_iter()
            .collect()
    }
}
