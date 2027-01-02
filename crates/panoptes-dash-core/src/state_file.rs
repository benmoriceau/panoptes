//! The small JSON state files panoptes keeps in its config directory: reading them, replacing
//! them atomically, and never destroying one that could not be loaded.
//!
//! A store loads its [`StateFile`], changes the data in memory and saves all of it back.
//! Saving over a file that failed to load would therefore wipe what the user had in it, so a
//! [`StateFile`] remembers how loading went:
//!
//! - content it cannot use (invalid JSON, or a format from a newer panoptes) is moved aside by
//!   the next save to `<file>.corrupt-<unix ms>`, never over an earlier backup, and the save is
//!   refused if that fails;
//! - a file it cannot read (e.g. permission denied) is never saved over.
//!
//! Another process can save between the two. A store that must not undo that takes
//! [`StateFile::lock_exclusive`], reads the file again and saves both changes.
//!
//! Loading changes nothing on disk. Commands that only read a store leave a damaged file where
//! the user can repair it, and any number of processes can load it at the same time.

use crate::clock::now_ms;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::UNIX_EPOCH;
use thiserror::Error;

/// Keeps the names of temporary files written by one process apart.
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Why the content of a state file cannot be used.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ContentError {
    /// It is not valid JSON for the format.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// A newer panoptes wrote it.
    #[error("its format version is {found}, and this panoptes reads up to {supported}")]
    NewerVersion {
        /// The version in the file.
        found: u32,
        /// The latest version the store reads.
        supported: u32,
    },
}

