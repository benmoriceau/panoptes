//! `tracing` subscriber setup.
//!
//! - **Destination**: `--log-file <path>` when given. Otherwise the interactive dashboard,
//!   which owns the terminal, appends to [`paths::default_log_file`], and the subcommands
//!   (`list`, `show`, `send`, `start`, `resume`) write to stderr.
//! - **Level**: the `PANOPTES_LOG` filter directives (same syntax as `RUST_LOG`, e.g.
//!   `debug` or `panoptes_dash_core=trace`), else `RUST_LOG`, else `info` for a file and `warn`
//!   for stderr.

use super::paths;
use panoptes_dash_core::private_files;
use std::fs::File;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

/// Environment variable holding the log filter; takes precedence over `RUST_LOG`.
pub const LOG_ENV: &str = "PANOPTES_LOG";

/// Where log events go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogSink {
    /// Standard error, for the one-shot subcommands.
    Stderr,
    /// A file, appended to.
    File(PathBuf),
    /// Nowhere: the dashboard owns the terminal and the platform has no state directory.
    Disabled,
}

impl LogSink {
    /// `--log-file` when given; otherwise the default log file for the dashboard and stderr
    /// for the subcommands.
    pub fn choose(log_file: Option<&Path>, dashboard: bool) -> Self {
        Self::choose_with_default(log_file, dashboard, paths::default_log_file())
    }

    fn choose_with_default(
        log_file: Option<&Path>,
        dashboard: bool,
        default_file: Option<PathBuf>,
    ) -> Self {
        match (log_file, dashboard, default_file) {
            (Some(path), _, _) => Self::File(path.to_path_buf()),
            (None, false, _) => Self::Stderr,
            (None, true, Some(path)) => Self::File(path),
            (None, true, None) => Self::Disabled,
        }
    }

    /// Filter used when the environment sets none.
    fn default_directives(&self) -> &'static str {
        match self {
            Self::Stderr => "warn",
            Self::File(_) | Self::Disabled => "info",
        }
    }
}

/// The filter directives from `PANOPTES_LOG`, else `RUST_LOG`. Empty values count as unset.
pub fn directives_from_env() -> Option<String> {
    pick_directives(
        std::env::var(LOG_ENV).ok(),
        std::env::var(EnvFilter::DEFAULT_ENV).ok(),
    )
}

fn pick_directives(panoptes_log: Option<String>, rust_log: Option<String>) -> Option<String> {
    [panoptes_log, rust_log]
        .into_iter()
        .flatten()
        .find(|value| !value.trim().is_empty())
}

/// Installs the global subscriber writing to `sink`, filtered by `directives` (see
/// [`directives_from_env`]).
///
/// Never fails: problems (invalid directives, unwritable log file) degrade logging and are
/// returned as human-readable warnings for the caller to show.
pub fn init(sink: &LogSink, directives: Option<&str>) -> Vec<String> {
    let mut warnings = Vec::new();
    let filter = build_filter(sink, directives, &mut warnings);
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    let installed = match sink {
        LogSink::Disabled => return warnings,
        LogSink::Stderr => builder
            .with_writer(io::stderr)
            .with_ansi(io::stderr().is_terminal())
            .try_init(),
        LogSink::File(path) => match open_log_file(path) {
            Ok(file) => builder
                .with_writer(Arc::new(file))
                .with_ansi(false)
                .try_init(),
            Err(err) => {
                warnings.push(format!(
                    "logging disabled: cannot open log file {}: {err}",
                    path.display()
                ));
                return warnings;
            }
        },
    };
    if let Err(err) = installed {
        warnings.push(format!("logging disabled: {err}"));
    }
    warnings
}

/// Parses `directives`, falling back to the sink's default (with a warning) when invalid.
fn build_filter(sink: &LogSink, directives: Option<&str>, warnings: &mut Vec<String>) -> EnvFilter {
    let default = sink.default_directives();
    let Some(directives) = directives else {
        return EnvFilter::new(default);
    };
    EnvFilter::try_new(directives).unwrap_or_else(|err| {
        warnings.push(format!(
            "ignoring invalid log filter {directives:?} ({err}); using {default:?}"
        ));
        EnvFilter::new(default)
    })
}

