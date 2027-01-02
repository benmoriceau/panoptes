//! Merges what several processes have recorded about a factory's sessions, one session at a time.
//!
//! A factory is one entry of `factories.json`. If its sessions were merged with the rest of it, a
//! Unit added in the dashboard would undo what a command has just bound, and with that the
//! sub-agent block of these sessions.

use super::{FactoryInstance, LaunchedModel, UnitSessionBinding};
use crate::changes::Changes;
use panoptes_dash_protocol::SessionEndpoint;
use std::collections::BTreeMap;

type Instances = BTreeMap<String, FactoryInstance>;

/// A session of the factory with this name and start time: one started again under the name of a
/// deleted one shares no sessions with it.
type Key = (String, Option<u64>, SessionEndpoint);

/// The [`Changes`] of every factory's sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SessionChanges {
    units: Changes<Key, UnitSessionBinding>,
    /// Whether it is the newest Manager.
    managers: Changes<Key, bool>,
    models: Changes<Key, LaunchedModel>,
}

impl SessionChanges {
    pub(super) fn since(instances: &Instances) -> Self {
        Self {
            units: Changes::since(&units(instances)),
            managers: Changes::since(&managers(instances)),
            models: Changes::since(&models(instances)),
        }
    }

    /// See [`Changes::note`].
    pub(super) fn note(&mut self, instances: &Instances, revision: u64) -> bool {
        let changed = [
            self.units.note(&units(instances), revision),
            self.managers.note(&managers(instances), revision),
            self.models.note(&models(instances), revision),
        ];
        changed.contains(&true)
    }

    /// See [`Changes::settle`].
    pub(super) fn settle(&mut self, instances: &Instances, settled: u64) {
        self.units.settle(&units(instances), settled);
        self.managers.settle(&managers(instances), settled);
        self.models.settle(&models(instances), settled);
    }

    /// Gives `merged` the sessions of `saved`, except for those changed in `ours` after the
    /// revision `settled`.
    pub(super) fn merge(
        &self,
        ours: &Instances,
        saved: &Instances,
        settled: u64,
        merged: &mut Instances,
    ) {
        for instance in merged.values_mut() {
            let same = |known: &&FactoryInstance| known.created_at_ms == instance.created_at_ms;
            let sides = [saved, ours].map(|side| side.get(&instance.group).filter(same));
            let key = |session| (instance.group.clone(), instance.created_at_ms, session);

            let is_ours = |bound: &UnitSessionBinding| {
                let key = key(bound.endpoint());
                self.units.is_changed_after(&key, settled)
            };
            let mut units = merged_list(sides.map(|s| s.map(|s| &s.unit_sessions[..])), is_ours);
            keep_one_current(&mut units, is_ours);

            let is_ours =
                |s: &SessionEndpoint| self.managers.is_changed_after(&key(s.clone()), settled);
            let lists = sides.map(|side| side.map(|side| &side.manager_sessions[..]));
            let mut managers = merged_list(lists, is_ours);
            let [saved_last, our_last] = lists.map(|list| list.and_then(<[_]>::last));
            if let Some(last) = our_last.filter(|s| is_ours(s)).or(saved_last) {
                managers.sort_by_key(|session| session == last);
            }

            let is_ours = |launched: &LaunchedModel| {
                let key = key(launched.session());
                self.models.is_changed_after(&key, settled)
            };
            let lists = sides.map(|side| side.map(|side| &side.launched_models[..]));
            let models = merged_list(lists, is_ours);

            instance.unit_sessions = units;
            instance.manager_sessions = managers;
            instance.launched_models = models;
        }
    }
}

/// `instances` without their sessions, which are merged on their own.
pub(super) fn without_sessions(instances: &Instances) -> Instances {
    let bare = |instance: &FactoryInstance| FactoryInstance {
        unit_sessions: Vec::new(),
        manager_sessions: Vec::new(),
        launched_models: Vec::new(),
        ..instance.clone()
    };
    instances
        .iter()
        .map(|(group, instance)| (group.clone(), bare(instance)))
        .collect()
}

/// What was not changed here as in `saved`, then the rest as in `ours`.
fn merged_list<V: Clone>([saved, ours]: [Option<&[V]>; 2], is_ours: impl Fn(&V) -> bool) -> Vec<V> {
    let taken = saved.unwrap_or_default().iter().filter(|v| !is_ours(v));
    let kept = ours.unwrap_or_default().iter().filter(|v| is_ours(v));
    taken.chain(kept).cloned().collect()
}

