//! Which sessions a running factory has: the unit each one works as, and what it was launched on.

use super::{FactoryBlueprint, FactoryInstance, FactoryStore};
use panoptes_dash_core::adapter::ModelChoice;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot};
use serde::{Deserialize, Serialize};

/// Association between a unit title and a launched session endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitSessionBinding {
    /// Unit title (matches [`UnitSpec::title`](super::UnitSpec::title), ignoring ASCII case).
    pub unit_title: String,
    /// Agent owning the bound session.
    pub agent_id: String,
    /// Session identifier within `agent_id`.
    pub session_id: String,
    /// The unit was removed since. Kept so that the session's restrictions are, too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

/// The model and effort a factory launched a session with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchedModel {
    /// Agent owning the session.
    pub agent_id: String,
    /// Session identifier within `agent_id`.
    pub session_id: String,
    /// Model it was launched on.
    pub model: String,
    /// Effort level it was launched at (`None` = the model's default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl LaunchedModel {
    /// Whether this is about `session`.
    pub fn is_of(&self, session: &SessionEndpoint) -> bool {
        self.agent_id == session.agent_id && self.session_id == session.session_id
    }
}

/// A change to the units of a blueprint that its running factory must follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitEdit {
    /// The unit has another title.
    Renamed {
        /// Title before.
        from: String,
        /// Title now.
        to: String,
    },
    /// The unit with this title is gone, even if another one has taken the title.
    Removed(String),
}

impl UnitSessionBinding {
    /// Whether the session works as the unit titled `unit_title`.
    pub fn is_for(&self, unit_title: &str) -> bool {
        !self.removed && self.unit_title.eq_ignore_ascii_case(unit_title)
    }

    /// Returns the bound session endpoint.
    pub fn endpoint(&self) -> SessionEndpoint {
        SessionEndpoint {
            agent_id: self.agent_id.clone(),
            session_id: self.session_id.clone(),
        }
    }
}

impl FactoryStore {
    fn instance_mut(&mut self, group: &str) -> Option<&mut FactoryInstance> {
        self.instances
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case(group))
            .map(|(_, instance)| instance)
    }

    /// Records what the factory `group` launched `session` on; a unit is bound first. Returns
    /// whether there was anything to record.
    pub fn record_model(
        &mut self,
        group: &str,
        session: &SessionEndpoint,
        launched: &ModelChoice,
    ) -> bool {
        let (Some(instance), Some(model)) = (self.instance_mut(group), &launched.model) else {
            return false;
        };
        let is_unit =
            |known: &dyn Fn(&UnitSessionBinding) -> bool| instance.unit_sessions.iter().any(known);
        let manager = !is_unit(&|bound| bound.endpoint() == *session);
        // A new Manager replaces the one before, and ends the records of replaced units.
        instance.launched_models.retain(|known| {
            let unit = is_unit(&|bound| known.is_of(&bound.endpoint()));
            !known.is_of(session) && (unit || !manager)
        });
        instance.launched_models.push(LaunchedModel {
            agent_id: session.agent_id.clone(),
            session_id: session.session_id.clone(),
            model: model.clone(),
            effort: launched.effort.clone(),
        });
        true
    }

    /// What a factory launched `session` on, if that was not its agent's default.
    pub fn launched_model(&self, session: &SessionEndpoint) -> Option<&LaunchedModel> {
        self.instances
            .values()
            .flat_map(|instance| &instance.launched_models)
            .find(|known| known.is_of(session))
    }

    /// Forgets what `session` was launched on, as the user has picked another model for it.
    /// Returns whether anything was known.
    pub fn forget_model(&mut self, session: &SessionEndpoint) -> bool {
        let mut forgotten = false;
        for instance in self.instances.values_mut() {
            let models = &mut instance.launched_models;
            let before = models.len();
            models.retain(|known| !known.is_of(session));
            forgotten |= models.len() != before;
        }
        forgotten
    }

    /// Marks the factory of `blueprint` as running in the tab group `group`. Sessions it
    /// already has stay bound.
    pub fn start_instance(&mut self, blueprint: &FactoryBlueprint, group: &str) {
        let mut instance = FactoryInstance::started(blueprint, group);
        if let Some(before) = self.instance(group) {
            instance.unit_sessions.clone_from(&before.unit_sessions);
            instance.launched_models.clone_from(&before.launched_models);
        }
        self.upsert_instance(instance);
    }

    /// Binds a launched session endpoint to `unit_title` inside the factory instance `group`.
    pub fn bind_unit_session(
        &mut self,
        group: &str,
        unit_title: &str,
        endpoint: SessionEndpoint,
    ) -> bool {
        let Some(instance) = self.instance_mut(group) else {
            return false;
        };
        instance
            .unit_sessions
            .retain(|b| !b.is_for(unit_title) && b.endpoint() != endpoint);
        instance.unit_sessions.push(UnitSessionBinding {
            unit_title: unit_title.to_string(),
            agent_id: endpoint.agent_id,
            session_id: endpoint.session_id,
            removed: false,
        });
        true
    }

    /// Returns the currently open session bound to `unit_title` inside `group`, if any.
    pub fn open_unit_session<'a>(
        &self,
        group: &str,
        unit_title: &str,
        sessions: &'a [SessionSnapshot],
    ) -> Option<&'a SessionSnapshot> {
        let instance = self.instance(group)?;
        let binding = instance
            .unit_sessions
            .iter()
            .find(|b| b.is_for(unit_title))?;
        sessions.iter().find(|s| {
            s.agent_id == binding.agent_id
                && s.session_id == binding.session_id
                && s.status.is_open()
        })
    }
}
