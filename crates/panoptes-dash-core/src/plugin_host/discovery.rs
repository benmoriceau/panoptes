//! Finding plugin executables on disk.

use std::io;
use std::path::{Path, PathBuf};
use tracing::warn;

/// Directory scanned for plugin executables at startup: `<config dir>/panoptes/plugins`.
///
/// | Platform | Directory |
/// |---|---|
/// | macOS | `~/Library/Application Support/panoptes/plugins` |
/// | Linux | `$XDG_CONFIG_HOME/panoptes/plugins`, else `~/.config/panoptes/plugins` |
/// | Windows | `%APPDATA%\panoptes\plugins` |
///
/// `None` if the platform has no config directory.
pub fn default_plugin_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|config| config.join("panoptes").join("plugins"))
}

/// Lists the executable regular files directly inside `dir`, sorted by path.
///
/// A missing directory yields an empty list. Subdirectories and non-executable files are
/// skipped. Spawn the results with
/// [`StdioPluginAdapter::spawn_executable`](super::StdioPluginAdapter::spawn_executable), which
/// runs them without a shell.
pub fn discover_plugin_executables(dir: &Path) -> Vec<PathBuf> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => {
            warn!(dir = %dir.display(), error = %err, "cannot read plugin directory");
            return Vec::new();
        }
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(|entry| match entry {
            Ok(entry) => Some(entry.path()),
            Err(err) => {
                warn!(dir = %dir.display(), error = %err, "cannot read plugin directory entry");
                None
            }
        })
        .filter(|path| path.is_file() && is_executable(path))
        .collect();
    found.sort();
    found
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    true
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write_file(path: &Path, mode: u32) {
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn file_names(paths: &[PathBuf]) -> Vec<String> {
        paths
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_missing_directory_has_no_plugins() {
        let dir = tempfile::TempDir::new().unwrap();
        assert!(discover_plugin_executables(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn executables_are_listed_in_sorted_order() {
        let dir = tempfile::TempDir::new().unwrap();
        write_file(&dir.path().join("zeta-plugin"), 0o755);
        write_file(&dir.path().join("alpha-plugin"), 0o700);
        let found = discover_plugin_executables(dir.path());
        assert_eq!(file_names(&found), ["alpha-plugin", "zeta-plugin"]);
    }

    #[test]
    fn non_executable_files_are_skipped() {
        let dir = tempfile::TempDir::new().unwrap();
        write_file(&dir.path().join("notes.txt"), 0o644);
        assert!(discover_plugin_executables(dir.path()).is_empty());
    }

    #[test]
    fn subdirectories_are_skipped() {
        let dir = tempfile::TempDir::new().unwrap();
        let sub = dir.path().join("subdir");
        std::fs::create_dir(&sub).unwrap();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(discover_plugin_executables(dir.path()).is_empty());
    }

    #[test]
    fn executables_in_a_directory_with_spaces_are_found() {
        let dir = tempfile::TempDir::new().unwrap();
        let plugins = dir.path().join("Application Support").join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        write_file(&plugins.join("agent"), 0o755);
        assert_eq!(
            discover_plugin_executables(&plugins),
            [plugins.join("agent")]
        );
    }

    #[test]
    fn default_plugin_dir_is_under_the_config_dir() {
        if let Some(dir) = default_plugin_dir() {
            assert!(dir.ends_with("panoptes/plugins"), "{}", dir.display());
        }
    }
}
