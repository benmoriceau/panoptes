//! Which agent, model and effort level each session of a factory runs on: the Manager on those of
//! the blueprint, and each unit on its own.

use crate::factories::{
    DefaultFactoryBackend, FactoryBackend, FactoryBlueprint, FactoryError, FactoryInstance,
    FactoryLaunchSpec, FactoryStore, UnitSpec,
};
use crate::factory_prompts::FACTORY_MANAGER_TITLE;
use crate::tab_groups::TabGroupStore;
use panoptes_dash_core::adapter::{ModelChoice, ReopenOptions};
use panoptes_dash_protocol::{ProviderManifest, SessionEndpoint};

/// An agent, with the model and effort to run it on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentChoice {
    /// Provider `agent_id`.
    pub agent_id: String,
    /// Model and effort, each `None` for the agent's default.
    pub model: ModelChoice,
}

impl AgentChoice {
    /// `<agent> · <model> · <effort>`, with the agent's display name if `providers` has it.
    pub fn label(&self, providers: &[ProviderManifest]) -> String {
        let agent = agent_name(&self.agent_id, providers);
        let model = self.model.model.as_deref().unwrap_or("(its default)");
        match &self.model.effort {
            Some(effort) => format!("{agent} · {model} · {effort}"),
            None => format!("{agent} · {model}"),
        }
    }
}

/// The display name of `agent_id`, or the id itself if `providers` does not have it.
pub fn agent_name<'a>(agent_id: &'a str, providers: &'a [ProviderManifest]) -> &'a str {
    providers
        .iter()
        .find(|provider| provider.agent_id == agent_id)
        .map_or(agent_id, |provider| provider.display_name.as_str())
}

/// Whether a factory can run on `provider`: it starts sessions and hands messages to them.
pub fn can_join_factory(provider: &ProviderManifest) -> bool {
    provider.supports_start_session && provider.supports_send_message
}

/// What to tell the user about a session on `agent_id` whose sub-agents are off; `None` if the
/// agent enforces that itself.
pub fn subagent_note(agent_id: &str, providers: &[ProviderManifest]) -> Option<String> {
    match providers.iter().find(|p| p.agent_id == agent_id) {
        Some(provider) if provider.supports_subagent_block => None,
        Some(provider) => Some(format!(
            "{} can't block sub-agents: \"off\" is only a rule in the prompt",
            provider.display_name
        )),
        None => Some(format!(
            "whether {agent_id} can block sub-agents is checked at start"
        )),
    }
}

/// Validates a model and effort. An effort needs a model, since levels differ between models.
pub fn checked_model(
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<ModelChoice, FactoryError> {
    let choice = ModelChoice::new(model, effort)
        .validated(FactoryError::InvalidModel, FactoryError::InvalidEffort)?;
    if choice.effort.is_some() && choice.model.is_none() {
        return Err(FactoryError::InvalidEffort("it needs a model".into()));
    }
    Ok(choice)
}

impl UnitSpec {
    /// What the unit runs on, or `None` if it has no agent.
    pub fn choice(&self) -> Option<AgentChoice> {
        let agent_id = self
            .agent_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())?;
        Some(AgentChoice {
            agent_id: agent_id.to_string(),
            model: ModelChoice::new(self.model.as_deref(), self.effort.as_deref()),
        })
    }

    /// What the unit runs on, or that its agent or model is still to be chosen.
    pub fn runs_on_label(&self, providers: &[ProviderManifest]) -> String {
        match self.choice() {
            None => "(choose an agent and a model)".to_string(),
            Some(choice) if choice.model.model.is_none() => {
                format!("{} · (no model)", agent_name(&choice.agent_id, providers))
            }
            Some(choice) => choice.label(providers),
        }
    }

    /// Validates the unit's model and effort, which need an agent of its own.
    pub fn checked_model(&self) -> Result<ModelChoice, FactoryError> {
        let choice = checked_model(self.model.as_deref(), self.effort.as_deref())?;
        if choice.model.is_some() && self.choice().is_none() {
            return Err(FactoryError::InvalidModel("it needs an agent".into()));
        }
        Ok(choice)
    }
}

