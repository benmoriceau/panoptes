//! [`FactoryStore`] on disk: what is read from and written to `factories.json`, together with
//! what other processes have changed there ([`crate::changes`]).

use super::session_changes::{SessionChanges, without_sessions};
use super::{
    FactoryBlueprint, FactoryInstance, FactoryStore, UnitSpec, checked_model, default_agent_id,
};
use crate::changes::{Changes, SharedStore, in_order, reloaded};
use crate::tab_groups::TabGroupStore;
use panoptes_dash_core::state_file::{StateFile, StateFileError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// On-disk format version written by this module.
const FILE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PersistedFactoriesFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    blueprints: Vec<FactoryBlueprint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    instances: Vec<FactoryInstance>,
}

fn default_version() -> u32 {
    FILE_VERSION
}

/// The [`Changes`] of each part of a [`FactoryStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UnsavedFactories {
    /// Number of the last change, in any part.
    revision: u64,
    blueprints: Changes<String, FactoryBlueprint>,
    /// Without their sessions.
    instances: Changes<String, FactoryInstance>,
    sessions: SessionChanges,
}

impl FactoryStore {
    pub(super) fn from_saved(
        blueprints: Vec<FactoryBlueprint>,
        instances: Vec<FactoryInstance>,
        file: Option<StateFile>,
    ) -> Self {
        let blueprints = sanitize_loaded_blueprints(blueprints);
        let instances = sanitize_loaded_instances(instances);
        Self {
            unsaved: UnsavedFactories {
                revision: 0,
                blueprints: Changes::since(&by_lower_name(&blueprints)),
                instances: Changes::since(&without_sessions(&instances)),
                sessions: SessionChanges::since(&instances),
            },
            blueprints,
            instances,
            file,
        }
    }

    pub(super) fn load(file: &StateFile) -> Result<Option<Self>, StateFileError> {
        let saved = file.load::<PersistedFactoriesFile>(FILE_VERSION)?;
        Ok(saved
            .map(|saved| Self::from_saved(saved.blueprints, saved.instances, Some(file.clone()))))
    }

    /// The file this store is saved to, if any.
    pub fn persist_path(&self) -> Option<&Path> {
        self.file.as_ref().map(StateFile::path)
    }

    /// Notes what was changed since the last call. Before a clone is saved in the background, so
    /// that later changes are told apart from the ones it saves.
    pub fn note_changes(&mut self) {
        let next = self.unsaved.revision + 1;
        let blueprints = by_lower_name(&self.blueprints);
        let changed = [
            self.unsaved.blueprints.note(&blueprints, next),
            self.unsaved
                .instances
                .note(&without_sessions(&self.instances), next),
            self.unsaved.sessions.note(&self.instances, next),
        ];
        if changed.contains(&true) {
            self.unsaved.revision = next;
        }
    }

    /// Takes over `saved`, which is a saved clone of this store or what is in the file now,
    /// except for what was changed here since.
    pub fn take_over(&mut self, saved: &Self) {
        self.note_changes();
        let settled = saved.unsaved.revision;
        let blueprints = self.unsaved.blueprints.merge(
            &by_lower_name(&self.blueprints),
            &by_lower_name(&saved.blueprints),
            settled,
        );
        self.blueprints = if self.unsaved.blueprints.any_after(settled) {
            in_order(blueprints, &self.blueprints, &saved.blueprints, lower_name)
        } else {
            in_order(blueprints, &saved.blueprints, &[], lower_name)
        };
        let (ours, theirs) = (&self.instances, &saved.instances);
        let mut instances = self.unsaved.instances.merge(ours, theirs, settled);
        let sessions = &self.unsaved.sessions;
        sessions.merge(ours, theirs, settled, &mut instances);
        self.instances = instances;
        self.settle(settled);
    }

    fn settle(&mut self, settled: u64) {
        let blueprints = by_lower_name(&self.blueprints);
        self.unsaved.blueprints.settle(&blueprints, settled);
        let instances = without_sessions(&self.instances);
        self.unsaved.instances.settle(&instances, settled);
        self.unsaved.sessions.settle(&self.instances, settled);
    }
}

