//! User-defined **tab groups**: named tabs the user sorts session tiles into, one tab group
//! per session at most.
//!
//! Not to be confused with *clusters*, the communication groups the engine detects on its own
//! (`DashboardState::groups`).
//!
//! The store is an in-memory model: [`TabGroupStore::create_group`],
//! [`TabGroupStore::assign_session`] and [`TabGroupStore::delete_group`] only validate and
//! change memory. [`TabGroupStore::save`] writes the whole store atomically as JSON
//! (`{"version": 1, "groups": [...], "assignments": [...]}`, the original `groups.json` format)
//! to the file it was loaded from; the TUI runs it as a background effect after each change.

use panoptes_dash_protocol::SessionEndpoint;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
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

/// Why the tab group file could not be read or written.
#[derive(Debug, Error)]
pub enum TabGroupFileError {
    /// The store file exists but could not be read.
    #[error("groups store {}: {source}", path.display())]
    Read {
        /// Store file.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// The store file is not valid JSON for this format.
    #[error("groups store {}: {source}", path.display())]
    Parse {
        /// Store file.
        path: PathBuf,
        /// Underlying parse error.
        source: serde_json::Error,
    },
    /// The store could not be serialized.
    #[error("Failed to serialize groups: {0}")]
    Serialize(#[source] serde_json::Error),
    /// The store's parent directory could not be created.
    #[error("Failed to create {}: {source}", path.display())]
    CreateDir {
        /// Directory that could not be created.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// The temporary file could not be written.
    #[error("Failed to write {}: {source}", path.display())]
    WriteTemp {
        /// Temporary file next to the store.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// The temporary file could not be moved over the store file.
    #[error("Failed to save {}: {source}", path.display())]
    Replace {
        /// Store file.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PersistedGroupsFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default)]
    assignments: Vec<TileAssignment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    control_planes: Vec<GroupControlPlane>,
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
    persist_path: Option<PathBuf>,
}

impl TabGroupStore {
    /// A store that is never written to disk (tests, or no config directory).
    pub fn new_in_memory() -> Self {
        Self::empty(None)
    }

    fn empty(persist_path: Option<PathBuf>) -> Self {
        Self {
            groups: Vec::new(),
            assignments: BTreeMap::new(),
            control_planes: BTreeMap::new(),
            persist_path,
        }
    }

    /// Default persistence path: `panoptes/groups.json` under the OS config dir
    /// (`~/.config` on Linux, `~/Library/Application Support` on macOS).
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("panoptes").join("groups.json"))
    }

    /// Loads tab groups from [`Self::default_path`]; see [`Self::load_from_path`].
    pub fn load_default() -> (Self, Option<TabGroupFileError>) {
        match Self::default_path() {
            Some(path) => Self::load_from_path(path),
            None => (Self::new_in_memory(), None),
        }
    }

    /// Loads tab groups and tile assignments from `path`, binding the store to it.
    ///
    /// A missing file gives an empty store and no warning. An unreadable or invalid file gives
    /// an empty store plus the error as a non-fatal warning. Loaded data is sanitized: reserved,
    /// empty and case-insensitively duplicate names are dropped, long names are truncated, and
    /// assignments to unknown groups or with empty IDs are dropped.
    pub fn load_from_path(path: PathBuf) -> (Self, Option<TabGroupFileError>) {
        match read_file(&path) {
            Ok(None) => (Self::empty(Some(path)), None),
            Ok(Some(file)) => {
                let groups = sanitize_loaded_groups(file.groups);
                let assignments = sanitize_loaded_assignments(file.assignments, &groups);
                let control_planes = sanitize_loaded_control_planes(file.control_planes, &groups);
                let store = Self {
                    groups,
                    assignments,
                    control_planes,
                    persist_path: Some(path),
                };
                (store, None)
            }
            Err(err) => (Self::empty(Some(path)), Some(err)),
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
                self.control_planes.insert(canonical, ep);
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
            }
            Some(target) => {
                let canonical = self.canonical_group(target)?;
                self.control_planes
                    .retain(|g, cp| cp != &key || g == &canonical);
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

    /// Writes the store atomically to the file it was loaded from (a no-op for an in-memory
    /// store).
    ///
    /// # Errors
    /// The file could not be serialized or written; the previous file is then left intact.
    pub fn save(&self) -> Result<(), TabGroupFileError> {
        let Some(path) = self.persist_path.as_deref() else {
            return Ok(());
        };
        let file = PersistedGroupsFile {
            version: FILE_VERSION,
            groups: self.groups.clone(),
            assignments: self
                .assignments
                .iter()
                .map(|(ep, group)| TileAssignment {
                    agent_id: ep.agent_id.clone(),
                    session_id: ep.session_id.clone(),
                    group: group.clone(),
                })
                .collect(),
            control_planes: self
                .control_planes
                .iter()
                .map(|(group, ep)| GroupControlPlane {
                    group: group.clone(),
                    agent_id: ep.agent_id.clone(),
                    session_id: ep.session_id.clone(),
                })
                .collect(),
        };
        let json = serde_json::to_string_pretty(&file).map_err(TabGroupFileError::Serialize)?;
        write_atomic(path, json.as_bytes())
    }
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

/// `Ok(None)` if the file does not exist.
fn read_file(path: &Path) -> Result<Option<PersistedGroupsFile>, TabGroupFileError> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(TabGroupFileError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    serde_json::from_str(&raw)
        .map(Some)
        .map_err(|source| TabGroupFileError::Parse {
            path: path.to_path_buf(),
            source,
        })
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
        if !capped.is_empty() && seen_lower.insert(capped.to_lowercase()) {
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

/// Writes `bytes` to a temporary file next to `path`, then renames it over `path`.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), TabGroupFileError> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        fs::create_dir_all(parent).map_err(|source| TabGroupFileError::CreateDir {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let tmp_name = format!(".groups.json.tmp.{}", std::process::id());
    let tmp_path = parent.map_or_else(|| PathBuf::from(&tmp_name), |p| p.join(&tmp_name));
    fs::write(&tmp_path, bytes).map_err(|source| TabGroupFileError::WriteTemp {
        path: tmp_path.clone(),
        source,
    })?;

    if let Err(source) = fs::rename(&tmp_path, path) {
        // Best-effort cleanup: the rename failure is the error worth reporting.
        let _ = fs::remove_file(&tmp_path);
        return Err(TabGroupFileError::Replace {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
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

    /// A store whose target path is a directory, so every save fails at the rename.
    fn unsaveable_store() -> (TempDir, TabGroupStore) {
        let dir = tempdir().unwrap();
        let bad_path = dir.path().join("groups.json");
        fs::create_dir_all(&bad_path).unwrap();
        let store = TabGroupStore {
            groups: vec!["Existing".to_string()],
            assignments: BTreeMap::from([(endpoint("a", "s1"), "Existing".to_string())]),
            control_planes: BTreeMap::new(),
            persist_path: Some(bad_path),
        };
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
        let names: Vec<_> = fs::read_dir(dir.path().join("nested"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["groups.json"]);
    }

    #[test]
    fn corrupt_file_loads_empty_with_parse_warning() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("groups.json");
        fs::write(&path, "{not valid json").unwrap();

        let (store, warning) = TabGroupStore::load_from_path(path.clone());

        assert!(store.groups().is_empty());
        let warning = warning.expect("warning");
        assert!(
            matches!(warning, TabGroupFileError::Parse { .. }),
            "{warning:?}"
        );
        assert!(
            warning
                .to_string()
                .starts_with(&format!("groups store {}: ", path.display()))
        );
    }

    #[test]
    fn unreadable_file_loads_empty_with_read_warning() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("groups.json");
        fs::create_dir(&path).unwrap();

        let (store, warning) = TabGroupStore::load_from_path(path);

        assert!(store.groups().is_empty());
        assert!(
            matches!(warning, Some(TabGroupFileError::Read { .. })),
            "{warning:?}"
        );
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
        assert!(matches!(err, TabGroupFileError::Replace { .. }), "{err:?}");
        assert_eq!(store.groups(), ["Existing", "NewGrp"]);
        assert!(store.persist_path.as_deref().is_some_and(Path::is_dir));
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
        assert!(store.persist_path.is_none());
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
}
