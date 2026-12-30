//! Per-user files written while panoptes runs: the log file.
//!
//! | File | macOS | Linux |
//! |---|---|---|
//! | Log | `~/Library/Caches/panoptes/panoptes.log` | `$XDG_STATE_HOME/panoptes/panoptes.log` (`~/.local/state/panoptes/panoptes.log`) |
//!
//! On Windows it lives in `%LOCALAPPDATA%\panoptes\`.
//!
//! The locks that keep messages to one terminal apart are in `locks/` next to it
//! ([`DeliveryLocks::system`](panoptes_dash_core::terminal::DeliveryLocks::system)).

use std::path::PathBuf;

/// Name of the per-application subdirectory.
const APP_DIR: &str = "panoptes";

/// File name of the default log file inside [`state_dir`].
const LOG_FILE_NAME: &str = "panoptes.log";

/// `panoptes` under the platform state directory, or the cache directory where the platform
/// has no state directory (macOS, Windows). `None` if neither exists.
pub fn state_dir() -> Option<PathBuf> {
    dirs::state_dir()
        .or_else(dirs::cache_dir)
        .map(|dir| dir.join(APP_DIR))
}

/// Default log file of the interactive dashboard: `<state dir>/panoptes.log`.
pub fn default_log_file() -> Option<PathBuf> {
    state_dir().map(|dir| dir.join(LOG_FILE_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_log_file_is_in_the_state_dir() {
        assert_eq!(
            default_log_file(),
            state_dir().map(|dir| dir.join("panoptes.log"))
        );
    }

    #[test]
    fn state_dir_ends_with_the_app_dir() {
        if let Some(dir) = state_dir() {
            assert!(dir.ends_with("panoptes"), "{}", dir.display());
        }
    }
}