/// If both sides have launched a session of the same unit, ours is the one that works as it.
fn keep_one_current(
    units: &mut [UnitSessionBinding],
    is_ours: impl Fn(&UnitSessionBinding) -> bool,
) {
    let ours: Vec<UnitSessionBinding> = units
        .iter()
        .filter(|bound| !bound.replaced && !bound.removed && is_ours(bound))
        .cloned()
        .collect();
    for current in ours {
        for bound in units.iter_mut() {
            bound.replaced |=
                bound.is_for(&current.unit_title) && bound.endpoint() != current.endpoint();
        }
    }
}

fn units(instances: &Instances) -> BTreeMap<Key, UnitSessionBinding> {
    by_session(instances, |instance| {
        let bound = instance.unit_sessions.iter();
        bound.map(|b| (b.endpoint(), b.clone())).collect()
    })
}

fn managers(instances: &Instances) -> BTreeMap<Key, bool> {
    by_session(instances, |instance| {
        let all = &instance.manager_sessions;
        let is_last = |session| all.last() == Some(session);
        all.iter().map(|s| (s.clone(), is_last(s))).collect()
    })
}

fn models(instances: &Instances) -> BTreeMap<Key, LaunchedModel> {
    by_session(instances, |instance| {
        let launched = instance.launched_models.iter();
        launched.map(|l| (l.session(), l.clone())).collect()
    })
}

fn by_session<V>(
    instances: &Instances,
    list: impl Fn(&FactoryInstance) -> Vec<(SessionEndpoint, V)>,
) -> BTreeMap<Key, V> {
    let keyed = |instance: &FactoryInstance| {
        let (group, created) = (instance.group.clone(), instance.created_at_ms);
        let entries = list(instance).into_iter();
        entries
            .map(|(session, value)| ((group.clone(), created, session), value))
            .collect::<Vec<_>>()
    };
    instances.values().flat_map(keyed).collect()
}

#[cfg(test)]
mod tests {
    use crate::changes::SharedStore;
    use crate::factories::{FactoryBlueprint, FactoryStore, UnitSpec};
    use crate::tab_groups::TabGroupStore;
    use panoptes_dash_core::adapter::ModelChoice;
    use panoptes_dash_protocol::SessionEndpoint;
    use std::path::Path;
    use tempfile::{TempDir, tempdir};

    fn s(id: &str) -> SessionEndpoint {
        SessionEndpoint {
            agent_id: "ag".into(),
            session_id: id.into(),
        }
    }

    fn unit(title: &str) -> UnitSpec {
        UnitSpec {
            title: title.into(),
            role: "r".into(),
            agent_id: Some("a".into()),
            model: Some("m".into()),
            ..UnitSpec::default()
        }
    }

    fn blueprint() -> FactoryBlueprint {
        FactoryBlueprint {
            units: vec![unit("A"), unit("B")],
            ..FactoryBlueprint::new("Acme", None)
        }
    }

    fn open(dir: &Path) -> FactoryStore {
        FactoryStore::load_from_path(dir.join("factories.json")).0
    }

    /// Two processes that have read the factory "Acme", with the Manager `m1` and `a1` as "A".
    fn two_processes() -> (TempDir, FactoryStore, FactoryStore) {
        let dir = tempdir().unwrap();
        let mut dash = open(dir.path());
        dash.create_factory(&blueprint(), "Acme", None, 1);
        dash.bind_manager("Acme", &s("m1"));
        dash.bind_unit_session("Acme", "A", s("a1"));
        dash.save().unwrap();
        let cli = open(dir.path());
        (dir, dash, cli)
    }

    fn managers(store: &FactoryStore) -> Vec<&str> {
        let sessions = store.instance("Acme").unwrap().manager_sessions.iter();
        sessions.map(|s| &*s.session_id).collect()
    }

