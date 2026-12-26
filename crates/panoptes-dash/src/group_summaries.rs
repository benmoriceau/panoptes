//! Persistent per-group control-plane status summaries.
//!
//! Each tab group with a control plane (orchestrator) maintains a short, single-line status
//! describing what it is currently doing. Summaries are stored on disk — one atomic JSON file
//! per group under `<config_dir>/panoptes/summaries/` — so they survive dashboard and agent
//! restarts, can be updated concurrently by different groups' orchestrators without clobbering
//! each other, and are never overwritten by `groups.json` saves from the TUI.

use panoptes_dash_protocol::SessionEndpoint;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

/// Maximum number of bullet lines allowed in a persisted group summary.
pub const MAX_SUMMARY_LINES: usize = 8;

/// Maximum length (in Unicode scalar values) allowed for each bullet line.
pub const MAX_SUMMARY_LINE_CHARS: usize = 140;

/// On-disk format version written by this module.
const FILE_VERSION: u32 = 1;

/// Monotonic counter so concurrent temp files in the same process never collide.
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Why a summary update was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GroupSummaryError {
    /// The summary is empty once control characters and surrounding whitespace are removed.
    #[error("Summary cannot be empty")]
    EmptySummary,
    /// The summary exceeds [`MAX_SUMMARY_LINES`] bullet lines.
    #[error(
        "Summary must have {max} lines or fewer (got {lines}); keep it concise for the dashboard header"
    )]
    TooManyLines {
        /// Number of lines in the sanitized summary.
        lines: usize,
        /// Maximum allowed lines.
        max: usize,
    },
    /// A bullet line exceeds [`MAX_SUMMARY_LINE_CHARS`].
    #[error(
        "Summary line {line} must be {max} characters or fewer (got {len}); keep each bullet concise"
    )]
    LineTooLong {
        /// One-based line number.
        line: usize,
        /// Character count of that line.
        len: usize,
        /// Maximum allowed characters per line.
        max: usize,
    },
    /// No tab group with that name exists.
    #[error("Group '{name}' does not exist")]
    UnknownGroup {
        /// Requested group name.
        name: String,
    },
    /// The tab group exists, but has no control plane orchestrator.
    #[error("Group '{group}' has no control plane orchestrator")]
    NoControlPlane {
        /// Canonical group name.
        group: String,
    },
}

