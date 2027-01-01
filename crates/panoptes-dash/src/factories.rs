//! Factory blueprints and active factory instances (`<config_dir>/panoptes/factories.json`).
//!
//! A **Factory** is a blueprint-driven session group managed by a non-customizable Factory
//! Manager (a strictly restricted Control Plane). `factory_choice` decides which agent, model and
//! effort each session runs on; [`DEFAULT_FACTORY_AGENT_ID`] is the agent of a new blueprint.

use crate::factory_choice::checked_model;
use crate::factory_prompts::{factory_manager_prompt, factory_manager_title, factory_unit_prompt};
use crate::tab_groups::{MAX_TAB_GROUP_NAME_CHARS, TabGroupError, TabGroupStore};
use panoptes_dash_core::state_file::{StateFile, StateFileError};
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot, StartSessionParams};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use thiserror::Error;

/// Default agent provider used for factory managers and units.
pub const DEFAULT_FACTORY_AGENT_ID: &str = "claude-code";

/// Maximum length (in Unicode scalar values) allowed for a unit's title.
pub const MAX_UNIT_TITLE_CHARS: usize = 64;

/// Maximum length (in Unicode scalar values) allowed for a unit's role description.
pub const MAX_UNIT_ROLE_CHARS: usize = 2_000;

/// Maximum length (in Unicode scalar values) allowed for an attached document or cwd path.
pub const MAX_DOC_PATH_CHARS: usize = 512;

/// On-disk format version written by this module.
const FILE_VERSION: u32 = 1;

/// Why a factory blueprint or unit operation was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FactoryError {
    /// The factory name is empty once control characters and surrounding whitespace are removed.
    #[error("Factory name cannot be empty")]
    EmptyName,
    /// The factory name exceeds [`MAX_TAB_GROUP_NAME_CHARS`].
    #[error("Factory name must be {max} characters or fewer", max = MAX_TAB_GROUP_NAME_CHARS)]
    NameTooLong,
    /// The factory name is `All` or `Ungrouped`.
    #[error("\"All\" and \"Ungrouped\" are reserved tab names")]
    ReservedName,
    /// Another factory blueprint already uses this name (ignoring ASCII case).
    #[error("Factory blueprint '{existing}' already exists")]
    AlreadyExists {
        /// Stored name of the existing blueprint.
        existing: String,
    },
    /// No saved blueprint matches the requested name.
    #[error("Factory blueprint '{name}' does not exist")]
    UnknownBlueprint {
        /// Requested blueprint name.
        name: String,
    },
    /// A unit title is empty after trimming and removing control characters.
    #[error("Unit title cannot be empty")]
    EmptyUnitTitle,
    /// A unit title exceeds [`MAX_UNIT_TITLE_CHARS`].
    #[error("Unit title must be {max} characters or fewer", max = MAX_UNIT_TITLE_CHARS)]
    UnitTitleTooLong,
    /// Two units in the same factory share a title (ignoring ASCII case).
    #[error("Unit '{existing}' already exists in this factory")]
    DuplicateUnitTitle {
        /// Existing unit's stored title.
        existing: String,
    },
    /// A unit role description is empty.
    #[error("Unit role cannot be empty")]
    EmptyUnitRole,
    /// A unit role description exceeds [`MAX_UNIT_ROLE_CHARS`].
    #[error("Unit role must be {max} characters or fewer", max = MAX_UNIT_ROLE_CHARS)]
    UnitRoleTooLong,
    /// An attached document path is invalid (contains control characters or is too long).
    #[error("Invalid document path: {0}")]
    InvalidDocumentPath(String),
    /// A model name is malformed, or a unit has one without an agent of its own.
    #[error("Invalid model: {0}")]
    InvalidModel(String),
    /// An effort level is malformed or has no model.
    #[error("Invalid effort: {0}")]
    InvalidEffort(String),
    /// The factory working directory is invalid.
    #[error("Invalid working directory: {0}")]
    InvalidCwd(String),
    /// A factory blueprint must define at least one unit before starting.
    #[error("Factory '{blueprint}' has no units; add at least one unit before starting")]
    NoUnits {
        /// Canonical blueprint name.
        blueprint: String,
    },
}

impl From<TabGroupError> for FactoryError {
    fn from(err: TabGroupError) -> Self {
        match err {
            TabGroupError::EmptyName => Self::EmptyName,
            TabGroupError::NameTooLong => Self::NameTooLong,
            TabGroupError::ReservedName => Self::ReservedName,
            TabGroupError::AlreadyExists { existing } => Self::AlreadyExists { existing },
            TabGroupError::UnknownGroup { name } => Self::UnknownBlueprint { name },
        }
    }
}

