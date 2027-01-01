//! Shared building blocks for built-in coding-agent providers.
//!
//! Built-in adapters in `panoptes-dash-providers` share these primitives so every provider
//! follows the same incremental-transcript, text-cleaning, process-liveness, blocking-pool,
//! and mutex-poisoning rules without duplicating infrastructure.

pub mod jsonl;
pub mod process;
pub mod text;

use crate::adapter::{AdapterError, AdapterResult};
use crate::error::{SendError, StartSessionError};
use crate::terminal::{self, LaunchCommand, SanitizedMessage, VerifyTarget};
use panoptes_dash_protocol::SendMessageResult;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// Callback that delivers a sanitized message to a live session's terminal.
///
/// It calls the given [`VerifyTarget`] first, and again when it is this message's turn, and types
/// nothing if either refuses. A provider passes its send-time check there instead of running it
/// itself: other deliveries may come first, and leave the session waiting on a prompt.
///
/// Production providers use [`system_deliver`]; tests substitute an in-memory recorder.
pub type Deliver = Box<
    dyn Fn(&SanitizedMessage, VerifyTarget<'_>) -> Result<SendMessageResult, SendError>
        + Send
        + Sync,
>;

/// Default [`Deliver`] implementation backed by [`terminal::deliver_message`].
pub fn system_deliver() -> Deliver {
    Box::new(|message, verify| terminal::deliver_message(message.as_str(), verify))
}

/// Callback that launches a coding-agent command inside a new terminal tab, pane or window.
///
/// Production providers use [`system_launch`]; tests substitute an in-memory recorder.
pub type Launch = Box<dyn Fn(&LaunchCommand) -> Result<String, StartSessionError> + Send + Sync>;

/// Default [`Launch`] implementation backed by [`terminal::launch_in_terminal`].
pub fn system_launch() -> Launch {
    Box::new(terminal::launch_in_terminal)
}

/// Callback that checks, without side effects, whether a [`Launch`] of a command would be refused.
///
/// A provider calls it before stopping a session it is about to relaunch. Production providers
/// use [`system_check_launch`]; tests substitute a fixed answer.
pub type CheckLaunch = Box<dyn Fn(&LaunchCommand) -> Result<(), StartSessionError> + Send + Sync>;

/// Default [`CheckLaunch`] implementation backed by [`terminal::check_launch_in_terminal`].
pub fn system_check_launch() -> CheckLaunch {
    Box::new(terminal::check_launch_in_terminal)
}

/// Callback that sends `SIGTERM` to a verified process PID and waits briefly for it to exit.
///
/// Production providers use [`system_terminate`]; tests substitute an in-memory recorder.
pub type Terminate = Box<dyn Fn(u32) -> Result<(), String> + Send + Sync>;

/// Default [`Terminate`] implementation backed by [`process::terminate_and_wait`] (5s timeout).
pub fn system_terminate() -> Terminate {
    Box::new(|pid| process::terminate_and_wait(pid, std::time::Duration::from_secs(5)))
}

/// Resolves and validates a requested working directory for a local coding-agent launch.
///
/// Expands a leading `~` or `~/` using `home_dir`, falls back to `default_dir` (or
/// [`std::env::current_dir`]) when `raw` is `None` or blank, and verifies that the resolved
/// path exists and is a directory.
///
/// # Errors
/// [`StartSessionError::InvalidCwd`] if the path cannot be resolved or is not an existing
/// directory.
pub fn resolve_launch_cwd(
    raw: Option<&str>,
    home_dir: Option<&Path>,
    default_dir: Option<&Path>,
) -> Result<PathBuf, StartSessionError> {
    let trimmed = raw.map(str::trim).filter(|s| !s.is_empty());
    let path = match trimmed {
        Some(dir) => expand_tilde(dir, home_dir)?,
        None => match default_dir {
            Some(dir) => dir.to_path_buf(),
            None => std::env::current_dir().map_err(|err| {
                StartSessionError::InvalidCwd(format!("cannot read current directory: {err}"))
            })?,
        },
    };
    if !path.is_dir() {
        return Err(StartSessionError::InvalidCwd(format!(
            "'{}' is not an existing directory",
            path.display()
        )));
    }
    Ok(path)
}

fn expand_tilde(raw: &str, home_dir: Option<&Path>) -> Result<PathBuf, StartSessionError> {
    if raw == "~" {
        return home_dir
            .map(Path::to_path_buf)
            .ok_or_else(|| StartSessionError::InvalidCwd("home directory is not set".into()));
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        let home = home_dir
            .ok_or_else(|| StartSessionError::InvalidCwd("home directory is not set".into()))?;
        return Ok(home.join(rest));
    }
    Ok(PathBuf::from(raw))
}

/// One `--add-dir=<folder>` argument for each folder outside `cwd` that holds one of `files`:
/// the file's parent, or the path itself if it is a folder. Relative paths start at `cwd`.
/// Paths that do not exist are left out, as the parent of a deleted folder is not meant.
///
/// # Errors
/// [`StartSessionError::InvalidContextFile`] for a path with control characters.
pub fn add_dir_args(files: &[String], cwd: &Path) -> Result<Vec<String>, StartSessionError> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for file in files.iter().map(|file| file.trim()) {
        if file.is_empty() {
            continue;
        }
        if file.chars().any(char::is_control) {
            return Err(StartSessionError::InvalidContextFile(
                "context file path must not contain control characters".into(),
            ));
        }
        let path = cwd.join(file);
        let dir = if path.is_dir() {
            Some(path.as_path())
        } else if path.exists() {
            path.parent()
        } else {
            None
        };
        if let Some(dir) = dir
            && dir != cwd
            && !dirs.iter().any(|known| known == dir)
        {
            dirs.push(dir.to_path_buf());
        }
    }
    Ok(dirs
        .iter()
        .map(|dir| format!("--add-dir={}", dir.display()))
        .collect())
}