/// Opens `path` for appending, creating it (and its parent directories) for the current user
/// only: log lines can quote session titles and paths.
fn open_log_file(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        private_files::create_dir_all(parent)?;
    }
    private_files::write_options()
        .create(true)
        .append(true)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use tempfile::TempDir;

    fn some(value: &str) -> Option<String> {
        Some(value.to_string())
    }

    #[rstest]
    #[case::explicit_file_for_a_subcommand(Some("/x.log"), false, Some("/d.log"), LogSink::File("/x.log".into()))]
    #[case::explicit_file_for_the_dashboard(Some("/x.log"), true, Some("/d.log"), LogSink::File("/x.log".into()))]
    #[case::subcommand_defaults_to_stderr(None, false, Some("/d.log"), LogSink::Stderr)]
    #[case::dashboard_defaults_to_the_log_file(None, true, Some("/d.log"), LogSink::File("/d.log".into()))]
    #[case::dashboard_without_state_dir(None, true, None, LogSink::Disabled)]
    fn sink_choice(
        #[case] log_file: Option<&str>,
        #[case] dashboard: bool,
        #[case] default_file: Option<&str>,
        #[case] expected: LogSink,
    ) {
        assert_eq!(
            LogSink::choose_with_default(
                log_file.map(Path::new),
                dashboard,
                default_file.map(PathBuf::from)
            ),
            expected
        );
    }

    #[rstest]
    #[case::panoptes_log_wins(some("debug"), some("trace"), some("debug"))]
    #[case::rust_log_fallback(None, some("trace"), some("trace"))]
    #[case::blank_panoptes_log_is_unset(some("  "), some("trace"), some("trace"))]
    #[case::nothing_set(None, None, None)]
    #[case::both_blank(some(""), some(""), None)]
    fn directive_precedence(
        #[case] panoptes_log: Option<String>,
        #[case] rust_log: Option<String>,
        #[case] expected: Option<String>,
    ) {
        assert_eq!(pick_directives(panoptes_log, rust_log), expected);
    }

    #[rstest]
    #[case::stderr(LogSink::Stderr, "warn")]
    #[case::file(LogSink::File("/x.log".into()), "info")]
    fn default_level_depends_on_the_sink(#[case] sink: LogSink, #[case] expected: &str) {
        assert_eq!(sink.default_directives(), expected);
    }

    #[test]
    fn valid_directives_are_used_without_warning() {
        let mut warnings = Vec::new();
        let filter = build_filter(
            &LogSink::Stderr,
            Some("panoptes_dash_core=debug"),
            &mut warnings,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(filter.to_string(), "panoptes_dash_core=debug");
    }

    #[test]
    fn invalid_directives_fall_back_to_the_default_with_a_warning() {
        let mut warnings = Vec::new();
        let filter = build_filter(&LogSink::Stderr, Some("=[bogus"), &mut warnings);
        assert_eq!(filter.to_string(), "warn");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("=[bogus"), "{warnings:?}");
    }

    #[test]
    fn log_file_is_created_with_its_parent_directories() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("nested/dir/panoptes.log");
        open_log_file(&path).unwrap();
        assert!(path.is_file());
    }

    #[cfg(unix)]
    #[test]
    fn log_file_and_its_new_directories_are_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("state/panoptes/panoptes.log");
        open_log_file(&path).unwrap();
        let mode_of = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(mode_of(&dir.path().join("state/panoptes")), 0o700);
        assert_eq!(mode_of(&dir.path().join("state")), 0o700);
    }

    #[test]
    fn log_file_is_appended_to() {
        use std::io::Write;
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("panoptes.log");
        writeln!(open_log_file(&path).unwrap(), "first").unwrap();
        writeln!(open_log_file(&path).unwrap(), "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\nsecond\n");
    }
}
