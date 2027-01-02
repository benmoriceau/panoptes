//! Persistent per-session functional title overrides (`<config_dir>/panoptes/titles.json`).
//!
//! Used by `panoptes title set|get|clear`, `panoptes list`, and the live TUI dashboard so that
//! any coding agent (built-in or 3rd-party plugin) can set a concise functional role title (at
//! most 5 words) that survives restarts and updates live across all providers.

use panoptes_dash_core::provider_support::text::{MAX_TITLE_CHARS, truncate_chars};
use panoptes_dash_core::state_file::{StateFile, StateFileError};
use panoptes_dash_protocol::title::validate_session_title;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thiserror::Error;

const TITLES_FILENAME: &str = "titles.json";
const STORE_VERSION: u32 = 1;

/// On-disk JSON envelope for `titles.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PersistedTitles {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    titles: BTreeMap<String, String>,
}

fn default_version() -> u32 {
    STORE_VERSION
}

/// Errors returned by [`SessionTitleStore`].
#[derive(Debug, Error)]
pub enum TitleStoreError {
    /// The title failed protocol validation (empty, control characters, or > 5 words).
    #[error("invalid title: {0}")]
    InvalidTitle(String),
}

/// Persistent map of explicit functional session titles, keyed by `<agent_id>/<session_id>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionTitleStore {
    titles: BTreeMap<String, String>,
    /// `None` for a store that lives in memory only.
    file: Option<StateFile>,
}

impl SessionTitleStore {
    /// An in-memory store with no backing file (for tests).
    #[cfg(test)]
    pub fn new_in_memory() -> Self {
        Self::default()
    }

    /// Default path: `<config_dir>/panoptes/titles.json`.
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|dir| dir.join("panoptes").join(TITLES_FILENAME))
    }

    /// Loads titles from [`Self::default_path`]; see [`Self::load_from_path`].
    pub fn load_default() -> (Self, Option<StateFileError>) {
        match Self::default_path() {
            Some(path) => Self::load_from_path(path),
            None => (Self::default(), None),
        }
    }

    /// Loads from `path`, returning an empty store backed by `path` when the file is missing,
    /// or cannot be read or used. In the last two cases the error is a non-fatal warning, and
    /// [`Self::save`] keeps the file.
    pub fn load_from_path(path: PathBuf) -> (Self, Option<StateFileError>) {
        let file = StateFile::new(path);
        let (titles, warning) = match file.load::<PersistedTitles>(STORE_VERSION) {
            Ok(saved) => (saved.map_or_else(BTreeMap::new, |saved| saved.titles), None),
            Err(err) => (BTreeMap::new(), Some(err)),
        };
        let titles = titles
            .into_iter()
            .filter_map(|(k, v)| {
                if v.chars().any(char::is_control) {
                    return None;
                }
                let cut = truncate_chars(&v, MAX_TITLE_CHARS);
                validate_session_title(&cut).ok().map(|clean| (k, clean))
            })
            .collect();
        let store = Self {
            titles,
            file: Some(file),
        };
        (store, warning)
    }

    /// Backing file path, when persisted on disk.
    pub fn persist_path(&self) -> Option<&Path> {
        self.file.as_ref().map(StateFile::path)
    }

    /// Looks up the explicit title for `endpoint`, if one is stored.
    pub fn get(&self, agent_id: &str, session_id: &str) -> Option<&str> {
        self.titles
            .get(&endpoint_key(agent_id, session_id))
            .map(String::as_str)
    }

    /// Validates and records `title` for `endpoint`, returning the normalized title.
    pub fn set(
        &mut self,
        endpoint: &SessionEndpoint,
        title: &str,
    ) -> Result<String, TitleStoreError> {
        let clean = validate_session_title(title).map_err(TitleStoreError::InvalidTitle)?;
        self.titles.insert(
            endpoint_key(&endpoint.agent_id, &endpoint.session_id),
            clean.clone(),
        );
        Ok(clean)
    }

    /// Removes any stored title for `endpoint`. Returns `true` if one existed.
    pub fn clear(&mut self, endpoint: &SessionEndpoint) -> bool {
        self.titles
            .remove(&endpoint_key(&endpoint.agent_id, &endpoint.session_id))
            .is_some()
    }

    /// Applies stored title overrides onto every matching session in `sessions`.
    pub fn apply_to_sessions(&self, sessions: &mut [SessionSnapshot]) {
        if self.titles.is_empty() {
            return;
        }
        for session in sessions {
            if let Some(title) = self.get(&session.agent_id, &session.session_id) {
                session.title = title.to_string();
            }
        }
    }

    /// Writes the store atomically to the file it was loaded from (a no-op for an in-memory
    /// store).
    ///
    /// # Errors
    /// As [`StateFile::save`]; what was in the file is then kept.
    pub fn save(&self) -> Result<(), StateFileError> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        file.save(&PersistedTitles {
            version: STORE_VERSION,
            titles: self.titles.clone(),
        })
    }
}

