//! User-defined **tab groups**: named tabs the user sorts session tiles into, one tab group
//! per session at most.
//!
//! Not to be confused with *clusters*, the communication groups the engine detects on its own
//! (`DashboardState::groups`).
//!
//! The store is an in-memory model: [`TabGroupStore::create_group`],
//! [`TabGroupStore::assign_session`] and [`TabGroupStore::delete_group`] only validate and
//! change memory. [`TabGroupStore::save`] writes the whole store as JSON
//! (`{"version": 1, "groups": [...], "assignments": [...]}`, the original `groups.json` format)
//! to the [`StateFile`] it was loaded from, together with what other processes have changed
//! there ([`crate::changes`]); the TUI runs it as a background effect after each change.

use crate::changes::{Changes, SharedStore, in_order, reloaded};
use panoptes_dash_core::state_file::{StateFile, StateFileError};
use panoptes_dash_protocol::SessionEndpoint;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Maximum length (in Unicode scalar values) allowed for a tab group name.
pub const MAX_TAB_GROUP_NAME_CHARS: usize = 32;

/// Tab names that always exist and therefore cannot be used for a tab group (compared ignoring
/// ASCII case).
const RESERVED_NAMES: [&str; 2] = ["all", "ungrouped"];

/// On-disk format version written by this module.
const FILE_VERSION: u32 = 1;

/// Why a tab group operation was refused. Nothing is changed when one is returned.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TabGroupError {
    /// The name is empty once control characters and surrounding whitespace are removed.
    #[error("Group name cannot be empty")]
    EmptyName,
    /// The name exceeds [`MAX_TAB_GROUP_NAME_CHARS`].
    #[error("Group name must be {max} characters or fewer", max = MAX_TAB_GROUP_NAME_CHARS)]
    NameTooLong,
    /// The name is `All` or `Ungrouped`.
    #[error("\"All\" and \"Ungrouped\" are reserved tab names")]
    ReservedName,
    /// A tab group with the same name, ignoring ASCII case, exists.
    #[error("Group '{existing}' already exists")]
    AlreadyExists {
        /// The existing tab group's name, as stored.
        existing: String,
    },
    /// No tab group has that name.
    #[error("Group '{name}' does not exist")]
    UnknownGroup {
        /// The requested name.
        name: String,
    },
}

/// Why [`TabGroupStore::save_new_group`] failed.
#[derive(Debug, Error)]
pub enum NewGroupError {
    /// The name cannot be used.
    #[error(transparent)]
    Name(#[from] TabGroupError),
    /// The file could not be locked or saved.
    #[error(transparent)]
    File(#[from] StateFileError),
}

/// On-disk association between a session tile and its tab group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TileAssignment {
    agent_id: String,
    session_id: String,
    group: String,
}

/// On-disk association between a tab group and its control plane session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GroupControlPlane {
    group: String,
    agent_id: String,
    session_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct PersistedGroupsFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default)]
    assignments: Vec<TileAssignment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    control_planes: Vec<GroupControlPlane>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    replaced_control_planes: Vec<TileAssignment>,
}

fn default_version() -> u32 {
    FILE_VERSION
}

/// User-created tab groups, single-group assignments, optional per-group control planes, and
/// the file they persist to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabGroupStore {
    groups: Vec<String>,
    /// Ordered so the saved file lists assignments by `(agent_id, session_id)`.
    assignments: BTreeMap<SessionEndpoint, String>,
    /// Control plane session per canonical tab group name.
    control_planes: BTreeMap<String, SessionEndpoint>,
    /// Sessions of a tab group that another one has replaced as its control plane, with the
    /// canonical name of that group.
    replaced_control_planes: BTreeMap<SessionEndpoint, String>,
    /// What the file does not have yet.
    unsaved: UnsavedTabs,
    /// `None` for a store that lives in memory only.
    file: Option<StateFile>,
}

/// The [`Changes`] of each part of a [`TabGroupStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct UnsavedTabs {
    /// Number of the last change, in any part.
    revision: u64,
    groups: Changes<String, String>,
    assignments: Changes<SessionEndpoint, String>,
    control_planes: Changes<String, SessionEndpoint>,
    replaced_control_planes: Changes<SessionEndpoint, String>,
}

impl TabGroupStore {
    /// A store that is never written to disk (tests, or no config directory).
    pub fn new_in_memory() -> Self {
        Self::empty(None)
    }

    fn empty(file: Option<StateFile>) -> Self {
        Self::from_saved(PersistedGroupsFile::default(), file)
    }

    /// Sanitizes `saved`; see [`Self::load_from_path`].
    fn from_saved(saved: PersistedGroupsFile, file: Option<StateFile>) -> Self {
        let groups = sanitize_loaded_groups(saved.groups);
        let assignments = sanitize_loaded_assignments(saved.assignments, &groups);
        let mut control_planes = sanitize_loaded_control_planes(saved.control_planes, &groups);
        control_planes.retain(|group, ep| assignments.get(ep).is_none_or(|at| at == group));
        let mut replaced_control_planes =
            sanitize_loaded_assignments(saved.replaced_control_planes, &groups);
        replaced_control_planes.retain(|ep, group| assignments.get(ep) == Some(group));
        Self {
            unsaved: UnsavedTabs {
                revision: 0,
                groups: Changes::since(&by_lower_name(&groups)),
                assignments: Changes::since(&assignments),
                control_planes: Changes::since(&control_planes),
                replaced_control_planes: Changes::since(&replaced_control_planes),
            },
            groups,
            assignments,
            control_planes,
            replaced_control_planes,
            file,
        }
    }

