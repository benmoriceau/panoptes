//! Persistent cross-session peer link store (`<config_dir>/panoptes/links.json`).
//!
//! Whenever a message is successfully delivered through `panoptes` with a known sender
//! endpoint (`panoptes send --from ...` / `agent.send_message` with `from`), the engine records
//! the directed message here so links across all providers (Claude Code ↔ Antigravity ↔ plugins)
//! survive individual CLI invocations and appear live on every dashboard tick.
//!
//! Writes are atomic (temp file + `sync_all` + `rename`) and guarded on Unix by an exclusive
//! `flock` on `<path>.lock` so concurrent `panoptes send` processes never lose updates.

use panoptes_dash_protocol::{LinkDirection, SessionEndpoint, SessionLink};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;
use thiserror::Error;

const LINKS_FILENAME: &str = "links.json";
const STORE_VERSION: u32 = 1;

/// Maximum unordered session pairs retained in `links.json`.
pub const MAX_STORED_PAIRS: usize = 2000;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// On-disk metadata stamp used to skip re-reading unchanged `links.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    /// File length in bytes.
    pub len: u64,
    /// Last modification time in milliseconds since the Unix epoch.
    pub mtime_ms: u64,
}

impl FileStamp {
    /// Reads the current stamp of `path`, or `None` if it cannot be stated.
    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| u64::try_from(d.as_millis()).ok())
            .unwrap_or(0);
        Some(Self {
            len: meta.len(),
            mtime_ms,
        })
    }
}

/// Errors returned by [`PeerLinkStore`].
#[derive(Debug, Error)]
pub enum PeerLinkStoreError {
    /// Reading, locking, or writing `links.json` failed.
    #[error("cannot access peer links at {path}: {source}")]
    Io {
        /// Path that failed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// Parsing `links.json` failed.
    #[error("invalid peer links file {path}: {source}")]
    Parse {
        /// Path that failed.
        path: PathBuf,
        /// Underlying JSON error.
        #[source]
        source: serde_json::Error,
    },
}

/// Directed message counts and latest activity between an ordered pair of endpoints
/// (`low <= high`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredPair {
    low: SessionEndpoint,
    high: SessionEndpoint,
    low_to_high: usize,
    high_to_low: usize,
    last_activity_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_message_summary: Option<String>,
}

impl StoredPair {
    fn into_link(self) -> SessionLink {
        let (source, target, direction) = match (self.low_to_high > 0, self.high_to_low > 0) {
            (true, true) => (self.low, self.high, LinkDirection::Bidirectional),
            (true, false) => (self.low, self.high, LinkDirection::SourceToTarget),
            _ => (self.high, self.low, LinkDirection::SourceToTarget),
        };
        SessionLink {
            source,
            target,
            direction,
            message_count: self.low_to_high.saturating_add(self.high_to_low),
            last_message_summary: self.last_message_summary,
            last_activity_ms: self.last_activity_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PersistedLinks {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    pairs: Vec<StoredPair>,
}

fn default_version() -> u32 {
    STORE_VERSION
}

/// Persisted cross-session peer communication graph, keyed by canonical unordered pair.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeerLinkStore {
    pairs: BTreeMap<(SessionEndpoint, SessionEndpoint), StoredPair>,
    persist_path: Option<PathBuf>,
}

impl PeerLinkStore {
    /// Default path: `<config_dir>/panoptes/links.json`.
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|dir| dir.join("panoptes").join(LINKS_FILENAME))
    }

    /// Creates an empty store backed by `path` (or in-memory when `None`).
    pub fn new(persist_path: Option<PathBuf>) -> Self {
        Self {
            pairs: BTreeMap::new(),
            persist_path,
        }
    }