fn endpoint_key(agent_id: &str, session_id: &str) -> String {
    format!("{agent_id}/{session_id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::sample_sessions;
    use std::fs;
    use tempfile::TempDir;

    fn ep(agent_id: &str, session_id: &str) -> SessionEndpoint {
        SessionEndpoint {
            agent_id: agent_id.into(),
            session_id: session_id.into(),
        }
    }

    #[test]
    fn round_trips_validated_titles_atomically() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("titles.json");
        let (mut store, warning) = SessionTitleStore::load_from_path(path.clone());
        assert!(warning.is_none());

        let saved = store
            .set(&ep("antigravity", "s-1"), "  Audit   JWT token refresh ")
            .unwrap();
        assert_eq!(saved, "Audit JWT token refresh");
        store.save().unwrap();

        let (reloaded, warning) = SessionTitleStore::load_from_path(path);
        assert!(warning.is_none());
        assert_eq!(
            reloaded.get("antigravity", "s-1"),
            Some("Audit JWT token refresh")
        );
    }

    #[test]
    fn saving_after_a_failed_load_keeps_the_original_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("titles.json");
        let original = r#"{"titles": {"claude-code/s-1": "Audit tokens",}}"#;
        fs::write(&path, original).unwrap();

        let (mut store, warning) = SessionTitleStore::load_from_path(path.clone());
        let warning = warning.expect("warning").to_string();
        store.set(&ep("claude-code", "s-2"), "Fix login").unwrap();
        store.save().unwrap();

        let backup = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|p| p.to_string_lossy().contains("titles.json.corrupt-"))
            .expect("backup");
        assert_eq!(fs::read_to_string(&backup).unwrap(), original);
        assert!(warning.contains(&backup.display().to_string()), "{warning}");
        let (reloaded, warning) = SessionTitleStore::load_from_path(path);
        assert!(warning.is_none(), "{warning:?}");
        assert_eq!(reloaded.get("claude-code", "s-2"), Some("Fix login"));
    }

    #[test]
    fn unreadable_file_is_never_saved_over() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("titles.json");
        fs::create_dir(&path).unwrap();
        let (mut store, warning) = SessionTitleStore::load_from_path(path.clone());
        assert!(warning.is_some());

        fs::remove_dir(&path).unwrap();
        fs::write(&path, "{}").unwrap();
        store.set(&ep("claude-code", "s-2"), "Fix login").unwrap();
        let err = store.save().unwrap_err();
        assert!(matches!(err, StateFileError::NeverRead { .. }), "{err:?}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
    }

    #[test]
    fn rejects_titles_over_five_words_and_applies_overrides() {
        let mut store = SessionTitleStore::new_in_memory();
        assert!(
            store
                .set(&ep("claude-code", "s-1"), "one two three four five six")
                .is_err()
        );

        let mut sessions = sample_sessions();
        let target = ep(&sessions[0].agent_id, &sessions[0].session_id);
        store.set(&target, "Fix OAuth token refresh").unwrap();
        store.apply_to_sessions(&mut sessions);
        assert_eq!(sessions[0].title, "Fix OAuth token refresh");

        assert!(store.clear(&target));
        assert!(store.get(&target.agent_id, &target.session_id).is_none());
    }

    #[test]
    fn stored_titles_with_control_codes_are_not_loaded() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("titles.json");
        let mut store = SessionTitleStore::load_from_path(path.clone()).0;
        store.set(&ep("claude-code", "s-1"), "OWNED").unwrap();
        store.set(&ep("claude-code", "s-2"), "Fix bug").unwrap();
        store.save().unwrap();
        let edited = std::fs::read_to_string(&path)
            .unwrap()
            .replace("OWNED", "\\u001b]0;OWNED\\u0007");
        std::fs::write(&path, edited).unwrap();

        let (reloaded, warning) = SessionTitleStore::load_from_path(path);
        assert!(warning.is_none());
        assert_eq!(reloaded.get("claude-code", "s-1"), None);
        assert_eq!(reloaded.get("claude-code", "s-2"), Some("Fix bug"));
    }

    #[test]
    fn saved_titles_over_limit_load_truncated_instead_of_dropped() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("titles.json");
        let overlong = "é".repeat(150);
        let json = format!(r#"{{"version": 1, "titles": {{"claude-code/s-1": "{overlong}"}}}}"#);
        fs::write(&path, json).unwrap();

        let (reloaded, warning) = SessionTitleStore::load_from_path(path);
        assert!(warning.is_none());
        let loaded = reloaded.get("claude-code", "s-1").expect("title kept");
        assert_eq!(loaded.chars().count(), MAX_TITLE_CHARS);
        assert!(loaded.ends_with('…'));
    }
}