impl FactoryBlueprint {
    /// What the Factory Manager runs on.
    pub fn manager_choice(&self) -> AgentChoice {
        AgentChoice {
            agent_id: self.agent_id.clone(),
            model: ModelChoice::new(self.model.as_deref(), self.effort.as_deref()),
        }
    }

    /// Whether every unit has an agent and a model, which a new factory needs.
    ///
    /// # Errors
    /// [`FactoryError::UnitsWithoutModel`] names the units that do not.
    pub fn check_models(&self) -> Result<(), FactoryError> {
        let has_model = |unit: &UnitSpec| unit.choice().is_some_and(|c| c.model.model.is_some());
        let incomplete = self.units.iter().filter(|unit| !has_model(unit));
        let units: Vec<_> = incomplete.map(|unit| unit.title.clone()).collect();
        if units.is_empty() {
            return Ok(());
        }
        Err(FactoryError::UnitsWithoutModel {
            blueprint: self.name.clone(),
            units,
        })
    }

    /// One [`subagent_note`] per agent concerned, naming the sessions: the Manager, which never
    /// has sub-agents, and every unit that has an agent but no sub-agents.
    pub fn subagent_warnings(&self, providers: &[ProviderManifest]) -> Vec<String> {
        let manager = (FACTORY_MANAGER_TITLE, self.manager_choice());
        let units = self
            .units
            .iter()
            .filter(|unit| !unit.work_in_sub_unit)
            .filter_map(|unit| Some((unit.title.as_str(), unit.choice()?)));
        let mut warnings: Vec<(String, Vec<&str>)> = Vec::new();
        for (title, choice) in std::iter::once(manager).chain(units) {
            let Some(note) = subagent_note(&choice.agent_id, providers) else {
                continue;
            };
            match warnings.iter_mut().find(|(known, _)| *known == note) {
                Some((_, titles)) => titles.push(title),
                None => warnings.push((note, vec![title])),
            }
        }
        warnings
            .into_iter()
            .map(|(note, titles)| format!("{note} ({})", titles.join(", ")))
            .collect()
    }

    /// The first agent this factory needs that is not among `providers` or cannot be part of a
    /// factory.
    pub fn missing_agent(&self, providers: &[ProviderManifest]) -> Option<String> {
        let units = self.units.iter().filter_map(UnitSpec::choice);
        std::iter::once(self.manager_choice())
            .chain(units)
            .map(|choice| choice.agent_id)
            .find(|agent_id| {
                !providers
                    .iter()
                    .any(|p| p.agent_id == *agent_id && can_join_factory(p))
            })
    }

    /// A blueprint with the definition `instance` runs on. Its units without an agent, which come
    /// from an earlier version, get the agent, model and effort of the factory, as they did then.
    pub fn from_instance(instance: &FactoryInstance) -> Self {
        let mut units = instance.units.clone();
        for unit in units.iter_mut().filter(|unit| unit.choice().is_none()) {
            unit.agent_id = Some(instance.agent_id.clone());
            unit.model.clone_from(&instance.model);
            unit.effort.clone_from(&instance.effort);
        }
        Self {
            name: instance.group.clone(),
            cwd: instance.cwd.clone(),
            agent_id: instance.agent_id.clone(),
            model: instance.model.clone(),
            effort: instance.effort.clone(),
            units,
        }
    }
}