    /// Loads persisted links from `path`. A missing file returns an empty store.
    pub fn load_from_path(path: PathBuf) -> Result<Self, PeerLinkStoreError> {
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::new(Some(path)));
            }
            Err(source) => return Err(PeerLinkStoreError::Io { path, source }),
        };
        let parsed: PersistedLinks =
            serde_json::from_str(&raw).map_err(|source| PeerLinkStoreError::Parse {
                path: path.clone(),
                source,
            })?;
        let mut pairs = BTreeMap::new();
        for pair in parsed.pairs {
            if pair.low == pair.high {
                continue;
            }
            let normalized = if pair.low <= pair.high {
                pair
            } else {
                StoredPair {
                    low: pair.high,
                    high: pair.low,
                    low_to_high: pair.high_to_low,
                    high_to_low: pair.low_to_high,
                    last_activity_ms: pair.last_activity_ms,
                    last_message_summary: pair.last_message_summary,
                }
            };
            let key = (normalized.low.clone(), normalized.high.clone());
            pairs.insert(key, normalized);
        }
        Ok(Self {
            pairs,
            persist_path: Some(path),
        })
    }

    /// Records one confirmed directed message from `source` to `target`.
    ///
    /// Returns `false` and makes no change when `source == target`. Enforces
    /// [`MAX_STORED_PAIRS`] by evicting the least recently active pairs.
    pub fn record_message(
        &mut self,
        source: &SessionEndpoint,
        target: &SessionEndpoint,
        summary: Option<String>,
        timestamp_ms: u64,
    ) -> bool {
        if source == target {
            return false;
        }
        let low_to_high = source < target;
        let (low, high) = if low_to_high {
            (source.clone(), target.clone())
        } else {
            (target.clone(), source.clone())
        };
        let key = (low.clone(), high.clone());
        let entry = self.pairs.entry(key).or_insert_with(|| StoredPair {
            low,
            high,
            low_to_high: 0,
            high_to_low: 0,
            last_activity_ms: 0,
            last_message_summary: None,
        });
        if low_to_high {
            entry.low_to_high = entry.low_to_high.saturating_add(1);
        } else {
            entry.high_to_low = entry.high_to_low.saturating_add(1);
        }
        if timestamp_ms >= entry.last_activity_ms {
            entry.last_activity_ms = timestamp_ms;
            if summary.is_some() {
                entry.last_message_summary = summary;
            }
        } else if entry.last_message_summary.is_none() {
            entry.last_message_summary = summary;
        }
        self.prune_if_needed();
        true
    }

    fn prune_if_needed(&mut self) {
        if self.pairs.len() <= MAX_STORED_PAIRS {
            return;
        }
        let mut by_age: Vec<(u64, (SessionEndpoint, SessionEndpoint))> = self
            .pairs
            .iter()
            .map(|(key, pair)| (pair.last_activity_ms, key.clone()))
            .collect();
        by_age.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let drop_count = self.pairs.len() - MAX_STORED_PAIRS;
        for (_, key) in by_age.into_iter().take(drop_count) {
            self.pairs.remove(&key);
        }
    }

    /// Converts all stored pairs into canonical [`SessionLink`]s sorted by most recent
    /// activity first.
    pub fn to_links(&self) -> Vec<SessionLink> {
        let mut links: Vec<SessionLink> = self
            .pairs
            .values()
            .cloned()
            .map(StoredPair::into_link)
            .collect();
        links.sort_by(|a, b| {
            b.last_activity_ms
                .cmp(&a.last_activity_ms)
                .then_with(|| a.source.cmp(&b.source))
                .then_with(|| a.target.cmp(&b.target))
        });
        links
    }

    /// Saves atomically via a unique temp file in the same directory, `sync_all`, and rename.
    pub fn save(&self) -> Result<(), PeerLinkStoreError> {
        let Some(path) = &self.persist_path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| PeerLinkStoreError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let payload = PersistedLinks {
            version: STORE_VERSION,
            pairs: self.pairs.values().cloned().collect(),
        };
        let mut bytes = serde_json::to_vec_pretty(&payload)
            .expect("PersistedLinks contains only JSON-serializable values");
        bytes.push(b'\n');

        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("json.tmp.{}.{seq}", std::process::id()));
        let mut file = fs::File::create(&tmp).map_err(|source| PeerLinkStoreError::Io {
            path: tmp.clone(),
            source,
        })?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|source| PeerLinkStoreError::Io {
                path: tmp.clone(),
                source,
            })?;
        drop(file);
        if let Err(source) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(PeerLinkStoreError::Io {
                path: path.clone(),
                source,
            });
        }
        Ok(())
    }

    /// Acquires an exclusive advisory lock (on Unix), loads `path` (recovering with a warning
    /// if corrupt), records the message, and saves atomically.
    pub fn record_message_at(
        path: &Path,
        source: &SessionEndpoint,
        target: &SessionEndpoint,
        summary: Option<String>,
        timestamp_ms: u64,
    ) -> Result<(), PeerLinkStoreError> {
        if source == target {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| PeerLinkStoreError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let _lock = acquire_lock(path)?;
        let mut store = match Self::load_from_path(path.to_path_buf()) {
            Ok(store) => store,
            Err(PeerLinkStoreError::Parse { path: bad, source }) => {
                tracing::warn!(path = %bad.display(), %source, "resetting corrupt peer links file");
                Self::new(Some(bad))
            }
            Err(err) => return Err(err),
        };
        if store.record_message(source, target, summary, timestamp_ms) {
            store.save()?;
        }
        Ok(())
    }
}

