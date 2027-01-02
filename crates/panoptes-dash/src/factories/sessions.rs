//! Which sessions a running factory has: the unit each one works as, and what it was launched on.

use super::FactoryStore;
use crate::tab_groups::TabGroupStore;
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
    /// Set by earlier versions when the unit was removed. Read so that the session stays
    /// restricted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    /// A newer session works as the unit. Kept so that this one's restrictions are, too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replaced: bool,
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
    /// Effort level it was launched at (`None` = the agent's default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl LaunchedModel {
    /// The session this is about.
    pub fn session(&self) -> SessionEndpoint {
        SessionEndpoint {
            agent_id: self.agent_id.clone(),
            session_id: self.session_id.clone(),
        }
    }

    /// Whether this is about `session`.
    pub fn is_of(&self, session: &SessionEndpoint) -> bool {
        self.agent_id == session.agent_id && self.session_id == session.session_id
    }
}

impl UnitSessionBinding {
    /// Whether the session works, or has worked, as the unit titled `unit_title`.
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
    /// Records what the factory `group` launched `session` on. Returns whether there was
    /// anything to record.
    pub fn record_model(
        &mut self,
        group: &str,
        session: &SessionEndpoint,
        launched: &ModelChoice,
    ) -> bool {
        let (Some(instance), Some(model)) = (self.instance_mut(group), &launched.model) else {
            return false;
        };
        instance
            .launched_models
            .retain(|known| !known.is_of(session));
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

    /// The control plane of the tab `group`. A factory's Manager stays that when the user moves it
    /// to another tab, until a newer one is launched.
    pub fn manager_of<'a>(
        &'a self,
        tab_groups: &'a TabGroupStore,
        group: &str,
    ) -> Option<&'a SessionEndpoint> {
        let recorded = || self.instance(group)?.manager_sessions.last();
        tab_groups.control_plane_for(group).or_else(recorded)
    }

    /// Whether `session` is the control plane of a tab, its own or that of its factory.
    pub fn is_manager(&self, tab_groups: &TabGroupStore, session: &SessionEndpoint) -> bool {
        tab_groups.is_control_plane(&session.agent_id, &session.session_id)
            || self
                .running(tab_groups)
                .any(|factory| self.manager_of(tab_groups, &factory.group) == Some(session))
    }

    /// Records `session` as a Manager of the factory whose tab it is in, if only the tab tells so:
    /// that is how earlier versions left it, and moving it would lose that. Returns whether
    /// there was anything to record.
    pub fn keep_manager(&mut self, tab_groups: &TabGroupStore, session: &SessionEndpoint) -> bool {
        let (agent_id, session_id) = (&session.agent_id, &session.session_id);
        if !tab_groups.was_control_plane(agent_id, session_id) {
            return false;
        }
        let group = tab_groups.group_for(agent_id, session_id);
        let Some(instance) = group.and_then(|group| self.instance_mut(group)) else {
            return false;
        };
        let known = &mut instance.manager_sessions;
        if known.contains(session) {
            return false;
        }
        // The newest is last, and a replaced one is older than any that is recorded.
        let current = tab_groups.is_control_plane(agent_id, session_id);
        known.insert(if current { known.len() } else { 0 }, session.clone());
        true
    }

    /// Records `session` as launched to be the Manager of the factory `group`. Returns whether
    /// there is such a factory.
    pub fn bind_manager(&mut self, group: &str, session: &SessionEndpoint) -> bool {
        let Some(instance) = self.instance_mut(group) else {
            return false;
        };
        instance.manager_sessions.retain(|known| known != session);
        instance.manager_sessions.push(session.clone());
        true
    }

    /// Binds a launched session endpoint to `unit_title` inside the factory instance `group`,
    /// in place of the session that worked as it so far.
    pub fn bind_unit_session(
        &mut self,
        group: &str,
        unit_title: &str,
        endpoint: SessionEndpoint,
    ) -> bool {
        let Some(instance) = self.instance_mut(group) else {
            return false;
        };
        instance.unit_sessions.retain(|b| b.endpoint() != endpoint);
        for bound in &mut instance.unit_sessions {
            bound.replaced |= bound.is_for(unit_title);
        }
        instance.unit_sessions.push(UnitSessionBinding {
            unit_title: unit_title.to_string(),
            agent_id: endpoint.agent_id,
            session_id: endpoint.session_id,
            removed: false,
            replaced: false,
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
            .find(|b| !b.replaced && b.is_for(unit_title))?;
        sessions.iter().find(|s| {
            s.agent_id == binding.agent_id
                && s.session_id == binding.session_id
                && s.status.is_open()
        })
    }
}