/// Runs blocking provider `work` on Tokio's blocking thread pool so async runtime threads
/// are never stalled by filesystem, SQLite, or subprocess I/O.
///
/// # Errors
/// Returns [`AdapterError::TaskFailed`] if the blocking task panics or is cancelled, or
/// propagates the inner [`AdapterError`] returned by `work`.
pub async fn run_blocking<T: Send + 'static>(
    provider: &'static str,
    what: &'static str,
    work: impl FnOnce() -> AdapterResult<T> + Send + 'static,
) -> AdapterResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|source| AdapterError::TaskFailed {
            task: format!("{provider} {what}"),
            source,
        })?
}

/// Acquires `mutex`, resetting its state to `T::default()` and clearing poison if a previous
/// holder panicked while updating the cache.
pub fn lock_cache_or_reset<'a, T: Default>(
    mutex: &'a Mutex<T>,
    provider: &str,
) -> MutexGuard<'a, T> {
    mutex.lock().unwrap_or_else(|poisoned| {
        tracing::warn!(
            provider,
            "provider cache was poisoned by a panic; rebuilding it"
        );
        let mut guard = poisoned.into_inner();
        *guard = T::default();
        mutex.clear_poison();
        guard
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn resolve_launch_cwd_expands_tilde_and_falls_back_to_default() {
        let home = TempDir::new().unwrap();
        let sub = home.path().join("proj");
        std::fs::create_dir_all(&sub).unwrap();
        let default = TempDir::new().unwrap();

        assert_eq!(
            resolve_launch_cwd(Some("~"), Some(home.path()), Some(default.path())).unwrap(),
            home.path()
        );
        assert_eq!(
            resolve_launch_cwd(Some("~/proj"), Some(home.path()), Some(default.path())).unwrap(),
            sub
        );
        assert_eq!(
            resolve_launch_cwd(None, Some(home.path()), Some(default.path())).unwrap(),
            default.path()
        );
        assert_eq!(
            resolve_launch_cwd(Some("   "), Some(home.path()), Some(default.path())).unwrap(),
            default.path()
        );
    }

    #[test]
    fn add_dir_args_name_each_folder_outside_the_cwd_once() {
        let root = TempDir::new().unwrap();
        let cwd = root.path().join("app");
        let docs = root.path().join("docs");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(cwd.join("sub")).unwrap();
        for file in ["docs/a.md", "docs/b.md", "app/notes.md", "app/sub/spec.md"] {
            std::fs::write(root.path().join(file), "").unwrap();
        }
        let docs = docs.display().to_string();
        let files = [
            format!("{docs}/a.md"),
            format!(" {docs}/b.md "),
            docs.clone(),
            "notes.md".into(),
            "sub/spec.md".into(),
            "  ".into(),
        ];

        assert_eq!(
            add_dir_args(&files, &cwd).unwrap(),
            [
                format!("--add-dir={docs}"),
                format!("--add-dir={}/sub", cwd.display())
            ]
        );
        let gone = [format!("{docs}/specs"), format!("{docs}/gone.md")];
        assert_eq!(
            add_dir_args(&gone, &cwd).unwrap(),
            Vec::<String>::new(),
            "the parent of a missing path must not be opened up"
        );
        assert!(matches!(
            add_dir_args(&["a\nb".into()], &cwd),
            Err(StartSessionError::InvalidContextFile(_))
        ));
    }

    #[test]
    fn resolve_launch_cwd_rejects_missing_or_file_paths() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("file.txt");
        std::fs::write(&file, "hi").unwrap();

        let missing = dir.path().join("missing");
        assert!(matches!(
            resolve_launch_cwd(Some(missing.to_str().unwrap()), None, None),
            Err(StartSessionError::InvalidCwd(_))
        ));
        assert!(matches!(
            resolve_launch_cwd(Some(file.to_str().unwrap()), None, None),
            Err(StartSessionError::InvalidCwd(_))
        ));
        assert!(matches!(
            resolve_launch_cwd(Some("~/proj"), None, None),
            Err(StartSessionError::InvalidCwd(_))
        ));
    }
}