/// Why a summary file could not be read, written, or removed.
#[derive(Debug, Error)]
pub enum GroupSummaryFileError {
    /// The summaries directory exists but could not be read.
    #[error("summaries dir {}: {source}", path.display())]
    ReadDir {
        /// Summaries directory.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// A summary file could not be read.
    #[error("summary file {}: {source}", path.display())]
    Read {
        /// Summary file.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// A summary file is not valid JSON for this format.
    #[error("summary file {}: {source}", path.display())]
    Parse {
        /// Summary file.
        path: PathBuf,
        /// Underlying parse error.
        source: serde_json::Error,
    },
    /// A summary record could not be serialized.
    #[error("Failed to serialize summary: {0}")]
    Serialize(#[source] serde_json::Error),
    /// The summaries directory could not be created.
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
        /// Temporary file next to the target.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// The temporary file could not be moved over the target file.
    #[error("Failed to save {}: {source}", path.display())]
    Replace {
        /// Target summary file.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// A summary file could not be removed.
    #[error("Failed to remove {}: {source}", path.display())]
    Remove {
        /// Summary file.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
}

/// A persisted control-plane status summary for one tab group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupSummary {
    /// Canonical tab group name.
    pub group: String,
    /// Bullet-point lines describing ongoing actions followed by idle sessions.
    pub summary: String,
    /// When the summary was last updated (Unix milliseconds).
    pub updated_at_ms: u64,
    /// Control-plane session that owns the group, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_plane: Option<SessionEndpoint>,
}

impl GroupSummary {
    /// Non-empty bullet lines in display order.
    pub fn lines(&self) -> Vec<&str> {
        self.summary
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PersistedSummaryFile {
    #[serde(default = "default_version")]
    version: u32,
    group: String,
    summary: String,
    #[serde(default)]
    updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    control_plane: Option<SessionEndpoint>,
}

fn default_version() -> u32 {
    FILE_VERSION
}

/// Persisted summaries for all tab groups, backed by a directory of per-group JSON files.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GroupSummaryStore {
    /// Summaries keyed by canonical group name.
    entries: BTreeMap<String, GroupSummary>,
    /// Directory where per-group JSON files are stored (`None` for in-memory stores).
    persist_dir: Option<PathBuf>,
}

impl GroupSummaryStore {
    /// A store that is never written to disk (tests, or no config directory).
    pub fn new_in_memory() -> Self {
        Self {
            entries: BTreeMap::new(),
            persist_dir: None,
        }
    }

    /// Default persistence directory: `panoptes/summaries` under the OS config dir
    /// (`~/.config` on Linux, `~/Library/Application Support` on macOS).
    pub fn default_dir() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("panoptes").join("summaries"))
    }

    /// Directory this store persists to, if any.
    pub fn persist_dir(&self) -> Option<&Path> {
        self.persist_dir.as_deref()
    }

    /// Loads summaries from [`Self::default_dir`]; see [`Self::load_from_dir`].
    pub fn load_default() -> (Self, Vec<GroupSummaryFileError>) {
        match Self::default_dir() {
            Some(dir) => Self::load_from_dir(dir),
            None => (Self::new_in_memory(), Vec::new()),
        }
    }

    /// Loads all per-group summary files from `dir`, binding the store to it.
    ///
    /// A missing directory yields an empty store and no warnings. Unreadable or invalid files
    /// are skipped and reported as non-fatal warnings.
    pub fn load_from_dir(dir: PathBuf) -> (Self, Vec<GroupSummaryFileError>) {
        let mut store = Self {
            entries: BTreeMap::new(),
            persist_dir: Some(dir.clone()),
        };
        let mut warnings = Vec::new();

        let read_dir = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return (store, warnings),
            Err(source) => {
                warnings.push(GroupSummaryFileError::ReadDir { path: dir, source });
                return (store, warnings);
            }
        };

        for entry in read_dir {
            let entry = match entry {
                Ok(entry) => entry,
                Err(source) => {
                    warnings.push(GroupSummaryFileError::ReadDir {
                        path: dir.clone(),
                        source,
                    });
                    continue;
                }
            };
            let path = entry.path();
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if file_name.starts_with('.') || !file_name.ends_with(".json") {
                continue;
            }
            match read_summary_file(&path) {
                Ok(Some(record)) => {
                    store.insert_loaded(record);
                }
                Ok(None) => {}
                Err(err) => warnings.push(err),
            }
        }

        (store, warnings)
    }

    /// Inserts a sanitized loaded record, keeping the newer entry if two files map to the
    /// same group (ignoring ASCII case).
    fn insert_loaded(&mut self, record: GroupSummary) {
        if let Some(existing_key) = self
            .entries
            .keys()
            .find(|k| k.eq_ignore_ascii_case(&record.group))
            .cloned()
        {
            let keep_new = self
                .entries
                .get(&existing_key)
                .is_none_or(|prev| record.updated_at_ms >= prev.updated_at_ms);
            if !keep_new {
                return;
            }
            self.entries.remove(&existing_key);
        }
        self.entries.insert(record.group.clone(), record);
    }

    /// Returns the persisted summary for `group` (matched ignoring ASCII case), if any.
    pub fn get(&self, group: &str) -> Option<&GroupSummary> {
        self.entries
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(group))
            .map(|(_, v)| v)
    }

    /// All persisted summaries, ordered by canonical group name.
    pub fn all(&self) -> impl Iterator<Item = &GroupSummary> {
        self.entries.values()
    }

    /// Normalizes a single line: control characters and whitespace runs collapse to single
    /// spaces, and surrounding whitespace is removed.
    pub fn sanitize_line(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut pending_space = false;
        for ch in raw.chars() {
            if ch.is_control() || ch.is_whitespace() {
                if !out.is_empty() {
                    pending_space = true;
                }
            } else {
                if pending_space {
                    out.push(' ');
                    pending_space = false;
                }
                out.push(ch);
            }
        }
        out
    }

    /// Formats a cleaned line as a bullet item (`• <text>`), stripping any redundant leading
    /// `-`, `*`, or `•` marker first. Returns `None` if nothing remains after cleaning.
    pub fn format_bullet(raw: &str) -> Option<String> {
        let clean = Self::sanitize_line(raw);
        let stripped = clean
            .strip_prefix("• ")
            .or_else(|| clean.strip_prefix("- "))
            .or_else(|| clean.strip_prefix("* "))
            .or_else(|| clean.strip_prefix('•'))
            .unwrap_or(&clean)
            .trim();
        if stripped.is_empty() {
            None
        } else {
            Some(format!("• {stripped}"))
        }
    }

    /// Normalizes a multi-line candidate summary into newline-separated `• ` bullet lines.
    pub fn sanitize_summary(raw: &str) -> String {
        raw.replace("\r\n", "\n")
            .replace('\r', "\n")
            .lines()
            .filter_map(Self::format_bullet)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Builds a formatted bullet-list summary from zero or more ongoing actions and an optional
    /// idle-sessions entry (always placed as the final bullet line).
    pub fn build_bullet_summary(actions: &[String], idle: Option<&str>) -> String {
        let mut lines: Vec<String> = actions
            .iter()
            .filter_map(|action| Self::format_bullet(action))
            .collect();
        if let Some(idle_raw) = idle {
            let clean = Self::sanitize_line(idle_raw);
            let stripped = clean
                .strip_prefix("• ")
                .or_else(|| clean.strip_prefix("- "))
                .or_else(|| clean.strip_prefix("* "))
                .unwrap_or(&clean)
                .trim();
            if !stripped.is_empty() {
                let already_labeled = stripped
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("idle:"));
                if already_labeled {
                    lines.push(format!("• {stripped}"));
                } else {
                    lines.push(format!("• Idle: {stripped}"));
                }
            }
        }
        lines.join("\n")
    }

    /// Validates and updates the summary for `group` in memory.
    ///
    /// # Errors
    /// The sanitized summary is empty, has more than [`MAX_SUMMARY_LINES`] lines, or has a line
    /// longer than [`MAX_SUMMARY_LINE_CHARS`].
    pub fn set(
        &mut self,
        group: &str,
        raw_summary: &str,
        updated_at_ms: u64,
        control_plane: Option<SessionEndpoint>,
    ) -> Result<&GroupSummary, GroupSummaryError> {
        let clean = Self::sanitize_summary(raw_summary);
        if clean.is_empty() {
            return Err(GroupSummaryError::EmptySummary);
        }
        let lines: Vec<&str> = clean.lines().collect();
        if lines.len() > MAX_SUMMARY_LINES {
            return Err(GroupSummaryError::TooManyLines {
                lines: lines.len(),
                max: MAX_SUMMARY_LINES,
            });
        }
        for (idx, line) in lines.iter().enumerate() {
            let len = line.chars().count();
            if len > MAX_SUMMARY_LINE_CHARS {
                return Err(GroupSummaryError::LineTooLong {
                    line: idx + 1,
                    len,
                    max: MAX_SUMMARY_LINE_CHARS,
                });
            }
        }
        if let Some(existing_key) = self
            .entries
            .keys()
            .find(|k| k.eq_ignore_ascii_case(group))
            .cloned()
        {
            self.entries.remove(&existing_key);
        }
        let record = GroupSummary {
            group: group.to_string(),
            summary: clean,
            updated_at_ms,
            control_plane,
        };
        let key = record.group.clone();
        self.entries.insert(key.clone(), record);
        Ok(&self.entries[&key])
    }

    /// Removes the summary for `group` from memory, returning whether one existed.
    pub fn remove_in_memory(&mut self, group: &str) -> bool {
        let Some(existing_key) = self
            .entries
            .keys()
            .find(|k| k.eq_ignore_ascii_case(group))
            .cloned()
        else {
            return false;
        };
        self.entries.remove(&existing_key).is_some()
    }

    /// Writes the summary for `group` atomically to disk (a no-op for an in-memory store).
    ///
    /// # Errors
    /// The file could not be serialized or written; any previous file is left intact.
    pub fn save_group(&self, group: &str) -> Result<(), GroupSummaryFileError> {
        let Some(dir) = self.persist_dir.as_deref() else {
            return Ok(());
        };
        let Some(entry) = self.get(group) else {
            return Ok(());
        };
        let file = PersistedSummaryFile {
            version: FILE_VERSION,
            group: entry.group.clone(),
            summary: entry.summary.clone(),
            updated_at_ms: entry.updated_at_ms,
            control_plane: entry.control_plane.clone(),
        };
        let json = serde_json::to_string_pretty(&file).map_err(GroupSummaryFileError::Serialize)?;
        let path = summary_file_path(dir, &entry.group);
        write_atomic(&path, json.as_bytes())
    }

    /// Removes the summary for `group` from memory and deletes its on-disk file if present.
    ///
    /// # Errors
    /// Removing the file failed for a reason other than not existing.
    pub fn remove_group(&mut self, group: &str) -> Result<bool, GroupSummaryFileError> {
        let removed_mem = self.remove_in_memory(group);
        let Some(dir) = self.persist_dir.as_deref() else {
            return Ok(removed_mem);
        };
        let removed_disk = delete_group_file(dir, group)?;
        Ok(removed_mem || removed_disk)
    }
}

/// Deletes the persisted summary file for `group` under `dir`, returning whether a file was
/// removed. Ignores missing files.
pub fn delete_group_file(dir: &Path, group: &str) -> Result<bool, GroupSummaryFileError> {
    let path = summary_file_path(dir, group);
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(GroupSummaryFileError::Remove { path, source }),
    }
}