    fn load(file: &StateFile) -> Result<Option<Self>, StateFileError> {
        let saved = file.load::<PersistedGroupsFile>(FILE_VERSION)?;
        Ok(saved.map(|saved| Self::from_saved(saved, Some(file.clone()))))
    }

    /// The file this store is saved to, if any.
    pub fn persist_path(&self) -> Option<&Path> {
        self.file.as_ref().map(StateFile::path)
    }

    /// Notes what was changed since the last call. Before a clone is saved in the background, so
    /// that later changes are told apart from the ones it saves.
    pub fn note_changes(&mut self) {
        let next = self.unsaved.revision + 1;
        let unsaved = &mut self.unsaved;
        let changed = [
            unsaved.groups.note(&by_lower_name(&self.groups), next),
            unsaved.assignments.note(&self.assignments, next),
            unsaved.control_planes.note(&self.control_planes, next),
            unsaved
                .replaced_control_planes
                .note(&self.replaced_control_planes, next),
        ];
        if changed.contains(&true) {
            unsaved.revision = next;
        }
    }

    /// Takes over `saved`, which is a saved clone of this store or what is in the file now,
    /// except for what was changed here since.
    pub fn take_over(&mut self, saved: &Self) {
        self.note_changes();
        let settled = saved.unsaved.revision;
        let unsaved = &self.unsaved;
        let lower = |name: &String| name.to_ascii_lowercase();
        let groups = unsaved.groups.merge(
            &by_lower_name(&self.groups),
            &by_lower_name(&saved.groups),
            settled,
        );
        let merged = Self {
            groups: if unsaved.groups.any_after(settled) {
                in_order(groups, &self.groups, &saved.groups, lower)
            } else {
                in_order(groups, &saved.groups, &[], lower)
            },
            assignments: unsaved
                .assignments
                .merge(&self.assignments, &saved.assignments, settled),
            control_planes: unsaved.control_planes.merge(
                &self.control_planes,
                &saved.control_planes,
                settled,
            ),
            replaced_control_planes: unsaved.replaced_control_planes.merge(
                &self.replaced_control_planes,
                &saved.replaced_control_planes,
                settled,
            ),
            unsaved: self.unsaved.clone(),
            file: self.file.clone(),
        };
        // One side may have deleted the tab that the other has put a session into.
        let clean = Self::from_saved(merged.to_saved(), self.file.clone());
        *self = Self {
            unsaved: merged.unsaved,
            ..clean
        };
        self.settle(settled);
    }

    fn settle(&mut self, settled: u64) {
        let unsaved = &mut self.unsaved;
        unsaved.groups.settle(&by_lower_name(&self.groups), settled);
        unsaved.assignments.settle(&self.assignments, settled);
        unsaved.control_planes.settle(&self.control_planes, settled);
        unsaved
            .replaced_control_planes
            .settle(&self.replaced_control_planes, settled);
    }