/// Why a state file could not be loaded or saved. A refused or failed save never loses what
/// was in the file.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum StateFileError {
    /// The file exists but could not be read. Saving is refused from now on.
    #[error("cannot read {}: {source}; changes to it will not be saved", path.display())]
    Read {
        /// The state file.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// The file was read, but its content cannot be used.
    #[error(
        "{} was not loaded; the next save first moves it to {} ({problem})",
        display_name(path),
        backup.display()
    )]
    Damaged {
        /// The state file.
        path: PathBuf,
        /// Where the next save moves it.
        backup: PathBuf,
        /// What is wrong with the content.
        #[source]
        problem: ContentError,
    },
    /// Saving was refused: the file could not be read when it was loaded.
    #[error("{} could not be read, so saving would lose what is in it", path.display())]
    NeverRead {
        /// The state file.
        path: PathBuf,
    },
    /// Saving was refused: the damaged file could not be moved aside.
    #[error("cannot move the damaged {} to {}: {source}", path.display(), backup.display())]
    Backup {
        /// The state file.
        path: PathBuf,
        /// Where it was to be moved.
        backup: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// The lock that keeps other processes from saving could not be taken.
    #[error("cannot lock {}: {source}", path.display())]
    Lock {
        /// The lock file.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// The data could not be encoded as JSON.
    #[error("cannot encode {}: {source}", path.display())]
    Encode {
        /// The state file.
        path: PathBuf,
        /// The underlying JSON error.
        source: serde_json::Error,
    },
    /// The file's directory could not be created.
    #[error("cannot create {}: {source}", path.display())]
    CreateDir {
        /// The directory.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// The new content could not be written to a temporary file.
    #[error("cannot write {}: {source}", path.display())]
    WriteTemp {
        /// The temporary file, next to the state file.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// The temporary file could not be moved over the state file.
    #[error("cannot replace {}: {source}", path.display())]
    Replace {
        /// The state file.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
}

/// One JSON state file. Clones share what is known about it, so a store can be cloned for a
/// background save.
#[derive(Debug, Clone)]
pub struct StateFile(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    path: PathBuf,
    /// Held while loading and saving, so clones take turns.
    on_save: Mutex<OnSave>,
}

/// What a save does with the content already in the file.
#[derive(Debug, Clone, Copy)]
enum OnSave {
    /// Replaces it: it was loaded, or written, through this [`StateFile`].
    Replace,
    /// Moves it aside first; `stamp_ms` goes into the backup's name.
    MoveAside { stamp_ms: u64 },
    /// Refuses to touch it.
    Refuse,
}

/// Two handles are equal when they name the same path.
impl PartialEq for StateFile {
    fn eq(&self, other: &Self) -> bool {
        self.path() == other.path()
    }
}

impl Eq for StateFile {}

impl StateFile {
    /// The state file at `path`. Until [`Self::load`] is called, saving replaces any file there.
    pub fn new(path: PathBuf) -> Self {
        Self(Arc::new(Inner {
            path,
            on_save: Mutex::new(OnSave::Replace),
        }))
    }

    /// Where the file is.
    pub fn path(&self) -> &Path {
        &self.0.path
    }

    /// Reads and decodes the file, which must be a JSON object. Its `version` field, if any,
    /// may be at most `supported_version`. Returns `Ok(None)` if the file does not exist.
    ///
    /// # Errors
    /// - [`StateFileError::Damaged`]: the content cannot be used; the next [`Self::save`] moves
    ///   it aside first.
    /// - [`StateFileError::Read`]: the file could not be read; [`Self::save`] is refused.
    pub fn load<T: DeserializeOwned>(
        &self,
        supported_version: u32,
    ) -> Result<Option<T>, StateFileError> {
        let path = self.path();
        let mut on_save = self.lock();
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                *on_save = OnSave::Replace;
                return Ok(None);
            }
            Err(source) => {
                *on_save = OnSave::Refuse;
                return Err(StateFileError::Read {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        match decode(&bytes, supported_version) {
            Ok(data) => {
                *on_save = OnSave::Replace;
                Ok(Some(data))
            }
            Err(problem) => {
                // Not the current time, so that every process names the same backup.
                let stamp_ms = fs::metadata(path)
                    .ok()
                    .and_then(|meta| modified_ms(&meta))
                    .unwrap_or_else(now_ms);
                *on_save = OnSave::MoveAside { stamp_ms };
                Err(StateFileError::Damaged {
                    path: path.to_path_buf(),
                    backup: first_free_backup(path, stamp_ms),
                    problem,
                })
            }
        }
    }

    /// Replaces the file with `data` as JSON: writes a temporary file next to it, flushes that
    /// to disk and renames it over the file, creating the directory if needed. A file that
    /// [`Self::load`] found damaged is moved aside first.
    ///
    /// # Errors
    /// The save was refused to protect the file ([`StateFileError::NeverRead`],
    /// [`StateFileError::Backup`]), or a step failed. What was in the file is kept.
    pub fn save<T: Serialize>(&self, data: &T) -> Result<(), StateFileError> {
        let path = self.path();
        let mut on_save = self.lock();
        if matches!(*on_save, OnSave::Refuse) {
            return Err(StateFileError::NeverRead {
                path: path.to_path_buf(),
            });
        }
        let mut json =
            serde_json::to_vec_pretty(data).map_err(|source| StateFileError::Encode {
                path: path.to_path_buf(),
                source,
            })?;
        json.push(b'\n');

        let temp = write_temp(path, &json)?;
        let saved = replace(path, &temp, &mut on_save);
        if saved.is_err() {
            // Best effort: the failed save is the error worth reporting.
            let _ = fs::remove_file(&temp);
        }
        saved
    }

    /// Keeps every other process that calls this waiting until the result is dropped, so that a
    /// store can read the file, add its changes and save without losing what another one saves.
    /// It locks `<file>.lock`, as the file itself is replaced; only on Unix.
    ///
    /// # Errors
    /// The lock file or its directory could not be created, or locking failed.
    pub fn lock_exclusive(&self) -> Result<StateFileLock, StateFileError> {
        create_dir_of(self.path())?;
        StateFileLock::acquire(self.path())
    }

    fn lock(&self) -> MutexGuard<'_, OnSave> {
        self.0
            .on_save
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Held while one process changes a state file; see [`StateFile::lock_exclusive`].
#[derive(Debug)]
pub struct StateFileLock {
    /// Closing it ends the lock.
    #[cfg(unix)]
    _file: fs::File,
}

impl StateFileLock {
    #[cfg(unix)]
    fn acquire(path: &Path) -> Result<Self, StateFileError> {
        let mut name = OsString::from(path);
        name.push(".lock");
        let lock_path = PathBuf::from(name);
        let locked = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .and_then(|file| {
                rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive)?;
                Ok(file)
            });
        match locked {
            Ok(file) => Ok(Self { _file: file }),
            Err(source) => Err(StateFileError::Lock {
                path: lock_path,
                source,
            }),
        }
    }

    #[cfg(not(unix))]
    fn acquire(_path: &Path) -> Result<Self, StateFileError> {
        Ok(Self {})
    }
}

/// When `meta`'s file was last modified, in milliseconds since the Unix epoch.
pub(crate) fn modified_ms(meta: &Metadata) -> Option<u64> {
    let since_epoch = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since_epoch.as_millis()).ok()
}

fn decode<T: DeserializeOwned>(bytes: &[u8], supported_version: u32) -> Result<T, ContentError> {
    #[derive(Deserialize)]
    struct Header {
        #[serde(default)]
        version: u32,
    }

    // First, because the rest of a newer format may not decode, or may decode only in part.
    let Header { version } = serde_json::from_slice(bytes)?;
    if version > supported_version {
        return Err(ContentError::NewerVersion {
            found: version,
            supported: supported_version,
        });
    }
    Ok(serde_json::from_slice(bytes)?)
}

fn create_dir_of(path: &Path) -> Result<(), StateFileError> {
    let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) else {
        return Ok(());
    };
    fs::create_dir_all(dir).map_err(|source| StateFileError::CreateDir {
        path: dir.to_path_buf(),
        source,
    })
}

/// Writes `bytes` to a new temporary file next to `path`, flushed to disk so that a crash
/// after the rename cannot leave a truncated state file. Never follows or removes an existing
/// file or symlink at a candidate name.
fn write_temp(path: &Path, bytes: &[u8]) -> Result<PathBuf, StateFileError> {
    create_dir_of(path)?;
    let (temp, mut file) = loop {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = path.with_file_name(format!(".panoptes-{}-{seq}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(source) => {
                return Err(StateFileError::WriteTemp {
                    path: candidate,
                    source,
                });
            }
        }
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    match written {
        Ok(()) => Ok(temp),
        Err(source) => {
            let _ = fs::remove_file(&temp);
            Err(StateFileError::WriteTemp { path: temp, source })
        }
    }
}

/// Renames `temp` over `path`, moving aside what `on_save` says must be kept.
fn replace(path: &Path, temp: &Path, on_save: &mut OnSave) -> Result<(), StateFileError> {
    if let OnSave::MoveAside { stamp_ms } = *on_save {
        move_aside(path, stamp_ms)?;
        *on_save = OnSave::Replace;
    }
    fs::rename(temp, path).map_err(|source| StateFileError::Replace {
        path: path.to_path_buf(),
        source,
    })
}

/// Moves `path` to the first free backup name. A file that is already gone (another process
/// moved it) leaves nothing to keep.
fn move_aside(path: &Path, stamp_ms: u64) -> Result<(), StateFileError> {
    let backup = reserve_backup(path, stamp_ms)?;
    match fs::rename(path, &backup) {
        Ok(()) => {
            tracing::warn!(
                path = %path.display(),
                backup = %backup.display(),
                "moved a damaged state file aside"
            );
            Ok(())
        }
        Err(source) => {
            // The reserved name is still an empty file.
            let _ = fs::remove_file(&backup);
            if source.kind() == io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(StateFileError::Backup {
                    path: path.to_path_buf(),
                    backup,
                    source,
                })
            }
        }
    }
}

/// Creates the first free backup name as an empty file. The rename that follows then replaces
/// that file and never an earlier backup, even when several processes save at once.
fn reserve_backup(path: &Path, stamp_ms: u64) -> Result<PathBuf, StateFileError> {
    let mut attempt = 1;
    loop {
        let backup = backup_path(path, stamp_ms, attempt);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&backup)
        {
            Ok(_) => return Ok(backup),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
            Err(source) => {
                return Err(StateFileError::Backup {
                    path: path.to_path_buf(),
                    backup,
                    source,
                });
            }
        }
    }
}

/// The name [`reserve_backup`] would pick right now.
fn first_free_backup(path: &Path, stamp_ms: u64) -> PathBuf {
    let mut attempt = 1;
    loop {
        let backup = backup_path(path, stamp_ms, attempt);
        if fs::symlink_metadata(&backup).is_err() {
            return backup;
        }
        attempt += 1;
    }
}

/// `<path>.corrupt-<stamp_ms>`, with `-2`, `-3`, … appended from the second `attempt` on.
fn backup_path(path: &Path, stamp_ms: u64, attempt: u32) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(format!(".corrupt-{stamp_ms}"));
    if attempt > 1 {
        name.push(format!("-{attempt}"));
    }
    PathBuf::from(name)
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use tempfile::TempDir;

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    struct Names {
        #[serde(default)]
        version: u32,
        names: Vec<String>,
    }

    fn names(names: &[&str]) -> Names {
        Names {
            version: 1,
            names: names.iter().map(ToString::to_string).collect(),
        }
    }

    /// Loads `file` in format version 1.
    fn load(file: &StateFile) -> Result<Option<Names>, StateFileError> {
        file.load(1)
    }

    /// The names and contents of every file in `dir`, sorted by name.
    fn files_in(dir: &TempDir) -> Vec<(String, String)> {
        let mut files: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (display_name(&path), fs::read_to_string(&path).unwrap())
            })
            .collect();
        files.sort();
        files
    }

    /// The backup named by a [`StateFileError::Damaged`].
    fn announced_backup(err: &StateFileError) -> PathBuf {
        match err {
            StateFileError::Damaged { backup, .. } => {
                let text = err.to_string();
                assert!(text.contains(&backup.display().to_string()), "{text}");
                backup.clone()
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_missing_file_loads_as_none_and_is_created_with_its_directory() {
        let dir = TempDir::new().unwrap();
        let file = StateFile::new(dir.path().join("sub").join("state.json"));
        assert!(load(&file).unwrap().is_none());
        assert!(!file.path().parent().unwrap().exists());

        file.save(&names(&["a"])).unwrap();
        assert_eq!(load(&file).unwrap(), Some(names(&["a"])));
        let entries = fs::read_dir(file.path().parent().unwrap()).unwrap().count();
        assert_eq!(entries, 1, "no temporary file is left behind");
    }

    #[test]
    fn a_loaded_file_is_replaced_without_a_backup() {
        let dir = TempDir::new().unwrap();
        let file = StateFile::new(dir.path().join("state.json"));
        file.save(&names(&["a"])).unwrap();
        load(&file).unwrap();
        file.save(&names(&["b"])).unwrap();
        assert_eq!(files_in(&dir).len(), 1);
        assert_eq!(load(&file).unwrap(), Some(names(&["b"])));
    }

    #[rstest]
    #[case::trailing_comma(r#"{"names": ["a",]}"#, "at line 1 column 16")]
    #[case::missing_field("{}", "missing field `names`")]
    #[case::newer_version(
        r#"{"version": 2, "names": ["a"]}"#,
        "its format version is 2, and this panoptes reads up to 1"
    )]
    #[case::newer_version_that_does_not_decode(
        r#"{"version": 2, "names": {}}"#,
        "its format version is 2, and this panoptes reads up to 1"
    )]
    fn the_first_save_moves_a_damaged_file_to_the_announced_backup(
        #[case] damaged: &str,
        #[case] problem: &str,
    ) {
        let dir = TempDir::new().unwrap();
        let file = StateFile::new(dir.path().join("state.json"));
        fs::write(file.path(), damaged).unwrap();

        let err = load(&file).unwrap_err();
        assert!(err.to_string().contains(problem), "{err}");
        let backup = announced_backup(&err);
        assert_eq!(
            files_in(&dir),
            [("state.json".to_string(), damaged.to_string())]
        );

        // Later saves, from any clone, replace the file as usual.
        file.clone().save(&names(&["new"])).unwrap();
        file.save(&names(&["newer"])).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), damaged);
        assert_eq!(files_in(&dir).len(), 2);
        assert_eq!(load(&file).unwrap(), Some(names(&["newer"])));
    }

    #[test]
    fn every_damaged_file_gets_its_own_backup() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("state.json");
        let modified = UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_000_123);
        for damaged in ["{first", "{second", "{third"] {
            fs::write(&path, damaged).unwrap();
            // The same time stamp each time: the names must still differ.
            let handle = fs::File::options().write(true).open(&path).unwrap();
            handle.set_modified(modified).unwrap();
            let file = StateFile::new(path.clone());
            let backup = announced_backup(&load(&file).unwrap_err());
            file.save(&names(&[])).unwrap();
            assert_eq!(fs::read_to_string(backup).unwrap(), damaged);
        }

        let files = files_in(&dir);
        let backups: Vec<_> = files[1..]
            .iter()
            .map(|(name, content)| (name.as_str(), content.as_str()))
            .collect();
        assert_eq!(
            backups,
            [
                ("state.json.corrupt-1700000000123", "{first"),
                ("state.json.corrupt-1700000000123-2", "{second"),
                ("state.json.corrupt-1700000000123-3", "{third"),
            ]
        );
    }

    #[test]
    fn a_save_is_refused_when_the_damaged_file_cannot_be_moved_aside() {
        let dir = TempDir::new().unwrap();
        // The longest file name allowed, so a backup name does not fit.
        let file = StateFile::new(dir.path().join(format!("{}.json", "n".repeat(250))));
        fs::write(file.path(), "{damaged").unwrap();
        load(&file).unwrap_err();

        for _ in 0..2 {
            let err = file.save(&names(&["new"])).unwrap_err();
            assert!(matches!(err, StateFileError::Backup { .. }), "{err:?}");
        }
        assert_eq!(
            files_in(&dir),
            [(display_name(file.path()), "{damaged".to_string())]
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_file_is_left_untouched_and_saves_are_refused() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = TempDir::new().unwrap();
        let file = StateFile::new(dir.path().join("state.json"));
        fs::write(file.path(), r#"{"names": ["kept"]}"#).unwrap();
        let set_mode = |mode| fs::set_permissions(file.path(), fs::Permissions::from_mode(mode));
        set_mode(0o000).unwrap();
        if fs::read(file.path()).is_ok() {
            eprintln!("skipped: running as root, which can read every file");
            return;
        }

        let err = load(&file).unwrap_err();
        assert!(matches!(err, StateFileError::Read { .. }), "{err:?}");
        let err = file.save(&names(&["new"])).unwrap_err();
        assert!(matches!(err, StateFileError::NeverRead { .. }), "{err:?}");

        // Nor once it is readable: the caller still never saw what is in it.
        set_mode(0o600).unwrap();
        file.clone().save(&names(&["new"])).unwrap_err();
        assert_eq!(
            files_in(&dir),
            [(
                "state.json".to_string(),
                r#"{"names": ["kept"]}"#.to_string()
            )]
        );

        // Loading it again lifts the refusal.
        load(&file).unwrap();
        file.save(&names(&["new"])).unwrap();
    }

    #[test]
    fn a_failed_save_leaves_no_temporary_file() {
        let dir = TempDir::new().unwrap();
        let file = StateFile::new(dir.path().join("state.json"));
        fs::create_dir(file.path()).unwrap();
        let err = file.save(&names(&["a"])).unwrap_err();
        assert!(matches!(err, StateFileError::Replace { .. }), "{err:?}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn write_temp_skips_a_planted_symlink_without_touching_its_target() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new().unwrap();
        let victim = dir.path().join("victim.txt");
        fs::write(&victim, "untouched").unwrap();

        // Plant symlinks covering a window of upcoming temp names so even parallel tests
        // advancing TEMP_SEQ hit at least one planted symlink.
        let base = TEMP_SEQ.load(Ordering::Relaxed);
        let pid = std::process::id();
        let planted: Vec<_> = (base..base + 64)
            .map(|seq| {
                let link = dir.path().join(format!(".panoptes-{pid}-{seq}.tmp"));
                symlink(&victim, &link).unwrap();
                link
            })
            .collect();

        let file = StateFile::new(dir.path().join("state.json"));
        file.save(&names(&["saved"])).unwrap();

        assert_eq!(load(&file).unwrap(), Some(names(&["saved"])));
        assert_eq!(fs::read_to_string(&victim).unwrap(), "untouched");
        assert!(planted.iter().all(|p| fs::symlink_metadata(p).is_ok()));
    }

    #[test]
    fn stores_that_loaded_the_same_damaged_file_keep_it_exactly_once() {
        const STORES: usize = 8;
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("state.json");
        fs::write(&path, "{damaged").unwrap();

        // Each thread stands for a process: it has its own handle, and all of them have loaded
        // the file before any of them saves.
        let loaded = std::sync::Barrier::new(STORES);
        std::thread::scope(|scope| {
            for i in 0..STORES {
                let (path, loaded) = (path.clone(), &loaded);
                scope.spawn(move || {
                    let file = StateFile::new(path);
                    load(&file).unwrap_err();
                    loaded.wait();
                    file.save(&names(&[&format!("store-{i}")])).unwrap();
                });
            }
        });

        let files = files_in(&dir);
        let kept = files.iter().filter(|(_, text)| text == "{damaged").count();
        assert_eq!(kept, 1, "{files:?}");
        assert!(load(&StateFile::new(path)).unwrap().is_some());
        assert!(files.iter().all(|(name, _)| !name.ends_with(".tmp")));
    }

    #[cfg(unix)]
    #[test]
    fn an_exclusive_lock_makes_others_wait_until_it_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("state.json");
        let held = StateFile::new(path.clone()).lock_exclusive().unwrap();
        let (sender, locked) = std::sync::mpsc::channel();
        let other = std::thread::spawn(move || {
            let lock = StateFile::new(path).lock_exclusive();
            sender.send(lock.is_ok()).unwrap();
        });
        let waited = locked.recv_timeout(std::time::Duration::from_millis(50));
        assert!(waited.is_err());
        drop(held);
        assert!(locked.recv().unwrap());
        other.join().unwrap();
    }
}