/// Collision-free, human-readable filename for `group` (case-insensitive on ASCII).
fn summary_file_path(dir: &Path, group: &str) -> PathBuf {
    let lower = group.to_ascii_lowercase();
    let slug: String = lower
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(24)
        .collect();
    let slug = slug.trim_matches('-');
    let prefix = if slug.is_empty() { "group" } else { slug };
    let hash = fnv1a64(lower.as_bytes());
    dir.join(format!("{prefix}-{hash:016x}.json"))
}

/// 64-bit FNV-1a hash (stable across Rust versions and platforms).
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn read_summary_file(path: &Path) -> Result<Option<GroupSummary>, GroupSummaryFileError> {
    let raw = fs::read_to_string(path).map_err(|source| GroupSummaryFileError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let parsed: PersistedSummaryFile =
        serde_json::from_str(&raw).map_err(|source| GroupSummaryFileError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
    let group = crate::tab_groups::TabGroupStore::sanitize_name(&parsed.group);
    let summary = GroupSummaryStore::sanitize_summary(&parsed.summary)
        .lines()
        .take(MAX_SUMMARY_LINES)
        .map(|line| {
            line.chars()
                .take(MAX_SUMMARY_LINE_CHARS)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    if group.is_empty() || summary.is_empty() {
        return Ok(None);
    }
    Ok(Some(GroupSummary {
        group,
        summary,
        updated_at_ms: parsed.updated_at_ms,
        control_plane: parsed.control_plane,
    }))
}

/// Writes `bytes` to a temporary file next to `path`, then renames it over `path`.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), GroupSummaryFileError> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        fs::create_dir_all(parent).map_err(|source| GroupSummaryFileError::CreateDir {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".summary.{}.{seq}.tmp", std::process::id());
    let tmp_path = parent.map_or_else(|| PathBuf::from(&tmp_name), |p| p.join(&tmp_name));
    fs::write(&tmp_path, bytes).map_err(|source| GroupSummaryFileError::WriteTemp {
        path: tmp_path.clone(),
        source,
    })?;

    if let Err(source) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(GroupSummaryFileError::Replace {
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

    fn cp() -> SessionEndpoint {
        SessionEndpoint {
            agent_id: "claude-code".into(),
            session_id: "cp-123".into(),
        }
    }

    fn persisted_store() -> (TempDir, PathBuf, GroupSummaryStore) {
        let dir = tempdir().unwrap();
        let summaries_dir = dir.path().join("summaries");
        let (store, warnings) = GroupSummaryStore::load_from_dir(summaries_dir.clone());
        assert!(warnings.is_empty());
        (dir, summaries_dir, store)
    }

    #[rstest]
    #[case::empty("")]
    #[case::whitespace("   \t\n  ")]
    #[case::controls("\x07\x1b")]
    fn set_rejects_empty_summaries(#[case] raw: &str) {
        let mut store = GroupSummaryStore::new_in_memory();
        let err = store.set("Backend", raw, 1_000, None).unwrap_err();
        assert!(matches!(err, GroupSummaryError::EmptySummary), "{err:?}");
    }

    #[test]
    fn set_rejects_line_over_limit() {
        let mut store = GroupSummaryStore::new_in_memory();
        let long = "a".repeat(MAX_SUMMARY_LINE_CHARS);
        let err = store.set("Backend", &long, 1_000, None).unwrap_err();
        assert!(
            matches!(
                err,
                GroupSummaryError::LineTooLong {
                    line: 1,
                    len,
                    max: MAX_SUMMARY_LINE_CHARS
                } if len == MAX_SUMMARY_LINE_CHARS + 2 // "• " prefix
            ),
            "{err:?}"
        );
    }

    #[test]
    fn set_rejects_too_many_lines() {
        let mut store = GroupSummaryStore::new_in_memory();
        let many = (0..=MAX_SUMMARY_LINES)
            .map(|i| format!("Action {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let err = store.set("Backend", &many, 1_000, None).unwrap_err();
        assert!(
            matches!(
                err,
                GroupSummaryError::TooManyLines {
                    lines,
                    max: MAX_SUMMARY_LINES
                } if lines == MAX_SUMMARY_LINES + 1
            ),
            "{err:?}"
        );
    }

    #[test]
    fn sanitize_formats_multiline_bullets() {
        let clean = GroupSummaryStore::sanitize_summary(
            "  - worker-a1: auth   refactor\r\n\n* worker-b2: tests\nIdle: worker-c3  ",
        );
        assert_eq!(
            clean,
            "• worker-a1: auth refactor\n• worker-b2: tests\n• Idle: worker-c3"
        );
    }

    #[test]
    fn build_bullet_summary_puts_actions_first_and_idle_last() {
        let built = GroupSummaryStore::build_bullet_summary(
            &[
                "worker-a1: implementing auth".into(),
                "- worker-b2: running tests".into(),
            ],
            Some("worker-c3"),
        );
        assert_eq!(
            built,
            "• worker-a1: implementing auth\n• worker-b2: running tests\n• Idle: worker-c3"
        );

        let idle_only = GroupSummaryStore::build_bullet_summary(&[], Some("worker-a1, worker-b2"));
        assert_eq!(idle_only, "• Idle: worker-a1, worker-b2");
    }

    #[test]
    fn summary_round_trips_through_disk() {
        let (_dir, summaries_dir, mut store) = persisted_store();
        store
            .set(
                "Backend",
                "worker-a1: auth refactor active\nIdle: worker-b2",
                1_700_000_000_000,
                Some(cp()),
            )
            .unwrap();
        store.save_group("Backend").unwrap();

        let (reloaded, warnings) = GroupSummaryStore::load_from_dir(summaries_dir);
        assert!(warnings.is_empty(), "{warnings:?}");
        let entry = reloaded.get("backend").expect("case-insensitive lookup");
        assert_eq!(entry.group, "Backend");
        assert_eq!(
            entry.summary,
            "• worker-a1: auth refactor active\n• Idle: worker-b2"
        );
        assert_eq!(
            entry.lines(),
            vec!["• worker-a1: auth refactor active", "• Idle: worker-b2"]
        );
        assert_eq!(entry.updated_at_ms, 1_700_000_000_000);
        assert_eq!(entry.control_plane, Some(cp()));
    }

    #[test]
    fn remove_group_deletes_disk_file() {
        let (_dir, summaries_dir, mut store) = persisted_store();
        store.set("Backend", "Idle: none", 1_000, None).unwrap();
        store.save_group("Backend").unwrap();
        assert!(store.remove_group("backend").unwrap());
        assert!(store.get("Backend").is_none());

        let (reloaded, warnings) = GroupSummaryStore::load_from_dir(summaries_dir);
        assert!(warnings.is_empty());
        assert!(reloaded.get("Backend").is_none());
    }

    #[test]
    fn distinct_punctuation_groups_do_not_collide_on_disk() {
        let (_dir, summaries_dir, mut store) = persisted_store();
        store.set("a/b", "First", 1_000, None).unwrap();
        store.save_group("a/b").unwrap();
        store.set("a_b", "Second", 2_000, None).unwrap();
        store.save_group("a_b").unwrap();

        let (reloaded, warnings) = GroupSummaryStore::load_from_dir(summaries_dir);
        assert!(warnings.is_empty());
        assert_eq!(reloaded.get("a/b").unwrap().summary, "• First");
        assert_eq!(reloaded.get("a_b").unwrap().summary, "• Second");
    }

    #[test]
    fn corrupt_file_produces_warning_without_dropping_valid_entries() {
        let (_dir, summaries_dir, mut store) = persisted_store();
        store.set("Backend", "All green", 1_000, None).unwrap();
        store.save_group("Backend").unwrap();
        fs::write(summaries_dir.join("broken.json"), "{not json").unwrap();

        let (reloaded, warnings) = GroupSummaryStore::load_from_dir(summaries_dir);
        assert_eq!(warnings.len(), 1);
        assert!(matches!(warnings[0], GroupSummaryFileError::Parse { .. }));
        assert_eq!(reloaded.get("Backend").unwrap().summary, "• All green");
    }
}