    /// Each session of the unit `title`, and whether a newer one has replaced it.
    fn bound<'a>(store: &'a FactoryStore, title: &str) -> Vec<(&'a str, bool)> {
        let bound = store.instance("Acme").unwrap().unit_sessions.iter();
        bound
            .filter(|b| b.is_for(title))
            .map(|b| (&*b.session_id, b.replaced))
            .collect()
    }

    #[test]
    fn a_unit_added_here_keeps_the_sessions_bound_there() {
        let (dir, mut dash, mut cli) = two_processes();
        let model = |name: &str| ModelChoice {
            model: Some(name.into()),
            effort: None,
        };
        cli.bind_manager("Acme", &s("m2"));
        cli.bind_unit_session("Acme", "B", s("b1"));
        cli.record_model("Acme", &s("b1"), &model("big"));
        cli.save().unwrap();

        dash.add_factory_unit("Acme", &unit("C")).unwrap();
        dash.record_model("Acme", &s("a1"), &model("small"));
        dash.save().unwrap();

        let saved = open(dir.path());
        assert_eq!(saved, open(dir.path()));
        assert_eq!(saved.instance("Acme").unwrap().units.len(), 3);
        assert_eq!(managers(&saved), ["m1", "m2"]);
        assert_eq!(bound(&saved, "B"), [("b1", false)]);
        for (id, name) in [("a1", "small"), ("b1", "big")] {
            assert_eq!(saved.launched_model(&s(id)).unwrap().model, name);
        }
        let mut tabs = TabGroupStore::new_in_memory();
        tabs.create_group("Acme").unwrap();
        for id in ["m1", "m2", "a1", "b1"] {
            let options = saved.reopen_options(&tabs, &s(id), &ModelChoice::default());
            assert_eq!(options.allow_subagents, Some(false), "{id}");
        }
        // Both have the result, and saving again changes nothing.
        cli.save().unwrap();
        assert_eq!(dash.instance("Acme"), saved.instance("Acme"));
        assert_eq!(cli.instance("Acme"), saved.instance("Acme"));
        assert_eq!(open(dir.path()), saved);
    }

    #[test]
    fn of_two_sessions_launched_at_once_the_last_saved_one_is_current() {
        let (dir, mut dash, mut cli) = two_processes();
        for (store, manager, unit) in [(&mut cli, "m2", "a2"), (&mut dash, "m3", "a3")] {
            store.bind_manager("Acme", &s(manager));
            store.bind_unit_session("Acme", "A", s(unit));
            store.save().unwrap();
        }
        let saved = open(dir.path());
        assert_eq!(managers(&saved).last(), Some(&"m3"));
        let mut sessions = bound(&saved, "A");
        sessions.sort_unstable();
        assert_eq!(sessions, [("a1", true), ("a2", true), ("a3", false)]);
    }

    #[test]
    fn an_old_manager_recorded_here_does_not_replace_the_newest_one() {
        let (dir, mut dash, mut cli) = two_processes();
        cli.bind_manager("Acme", &s("m2"));
        cli.save().unwrap();
        let sessions = &mut dash.instance_mut("Acme").unwrap().manager_sessions;
        sessions.insert(0, s("m0"));
        dash.save().unwrap();
        let saved = open(dir.path());
        assert_eq!(managers(&saved).last(), Some(&"m2"));
        assert_eq!(managers(&saved).len(), 3);
    }

    #[test]
    fn a_model_forgotten_here_stays_forgotten() {
        let (dir, mut dash, mut cli) = two_processes();
        let model = ModelChoice {
            model: Some("big".into()),
            effort: None,
        };
        dash.record_model("Acme", &s("a1"), &model);
        dash.save().unwrap();
        cli.save().unwrap();
        cli.bind_unit_session("Acme", "B", s("b1"));
        cli.save().unwrap();
        assert!(dash.forget_model(&s("a1")));
        dash.save().unwrap();
        let saved = open(dir.path());
        assert_eq!(saved.launched_model(&s("a1")), None);
        assert_eq!(bound(&saved, "B"), [("b1", false)]);
    }

    /// `dash` starts the factory again under its name, or deletes it, while `cli` binds a
    /// session to the one it knows.
    #[rstest::rstest]
    fn sessions_of_a_deleted_factory_do_not_join_the_next_one(
        #[values(true, false)] started_again: bool,
        #[values(true, false)] bound_first: bool,
    ) {
        let (dir, mut dash, mut cli) = two_processes();
        cli.bind_unit_session("Acme", "B", s("b1"));
        dash.remove_instance("Acme");
        if started_again {
            dash.create_factory(&blueprint(), "Acme", None, 2);
            dash.bind_unit_session("Acme", "A", s("new"));
        }
        let mut saves = [&mut dash, &mut cli];
        if bound_first {
            saves.reverse();
        }
        for store in saves {
            store.save().unwrap();
        }
        let saved = open(dir.path());
        assert_eq!(saved.instance("Acme").is_some(), started_again);
        if started_again {
            assert_eq!(bound(&saved, "A"), [("new", false)]);
            assert_eq!(bound(&saved, "B"), []);
            assert!(managers(&saved).is_empty());
        }
    }
}