impl FactoryStore {
    /// How the factory that launched `session` would launch it now: as its Manager or as the unit
    /// it is bound to, without sub-agents if that unit is gone. The tab the session is in now does
    /// not matter, but the factory's own must still exist. `None` if no factory launched it.
    fn launch_of(
        &self,
        tab_groups: &TabGroupStore,
        session: &SessionEndpoint,
    ) -> Option<FactoryLaunchSpec> {
        let managed = self
            .running(tab_groups)
            .find(|instance| instance.manager_sessions.contains(session))
            .or_else(|| self.manager_by_tab(tab_groups, session));
        if let Some(instance) = managed {
            let blueprint = FactoryBlueprint::from_instance(instance);
            return Some(DefaultFactoryBackend.manager_launch(&blueprint));
        }
        let (instance, bound) = self.running(tab_groups).find_map(|instance| {
            let bound = &instance.unit_sessions;
            let bound = bound.iter().find(|bound| bound.endpoint() == *session)?;
            Some((instance, bound))
        })?;
        let blueprint = FactoryBlueprint::from_instance(instance);
        let known = blueprint
            .units
            .iter()
            .find(|unit| bound.is_for(&unit.title));
        // If the unit is gone, so is what it was allowed: nothing is.
        let unit = known.cloned().unwrap_or_else(|| UnitSpec {
            title: bound.unit_title.clone(),
            ..UnitSpec::default()
        });
        // The session keeps its agent, whatever the unit runs on now.
        let unit = UnitSpec {
            agent_id: Some(bound.agent_id.clone()),
            ..unit
        };
        DefaultFactoryBackend
            .unit_launch(&blueprint, &unit, None)
            .ok()
    }

    /// The factory whose tab has `session` as its Manager, now or until a new one came: all that is
    /// known of one launched by an earlier version, until it is moved and recorded.
    fn manager_by_tab(
        &self,
        tab_groups: &TabGroupStore,
        session: &SessionEndpoint,
    ) -> Option<&FactoryInstance> {
        let group = tab_groups.group_for(&session.agent_id, &session.session_id)?;
        self.instance(group)
            .filter(|_| tab_groups.was_control_plane(&session.agent_id, &session.session_id))
    }