impl SharedStore for FactoryStore {
    /// Does nothing for an in-memory store.
    fn save(&mut self) -> Result<(), StateFileError> {
        self.note_changes();
        let Some(file) = self.file.clone() else {
            return Ok(());
        };
        let _lock = file.lock_exclusive()?;
        // A missing or damaged file has nothing to take over, and saving keeps a damaged one.
        if let Ok(Some(on_disk)) = Self::load(&file) {
            self.take_over(&on_disk);
        }
        file.save(&PersistedFactoriesFile {
            version: FILE_VERSION,
            blueprints: self.blueprints.clone(),
            instances: self.instances.values().cloned().collect(),
        })?;
        self.settle(self.unsaved.revision);
        Ok(())
    }

    fn reload(path: PathBuf) -> Option<Self> {
        reloaded(Self::load(&StateFile::new(path)))
    }
}

fn lower_name(blueprint: &FactoryBlueprint) -> String {
    blueprint.name.to_ascii_lowercase()
}

fn by_lower_name(blueprints: &[FactoryBlueprint]) -> BTreeMap<String, FactoryBlueprint> {
    let keyed = |blueprint: &FactoryBlueprint| (lower_name(blueprint), blueprint.clone());
    blueprints.iter().map(keyed).collect()
}

fn sanitize_loaded_blueprints(raw: Vec<FactoryBlueprint>) -> Vec<FactoryBlueprint> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for bp in raw {
        let Ok(name) = FactoryStore::validate_name(&bp.name) else {
            continue;
        };
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        let cwd = FactoryStore::validate_cwd(bp.cwd.as_deref()).unwrap_or(None);
        let agent_id = {
            let clean = TabGroupStore::sanitize_name(&bp.agent_id);
            if clean.is_empty() {
                default_agent_id()
            } else {
                clean
            }
        };
        let choice = checked_model(bp.model.as_deref(), bp.effort.as_deref()).unwrap_or_default();
        let units = sanitize_loaded_units(bp.units);
        out.push(FactoryBlueprint {
            name,
            cwd,
            agent_id,
            model: choice.model,
            effort: choice.effort,
            units,
        });
    }
    out
}

fn sanitize_loaded_units(raw: Vec<UnitSpec>) -> Vec<UnitSpec> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for mut unit in raw {
        // A bad model must not drop the unit: the next save would erase it.
        if unit.checked_model().is_err() {
            (unit.model, unit.effort) = (None, None);
        }
        let Ok(clean) = FactoryStore::validate_unit(&unit) else {
            continue;
        };
        if seen.insert(clean.title.to_ascii_lowercase()) {
            out.push(clean);
        }
    }
    out
}

