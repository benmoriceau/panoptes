//! Persistent per-session functional title overrides (`<config_dir>/panoptes/titles.json`).
//!
//! Used by `panoptes title set|get|clear`, `panoptes list`, and the live TUI dashboard so that
//! any coding agent (built-in or 3rd-party plugin) can set a concise functional role title (at
//! most 5 words) that survives restarts and updates live across all providers.

use panoptes_dash_protocol::title::validate_session_title;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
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
    /// Reading or writing `titles.json` failed.
    #[error("cannot access session titles at {path}: {source}")]
    Io {
        /// Path that failed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// Parsing `titles.json` failed.
    #[error("invalid session titles file {path}: {source}")]
    Parse {
        /// Path that failed.
        path: PathBuf,
        /// Underlying JSON parse error.
        #[source]
        source: serde_json::Error,
    },
}

/// Persistent map of explicit functional session titles, keyed by `<agent_id>/<session_id>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionTitleStore {
    titles: BTreeMap<String, String>,
    persist_path: Option<PathBuf>,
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

    /// Loads from the default config path, returning an empty store plus an optional warning
    /// if the file exists but cannot be read or parsed.
    pub fn load_default() -> (Self, Option<TitleStoreError>) {
        match Self::default_path() {
            Some(path) => Self::load_from_path(path),
            None => (Self::default(), None),
        }
    }

    /// Loads from `path`, returning an empty store backed by `path` when missing or corrupt.
    pub fn load_from_path(path: PathBuf) -> (Self, Option<TitleStoreError>) {
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return (
                    Self {
                        titles: BTreeMap::new(),
                        persist_path: Some(path),
                    },
                    None,
                );
            }
            Err(source) => {
                return (
                    Self {
                        titles: BTreeMap::new(),
                        persist_path: Some(path.clone()),
                    },
                    Some(TitleStoreError::Io { path, source }),
                );
            }
        };

        match serde_json::from_str::<PersistedTitles>(&raw) {
            Ok(parsed) => {
                let titles = parsed
                    .titles
                    .into_iter()
                    .filter_map(|(k, v)| validate_session_title(&v).ok().map(|clean| (k, clean)))
                    .collect();
                (
                    Self {
                        titles,
                        persist_path: Some(path),
                    },
                    None,
                )
            }
            Err(source) => (
                Self {
                    titles: BTreeMap::new(),
                    persist_path: Some(path.clone()),
                },
                Some(TitleStoreError::Parse { path, source }),
            ),
        }
    }

    /// Backing file path, when persisted on disk.
    pub fn persist_path(&self) -> Option<&Path> {
        self.persist_path.as_deref()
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

    /// Persists the store atomically (write temp file in same directory, then rename).
    pub fn save(&self) -> Result<(), TitleStoreError> {
        let Some(path) = &self.persist_path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| TitleStoreError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let payload = PersistedTitles {
            version: STORE_VERSION,
            titles: self.titles.clone(),
        };
        let json = serde_json::to_string_pretty(&payload).expect("PersistedTitles is serializable");
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let mut file = fs::File::create(&tmp).map_err(|source| TitleStoreError::Io {
            path: tmp.clone(),
            source,
        })?;
        file.write_all(json.as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .and_then(|()| file.sync_all())
            .map_err(|source| TitleStoreError::Io {
                path: tmp.clone(),
                source,
            })?;
        drop(file);
        fs::rename(&tmp, path).map_err(|source| TitleStoreError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(())
    }
}

fn endpoint_key(agent_id: &str, session_id: &str) -> String {
    format!("{agent_id}/{session_id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::sample_sessions;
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
}