    /// What to restart or resume `session` with: the restrictions and documents its factory
    /// sets, and `picked`, or if nothing was picked the effort it was launched with. The model
    /// itself is left out because agents restore it.
    pub fn reopen_options(
        &self,
        tab_groups: &TabGroupStore,
        session: &SessionEndpoint,
        picked: &ModelChoice,
    ) -> ReopenOptions {
        let Some(launch) = self.launch_of(tab_groups, session) else {
            return picked.clone().into();
        };
        let mut model = picked.clone();
        if model == ModelChoice::default()
            && let Some(launched) = self.launched_model(session)
        {
            model.effort.clone_from(&launched.effort);
        }
        ReopenOptions {
            model,
            allow_subagents: launch.params.allow_subagents,
            context_files: launch.params.context_files,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    fn unit(agent: Option<&str>, model: Option<&str>, effort: Option<&str>) -> UnitSpec {
        UnitSpec {
            title: "API".into(),
            role: "Builds".into(),
            agent_id: agent.map(str::to_string),
            model: model.map(str::to_string),
            effort: effort.map(str::to_string),
            ..UnitSpec::default()
        }
    }

    fn blueprint() -> FactoryBlueprint {
        FactoryBlueprint {
            agent_id: "alpha".into(),
            model: Some("big".into()),
            effort: Some("high".into()),
            ..FactoryBlueprint::new("Acme", None)
        }
    }

    #[rstest]
    #[case::no_agent(None, None, None)]
    #[case::blank_agent(Some(" "), None, None)]
    #[case::no_model(Some("alpha"), None, None)]
    #[case::no_effort(Some("alpha"), Some("small"), None)]
    #[case::complete(Some("beta"), Some("small"), Some("low"))]
    fn a_unit_takes_nothing_from_its_blueprint(
        #[case] agent: Option<&str>,
        #[case] model: Option<&str>,
        #[case] effort: Option<&str>,
    ) {
        let unit = unit(agent, model, effort);
        let changed = FactoryBlueprint {
            agent_id: "gamma".into(),
            model: Some("huge".into()),
            effort: Some("max".into()),
            ..blueprint()
        };
        let [before, after] = [blueprint(), changed]
            .map(|factory| DefaultFactoryBackend.unit_launch(&factory, &unit, None));
        assert_eq!(before, after);
        match agent.filter(|id| !id.trim().is_empty()) {
            None => assert_eq!(before, Err(FactoryError::UnitWithoutModel)),
            Some(agent) => {
                let launch = before.unwrap();
                assert_eq!(launch.agent_id, agent);
                assert_eq!(launch.model_choice(), ModelChoice::new(model, effort));
            }
        }
    }

    #[test]
    fn a_running_factory_gives_its_choice_to_units_without_an_agent_only() {
        let mut bp = blueprint();
        bp.units = vec![
            unit(None, None, None),
            unit(Some("beta"), None, None),
            unit(Some("beta"), Some("small"), None),
        ];
        let instance = FactoryInstance::started(&bp, "Acme");
        let stored = instance.clone();
        let filled = FactoryBlueprint::from_instance(&instance);
        assert_eq!(
            filled.units[0],
            unit(Some("alpha"), Some("big"), Some("high"))
        );
        assert_eq!(filled.units[1..], bp.units[1..]);
        assert_eq!(instance, stored);
        assert!(instance.runs_as(&bp));
    }

    #[test]
    fn the_units_without_an_agent_or_a_model_are_named() {
        let mut bp = blueprint();
        for (title, agent, model) in [
            ("None", None, None),
            ("Done", Some("alpha"), Some("big")),
            ("Agent", Some("alpha"), None),
        ] {
            bp.units.push(UnitSpec {
                title: title.into(),
                ..unit(agent, model, None)
            });
        }
        let refused = bp.check_models().unwrap_err();
        assert_eq!(
            refused.to_string(),
            "Units without a model: None, Agent. Every unit of 'Acme' needs an agent and a model"
        );
        bp.units = vec![bp.units.remove(1)];
        assert_eq!(bp.check_models(), Ok(()));
    }

    #[rstest]
    #[case::no_agent(None, None, None, "(choose an agent and a model)")]
    #[case::no_model(Some("alpha"), None, None, "alpha · (no model)")]
    #[case::complete(Some("alpha"), Some("big"), Some("low"), "alpha · big · low")]
    fn a_units_label_says_what_is_missing(
        #[case] agent: Option<&str>,
        #[case] model: Option<&str>,
        #[case] effort: Option<&str>,
        #[case] expected: &str,
    ) {
        assert_eq!(unit(agent, model, effort).runs_on_label(&[]), expected);
    }

    #[test]
    fn an_effort_needs_a_model_and_a_units_model_needs_an_agent() {
        assert!(matches!(
            checked_model(None, Some("high")),
            Err(FactoryError::InvalidEffort(_))
        ));
        assert!(matches!(
            checked_model(Some("--bad"), None),
            Err(FactoryError::InvalidModel(_))
        ));
        assert!(matches!(
            unit(None, Some("big"), None).checked_model(),
            Err(FactoryError::InvalidModel(_))
        ));
        assert!(
            unit(Some("alpha"), Some("big"), Some("low"))
                .checked_model()
                .is_ok()
        );
    }

    #[test]
    fn a_missing_agent_is_named() {
        let mut bp = blueprint();
        bp.units.push(unit(Some("beta"), None, None));
        let mut alpha = crate::tui::test_support::sample_dashboard()
            .providers
            .remove(0);
        alpha.agent_id = "alpha".into();
        let beta = ProviderManifest {
            agent_id: "beta".into(),
            ..alpha.clone()
        };
        let silent_beta = ProviderManifest {
            supports_start_session: false,
            ..beta.clone()
        };

        let missing = |providers: &[ProviderManifest]| bp.missing_agent(providers);
        assert_eq!(missing(&[alpha.clone(), beta.clone()]), None);
        let deaf_beta = ProviderManifest {
            supports_send_message: false,
            ..beta
        };
        assert_eq!(
            missing(&[alpha.clone(), silent_beta]).as_deref(),
            Some("beta")
        );
        assert_eq!(missing(&[alpha, deaf_beta]).as_deref(), Some("beta"));
        assert_eq!(missing(&[]).as_deref(), Some("alpha"));
    }

    #[test]
    fn warnings_name_the_sessions_whose_agent_cannot_block_subagents() {
        let mut blocking = crate::tui::test_support::sample_dashboard()
            .providers
            .remove(0);
        blocking.agent_id = "alpha".into();
        blocking.supports_subagent_block = true;
        let prompt_only = ProviderManifest {
            agent_id: "beta".into(),
            display_name: "Beta".into(),
            supports_subagent_block: false,
            ..blocking.clone()
        };
        let providers = [blocking, prompt_only];
        let mut bp = blueprint();
        for (title, agent, sub_agents) in [
            ("A", None, false),
            ("B", Some("beta"), false),
            ("C", Some("beta"), true),
            ("D", Some("gone"), false),
        ] {
            bp.units.push(UnitSpec {
                title: title.into(),
                work_in_sub_unit: sub_agents,
                ..unit(agent, None, None)
            });
        }
        assert_eq!(
            bp.subagent_warnings(&providers),
            [
                "Beta can't block sub-agents: \"off\" is only a rule in the prompt (B)",
                "whether gone can block sub-agents is checked at start (D)",
            ]
        );
        // A has no agent yet.
        bp.agent_id = "beta".into();
        bp.units.truncate(2);
        assert_eq!(
            bp.subagent_warnings(&providers),
            [
                "Beta can't block sub-agents: \"off\" is only a rule in the prompt (Factory Manager, B)"
            ]
        );
    }

    fn session(agent_id: &str, session_id: &str) -> SessionEndpoint {
        SessionEndpoint {
            agent_id: agent_id.into(),
            session_id: session_id.into(),
        }
    }

    /// The factory "Acme": Manager `mgr` and unit A (`a`) on alpha at high, unit B (`b`) on beta at
    /// low, unit C bound to `old` of an agent it no longer runs on. `loose` is in its tab only.
    fn running_factory() -> (FactoryStore, TabGroupStore) {
        let mut bp = blueprint();
        for (title, agent, effort) in [("A", None, None), ("B", Some("beta"), Some("low"))] {
            bp.units.push(UnitSpec {
                title: title.into(),
                ..unit(agent, agent.map(|_| "small"), effort)
            });
        }
        bp.units.push(UnitSpec {
            title: "C".into(),
            ..unit(None, None, None)
        });
        bp.units[0].attached_documents = vec!["/docs/a.md".into()];
        bp.units[2].work_in_sub_unit = true;
        let mut store = FactoryStore::new_in_memory();
        store.upsert_instance(FactoryInstance::started(&bp, "Acme"));
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Acme").unwrap();
        groups
            .set_control_plane("Acme", Some(session("alpha", "mgr")))
            .unwrap();
        for (title, agent, id) in [
            ("A", "alpha", "a"),
            ("B", "beta", "b"),
            ("C", "beta", "old"),
        ] {
            groups.assign_session(agent, id, Some("Acme")).unwrap();
            store.bind_unit_session("Acme", title, session(agent, id));
        }
        for (agent, id, model, effort) in [
            ("alpha", "mgr", "big", "high"),
            ("alpha", "a", "big", "high"),
            ("beta", "b", "small", "low"),
        ] {
            let launched = ModelChoice::new(Some(model), Some(effort));
            assert!(store.record_model("Acme", &session(agent, id), &launched));
        }
        groups
            .assign_session("alpha", "loose", Some("Acme"))
            .unwrap();
        (store, groups)
    }

    #[rstest]
    #[case::manager("alpha", "mgr", Some("high"))]
    #[case::unit_on_the_factorys_choice("alpha", "a", Some("high"))]
    #[case::unit_on_its_own("beta", "b", Some("low"))]
    #[case::unit_moved_to_another_agent("beta", "old", None)]
    #[case::only_in_the_tab("alpha", "loose", None)]
    #[case::elsewhere("alpha", "x", None)]
    fn a_reopened_session_keeps_the_effort_of_its_factory(
        #[case] agent: &str,
        #[case] id: &str,
        #[case] effort: Option<&str>,
    ) {
        let (store, groups) = running_factory();
        let target = session(agent, id);
        let reopen = |picked| store.reopen_options(&groups, &target, &picked).model;
        assert_eq!(
            reopen(ModelChoice::default()),
            ModelChoice::new(None, effort)
        );
        let picked = ModelChoice::new(Some("other"), None);
        assert_eq!(reopen(picked.clone()), picked);
    }

    #[rstest]
    #[case::manager("alpha", "mgr", Some(false), &[])]
    #[case::restricted_unit("alpha", "a", Some(false), &["/docs/a.md"])]
    #[case::unit_moved_to_another_agent("beta", "old", Some(true), &[])]
    #[case::outside("alpha", "loose", None, &[])]
    fn a_reopened_session_keeps_its_restrictions_and_documents(
        #[case] agent: &str,
        #[case] id: &str,
        #[case] allow_subagents: Option<bool>,
        #[case] context_files: &[&str],
        #[values(None, Some("other"))] picked: Option<&str>,
    ) {
        let (store, groups) = running_factory();
        let picked = ModelChoice::new(picked, None);
        let options = store.reopen_options(&groups, &session(agent, id), &picked);
        assert_eq!(options.allow_subagents, allow_subagents);
        assert_eq!(options.context_files, context_files);
    }

    #[test]
    fn an_instance_carries_the_choices_both_ways() {
        let mut bp = blueprint();
        bp.units.push(unit(Some("beta"), Some("small"), None));
        let instance = FactoryInstance::started(&bp, "Acme");
        assert_eq!(FactoryBlueprint::from_instance(&instance), bp);
    }

    #[rstest]
    #[case::marked_by_an_earlier_version(true)]
    #[case::only_missing(false)]
    fn a_removed_unit_keeps_its_block(#[case] marked: bool) {
        let (mut store, groups) = running_factory();
        let mut instance = store.instance("Acme").unwrap().clone();
        if marked {
            for bound in &mut instance.unit_sessions {
                bound.removed = true;
            }
            instance.units[0].work_in_sub_unit = true;
        } else {
            instance.units.clear();
        }
        store.upsert_instance(instance);
        for id in ["a", "b"] {
            let agent = if id == "a" { "alpha" } else { "beta" };
            for picked in [None, Some("other")] {
                let picked = ModelChoice::new(picked, None);
                let options = store.reopen_options(&groups, &session(agent, id), &picked);
                assert_eq!(options.allow_subagents, Some(false));
                assert!(options.context_files.is_empty());
                assert_eq!(options.model.model, picked.model);
            }
        }
    }

    #[test]
    fn a_reopened_session_gets_the_effort_it_was_launched_with() {
        let (mut store, groups) = running_factory();
        // As an earlier version left it, after an edit of the blueprint.
        let mut instance = store.instance("Acme").unwrap().clone();
        instance.effort = Some("low".into());
        store.upsert_instance(instance);
        let none = ModelChoice::default();
        for id in ["mgr", "a"] {
            let options = store.reopen_options(&groups, &session("alpha", id), &none);
            assert_eq!(options.model, ModelChoice::new(None, Some("high")));
        }
    }

    #[test]
    fn a_picked_model_ends_the_effort_it_was_launched_with() {
        let (mut store, groups) = running_factory();
        let unit = session("alpha", "a");
        assert!(store.forget_model(&unit));
        assert!(!store.forget_model(&unit));
        let none = ModelChoice::default();
        let options = store.reopen_options(&groups, &unit, &none);
        assert_eq!(options.model, none);
        assert_eq!(options.allow_subagents, Some(false));
    }

    /// Where a session is moved to.
    #[rstest]
    #[case::another_factory(&[Some("Other")])]
    #[case::an_ordinary_tab(&[Some("Plain")])]
    #[case::ungrouped(&[None])]
    #[case::away_and_back(&[Some("Other"), None, Some("Acme")])]
    fn a_moved_session_keeps_what_its_factory_set(
        #[case] moves: &[Option<&str>],
        #[values("mgr", "a", "mgr2", "a2")] id: &str,
    ) {
        let (mut store, mut groups) = running_factory();
        for id in ["mgr", "mgr2"] {
            let manager = session("alpha", id);
            assert!(store.bind_manager("Acme", &manager));
            groups.set_control_plane("Acme", Some(manager)).unwrap();
        }
        store.bind_unit_session("Acme", "A", session("alpha", "a2"));
        for name in ["Other", "Plain"] {
            groups.create_group(name).unwrap();
        }
        let mut other = blueprint();
        other.units.push(UnitSpec {
            work_in_sub_unit: true,
            title: "A".into(),
            ..unit(None, None, None)
        });
        store.create_factory(&other, "Other", None, 0);

        let moved = session("alpha", id);
        let launched = ModelChoice::new(Some("big"), Some("high"));
        store.record_model("Acme", &moved, &launched);
        let none = ModelChoice::default();
        let before = store.reopen_options(&groups, &moved, &none);
        assert_eq!(before.allow_subagents, Some(false));
        assert_eq!(before.model.effort.as_deref(), Some("high"));
        assert_eq!(before.context_files.len(), usize::from(id.starts_with('a')));
        for to in moves {
            groups.assign_session("alpha", id, *to).unwrap();
            assert_eq!(store.reopen_options(&groups, &moved, &none), before);
        }
    }

    #[rstest]
    fn a_factory_without_its_tab_restricts_nobody(#[values("mgr", "a")] id: &str) {
        let (mut store, mut groups) = running_factory();
        store.bind_manager("Acme", &session("alpha", "mgr"));
        // The record stays behind, as if an earlier version had left it.
        groups.delete_group("Acme").unwrap();
        groups.create_group("Plain").unwrap();
        for group in [None, Some("Plain")] {
            groups.assign_session("alpha", id, group).unwrap();
            let none = ModelChoice::default();
            let options = store.reopen_options(&groups, &session("alpha", id), &none);
            assert_eq!(options, ReopenOptions::default());
        }
    }

    #[test]
    fn replaced_sessions_keep_their_restrictions_and_documents() {
        let (mut store, mut groups) = running_factory();
        store.bind_unit_session("Acme", "A", session("alpha", "a2"));
        groups.assign_session("alpha", "a2", Some("Acme")).unwrap();
        groups
            .set_control_plane("Acme", Some(session("alpha", "mgr2")))
            .unwrap();
        for (id, documents) in [
            ("a", &["/docs/a.md"][..]),
            ("a2", &["/docs/a.md"]),
            ("mgr", &[]),
            ("mgr2", &[]),
        ] {
            let none = ModelChoice::default();
            let options = store.reopen_options(&groups, &session("alpha", id), &none);
            assert_eq!(options.allow_subagents, Some(false), "{id}");
            assert_eq!(options.context_files, documents, "{id}");
            let effort = ["a", "mgr"].contains(&id).then_some("high");
            assert_eq!(options.model, ModelChoice::new(None, effort), "{id}");
        }
    }
}
