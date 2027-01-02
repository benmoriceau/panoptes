//! Factories started from a blueprint: each keeps its own definition, which no later change to the
//! blueprint reaches.

use super::{FactoryBlueprint, FactoryError, FactoryInstance, FactoryStore, UnitSpec};
use crate::tab_groups::{MAX_TAB_GROUP_NAME_CHARS, TabGroupStore};

/// A name for a factory from the blueprint `base` that `taken` does not refuse: its own, or else
/// with the first free number from 2, shortened to fit.
pub fn next_factory_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut name = base.to_string();
    let mut number = 2;
    while taken(&name) {
        let suffix = format!(" {number}");
        let room = MAX_TAB_GROUP_NAME_CHARS.saturating_sub(suffix.len());
        let kept: String = base.chars().take(room).collect();
        name = format!("{}{suffix}", kept.trim_end());
        number += 1;
    }
    name
}

impl FactoryInstance {
    /// A factory in the tab group `group`, started from `blueprint` in its folder, without
    /// sessions yet.
    pub fn started(blueprint: &FactoryBlueprint, group: &str) -> Self {
        Self {
            group: group.to_string(),
            blueprint_name: blueprint.name.clone(),
            agent_id: blueprint.agent_id.clone(),
            model: blueprint.model.clone(),
            effort: blueprint.effort.clone(),
            cwd: blueprint.cwd.clone(),
            units: blueprint.units.clone(),
            started: true,
            created_at_ms: None,
            unit_sessions: Vec::new(),
            manager_sessions: Vec::new(),
            launched_models: Vec::new(),
        }
    }
}

impl FactoryInstance {
    /// Whether this factory has the units, agent and models that `blueprint` has now.
    pub fn runs_as(&self, blueprint: &FactoryBlueprint) -> bool {
        self.units == blueprint.units
            && (&self.agent_id, &self.model, &self.effort)
                == (&blueprint.agent_id, &blueprint.model, &blueprint.effort)
    }
}

impl FactoryStore {
    /// Starts a factory from `blueprint` in the tab group `group` and the folder `cwd`, at
    /// `now_ms`, and returns its definition. Nothing is taken over from an earlier factory in that group.
    pub fn create_factory(
        &mut self,
        blueprint: &FactoryBlueprint,
        group: &str,
        cwd: Option<String>,
        now_ms: u64,
    ) -> FactoryBlueprint {
        let instance = FactoryInstance {
            cwd,
            created_at_ms: Some(now_ms),
            ..FactoryInstance::started(blueprint, group)
        };
        let definition = FactoryBlueprint::from_instance(&instance);
        self.upsert_instance(instance);
        definition
    }

    /// What the factory `group` runs on, under its own name.
    pub fn definition(&self, group: &str) -> Option<FactoryBlueprint> {
        self.instance(group).map(FactoryBlueprint::from_instance)
    }