/// Reloads `path` when its [`FileStamp`] changed since `last_stamp`.
///
/// Returns `Some(links)` when `path` was reloaded (or disappeared, returning `Some(vec![])`),
/// and `None` when unchanged or unreadable (leaving `last_stamp` intact for retry).
pub fn reload_if_changed(
    path: &Path,
    last_stamp: &mut Option<FileStamp>,
) -> Option<Vec<SessionLink>> {
    let stamp = FileStamp::of(path);
    if stamp == *last_stamp {
        return None;
    }
    let Some(current) = stamp else {
        *last_stamp = None;
        return Some(Vec::new());
    };
    match PeerLinkStore::load_from_path(path.to_path_buf()) {
        Ok(store) => {
            *last_stamp = Some(current);
            Some(store.to_links())
        }
        Err(err) => {
            tracing::warn!(%err, "failed to reload peer links store");
            None
        }
    }
}

#[cfg(unix)]
struct LockGuard(fs::File);

#[cfg(unix)]
impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = rustix::fs::flock(&self.0, rustix::fs::FlockOperation::Unlock);
    }
}

#[cfg(unix)]
fn acquire_lock(path: &Path) -> Result<LockGuard, PeerLinkStoreError> {
    let lock_path = path.with_extension("json.lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|source| PeerLinkStoreError::Io {
            path: lock_path.clone(),
            source,
        })?;
    rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive).map_err(|err| {
        PeerLinkStoreError::Io {
            path: lock_path,
            source: std::io::Error::from_raw_os_error(err.raw_os_error()),
        }
    })?;
    Ok(LockGuard(file))
}

