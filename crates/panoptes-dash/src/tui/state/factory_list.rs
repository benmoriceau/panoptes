//! Rows of the factory list: every saved blueprint, each followed by the factories started from it.

use crate::factories::{FactoryBlueprint, FactoryInstance, FactoryStore};
use crate::tab_groups::TabGroupStore;
use panoptes_dash_protocol::SessionSnapshot;

/// A row of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactoryRow<'a> {
    /// A saved blueprint.
    Blueprint(&'a FactoryBlueprint),
    /// A factory, and its blueprint unless that was deleted.
    Factory(&'a FactoryInstance, Option<&'a FactoryBlueprint>),
}

impl FactoryRow<'_> {
    /// Whether this is the blueprint `name`.
    pub fn is_blueprint(&self, name: &str) -> bool {
        matches!(self, Self::Blueprint(bp) if bp.name.eq_ignore_ascii_case(name))
    }

    /// Whether this is the factory `name`.
    pub fn is_factory(&self, name: &str) -> bool {
        matches!(self, Self::Factory(factory, _) if factory.group.eq_ignore_ascii_case(name))
    }
}

/// The rows, in order. Factories without a blueprint come last, and records left behind by a
/// factory whose tab is gone are left out.
pub fn factory_rows<'a>(
    factories: &'a FactoryStore,
    tab_groups: &TabGroupStore,
) -> Vec<FactoryRow<'a>> {
    let running = |blueprint: Option<&'a FactoryBlueprint>| {
        factories
            .instances()
            .filter(|factory| tab_groups.contains_group(&factory.group))
            .filter(move |factory| factories.blueprint(&factory.blueprint_name) == blueprint)
            .map(move |factory| FactoryRow::Factory(factory, blueprint))
    };
    let mut rows = Vec::new();
    for blueprint in factories.blueprints() {
        rows.push(FactoryRow::Blueprint(blueprint));
        rows.extend(running(Some(blueprint)));
    }
    rows.extend(running(None));
    rows
}

/// How many of the sessions that `factory` consists of are open, and how many those are.
pub fn open_sessions(
    factory: &FactoryInstance,
    factories: &FactoryStore,
    tab_groups: &TabGroupStore,
    sessions: &[SessionSnapshot],
) -> (usize, usize) {
    let manager = tab_groups
        .control_plane_for(&factory.group)
        .is_some_and(|manager| {
            sessions.iter().any(|s| {
                s.agent_id == manager.agent_id
                    && s.session_id == manager.session_id
                    && s.status.is_open()
            })
        });
    let units = factory.units.iter().filter(|unit| {
        factories
            .open_unit_session(&factory.group, &unit.title, sessions)
            .is_some()
    });
    (
        usize::from(manager) + units.count(),
        factory.units.len() + 1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factories_follow_their_blueprint_and_leftovers_are_hidden() {
        let mut factories = FactoryStore::new_in_memory();
        let mut groups = TabGroupStore::new_in_memory();
        for name in ["B", "A", "Gone"] {
            let bp = FactoryBlueprint::new(name, None);
            factories.save_blueprint(&bp, None).unwrap();
        }
        for (blueprint, name, has_tab) in [
            ("A", "A", true),
            ("A", "A 2", true),
            ("A", "Left over", false),
            ("Gone", "First", true),
        ] {
            let blueprint = factories.blueprint(blueprint).unwrap().clone();
            factories.create_factory(&blueprint, name, None);
            if has_tab {
                groups.create_group(name).unwrap();
            }
        }
        factories.delete_blueprint("Gone").unwrap();
        let rows: Vec<_> = factory_rows(&factories, &groups)
            .into_iter()
            .map(|row| match row {
                FactoryRow::Blueprint(bp) => format!("blueprint {}", bp.name),
                FactoryRow::Factory(factory, blueprint) => {
                    format!("{} of {:?}", factory.group, blueprint.map(|bp| &bp.name))
                }
            })
            .collect();
        assert_eq!(
            rows,
            [
                "blueprint B",
                "blueprint A",
                "A of Some(\"A\")",
                "A 2 of Some(\"A\")",
                "First of None",
            ]
        );
    }
}