/// Specification of one Unit inside a [`FactoryBlueprint`] or [`FactoryInstance`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitSpec {
    /// Tile title for this unit's session.
    pub title: String,
    /// Description of what this unit is responsible for.
    pub role: String,
    /// Optional file paths attached to the unit's context.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attached_documents: Vec<String>,
    /// Whether this unit enables sub-agents (`work in sub-unit`).
    #[serde(default)]
    pub work_in_sub_unit: bool,
    /// The unit's own provider. Without one it runs on the factory's agent, model and effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Model of the unit's own provider (`None` = that provider's default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effort level of that model (`None` = its default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// Saved template defining a factory's name, default working directory, provider backend, and
/// units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactoryBlueprint {
    /// Canonical factory name (also used as the tab group name when started).
    pub name: String,
    /// Optional default working directory for the manager and units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Default provider `agent_id` for the manager and units.
    #[serde(default = "default_agent_id")]
    pub agent_id: String,
    /// Model for the manager and for units without a provider of their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effort level of that model (`None` = its default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Units defined in this blueprint, in creation order.
    #[serde(default)]
    pub units: Vec<UnitSpec>,
}

impl FactoryBlueprint {
    /// Creates an empty blueprint targeting [`DEFAULT_FACTORY_AGENT_ID`].
    pub fn new(name: impl Into<String>, cwd: Option<String>) -> Self {
        Self {
            name: name.into(),
            cwd,
            agent_id: default_agent_id(),
            model: None,
            effort: None,
            units: Vec::new(),
        }
    }
}

/// Association between a unit title and a launched session endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitSessionBinding {
    /// Unit title (matches [`UnitSpec::title`], ignoring ASCII case).
    pub unit_title: String,
    /// Agent owning the bound session.
    pub agent_id: String,
    /// Session identifier within `agent_id`.
    pub session_id: String,
    /// The unit was removed since. Kept so that the session's restrictions are, too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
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

/// Active factory instance backing a tab group of the same canonical name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactoryInstance {
    /// Canonical tab group name in [`TabGroupStore`].
    pub group: String,
    /// Blueprint name this instance was created from.
    pub blueprint_name: String,
    /// Default provider `agent_id` for this factory.
    #[serde(default = "default_agent_id")]
    pub agent_id: String,
    /// Model for the manager and for units without a provider of their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effort level of that model (`None` = its default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Working directory used when launching sessions for this factory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Units currently belonging to this factory instance.
    #[serde(default)]
    pub units: Vec<UnitSpec>,
    /// Whether this factory has been started at least once.
    #[serde(default)]
    pub started: bool,
    /// Sessions bound to specific unit titles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unit_sessions: Vec<UnitSessionBinding>,
}

/// Ready-to-launch specification produced by a [`FactoryBackend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoryLaunchSpec {
    /// Provider `agent_id` to invoke `start_session` on.
    pub agent_id: String,
    /// Parameters handed to `ConversationService::start_session`.
    pub params: StartSessionParams,
    /// Expected tile title for deterministic session matching and persistence.
    pub expected_title: String,
}

/// Abstraction turning a factory manager or unit definition into provider launch parameters.
///
/// Keeping this trait separate from [`FactoryStore`] lets future factory implementations target
/// other providers or custom orchestration rules without changing the blueprint model or UI.
pub trait FactoryBackend {
    /// Builds launch parameters for the factory's strictly restricted manager session.
    fn manager_launch(&self, factory: &FactoryBlueprint) -> FactoryLaunchSpec;

    /// Builds launch parameters for one unit session in `factory`.
    fn unit_launch(
        &self,
        factory: &FactoryBlueprint,
        unit: &UnitSpec,
        manager: Option<&SessionEndpoint>,
    ) -> FactoryLaunchSpec;
}

/// Default [`FactoryBackend`] using the panoptes Factory Manager and Unit prompt templates.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultFactoryBackend;

impl FactoryBackend for DefaultFactoryBackend {
    fn manager_launch(&self, factory: &FactoryBlueprint) -> FactoryLaunchSpec {
        let title = factory_manager_title(&factory.name);
        let runs_on = factory.manager_choice();
        FactoryLaunchSpec {
            agent_id: runs_on.agent_id,
            params: StartSessionParams {
                cwd: factory.cwd.clone(),
                prompt: Some(factory_manager_prompt(&factory.name, &factory.units)),
                model: runs_on.model.model,
                effort: runs_on.model.effort,
                title: Some(title.clone()),
                allow_subagents: Some(false),
                context_files: Vec::new(),
            },
            expected_title: title,
        }
    }