    /// Every factory that has its tab, by name. Without one it is only a leftover record.
    pub fn running<'a>(
        &'a self,
        tab_groups: &TabGroupStore,
    ) -> impl Iterator<Item = &'a FactoryInstance> {
        self.instances
            .values()
            .filter(|instance| tab_groups.contains_group(&instance.group))
    }

    /// The running factories that were started from the blueprint `name`.
    pub fn running_from<'a>(
        &'a self,
        name: &str,
        tab_groups: &TabGroupStore,
    ) -> impl Iterator<Item = &'a FactoryInstance> {
        self.running(tab_groups)
            .filter(|instance| instance.blueprint_name.eq_ignore_ascii_case(name))
    }

    /// Adds `unit` to the factory `group`, not to its blueprint. Returns its title.
    pub fn add_factory_unit(
        &mut self,
        group: &str,
        unit: &UnitSpec,
    ) -> Result<String, FactoryError> {
        let unit = Self::validate_unit(unit)?;
        let instance = self
            .instance_mut(group)
            .ok_or_else(|| FactoryError::UnknownFactory {
                name: group.to_string(),
            })?;
        let same_title = |known: &&UnitSpec| known.title.eq_ignore_ascii_case(&unit.title);
        if let Some(existing) = instance.units.iter().find(same_title) {
            return Err(FactoryError::DuplicateUnitTitle {
                existing: existing.title.clone(),
            });
        }
        let title = unit.title.clone();
        instance.units.push(unit);
        Ok(title)
    }

    /// Lets the factories of the blueprint `from` name it `to`.
    pub(super) fn relink_factories(&mut self, from: &str, to: &str) {
        for instance in self.instances.values_mut() {
            if instance.blueprint_name.eq_ignore_ascii_case(from) {
                instance.blueprint_name = to.to_string();
            }
        }
    }

    pub(super) fn instance_mut(&mut self, group: &str) -> Option<&mut FactoryInstance> {
        self.instances
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case(group))
            .map(|(_, instance)| instance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_protocol::SessionEndpoint;
    use rstest::rstest;

    fn unit(title: &str) -> UnitSpec {
        UnitSpec {
            title: title.into(),
            role: "r".into(),
            attached_documents: vec!["/old.md".into()],
            agent_id: Some("a".into()),
            model: Some("m".into()),
            ..UnitSpec::default()
        }
    }

    #[rstest]
    #[case::free("Acme", &[], "Acme")]
    #[case::taken("Acme", &["Acme"], "Acme 2")]
    #[case::gap("Acme", &["Acme", "Acme 2", "Acme 4"], "Acme 3")]
    #[case::number_in_the_name("Acme 2", &["Acme 2"], "Acme 2 2")]
    #[case::longest("abcdefghijklmnopqrstuvwxyz 12345", &["abcdefghijklmnopqrstuvwxyz 12345"], "abcdefghijklmnopqrstuvwxyz 123 2")]
    #[case::cut_at_a_space("abcdefghijklmnopqrstuvwxyz123 56", &["abcdefghijklmnopqrstuvwxyz123 56"], "abcdefghijklmnopqrstuvwxyz123 2")]
    #[case::wide("éééééééééééééééééééééééééééééééé", &["éééééééééééééééééééééééééééééééé"], "éééééééééééééééééééééééééééééé 2")]
    fn the_next_name_is_free_and_fits(
        #[case] base: &str,
        #[case] taken: &[&str],
        #[case] expected: &str,
    ) {
        let name = next_factory_name(base, |name| taken.contains(&name));
        assert_eq!(name, expected);
        assert!(FactoryStore::validate_name(&name).is_ok());
    }

    /// The blueprint "Acme" and its factory of the same name, with a session in its unit.
    fn running() -> (FactoryStore, FactoryInstance) {
        let mut store = FactoryStore::new_in_memory();
        let bp = FactoryBlueprint {
            model: Some("old".into()),
            units: vec![unit("API"), unit("UI")],
            ..FactoryBlueprint::new("Acme", Some("/old".into()))
        };
        let bp = store.save_blueprint(&bp, None).unwrap();
        store.create_factory(&bp, "Acme", bp.cwd.clone(), 0);
        let session = SessionEndpoint {
            agent_id: "a".into(),
            session_id: "s".into(),
        };
        store.bind_unit_session("Acme", "API", session);
        let factory = store.instance("Acme").unwrap().clone();
        (store, factory)
    }

    #[test]
    fn no_change_to_a_blueprint_reaches_its_factory() {
        let (mut store, before) = running();
        let mut edited = store.blueprint("Acme").unwrap().clone();
        edited.model = Some("new".into());
        edited.cwd = Some("/new".into());
        edited.units.remove(1);
        edited.units[0].role = "new".into();
        edited.units[0].attached_documents.clear();
        store.save_blueprint(&edited, Some("Acme")).unwrap();
        store.add_unit("Acme", &unit("QA")).unwrap();
        store.remove_unit("Acme", "API").unwrap();
        assert_eq!(store.instance("Acme"), Some(&before));

        edited.name = "Other".into();
        store.save_blueprint(&edited, Some("Acme")).unwrap();
        let renamed = FactoryInstance {
            blueprint_name: "Other".into(),
            ..before
        };
        assert_eq!(store.instance("Acme"), Some(&renamed));
        let mut groups = TabGroupStore::new_in_memory();
        assert_eq!(store.running_from("other", &groups).count(), 0);
        groups.create_group("Acme").unwrap();
        assert_eq!(store.running_from("other", &groups).count(), 1);
        store.delete_blueprint("Other").unwrap();
        assert_eq!(store.instance("Acme"), Some(&renamed));
    }

    #[test]
    fn a_new_factory_has_its_own_name_and_folder_and_no_sessions() {
        let (mut store, _) = running();
        let bp = store.blueprint("Acme").unwrap().clone();
        // Also where a record of an earlier factory was left behind.
        for name in ["Acme", "Acme 2"] {
            let definition = store.create_factory(&bp, name, Some("/b".into()), 0);
            assert_eq!(
                (&*definition.name, definition.cwd.as_deref()),
                (name, Some("/b"))
            );
            assert_eq!(definition.units, bp.units);
            let factory = store.instance(name).unwrap();
            assert_eq!(factory.blueprint_name, "Acme");
            assert!(factory.unit_sessions.is_empty());
        }
    }

    #[test]
    fn a_unit_added_to_a_factory_is_checked_and_stays_out_of_the_blueprint() {
        let (mut store, _) = running();
        let blueprint = store.blueprint("Acme").unwrap().clone();
        assert_eq!(store.add_factory_unit("acme", &unit(" QA ")).unwrap(), "QA");
        assert_eq!(store.instance("Acme").unwrap().units.len(), 3);
        assert_eq!(store.blueprint("Acme"), Some(&blueprint));
        assert_eq!(
            store.add_factory_unit("Acme", &unit("api")),
            Err(FactoryError::DuplicateUnitTitle {
                existing: "API".into()
            })
        );
        assert_eq!(
            store.add_factory_unit("Acme", &unit("")),
            Err(FactoryError::EmptyUnitTitle)
        );
        assert!(matches!(
            store.add_factory_unit("Gone", &unit("QA")),
            Err(FactoryError::UnknownFactory { .. })
        ));
    }
}