fn sanitize_loaded_instances(raw: Vec<FactoryInstance>) -> BTreeMap<String, FactoryInstance> {
    let mut out = BTreeMap::new();
    for inst in raw {
        let Ok(group) = FactoryStore::validate_name(&inst.group) else {
            continue;
        };
        let blueprint_name = TabGroupStore::sanitize_name(&inst.blueprint_name);
        let agent_id = {
            let clean = TabGroupStore::sanitize_name(&inst.agent_id);
            if clean.is_empty() {
                default_agent_id()
            } else {
                clean
            }
        };
        let cwd = FactoryStore::validate_cwd(inst.cwd.as_deref()).unwrap_or(None);
        let choice =
            checked_model(inst.model.as_deref(), inst.effort.as_deref()).unwrap_or_default();
        let units = sanitize_loaded_units(inst.units);
        let unit_sessions = inst
            .unit_sessions
            .into_iter()
            .filter(|b| {
                !b.unit_title.trim().is_empty()
                    && !b.agent_id.trim().is_empty()
                    && !b.session_id.trim().is_empty()
            })
            .collect();
        let manager_sessions = inst
            .manager_sessions
            .into_iter()
            .filter(|s| !s.agent_id.trim().is_empty() && !s.session_id.trim().is_empty())
            .collect();
        let launched_models = inst
            .launched_models
            .into_iter()
            .filter(|known| checked_model(Some(&known.model), known.effort.as_deref()).is_ok())
            .collect();
        out.insert(
            group.clone(),
            FactoryInstance {
                group,
                blueprint_name,
                agent_id,
                model: choice.model,
                effort: choice.effort,
                cwd,
                units,
                started: inst.started,
                created_at_ms: inst.created_at_ms,
                unit_sessions,
                manager_sessions,
                launched_models,
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_protocol::SessionEndpoint;
    use tempfile::tempdir;

    fn blueprint(name: &str) -> FactoryBlueprint {
        FactoryBlueprint::new(name, None)
    }

    fn open(path: &Path) -> FactoryStore {
        FactoryStore::load_from_path(path.to_path_buf()).0
    }

    #[test]
    fn two_stores_on_one_file_keep_what_each_has_changed() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("factories.json");
        let mut first = open(&path);
        for name in ["Edited", "Deleted", "Renamed"] {
            first.save_blueprint(&blueprint(name), None).unwrap();
        }
        first.create_factory(&blueprint("Edited"), "Edited", None, 0);
        first.save().unwrap();

        let mut second = open(&path);
        second.create_factory(&blueprint("Edited"), "Edited 2", None, 0);
        second.delete_blueprint("Deleted").unwrap();
        second.save().unwrap();

        // The first one has not seen that.
        let edited = FactoryBlueprint {
            model: Some("big".into()),
            ..blueprint("Edited")
        };
        first.save_blueprint(&edited, Some("Edited")).unwrap();
        first
            .save_blueprint(&blueprint("New name"), Some("Renamed"))
            .unwrap();
        let manager = SessionEndpoint {
            agent_id: "ag".into(),
            session_id: "m".into(),
        };
        first.bind_manager("Edited", &manager);
        first.save().unwrap();

        let saved = open(&path);
        assert_eq!(saved.blueprints(), [edited, blueprint("New name")]);
        assert!(saved.is_factory("Edited 2"));
        let bound = &saved.instance("Edited").unwrap().manager_sessions;
        assert_eq!(bound[..], [manager]);
        // The store has the merged result too.
        assert_eq!(first.blueprints(), saved.blueprints());
        assert_eq!(first.instances, saved.instances);

        // The second one still has the file as it was, and saving does not bring that back.
        second.save().unwrap();
        assert_eq!(open(&path), saved);
    }

    #[test]
    fn an_entry_changed_twice_keeps_the_last_save() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("factories.json");
        let mut first = open(&path);
        first.save_blueprint(&blueprint("Acme"), None).unwrap();
        first.save().unwrap();
        let mut second = open(&path);
        for (store, model) in [(&mut first, "one"), (&mut second, "two")] {
            let edited = FactoryBlueprint {
                model: Some(model.into()),
                ..blueprint("Acme")
            };
            store.save_blueprint(&edited, Some("Acme")).unwrap();
            store.save().unwrap();
        }
        let saved = open(&path);
        assert_eq!(saved.blueprints()[0].model.as_deref(), Some("two"));
    }

    #[test]
    fn a_file_damaged_since_it_was_read_is_moved_aside() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("factories.json");
        let mut store = open(&path);
        store.save_blueprint(&blueprint("Acme"), None).unwrap();
        store.save().unwrap();
        std::fs::write(&path, "{ broken").unwrap();
        assert!(FactoryStore::reload(path.clone()).is_none());

        store.save_blueprint(&blueprint("Next"), None).unwrap();
        store.save().unwrap();
        assert_eq!(open(&path).blueprints().len(), 2);
        let kept = std::fs::read_dir(dir.path()).unwrap().any(|entry| {
            let entry = entry.unwrap();
            entry.file_name().to_string_lossy().contains(".corrupt-")
                && std::fs::read_to_string(entry.path()).unwrap() == "{ broken"
        });
        assert!(kept);
    }

    #[test]
    fn a_missing_file_takes_nothing_away() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("factories.json");
        let mut store = open(&path);
        store.save_blueprint(&blueprint("Acme"), None).unwrap();
        store.save().unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(FactoryStore::reload(path.clone()).is_none());
        store.save().unwrap();
        assert_eq!(open(&path).blueprints().len(), 1);
    }
}