    fn unit_launch(
        &self,
        factory: &FactoryBlueprint,
        unit: &UnitSpec,
        manager: Option<&SessionEndpoint>,
    ) -> FactoryLaunchSpec {
        let runs_on = factory.choice_for(unit);
        FactoryLaunchSpec {
            agent_id: runs_on.agent_id,
            params: StartSessionParams {
                cwd: factory.cwd.clone(),
                prompt: Some(factory_unit_prompt(&factory.name, unit, manager)),
                model: runs_on.model.model,
                effort: runs_on.model.effort,
                title: Some(unit.title.clone()),
                allow_subagents: Some(unit.work_in_sub_unit),
                context_files: unit.attached_documents.clone(),
            },
            expected_title: unit.title.clone(),
        }
    }
}

fn default_agent_id() -> String {
    DEFAULT_FACTORY_AGENT_ID.to_string()
}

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

/// Persistent store of saved factory blueprints and active factory instances.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoryStore {
    blueprints: Vec<FactoryBlueprint>,
    instances: BTreeMap<String, FactoryInstance>,
    file: Option<StateFile>,
}

impl FactoryStore {
    /// An in-memory store that is never written to disk.
    pub fn new_in_memory() -> Self {
        Self::empty(None)
    }

    fn empty(file: Option<StateFile>) -> Self {
        Self {
            blueprints: Vec::new(),
            instances: BTreeMap::new(),
            file,
        }
    }