#[cfg(not(unix))]
fn acquire_lock(_path: &Path) -> Result<(), PeerLinkStoreError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::endpoint;
    use tempfile::TempDir;

    #[test]
    fn round_trips_and_upgrades_to_bidirectional_cross_agent_link() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("links.json");
        let a = endpoint("claude-code", "s-a");
        let b = endpoint("antigravity", "s-b");

        let mut store = PeerLinkStore::load_from_path(path.clone()).unwrap();
        assert!(!store.record_message(&a, &a, Some("self".into()), 10));
        assert!(store.record_message(&a, &b, Some("First".into()), 100));
        store.save().unwrap();

        let one_way = PeerLinkStore::load_from_path(path.clone())
            .unwrap()
            .to_links();
        assert_eq!(one_way.len(), 1);
        assert_eq!(one_way[0].direction, LinkDirection::SourceToTarget);
        assert_eq!(one_way[0].source, a);
        assert_eq!(one_way[0].target, b);
        assert_eq!(one_way[0].message_count, 1);
        assert_eq!(one_way[0].last_message_summary.as_deref(), Some("First"));

        PeerLinkStore::record_message_at(&path, &b, &a, Some("Reply".into()), 200).unwrap();
        let bi = PeerLinkStore::load_from_path(path).unwrap().to_links();
        assert_eq!(bi.len(), 1);
        assert_eq!(bi[0].direction, LinkDirection::Bidirectional);
        assert_eq!(bi[0].message_count, 2);
        assert_eq!(bi[0].last_activity_ms, 200);
        assert_eq!(bi[0].last_message_summary.as_deref(), Some("Reply"));
    }

    #[test]
    fn older_message_does_not_override_newer_summary() {
        let mut store = PeerLinkStore::new(None);
        let a = endpoint("ag", "a");
        let b = endpoint("ag", "b");
        store.record_message(&a, &b, Some("New".into()), 200);
        store.record_message(&b, &a, Some("Old".into()), 100);
        let links = store.to_links();
        assert_eq!(links[0].last_activity_ms, 200);
        assert_eq!(links[0].last_message_summary.as_deref(), Some("New"));
        assert_eq!(links[0].message_count, 2);
    }

    #[test]
    fn recovers_from_corrupt_json_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("links.json");
        fs::write(&path, "{not valid json").unwrap();

        let a = endpoint("ag", "a");
        let b = endpoint("ag", "b");
        PeerLinkStore::record_message_at(&path, &a, &b, Some("Recovered".into()), 50).unwrap();
        let links = PeerLinkStore::load_from_path(path).unwrap().to_links();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].last_message_summary.as_deref(), Some("Recovered"));
    }

    #[test]
    fn prunes_oldest_pairs_beyond_limit() {
        let mut store = PeerLinkStore::new(None);
        let origin = endpoint("ag", "origin");
        for i in 0..(MAX_STORED_PAIRS + 25) {
            let peer = endpoint("ag", &format!("peer-{i:04}"));
            store.record_message(&origin, &peer, None, i as u64);
        }
        assert_eq!(store.pairs.len(), MAX_STORED_PAIRS);
        let links = store.to_links();
        assert_eq!(links.last().unwrap().last_activity_ms, 25);
    }

    #[test]
    fn reload_if_changed_tracks_creation_update_and_deletion() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("links.json");
        let mut stamp = None;
        assert_eq!(reload_if_changed(&path, &mut stamp), None);

        let a = endpoint("claude-code", "a");
        let b = endpoint("antigravity", "b");
        PeerLinkStore::record_message_at(&path, &a, &b, Some("hi".into()), 10).unwrap();
        let loaded = reload_if_changed(&path, &mut stamp).expect("should load new file");
        assert_eq!(loaded.len(), 1);
        assert_eq!(reload_if_changed(&path, &mut stamp), None);

        fs::remove_file(&path).unwrap();
        let cleared = reload_if_changed(&path, &mut stamp).expect("should clear after delete");
        assert!(cleared.is_empty());
        assert_eq!(stamp, None);
    }

    #[test]
    fn concurrent_record_message_at_preserves_every_update() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("links.json");
        let a = endpoint("claude-code", "a");
        let b = endpoint("antigravity", "b");
        let workers = 8usize;
        let per_worker = 5usize;

        std::thread::scope(|scope| {
            for w in 0..workers {
                let path = &path;
                let a = &a;
                let b = &b;
                scope.spawn(move || {
                    for i in 0..per_worker {
                        let ts = (w * per_worker + i + 1) as u64;
                        let (src, dst) = if i % 2 == 0 { (a, b) } else { (b, a) };
                        PeerLinkStore::record_message_at(
                            path,
                            src,
                            dst,
                            Some(format!("msg-{ts}")),
                            ts,
                        )
                        .unwrap();
                    }
                });
            }
        });

        let links = PeerLinkStore::load_from_path(path).unwrap().to_links();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].message_count, workers * per_worker);
        assert_eq!(links[0].direction, LinkDirection::Bidirectional);
    }

    #[test]
    fn load_normalizes_reversed_pairs_drops_self_loops_and_reports_errors() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("links.json");
        let a = endpoint("ag", "a");
        let b = endpoint("ag", "b");

        let payload = serde_json::json!({
            "version": 1,
            "pairs": [
                {
                    "low": a,
                    "high": a,
                    "low_to_high": 3,
                    "high_to_low": 0,
                    "last_activity_ms": 10
                },
                {
                    "low": b,
                    "high": a,
                    "low_to_high": 2,
                    "high_to_low": 0,
                    "last_activity_ms": 50,
                    "last_message_summary": "from b"
                }
            ]
        });
        fs::write(&path, serde_json::to_string(&payload).unwrap()).unwrap();

        let store = PeerLinkStore::load_from_path(path.clone()).unwrap();
        let links = store.to_links();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].source, b);
        assert_eq!(links[0].target, a);
        assert_eq!(links[0].direction, LinkDirection::SourceToTarget);
        assert_eq!(links[0].message_count, 2);

        // In-memory save is a no-op.
        assert!(PeerLinkStore::new(None).save().is_ok());

        // Reading a directory yields Io error; corrupt JSON yields Parse error.
        assert!(matches!(
            PeerLinkStore::load_from_path(dir.path().to_path_buf()),
            Err(PeerLinkStoreError::Io { .. })
        ));
        let corrupt = dir.path().join("corrupt.json");
        fs::write(&corrupt, "not-json").unwrap();
        assert!(matches!(
            PeerLinkStore::load_from_path(corrupt.clone()),
            Err(PeerLinkStoreError::Parse { .. })
        ));

        // reload_if_changed leaves stamp unchanged on corrupt JSON.
        let mut stamp = None;
        assert_eq!(reload_if_changed(&corrupt, &mut stamp), None);
        assert_eq!(stamp, None);

        // Self-loop record_message_at creates no file.
        let untouched = dir.path().join("untouched.json");
        PeerLinkStore::record_message_at(&untouched, &a, &a, None, 1).unwrap();
        assert!(!untouched.exists());

        // Saving under a regular file path fails with Io error.
        let blocker = dir.path().join("file");
        fs::write(&blocker, "x").unwrap();
        let blocked_store = PeerLinkStore::new(Some(blocker.join("links.json")));
        assert!(matches!(
            blocked_store.save(),
            Err(PeerLinkStoreError::Io { .. })
        ));
    }

    #[test]
    fn to_links_sorts_by_activity_descending() {
        let mut store = PeerLinkStore::new(None);
        let a = endpoint("ag", "a");
        let b = endpoint("ag", "b");
        let c = endpoint("ag", "c");
        store.record_message(&b, &a, Some("older".into()), 10);
        store.record_message(&c, &a, Some("newer".into()), 99);
        let links = store.to_links();
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].source, c);
        assert_eq!(links[0].last_activity_ms, 99);
        assert_eq!(links[1].source, b);
        assert_eq!(links[1].last_activity_ms, 10);
    }

    #[test]
    fn default_path_ends_with_panoptes_links_json() {
        if let Some(path) = PeerLinkStore::default_path() {
            assert!(path.ends_with("panoptes/links.json"));
        }
    }
}