    /// Default persistence path: `panoptes/groups.json` under the OS config dir
    /// (`~/.config` on Linux, `~/Library/Application Support` on macOS).
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("panoptes").join("groups.json"))
    }

    /// Loads tab groups from [`Self::default_path`]; see [`Self::load_from_path`].
    pub fn load_default() -> (Self, Option<StateFileError>) {
        match Self::default_path() {
            Some(path) => Self::load_from_path(path),
            None => (Self::new_in_memory(), None),
        }
    }

    /// Loads tab groups and tile assignments from `path`, binding the store to it.
    ///
    /// A missing file gives an empty store and no warning. A file that cannot be read or used
    /// gives an empty store plus the error as a non-fatal warning; [`Self::save`] then keeps
    /// that file. Loaded data is sanitized: reserved, empty and duplicate names (ignoring
    /// ASCII case) are dropped, long names are truncated, and assignments to unknown groups or with
    /// empty IDs are dropped.
    pub fn load_from_path(path: PathBuf) -> (Self, Option<StateFileError>) {
        let file = StateFile::new(path);
        match Self::load(&file) {
            Ok(Some(store)) => (store, None),
            Ok(None) => (Self::empty(Some(file)), None),
            Err(err) => (Self::empty(Some(file)), Some(err)),
        }
    }

    /// Tab group names in creation order.
    pub fn groups(&self) -> &[String] {
        &self.groups
    }

    /// Whether a tab group named exactly `name` exists.
    pub fn contains_group(&self, name: &str) -> bool {
        self.groups.iter().any(|g| g == name)
    }

    /// Canonical stored spelling of `name` (matched ignoring ASCII case), if it exists.
    pub fn canonical_group_name(&self, name: &str) -> Option<&str> {
        self.find_group_ignoring_case(name).map(String::as_str)
    }

    /// Position of the tab group named exactly `name` in [`Self::groups`].
    pub fn group_index(&self, name: &str) -> Option<usize> {
        self.groups.iter().position(|g| g == name)
    }

    /// Tab group the session is assigned to, if any.
    pub fn group_for(&self, agent_id: &str, session_id: &str) -> Option<&str> {
        self.assignments
            .get(&endpoint(agent_id, session_id))
            .map(String::as_str)
    }

    /// Control plane session registered for `group` (matched ignoring ASCII case), if any.
    pub fn control_plane_for(&self, group: &str) -> Option<&SessionEndpoint> {
        let canonical = self.find_group_ignoring_case(group)?;
        self.control_planes.get(canonical)
    }

    /// Whether the given session is the control plane of its tab group.
    pub fn is_control_plane(&self, agent_id: &str, session_id: &str) -> bool {
        let key = endpoint(agent_id, session_id);
        self.assignments
            .get(&key)
            .and_then(|group| self.control_planes.get(group))
            .is_some_and(|cp| *cp == key)
    }

    /// Whether the given session is the control plane of its tab group, or was until another one
    /// replaced it.
    pub fn was_control_plane(&self, agent_id: &str, session_id: &str) -> bool {
        self.is_control_plane(agent_id, session_id)
            || self
                .replaced_control_planes
                .contains_key(&endpoint(agent_id, session_id))
    }

    /// Sets or clears the control plane session for `group` (matched ignoring ASCII case).
    /// When setting `Some(ep)`, the session is also assigned to `group`.
    ///
    /// # Errors
    /// The tab group does not exist.
    pub fn set_control_plane(
        &mut self,
        group: &str,
        control_plane: Option<SessionEndpoint>,
    ) -> Result<(), TabGroupError> {
        let canonical = self.canonical_group(group)?;
        match control_plane {
            None => {
                self.control_planes.remove(&canonical);
            }
            Some(ep) => {
                self.control_planes.retain(|_, existing| existing != &ep);
                self.assignments.insert(ep.clone(), canonical.clone());
                self.replaced_control_planes.remove(&ep);
                if let Some(before) = self.control_planes.insert(canonical.clone(), ep) {
                    self.replaced_control_planes.insert(before, canonical);
                }
            }
        }
        Ok(())
    }

    /// Strips control characters and trims surrounding whitespace from a candidate name.
    pub fn sanitize_name(raw: &str) -> String {
        raw.chars()
            .filter(|ch| !ch.is_control())
            .collect::<String>()
            .trim()
            .to_string()
    }

    /// Creates a tab group (in memory) and returns its canonical name.
    ///
    /// # Errors
    /// The sanitized name is empty, too long, reserved or already used.
    pub fn create_group(&mut self, raw_name: &str) -> Result<String, TabGroupError> {
        let name = Self::sanitize_name(raw_name);
        if name.is_empty() {
            return Err(TabGroupError::EmptyName);
        }
        if name.chars().count() > MAX_TAB_GROUP_NAME_CHARS {
            return Err(TabGroupError::NameTooLong);
        }
        if is_reserved(&name) {
            return Err(TabGroupError::ReservedName);
        }
        if let Some(existing) = self.find_group_ignoring_case(&name) {
            return Err(TabGroupError::AlreadyExists {
                existing: existing.clone(),
            });
        }

        self.groups.push(name.clone());
        Ok(name)
    }

    /// Creates a tab group as [`Self::create_group`] does and saves it. Of several processes that
    /// do so with one name, only the first succeeds.
    ///
    /// # Errors
    /// The name cannot be used, or the file could not be saved.
    pub fn save_new_group(&mut self, raw_name: &str) -> Result<String, NewGroupError> {
        self.save_with(|store| Ok(store.create_group(raw_name)?))
    }

    /// Saves as [`SharedStore::save`] does, after making `change` to what is in the file now.
    /// Saves nothing if that fails.
    fn save_with<T, E: From<StateFileError>>(
        &mut self,
        change: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        self.note_changes();
        let Some(file) = self.file.clone() else {
            return change(self);
        };
        let _lock = file.lock_exclusive()?;
        // A missing or damaged file has nothing to take over, and saving keeps a damaged one.
        if let Ok(Some(on_disk)) = Self::load(&file) {
            self.take_over(&on_disk);
        }
        let result = change(self)?;
        self.note_changes();
        file.save(&self.to_saved())?;
        self.settle(self.unsaved.revision);
        Ok(result)
    }

    /// Assigns a session tile to `Some(group)` (replacing any prior tab group) or unassigns it
    /// (`None`). The name is matched ignoring ASCII case.
    ///
    /// # Errors
    /// The tab group does not exist.
    pub fn assign_session(
        &mut self,
        agent_id: &str,
        session_id: &str,
        group: Option<&str>,
    ) -> Result<(), TabGroupError> {
        let key = endpoint(agent_id, session_id);
        match group {
            None => {
                self.assignments.remove(&key);
                self.control_planes.retain(|_, cp| cp != &key);
                self.replaced_control_planes.remove(&key);
            }
            Some(target) => {
                let canonical = self.canonical_group(target)?;
                self.control_planes
                    .retain(|g, cp| cp != &key || g == &canonical);
                self.replaced_control_planes
                    .retain(|replaced, g| replaced != &key || g == &canonical);
                self.assignments.insert(key, canonical);
            }
        }
        Ok(())
    }

    /// Deletes a tab group and unassigns every tile assigned to it, returning how many were.
    ///
    /// # Errors
    /// No tab group is named exactly `group_name`.
    pub fn delete_group(&mut self, group_name: &str) -> Result<usize, TabGroupError> {
        let pos = self
            .group_index(group_name)
            .ok_or_else(|| TabGroupError::UnknownGroup {
                name: group_name.to_string(),
            })?;
        let canonical = self.groups.remove(pos);
        self.control_planes.remove(&canonical);
        self.replaced_control_planes
            .retain(|_, group| *group != canonical);
        let before = self.assignments.len();
        self.assignments.retain(|_, group| *group != canonical);
        Ok(before - self.assignments.len())
    }

    /// Names are unique ignoring ASCII case, so at most one tab group matches.
    fn find_group_ignoring_case(&self, name: &str) -> Option<&String> {
        find_ignoring_case(&self.groups, name)
    }

    /// The stored spelling of the tab group `name` designates.
    fn canonical_group(&self, name: &str) -> Result<String, TabGroupError> {
        self.find_group_ignoring_case(name)
            .cloned()
            .ok_or_else(|| TabGroupError::UnknownGroup {
                name: name.to_string(),
            })
    }

    fn to_saved(&self) -> PersistedGroupsFile {
        PersistedGroupsFile {
            version: FILE_VERSION,
            groups: self.groups.clone(),
            assignments: to_entries(&self.assignments),
            control_planes: self
                .control_planes
                .iter()
                .map(|(group, ep)| GroupControlPlane {
                    group: group.clone(),
                    agent_id: ep.agent_id.clone(),
                    session_id: ep.session_id.clone(),
                })
                .collect(),
            replaced_control_planes: to_entries(&self.replaced_control_planes),
        }
    }
}