    /// Default persistence path: `panoptes/factories.json` under the OS config directory.
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("panoptes").join("factories.json"))
    }

    /// Loads factories from [`Self::default_path`]; see [`Self::load_from_path`].
    pub fn load_default() -> (Self, Option<StateFileError>) {
        match Self::default_path() {
            Some(path) => Self::load_from_path(path),
            None => (Self::new_in_memory(), None),
        }
    }

    /// Loads blueprints and active instances from `path`, binding the store to it.
    pub fn load_from_path(path: PathBuf) -> (Self, Option<StateFileError>) {
        let file = StateFile::new(path);
        match file.load::<PersistedFactoriesFile>(FILE_VERSION) {
            Ok(None) => (Self::empty(Some(file)), None),
            Ok(Some(saved)) => {
                let blueprints = sanitize_loaded_blueprints(saved.blueprints);
                let instances = sanitize_loaded_instances(saved.instances);
                let store = Self {
                    blueprints,
                    instances,
                    file: Some(file),
                };
                (store, None)
            }
            Err(err) => (Self::empty(Some(file)), Some(err)),
        }
    }

    /// Saved blueprints in creation order.
    pub fn blueprints(&self) -> &[FactoryBlueprint] {
        &self.blueprints
    }

    /// Looks up a blueprint by name (ignoring ASCII case).
    pub fn blueprint(&self, name: &str) -> Option<&FactoryBlueprint> {
        self.blueprints
            .iter()
            .find(|bp| bp.name.eq_ignore_ascii_case(name))
    }

    /// Whether `group` is backed by a factory instance (ignoring ASCII case).
    pub fn is_factory(&self, group: &str) -> bool {
        self.instance(group).is_some()
    }

    /// Looks up a factory instance by group name (ignoring ASCII case).
    pub fn instance(&self, group: &str) -> Option<&FactoryInstance> {
        self.instances
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(group))
            .map(|(_, v)| v)
    }

    /// Validates a factory name using the same rules as tab group names.
    pub fn validate_name(raw_name: &str) -> Result<String, FactoryError> {
        let name = TabGroupStore::sanitize_name(raw_name);
        if name.is_empty() {
            return Err(FactoryError::EmptyName);
        }
        if name.chars().count() > MAX_TAB_GROUP_NAME_CHARS {
            return Err(FactoryError::NameTooLong);
        }
        if name.eq_ignore_ascii_case("all") || name.eq_ignore_ascii_case("ungrouped") {
            return Err(FactoryError::ReservedName);
        }
        Ok(name)
    }

    /// Validates an optional working directory path.
    pub fn validate_cwd(raw: Option<&str>) -> Result<Option<String>, FactoryError> {
        let Some(raw) = raw else {
            return Ok(None);
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        if trimmed.chars().any(char::is_control) {
            return Err(FactoryError::InvalidCwd(
                "must not contain control characters".into(),
            ));
        }
        if trimmed.chars().count() > MAX_DOC_PATH_CHARS {
            return Err(FactoryError::InvalidCwd(format!(
                "must be {MAX_DOC_PATH_CHARS} characters or fewer"
            )));
        }
        Ok(Some(trimmed.to_string()))
    }

    /// Validates and normalizes one [`UnitSpec`].
    pub fn validate_unit(unit: &UnitSpec) -> Result<UnitSpec, FactoryError> {
        let title = TabGroupStore::sanitize_name(&unit.title);
        if title.is_empty() {
            return Err(FactoryError::EmptyUnitTitle);
        }
        if title.chars().count() > MAX_UNIT_TITLE_CHARS {
            return Err(FactoryError::UnitTitleTooLong);
        }

        let role = unit
            .role
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .filter(|&ch| !ch.is_control() || ch == '\n' || ch == '\t')
            .collect::<String>()
            .trim()
            .to_string();
        if role.is_empty() {
            return Err(FactoryError::EmptyUnitRole);
        }
        if role.chars().count() > MAX_UNIT_ROLE_CHARS {
            return Err(FactoryError::UnitRoleTooLong);
        }

        let mut attached_documents = Vec::new();
        for raw in &unit.attached_documents {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.chars().any(char::is_control) {
                return Err(FactoryError::InvalidDocumentPath(
                    "must not contain control characters".into(),
                ));
            }
            if trimmed.chars().count() > MAX_DOC_PATH_CHARS {
                return Err(FactoryError::InvalidDocumentPath(format!(
                    "must be {MAX_DOC_PATH_CHARS} characters or fewer"
                )));
            }
            if !attached_documents
                .iter()
                .any(|existing| existing == trimmed)
            {
                attached_documents.push(trimmed.to_string());
            }
        }

        let agent_id = unit
            .agent_id
            .as_deref()
            .map(TabGroupStore::sanitize_name)
            .filter(|s| !s.is_empty());

        let choice = unit.checked_model()?;
        Ok(UnitSpec {
            title,
            role,
            attached_documents,
            work_in_sub_unit: unit.work_in_sub_unit,
            agent_id,
            model: choice.model,
            effort: choice.effort,
        })
    }

    /// Validates and saves a blueprint (creating a new one when `original_name` is `None`, or
    /// updating/renaming the existing blueprint named `original_name`).
    pub fn save_blueprint(
        &mut self,
        blueprint: &FactoryBlueprint,
        original_name: Option<&str>,
    ) -> Result<FactoryBlueprint, FactoryError> {
        let name = Self::validate_name(&blueprint.name)?;
        let cwd = Self::validate_cwd(blueprint.cwd.as_deref())?;
        let agent_id = {
            let clean = TabGroupStore::sanitize_name(&blueprint.agent_id);
            if clean.is_empty() {
                default_agent_id()
            } else {
                clean
            }
        };

        let choice = checked_model(blueprint.model.as_deref(), blueprint.effort.as_deref())?;

        let existing_pos = match original_name {
            Some(orig) => Some(
                self.blueprints
                    .iter()
                    .position(|bp| bp.name.eq_ignore_ascii_case(orig))
                    .ok_or_else(|| FactoryError::UnknownBlueprint {
                        name: orig.to_string(),
                    })?,
            ),
            None => None,
        };

        if let Some(conflict) = self
            .blueprints
            .iter()
            .enumerate()
            .find(|(idx, bp)| Some(*idx) != existing_pos && bp.name.eq_ignore_ascii_case(&name))
            .map(|(_, bp)| bp)
        {
            return Err(FactoryError::AlreadyExists {
                existing: conflict.name.clone(),
            });
        }

        let mut units = Vec::with_capacity(blueprint.units.len());
        let mut seen_titles: HashSet<String> = HashSet::new();
        for raw_unit in &blueprint.units {
            let unit = Self::validate_unit(raw_unit)?;
            let lower = unit.title.to_ascii_lowercase();
            if !seen_titles.insert(lower) {
                let existing = units
                    .iter()
                    .find(|u: &&UnitSpec| u.title.eq_ignore_ascii_case(&unit.title))
                    .map_or_else(|| unit.title.clone(), |u| u.title.clone());
                return Err(FactoryError::DuplicateUnitTitle { existing });
            }
            units.push(unit);
        }

        let saved = FactoryBlueprint {
            name,
            cwd,
            agent_id,
            model: choice.model,
            effort: choice.effort,
            units,
        };
        if let Some(idx) = existing_pos {
            self.blueprints[idx] = saved.clone();
        } else {
            self.blueprints.push(saved.clone());
        }
        Ok(saved)
    }

    /// Adds a unit to an existing blueprint, enforcing unique unit titles.
    pub fn add_unit(
        &mut self,
        blueprint_name: &str,
        unit: &UnitSpec,
    ) -> Result<FactoryBlueprint, FactoryError> {
        let mut bp = self.blueprint(blueprint_name).cloned().ok_or_else(|| {
            FactoryError::UnknownBlueprint {
                name: blueprint_name.to_string(),
            }
        })?;
        bp.units.push(unit.clone());
        let original = bp.name.clone();
        self.save_blueprint(&bp, Some(&original))
    }

    /// Removes the unit named `unit_title` (ignoring ASCII case) from `blueprint_name`.
    pub fn remove_unit(
        &mut self,
        blueprint_name: &str,
        unit_title: &str,
    ) -> Result<FactoryBlueprint, FactoryError> {
        let pos = self
            .blueprints
            .iter()
            .position(|bp| bp.name.eq_ignore_ascii_case(blueprint_name))
            .ok_or_else(|| FactoryError::UnknownBlueprint {
                name: blueprint_name.to_string(),
            })?;
        let before = self.blueprints[pos].units.len();
        self.blueprints[pos]
            .units
            .retain(|u| !u.title.eq_ignore_ascii_case(unit_title));
        if self.blueprints[pos].units.len() == before {
            return Err(FactoryError::UnknownBlueprint {
                name: format!("{blueprint_name}/{unit_title}"),
            });
        }
        Ok(self.blueprints[pos].clone())
    }

    /// Deletes a saved blueprint by name (ignoring ASCII case). Active instances keep running.
    pub fn delete_blueprint(&mut self, name: &str) -> Result<FactoryBlueprint, FactoryError> {
        let pos = self
            .blueprints
            .iter()
            .position(|bp| bp.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| FactoryError::UnknownBlueprint {
                name: name.to_string(),
            })?;
        Ok(self.blueprints.remove(pos))
    }

    /// Inserts or replaces an active factory instance keyed by its canonical group name.
    pub fn upsert_instance(&mut self, instance: FactoryInstance) {
        if let Some(existing) = self
            .instances
            .keys()
            .find(|k| k.eq_ignore_ascii_case(&instance.group))
            .cloned()
        {
            self.instances.remove(&existing);
        }
        self.instances.insert(instance.group.clone(), instance);
    }

    /// Removes the active factory instance for `group` (ignoring ASCII case), returning whether
    /// one existed. Saved blueprints are unaffected.
    pub fn remove_instance(&mut self, group: &str) -> bool {
        let Some(key) = self
            .instances
            .keys()
            .find(|k| k.eq_ignore_ascii_case(group))
            .cloned()
        else {
            return false;
        };
        self.instances.remove(&key).is_some()
    }

    /// Binds a launched session endpoint to `unit_title` inside the factory instance `group`.
    pub fn bind_unit_session(
        &mut self,
        group: &str,
        unit_title: &str,
        endpoint: SessionEndpoint,
    ) -> bool {
        let Some(key) = self
            .instances
            .keys()
            .find(|k| k.eq_ignore_ascii_case(group))
            .cloned()
        else {
            return false;
        };
        let Some(instance) = self.instances.get_mut(&key) else {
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

    /// Applies factory unit titles and the Factory Manager title onto matching live sessions.
    pub fn apply_to_sessions(&self, sessions: &mut [SessionSnapshot], tab_groups: &TabGroupStore) {
        if self.instances.is_empty() {
            return;
        }
        for session in sessions {
            let Some(group) = tab_groups.group_for(&session.agent_id, &session.session_id) else {
                continue;
            };
            let Some(instance) = self.instance(group) else {
                continue;
            };
            if tab_groups.is_control_plane(&session.agent_id, &session.session_id) {
                session.title = factory_manager_title(group);
                continue;
            }
            if let Some(binding) = instance
                .unit_sessions
                .iter()
                .find(|b| b.agent_id == session.agent_id && b.session_id == session.session_id)
            {
                session.title = binding.unit_title.clone();
            }
        }
    }

    /// Writes the store atomically to disk (a no-op for an in-memory store).
    pub fn save(&self) -> Result<(), StateFileError> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        file.save(&PersistedFactoriesFile {
            version: FILE_VERSION,
            blueprints: self.blueprints.clone(),
            instances: self.instances.values().cloned().collect(),
        })
    }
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
                unit_sessions,
            },
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::SessionBuilder;
    use panoptes_dash_protocol::SessionStatus;
    use rstest::rstest;
    use std::fs;
    use tempfile::{TempDir, tempdir};

    fn unit(title: &str, role: &str) -> UnitSpec {
        UnitSpec {
            title: title.into(),
            role: role.into(),
            attached_documents: Vec::new(),
            work_in_sub_unit: false,
            agent_id: None,
            model: None,
            effort: None,
        }
    }

    fn persisted() -> (TempDir, PathBuf, FactoryStore) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested").join("factories.json");
        let (store, warning) = FactoryStore::load_from_path(path.clone());
        assert!(warning.is_none());
        (dir, path, store)
    }

    #[rstest]
    #[case::empty("")]
    #[case::whitespace("   \t ")]
    #[case::controls("\x07\x1b")]
    fn validate_name_rejects_empty(#[case] raw: &str) {
        assert_eq!(
            FactoryStore::validate_name(raw),
            Err(FactoryError::EmptyName)
        );
    }

    #[rstest]
    #[case::all("All")]
    #[case::ungrouped("ungrouped")]
    fn validate_name_rejects_reserved(#[case] raw: &str) {
        assert_eq!(
            FactoryStore::validate_name(raw),
            Err(FactoryError::ReservedName)
        );
    }

    #[test]
    fn validate_name_rejects_too_long() {
        let long = "a".repeat(MAX_TAB_GROUP_NAME_CHARS + 1);
        assert_eq!(
            FactoryStore::validate_name(&long),
            Err(FactoryError::NameTooLong)
        );
    }

    #[test]
    fn validate_unit_cleans_and_rejects_bad_inputs() {
        assert_eq!(
            FactoryStore::validate_unit(&unit("", "role")),
            Err(FactoryError::EmptyUnitTitle)
        );
        assert_eq!(
            FactoryStore::validate_unit(&unit("API", "   ")),
            Err(FactoryError::EmptyUnitRole)
        );
        assert_eq!(
            FactoryStore::validate_unit(&unit(&"x".repeat(MAX_UNIT_TITLE_CHARS + 1), "role")),
            Err(FactoryError::UnitTitleTooLong)
        );
        assert_eq!(
            FactoryStore::validate_unit(&unit("API", &"r".repeat(MAX_UNIT_ROLE_CHARS + 1))),
            Err(FactoryError::UnitRoleTooLong)
        );
        let bad_doc = UnitSpec {
            attached_documents: vec!["/tmp/bad\x07doc.md".into()],
            ..unit("API", "role")
        };
        assert!(matches!(
            FactoryStore::validate_unit(&bad_doc),
            Err(FactoryError::InvalidDocumentPath(_))
        ));

        let messy = UnitSpec {
            title: "  Backend API\x07 ".into(),
            role: "  Owns\r\nendpoints\x07  ".into(),
            attached_documents: vec![" /a.md ".into(), "".into(), "/a.md".into(), "/b.md".into()],
            work_in_sub_unit: true,
            agent_id: Some("  ".into()),
            model: None,
            effort: Some(" ".into()),
        };
        let clean = FactoryStore::validate_unit(&messy).unwrap();
        assert_eq!(clean.title, "Backend API");
        assert_eq!(clean.role, "Owns\nendpoints");
        assert_eq!(clean.attached_documents, ["/a.md", "/b.md"]);
        assert!(clean.work_in_sub_unit);
        assert_eq!(clean.agent_id, None);
    }

    #[test]
    fn blueprint_crud_handles_duplicates_rename_and_units() {
        let mut store = FactoryStore::new_in_memory();
        let mut bp = FactoryBlueprint::new("Acme", Some("/tmp/acme".into()));
        bp.units.push(unit("Backend", "API endpoints"));
        store.save_blueprint(&bp, None).unwrap();

        // Case-insensitive duplicate rejected.
        let dup = FactoryBlueprint::new("acme", None);
        assert_eq!(
            store.save_blueprint(&dup, None),
            Err(FactoryError::AlreadyExists {
                existing: "Acme".into()
            })
        );

        // Duplicate unit title rejected.
        assert_eq!(
            store.add_unit("acme", &unit("backend", "Other")),
            Err(FactoryError::DuplicateUnitTitle {
                existing: "Backend".into()
            })
        );

        store
            .add_unit("acme", &unit("Frontend", "UI components"))
            .unwrap();
        assert_eq!(store.blueprint("Acme").unwrap().units.len(), 2);

        store.remove_unit("Acme", "backend").unwrap();
        assert_eq!(store.blueprint("Acme").unwrap().units.len(), 1);

        // Rename existing blueprint.
        let mut renamed = store.blueprint("Acme").unwrap().clone();
        renamed.name = "Acme v2".into();
        store.save_blueprint(&renamed, Some("Acme")).unwrap();
        assert!(store.blueprint("Acme").is_none());
        assert!(store.blueprint("Acme v2").is_some());

        store.delete_blueprint("acme v2").unwrap();
        assert!(store.blueprints().is_empty());
    }

    #[test]
    fn round_trips_blueprints_and_instances_through_disk() {
        let (_dir, path, mut store) = persisted();
        let mut bp = FactoryBlueprint::new("Core", Some("/tmp/core".into()));
        bp.units.push(UnitSpec {
            title: "Backend".into(),
            role: "Builds API".into(),
            attached_documents: vec!["/docs/spec.md".into()],
            work_in_sub_unit: true,
            agent_id: None,
            model: None,
            effort: None,
        });
        store.save_blueprint(&bp, None).unwrap();
        store.upsert_instance(FactoryInstance {
            group: "Core".into(),
            blueprint_name: "Core".into(),
            agent_id: DEFAULT_FACTORY_AGENT_ID.into(),
            model: None,
            effort: None,
            cwd: Some("/tmp/core".into()),
            units: bp.units.clone(),
            started: true,
            unit_sessions: Vec::new(),
        });
        store.bind_unit_session(
            "Core",
            "Backend",
            SessionEndpoint {
                agent_id: "claude-code".into(),
                session_id: "u-1".into(),
            },
        );
        store.save().unwrap();

        let (reloaded, warning) = FactoryStore::load_from_path(path);
        assert!(warning.is_none());
        assert_eq!(reloaded.blueprints().len(), 1);
        let inst = reloaded.instance("core").unwrap();
        assert!(inst.started);
        assert_eq!(inst.unit_sessions.len(), 1);
        assert_eq!(inst.unit_sessions[0].unit_title, "Backend");
    }

    #[test]
    fn a_file_without_models_is_saved_unchanged() {
        let (_dir, path, _) = persisted();
        let text = serde_json::json!({
            "version": 1,
            "blueprints": [{
                "name": "Core",
                "agent_id": "claude-code",
                "units": [{ "title": "API", "role": "Builds", "work_in_sub_unit": false }]
            }],
            "instances": [{
                "group": "Core",
                "blueprint_name": "Core",
                "agent_id": "claude-code",
                "units": [],
                "started": true
            }]
        });
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text.to_string()).unwrap();

        let (store, warning) = FactoryStore::load_from_path(path.clone());
        assert!(warning.is_none());
        store.save().unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved, text);
    }

    #[test]
    fn a_bad_model_in_the_file_is_dropped_and_its_unit_kept() {
        let (_dir, path, _) = persisted();
        let units = serde_json::json!([
            { "title": "API", "role": "r", "agent_id": "x", "model": "--bad", "effort": "low" },
            { "title": "UI", "role": "r", "model": "no-agent" },
            { "title": "QA", "role": "r", "agent_id": "x", "model": "ok", "effort": "low" }
        ]);
        let text = serde_json::json!({
            "version": 1,
            "blueprints": [{ "name": "Core", "effort": "low", "units": units }],
            "instances": [{
                "group": "Core", "blueprint_name": "Core", "model": "a b", "units": units
            }]
        });
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text.to_string()).unwrap();

        let (store, _) = FactoryStore::load_from_path(path);
        let bp = store.blueprint("Core").unwrap();
        let inst = store.instance("Core").unwrap();
        assert_eq!((&bp.effort, &inst.model), (&None, &None));
        for units in [&bp.units, &inst.units] {
            let models: Vec<_> = units.iter().map(|u| u.model.as_deref()).collect();
            assert_eq!(models, [None, None, Some("ok")]);
            assert_eq!(units[2].effort.as_deref(), Some("low"));
        }
    }

    #[rstest]
    #[case::claude_manager("claude-code", "antigravity")]
    #[case::antigravity_manager("antigravity", "claude-code")]
    fn launches_carry_each_sessions_agent_model_and_effort(
        #[case] manager: &str,
        #[case] other: &str,
    ) {
        let bp = FactoryBlueprint {
            agent_id: manager.into(),
            model: Some("m1".into()),
            effort: Some("high".into()),
            units: vec![
                unit("Same", "r"),
                UnitSpec {
                    agent_id: Some(other.into()),
                    model: Some("m2".into()),
                    ..unit("Other", "r")
                },
            ],
            ..FactoryBlueprint::new("Core", None)
        };
        let launches = [
            DefaultFactoryBackend.manager_launch(&bp),
            DefaultFactoryBackend.unit_launch(&bp, &bp.units[0], None),
            DefaultFactoryBackend.unit_launch(&bp, &bp.units[1], None),
        ];
        let got = launches.each_ref().map(|l| {
            let p = &l.params;
            (l.agent_id.as_str(), p.model.as_deref(), p.effort.as_deref())
        });
        assert_eq!(
            got,
            [
                (manager, Some("m1"), Some("high")),
                (manager, Some("m1"), Some("high")),
                (other, Some("m2"), None),
            ]
        );
    }

    #[test]
    fn apply_to_sessions_sets_manager_and_unit_titles() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Acme").unwrap();
        let mgr_ep = SessionEndpoint {
            agent_id: "claude-code".into(),
            session_id: "mgr-1".into(),
        };
        let unit_ep = SessionEndpoint {
            agent_id: "claude-code".into(),
            session_id: "u-1".into(),
        };
        groups.set_control_plane("Acme", Some(mgr_ep)).unwrap();
        groups
            .assign_session("claude-code", "u-1", Some("Acme"))
            .unwrap();

        let mut store = FactoryStore::new_in_memory();
        store.upsert_instance(FactoryInstance {
            group: "Acme".into(),
            blueprint_name: "Acme".into(),
            agent_id: DEFAULT_FACTORY_AGENT_ID.into(),
            model: None,
            effort: None,
            cwd: None,
            units: vec![unit("Backend API", "API")],
            started: true,
            unit_sessions: Vec::new(),
        });
        store.bind_unit_session("Acme", "Backend API", unit_ep);

        let mut sessions = vec![
            SessionBuilder::new("mgr-1")
                .agent("claude-code", "Claude Code")
                .title("Auto prompt title")
                .status(SessionStatus::Idle)
                .build(),
            SessionBuilder::new("u-1")
                .agent("claude-code", "Claude Code")
                .title("Register with control plane")
                .status(SessionStatus::Working)
                .build(),
        ];

        store.apply_to_sessions(&mut sessions, &groups);
        assert_eq!(sessions[0].title, "Factory Manager");
        assert_eq!(sessions[1].title, "Backend API");
        assert!(
            store
                .open_unit_session("Acme", "Backend API", &sessions)
                .is_some()
        );
    }

    #[test]
    fn default_backend_builds_manager_and_unit_launch_specs() {
        let mut bp = FactoryBlueprint::new("Acme", Some("/tmp/acme".into()));
        let u = UnitSpec {
            title: "Docs Writer".into(),
            role: "Writes user guides".into(),
            attached_documents: vec!["/docs/style.md".into()],
            work_in_sub_unit: false,
            agent_id: None,
            model: None,
            effort: None,
        };
        bp.units.push(u.clone());
        let backend = DefaultFactoryBackend;

        let mgr = backend.manager_launch(&bp);
        assert_eq!(mgr.agent_id, DEFAULT_FACTORY_AGENT_ID);
        assert_eq!(mgr.params.allow_subagents, Some(false));
        assert_eq!(mgr.params.title.as_deref(), Some("Factory Manager"));
        assert!(mgr.params.context_files.is_empty());

        let unit_launch = backend.unit_launch(&bp, &u, None);
        assert_eq!(unit_launch.agent_id, DEFAULT_FACTORY_AGENT_ID);
        assert_eq!(unit_launch.params.allow_subagents, Some(false));
        assert_eq!(unit_launch.params.title.as_deref(), Some("Docs Writer"));
        assert_eq!(unit_launch.params.context_files, ["/docs/style.md"]);
    }

    #[test]
    fn corrupt_file_is_backed_up_on_save() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("factories.json");
        let original = br#"{"version": 1, "blueprints": [}"#;
        fs::write(&path, original).unwrap();

        let (mut store, warning) = FactoryStore::load_from_path(path.clone());
        assert!(warning.is_some());
        store
            .save_blueprint(&FactoryBlueprint::new("Fresh", None), None)
            .unwrap();
        store.save().unwrap();

        let backup = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.to_string_lossy().contains("factories.json.corrupt-"))
            .expect("backup file");
        assert_eq!(fs::read(&backup).unwrap(), original);
    }
}
