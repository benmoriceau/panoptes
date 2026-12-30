//! Creating the files and directories panoptes keeps for itself, so that on Unix only the user
//! can open them.
//!
//! They hold session titles, message summaries, working directories and log lines, and the
//! default permissions would let every account of the machine read them. The mode is given when
//! the file is created: changing it afterwards would leave a moment in which others can open it.
//!
//! A directory that already exists keeps its permissions, since the user may have chosen them.
//! Other platforms use their defaults.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::path::Path;

/// Options for writing to a file. If they are also told to create it, it gets the mode `0600` on
/// Unix. A file that exists keeps its mode.
pub fn write_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// Creates `dir` and its missing parents, each with mode `0700` on Unix.
///
/// # Errors
/// As [`std::fs::create_dir_all`].
pub fn create_dir_all(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Gives `file` the mode `0600` if its group or others have any access to it. For a file that was
/// created with default permissions and is not replaced by a new one.
#[cfg(unix)]
pub(crate) fn restrict(file: &File) -> io::Result<()> {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    if file.metadata()?.permissions().mode() & 0o077 == 0 {
        return Ok(());
    }
    file.set_permissions(Permissions::from_mode(0o600))
}

/// There is no mode to change.
#[cfg(not(unix))]
pub(crate) fn restrict(_file: &File) -> io::Result<()> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::{mode_of, set_mode};
    use tempfile::TempDir;

    #[test]
    fn a_new_file_is_private() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("new");
        write_options().create_new(true).open(&path).unwrap();
        assert_eq!(mode_of(&path), 0o600);
    }

    #[test]
    fn every_missing_directory_is_created_private_and_others_are_left_alone() {
        let dir = TempDir::new().unwrap();
        let existing = dir.path().join("existing");
        std::fs::create_dir(&existing).unwrap();
        set_mode(&existing, 0o755);

        let nested = existing.join("a/b");
        create_dir_all(&nested).unwrap();
        create_dir_all(&nested).unwrap();

        assert_eq!(mode_of(&nested), 0o700);
        assert_eq!(mode_of(&existing.join("a")), 0o700);
        assert_eq!(mode_of(&existing), 0o755);
    }

    #[test]
    fn restricting_takes_access_from_others_only() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("file");
        std::fs::write(&path, "x").unwrap();
        let file = File::open(&path).unwrap();
        for (before, after) in [(0o644, 0o600), (0o660, 0o600), (0o400, 0o400)] {
            set_mode(&path, before);
            restrict(&file).unwrap();
            assert_eq!(mode_of(&path), after, "{before:o}");
        }
    }
}