impl SharedStore for TabGroupStore {
    /// Does nothing for an in-memory store.
    fn save(&mut self) -> Result<(), StateFileError> {
        self.save_with(|_| Ok(()))
    }

    fn reload(path: PathBuf) -> Option<Self> {
        reloaded(Self::load(&StateFile::new(path)))
    }
}

fn by_lower_name(groups: &[String]) -> BTreeMap<String, String> {
    let keyed = |name: &String| (name.to_ascii_lowercase(), name.clone());
    groups.iter().map(keyed).collect()
}

fn to_entries(sessions: &BTreeMap<SessionEndpoint, String>) -> Vec<TileAssignment> {
    sessions
        .iter()
        .map(|(ep, group)| TileAssignment {
            agent_id: ep.agent_id.clone(),
            session_id: ep.session_id.clone(),
            group: group.clone(),
        })
        .collect()
}

fn endpoint(agent_id: &str, session_id: &str) -> SessionEndpoint {
    SessionEndpoint {
        agent_id: agent_id.to_string(),
        session_id: session_id.to_string(),
    }
}

fn find_ignoring_case<'a>(groups: &'a [String], name: &str) -> Option<&'a String> {
    groups.iter().find(|g| g.eq_ignore_ascii_case(name))
}

fn is_reserved(name: &str) -> bool {
    RESERVED_NAMES
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

/// Sanitizes, truncates to [`MAX_TAB_GROUP_NAME_CHARS`], and drops empty, reserved and
/// case-insensitively duplicate names, keeping the first occurrence.
fn sanitize_loaded_groups(raw_groups: Vec<String>) -> Vec<String> {
    let mut seen_lower: HashSet<String> = HashSet::new();
    let mut groups = Vec::new();
    for raw in raw_groups {
        let clean = TabGroupStore::sanitize_name(&raw);
        if is_reserved(&clean) {
            continue;
        }
        let capped: String = clean.chars().take(MAX_TAB_GROUP_NAME_CHARS).collect();
        let capped = capped.trim().to_string();
        if !capped.is_empty() && seen_lower.insert(capped.to_ascii_lowercase()) {
            groups.push(capped);
        }
    }
    groups
}

/// Keeps assignments with non-empty IDs whose group exists (ignoring ASCII case), mapped to the
/// group's stored spelling.
fn sanitize_loaded_assignments(
    raw: Vec<TileAssignment>,
    groups: &[String],
) -> BTreeMap<SessionEndpoint, String> {
    let mut assignments = BTreeMap::new();
    for item in raw {
        if item.agent_id.is_empty() || item.session_id.is_empty() {
            continue;
        }
        let clean_group = TabGroupStore::sanitize_name(&item.group);
        if let Some(canonical) = find_ignoring_case(groups, &clean_group) {
            let key = SessionEndpoint {
                agent_id: item.agent_id,
                session_id: item.session_id,
            };
            assignments.insert(key, canonical.clone());
        }
    }
    assignments
}

/// Keeps control plane entries with non-empty IDs whose group exists (ignoring ASCII case),
/// mapped to the group's stored spelling.
fn sanitize_loaded_control_planes(
    raw: Vec<GroupControlPlane>,
    groups: &[String],
) -> BTreeMap<String, SessionEndpoint> {
    let mut control_planes = BTreeMap::new();
    for item in raw {
        if item.agent_id.is_empty() || item.session_id.is_empty() {
            continue;
        }
        let clean_group = TabGroupStore::sanitize_name(&item.group);
        if let Some(canonical) = find_ignoring_case(groups, &clean_group) {
            control_planes.insert(
                canonical.clone(),
                SessionEndpoint {
                    agent_id: item.agent_id,
                    session_id: item.session_id,
                },
            );
        }
    }
    control_planes
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use std::fs;
    use std::path::Path;
    use tempfile::{TempDir, tempdir};

    const AGENT: &str = "agent-alpha";

    fn store_with(groups: &[&str]) -> TabGroupStore {
        let mut store = TabGroupStore::new_in_memory();
        for group in groups {
            store.create_group(group).unwrap();
        }
        store
    }

    /// A store bound to `<tmp>/nested/groups.json` (the directory does not exist yet).
    fn persisted_store() -> (TempDir, PathBuf, TabGroupStore) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested").join("groups.json");
        let (store, warning) = TabGroupStore::load_from_path(path.clone());
        assert!(warning.is_none());
        (dir, path, store)
    }

    fn load_json(value: &serde_json::Value) -> (TempDir, TabGroupStore) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("groups.json");
        fs::write(&path, serde_json::to_string_pretty(value).unwrap()).unwrap();
        let (store, warning) = TabGroupStore::load_from_path(path);
        assert!(warning.is_none(), "unexpected warning: {warning:?}");
        (dir, store)
    }

    /// A store whose target path is a directory, so every save is refused.
    fn unsaveable_store() -> (TempDir, TabGroupStore) {
        let dir = tempdir().unwrap();
        let bad_path = dir.path().join("groups.json");
        fs::create_dir_all(&bad_path).unwrap();
        let mut store = TabGroupStore::empty(Some(StateFile::new(bad_path)));
        store.create_group("Existing").unwrap();
        store.assign_session("a", "s1", Some("Existing")).unwrap();
        (dir, store)
    }

    // --- create_group ---

    #[rstest]
    #[case::empty("")]
    #[case::whitespace_only("   \t\n ")]
    #[case::control_only("\x07\x1b")]
    fn create_group_rejects_empty_names(#[case] name: &str) {
        let err = TabGroupStore::new_in_memory()
            .create_group(name)
            .unwrap_err();
        assert!(matches!(err, TabGroupError::EmptyName), "{err:?}");
    }

    #[rstest]
    #[case::all("All")]
    #[case::all_upper("ALL")]
    #[case::ungrouped("ungrouped")]
    #[case::ungrouped_padded("  Ungrouped ")]
    fn create_group_rejects_reserved_names(#[case] name: &str) {
        let err = TabGroupStore::new_in_memory()
            .create_group(name)
            .unwrap_err();
        assert!(matches!(err, TabGroupError::ReservedName), "{err:?}");
    }

    #[test]
    fn create_group_rejects_names_over_the_limit() {
        let name = "a".repeat(MAX_TAB_GROUP_NAME_CHARS + 1);
        let err = TabGroupStore::new_in_memory()
            .create_group(&name)
            .unwrap_err();
        assert!(matches!(err, TabGroupError::NameTooLong), "{err:?}");
        assert_eq!(err.to_string(), "Group name must be 32 characters or fewer");
    }

    #[test]
    fn create_group_accepts_names_at_the_limit() {
        let name = "x".repeat(MAX_TAB_GROUP_NAME_CHARS);
        assert_eq!(
            TabGroupStore::new_in_memory().create_group(&name).unwrap(),
            name
        );
    }

    #[test]
    fn create_group_limit_counts_characters_not_bytes() {
        let name = "é".repeat(MAX_TAB_GROUP_NAME_CHARS);
        assert!(TabGroupStore::new_in_memory().create_group(&name).is_ok());
    }

    #[test]
    fn create_group_returns_sanitized_name() {
        let mut store = TabGroupStore::new_in_memory();
        assert_eq!(store.create_group("  Backend\x07 ").unwrap(), "Backend");
        assert_eq!(store.groups(), ["Backend"]);
    }

    #[test]
    fn create_group_rejects_case_insensitive_duplicates() {
        let mut store = store_with(&["Backend"]);
        let err = store.create_group("backend").unwrap_err();
        assert!(
            matches!(&err, TabGroupError::AlreadyExists { existing } if existing == "Backend"),
            "{err:?}"
        );
        assert_eq!(err.to_string(), "Group 'Backend' already exists");
    }

    #[test]
    fn groups_keep_creation_order() {
        let store = store_with(&["Zeta", "Alpha", "Mid"]);
        assert_eq!(store.groups(), ["Zeta", "Alpha", "Mid"]);
        assert_eq!(store.group_index("Alpha"), Some(1));
        assert!(store.contains_group("Mid"));
        assert!(!store.contains_group("mid"), "lookup is exact");
    }

    // --- assign_session ---

    #[test]
    fn assign_session_to_unknown_group_fails() {
        let mut store = store_with(&["Frontend"]);
        let err = store.assign_session(AGENT, "s1", Some("Nope")).unwrap_err();
        assert!(
            matches!(&err, TabGroupError::UnknownGroup { name } if name == "Nope"),
            "{err:?}"
        );
        assert_eq!(store.group_for(AGENT, "s1"), None);
    }

    #[test]
    fn assign_session_matches_group_ignoring_case() {
        let mut store = store_with(&["Backend"]);
        store.assign_session(AGENT, "s1", Some("backend")).unwrap();
        assert_eq!(store.group_for(AGENT, "s1"), Some("Backend"));
    }

    #[test]
    fn assign_session_replaces_previous_group() {
        let mut store = store_with(&["Frontend", "Backend"]);
        store.assign_session(AGENT, "s1", Some("Frontend")).unwrap();
        store.assign_session(AGENT, "s1", Some("Backend")).unwrap();
        assert_eq!(store.group_for(AGENT, "s1"), Some("Backend"));
    }

    #[test]
    fn assign_session_none_unassigns() {
        let mut store = store_with(&["Frontend"]);
        store.assign_session(AGENT, "s1", Some("Frontend")).unwrap();
        store.assign_session(AGENT, "s1", None).unwrap();
        assert_eq!(store.group_for(AGENT, "s1"), None);
    }

    #[test]
    fn assignments_are_keyed_by_agent_and_session() {
        let mut store = store_with(&["Frontend"]);
        store.assign_session(AGENT, "s1", Some("Frontend")).unwrap();
        assert_eq!(store.group_for("other-agent", "s1"), None);
    }

    // --- delete_group ---

    #[test]
    fn delete_group_unassigns_only_its_members() {
        let mut store = store_with(&["Frontend", "Backend"]);
        store.assign_session(AGENT, "s2", Some("Backend")).unwrap();
        store.assign_session(AGENT, "s3", Some("Frontend")).unwrap();

        assert_eq!(store.delete_group("Backend").unwrap(), 1);
        assert_eq!(store.groups(), ["Frontend"]);
        assert_eq!(store.group_for(AGENT, "s2"), None);
        assert_eq!(store.group_for(AGENT, "s3"), Some("Frontend"));
    }

    #[test]
    fn delete_unknown_group_fails() {
        let err = store_with(&["Frontend"])
            .delete_group("Backend")
            .unwrap_err();
        assert!(matches!(err, TabGroupError::UnknownGroup { .. }), "{err:?}");
        assert_eq!(err.to_string(), "Group 'Backend' does not exist");
    }

    // --- persistence ---

    #[test]
    fn missing_file_loads_empty_without_warning() {
        let (_dir, path, store) = persisted_store();
        assert!(store.groups().is_empty());
        assert!(!path.exists(), "loading must not create the file");
    }

    #[test]
    fn mutations_round_trip_through_the_file() {
        let (_dir, path, mut store) = persisted_store();
        store.create_group("Infra").unwrap();
        store.create_group("UI").unwrap();
        store
            .assign_session(AGENT, "sess-1", Some("Infra"))
            .unwrap();
        store
            .assign_session("opencode", "sess-2", Some("UI"))
            .unwrap();
        store.save().unwrap();

        let (reloaded, warning) = TabGroupStore::load_from_path(path);
        assert!(warning.is_none());
        assert_eq!(reloaded.groups(), ["Infra", "UI"]);
        assert_eq!(reloaded.group_for(AGENT, "sess-1"), Some("Infra"));
        assert_eq!(reloaded.group_for("opencode", "sess-2"), Some("UI"));
    }

    #[test]
    fn a_name_that_can_be_created_survives_the_save() {
        let (_dir, path, mut store) = persisted_store();
        for name in ["École", "école"] {
            store.create_group(name).unwrap();
            store.save().unwrap();
        }
        assert_eq!(store.groups(), ["École", "école"]);
        assert_eq!(TabGroupStore::load_from_path(path).0.groups().len(), 2);
    }

    #[test]
    fn a_name_saved_by_another_process_is_not_given_out_again() {
        let (_dir, path, mut first) = persisted_store();
        let mut second = TabGroupStore::load_from_path(path.clone()).0;
        assert_eq!(first.save_new_group(" Web ").unwrap(), "Web");
        let refused = second.save_new_group("web").unwrap_err();
        assert!(matches!(
            refused,
            NewGroupError::Name(TabGroupError::AlreadyExists { existing }) if existing == "Web"
        ));
        assert_eq!(second.save_new_group("Web 2").unwrap(), "Web 2");
        let saved = TabGroupStore::load_from_path(path).0;
        assert_eq!(saved.groups(), ["Web", "Web 2"]);
    }

    #[test]
    fn saved_file_format_is_stable() {
        let (_dir, path, mut store) = persisted_store();
        store.create_group("UI").unwrap();
        store.assign_session("z-agent", "s1", Some("UI")).unwrap();
        store.assign_session("a-agent", "s9", Some("UI")).unwrap();
        store.assign_session("a-agent", "s2", Some("UI")).unwrap();
        store.save().unwrap();

        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({
                "version": 1,
                "groups": ["UI"],
                "assignments": [
                    { "agent_id": "a-agent", "session_id": "s2", "group": "UI" },
                    { "agent_id": "a-agent", "session_id": "s9", "group": "UI" },
                    { "agent_id": "z-agent", "session_id": "s1", "group": "UI" }
                ]
            })
        );
    }

    #[test]
    fn save_leaves_no_temporary_file_behind() {
        let (dir, _path, mut store) = persisted_store();
        store.create_group("UI").unwrap();
        store.save().unwrap();
        let mut names: Vec<_> = fs::read_dir(dir.path().join("nested"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["groups.json", "groups.json.lock"]);
    }

    #[test]
    fn two_stores_on_one_file_keep_what_each_has_changed() {
        let (_dir, path, mut first) = persisted_store();
        for group in ["Acme", "Gone", "Plain"] {
            first.create_group(group).unwrap();
        }
        let ids = ["m1", "s1", "s2"];
        for id in ids {
            first.assign_session(AGENT, id, Some("Plain")).unwrap();
        }
        let manager = |id| Some(endpoint(AGENT, id));
        first.set_control_plane("Acme", manager("m1")).unwrap();
        first.save().unwrap();

        let open = || TabGroupStore::load_from_path(path.clone()).0;
        let mut second = open();
        second.create_group("Acme 2").unwrap();
        second.set_control_plane("Acme 2", manager("m2")).unwrap();
        second.assign_session(AGENT, "s1", Some("Acme")).unwrap();
        second.delete_group("Gone").unwrap();
        second.save().unwrap();

        first.create_group("Last").unwrap();
        first.assign_session(AGENT, "s2", None).unwrap();
        // Its tab is gone, so this has nowhere to go.
        first.assign_session(AGENT, "s3", Some("Gone")).unwrap();
        first.set_control_plane("Acme", manager("m3")).unwrap();
        first.save().unwrap();

        let saved = open();
        assert_eq!(saved.groups(), ["Acme", "Plain", "Last", "Acme 2"]);
        assert_eq!(first.groups(), saved.groups());
        for (id, group) in [
            ("m1", Some("Acme")),
            ("m2", Some("Acme 2")),
            ("m3", Some("Acme")),
            ("s1", Some("Acme")),
            ("s2", None),
            ("s3", None),
        ] {
            assert_eq!(saved.group_for(AGENT, id), group, "{id}");
            assert_eq!(first.group_for(AGENT, id), group, "{id}");
        }
        for (group, id) in [("Acme", "m3"), ("Acme 2", "m2")] {
            assert_eq!(saved.control_plane_for(group), manager(id).as_ref());
        }
        assert!(saved.was_control_plane(AGENT, "m1"));

        second.save().unwrap();
        assert_eq!(open(), saved);
    }

    #[test]
    fn a_manager_moved_away_here_is_no_manager_there_any_more() {
        let (_dir, path, mut first) = persisted_store();
        first.create_group("Acme").unwrap();
        first.create_group("Plain").unwrap();
        first.assign_session(AGENT, "m", Some("Plain")).unwrap();
        first.save().unwrap();
        let (mut second, _) = TabGroupStore::load_from_path(path.clone());
        let manager = Some(endpoint(AGENT, "m"));
        second.set_control_plane("Acme", manager).unwrap();
        second.save().unwrap();
        first.assign_session(AGENT, "m", None).unwrap();
        first.assign_session(AGENT, "m", Some("Plain")).unwrap();
        first.note_changes();
        first.assign_session(AGENT, "m", None).unwrap();
        first.save().unwrap();
        let (saved, _) = TabGroupStore::load_from_path(path);
        assert_eq!(saved.group_for(AGENT, "m"), None);
    }

    /// The files next to `path` that hold what a save moved out of its way, sorted by name.
    fn backups(path: &Path) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|p| p.to_string_lossy().contains("groups.json.corrupt-"))
            .collect();
        found.sort();
        found
    }

    #[rstest]
    #[case::trailing_comma(br#"{"groups": ["Backend", "Infra",]}"#)]
    #[case::truncated(br#"{"groups": ["Backend", "In"#)]
    #[case::empty(b"")]
    #[case::not_utf8(b"{\"groups\": [\"\xff\"]}")]
    #[case::newer_format(br#"{"version": 2, "groups": ["Backend"], "extra": 1}"#)]
    fn saving_after_a_failed_load_keeps_the_original_file(#[case] original: &[u8]) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("groups.json");
        fs::write(&path, original).unwrap();

        let (mut store, warning) = TabGroupStore::load_from_path(path.clone());
        assert!(store.groups().is_empty());
        let warning = warning.expect("warning").to_string();
        assert_eq!(
            fs::read(&path).unwrap(),
            original,
            "loading changes nothing"
        );

        // The TUI saves clones of its store, one per change.
        for name in ["One", "Two"] {
            store.create_group(name).unwrap();
            store.clone().save().unwrap();
        }

        let backups = backups(&path);
        assert_eq!(backups.len(), 1, "{backups:?}");
        assert_eq!(fs::read(&backups[0]).unwrap(), original);
        assert!(
            warning.contains(&backups[0].display().to_string()),
            "{warning}"
        );
        let (reloaded, warning) = TabGroupStore::load_from_path(path);
        assert!(warning.is_none(), "{warning:?}");
        assert_eq!(reloaded.groups(), ["One", "Two"]);
    }

    #[test]
    fn unreadable_file_is_never_saved_over() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("groups.json");
        // Reading a directory fails for every user, root included.
        fs::create_dir(&path).unwrap();
        let (mut store, warning) = TabGroupStore::load_from_path(path.clone());
        assert!(store.groups().is_empty());
        assert!(
            matches!(warning, Some(StateFileError::Read { .. })),
            "{warning:?}"
        );

        store.create_group("One").unwrap();
        let err = store.save().unwrap_err();
        assert!(matches!(err, StateFileError::NeverRead { .. }), "{err:?}");

        // Once it is readable again, a save adds to what is in it.
        fs::remove_dir(&path).unwrap();
        fs::write(&path, r#"{"groups": ["Backend"]}"#).unwrap();
        store.save().unwrap();
        let (reloaded, _) = TabGroupStore::load_from_path(path);
        assert_eq!(reloaded.groups(), ["One", "Backend"]);
    }

    #[test]
    fn file_without_version_or_lists_loads_empty() {
        let (_dir, store) = load_json(&serde_json::json!({}));
        assert!(store.groups().is_empty());
    }

    #[test]
    fn loading_drops_reserved_empty_and_duplicate_groups() {
        let (_dir, store) = load_json(&serde_json::json!({
            "version": 1,
            "groups": ["All", "  Alpha\n ", "alpha", "Ungrouped", "", "Beta"]
        }));
        assert_eq!(store.groups(), ["Alpha", "Beta"]);
    }

    #[test]
    fn loading_truncates_long_group_names() {
        let long = "y".repeat(MAX_TAB_GROUP_NAME_CHARS + 5);
        let (_dir, store) = load_json(&serde_json::json!({ "groups": [long] }));
        assert_eq!(store.groups(), ["y".repeat(MAX_TAB_GROUP_NAME_CHARS)]);
    }

    #[test]
    fn loading_maps_assignments_to_canonical_group_names() {
        let (_dir, store) = load_json(&serde_json::json!({
            "groups": ["Alpha"],
            "assignments": [{ "agent_id": AGENT, "session_id": "s1", "group": "alpha" }]
        }));
        assert_eq!(store.group_for(AGENT, "s1"), Some("Alpha"));
    }

    #[test]
    fn loading_drops_dangling_and_incomplete_assignments() {
        let (_dir, store) = load_json(&serde_json::json!({
            "groups": ["Alpha"],
            "assignments": [
                { "agent_id": AGENT, "session_id": "s2", "group": "Ghost" },
                { "agent_id": "", "session_id": "s3", "group": "Alpha" },
                { "agent_id": AGENT, "session_id": "", "group": "Alpha" }
            ]
        }));
        assert_eq!(store.group_for(AGENT, "s2"), None);
        assert_eq!(store.group_for("", "s3"), None);
        assert_eq!(store.group_for(AGENT, ""), None);
    }

    // --- saving ---

    #[test]
    fn mutations_stay_in_memory_until_saved() {
        let (_dir, path, mut store) = persisted_store();
        store.create_group("Infra").unwrap();
        store.assign_session(AGENT, "s1", Some("Infra")).unwrap();
        store.delete_group("Infra").unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn failed_save_reports_the_error_and_keeps_the_previous_file_and_memory() {
        let (_dir, mut store) = unsaveable_store();
        store.create_group("NewGrp").unwrap();
        let err = store.save().unwrap_err();
        assert!(matches!(err, StateFileError::NeverRead { .. }), "{err:?}");
        assert_eq!(store.groups(), ["Existing", "NewGrp"]);
        assert!(store.file.is_some_and(|file| file.path().is_dir()));
    }

    #[test]
    fn later_save_replaces_the_file() {
        let (_dir, path, mut store) = persisted_store();
        store.create_group("Old").unwrap();
        store.save().unwrap();
        store.delete_group("Old").unwrap();
        store.create_group("New").unwrap();
        store.save().unwrap();
        let (reloaded, _) = TabGroupStore::load_from_path(path);
        assert_eq!(reloaded.groups(), ["New"]);
    }

    #[test]
    fn in_memory_store_never_touches_disk() {
        let mut store = TabGroupStore::new_in_memory();
        store.create_group("Solo").unwrap();
        assert!(store.save().is_ok());
        assert!(store.file.is_none());
    }

    // --- control planes ---

    #[test]
    fn set_control_plane_assigns_session_and_round_trips() {
        let (_dir, path, mut store) = persisted_store();
        store.create_group("Ops").unwrap();
        let cp = endpoint(AGENT, "cp-1");
        store.set_control_plane("ops", Some(cp.clone())).unwrap();

        assert_eq!(store.control_plane_for("Ops"), Some(&cp));
        assert_eq!(store.control_plane_for("ops"), Some(&cp));
        assert_eq!(store.group_for(AGENT, "cp-1"), Some("Ops"));
        assert!(store.is_control_plane(AGENT, "cp-1"));
        assert!(!store.is_control_plane(AGENT, "worker-1"));

        store.save().unwrap();
        let (reloaded, warning) = TabGroupStore::load_from_path(path);
        assert!(warning.is_none());
        assert_eq!(reloaded.control_plane_for("Ops"), Some(&cp));
        assert!(reloaded.is_control_plane(AGENT, "cp-1"));
    }

    #[test]
    fn control_plane_is_cleared_on_delete_unassign_or_reassignment() {
        let mut store = store_with(&["Ops", "Dev"]);
        let cp = endpoint(AGENT, "cp-1");
        store.set_control_plane("Ops", Some(cp.clone())).unwrap();

        // Moving the control plane to another group clears it from the old group.
        store.assign_session(AGENT, "cp-1", Some("Dev")).unwrap();
        assert_eq!(store.control_plane_for("Ops"), None);
        assert!(!store.is_control_plane(AGENT, "cp-1"));

        // Setting again and unassigning clears it.
        store.set_control_plane("Dev", Some(cp.clone())).unwrap();
        store.assign_session(AGENT, "cp-1", None).unwrap();
        assert_eq!(store.control_plane_for("Dev"), None);

        // Deleting the group clears its control plane.
        store.set_control_plane("Ops", Some(cp)).unwrap();
        store.delete_group("Ops").unwrap();
        assert_eq!(store.control_plane_for("Ops"), None);
    }

    #[test]
    fn loading_drops_dangling_and_incomplete_control_planes() {
        let (_dir, store) = load_json(&serde_json::json!({
            "groups": ["Alpha"],
            "control_planes": [
                { "group": "Ghost", "agent_id": AGENT, "session_id": "s1" },
                { "group": "Alpha", "agent_id": "", "session_id": "s2" },
                { "group": "Alpha", "agent_id": AGENT, "session_id": "" },
                { "group": "alpha", "agent_id": AGENT, "session_id": "cp-ok" }
            ]
        }));
        assert_eq!(
            store.control_plane_for("Alpha"),
            Some(&endpoint(AGENT, "cp-ok"))
        );
    }

    #[test]
    fn a_replaced_control_plane_is_known_until_it_leaves_its_group() {
        let replaced = || {
            let (dir, path, mut store) = persisted_store();
            store.create_group("Ops").unwrap();
            store.create_group("Dev").unwrap();
            for id in ["cp-1", "cp-2"] {
                let cp = Some(endpoint(AGENT, id));
                store.set_control_plane("ops", cp).unwrap();
            }
            store.save().unwrap();
            (dir, TabGroupStore::load_from_path(path).0)
        };
        let (_dir, mut store) = replaced();
        assert!(!store.is_control_plane(AGENT, "cp-1"));
        assert!(store.was_control_plane(AGENT, "cp-1"));
        assert!(store.was_control_plane(AGENT, "cp-2"));
        assert!(!store.was_control_plane(AGENT, "worker-1"));
        store.assign_session(AGENT, "cp-1", Some("OPS")).unwrap();
        assert!(store.was_control_plane(AGENT, "cp-1"));

        for group in [Some("Dev"), None] {
            let (_dir, mut store) = replaced();
            store.assign_session(AGENT, "cp-1", group).unwrap();
            assert!(!store.was_control_plane(AGENT, "cp-1"));
        }
        let (_dir, mut store) = replaced();
        store.delete_group("Ops").unwrap();
        assert!(!store.was_control_plane(AGENT, "cp-1"));
    }
}
