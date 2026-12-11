//! Starting plugin processes.

use super::error::PluginHostError;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// How to start a plugin process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginCommand {
    /// Runs this executable directly: no shell, no arguments.
    ///
    /// Used for auto-discovered plugins, whose paths may contain spaces (on macOS the plugin
    /// directory lives under `~/Library/Application Support`). A bare name without a path
    /// separator is looked up on `PATH`.
    Executable(PathBuf),
    /// Runs this command line with `sh -c`, for `--plugin "<command line>"` values such as
    /// `"node plugin.js --verbose"`.
    Shell(String),
}

impl PluginCommand {
    /// Interprets a user-supplied `--plugin` value.
    ///
    /// A value naming an existing file runs that file directly, even if its path contains
    /// spaces. Any other value containing whitespace is a shell command line. Anything else is
    /// an executable name or path.
    pub fn from_cli_arg(arg: &str) -> Self {
        let path = Path::new(arg);
        if path.is_file() || !arg.chars().any(char::is_whitespace) {
            Self::Executable(path.to_path_buf())
        } else {
            Self::Shell(arg.to_string())
        }
    }

    fn to_command(&self) -> Command {
        match self {
            Self::Executable(path) => Command::new(path),
            Self::Shell(line) => {
                let mut command = Command::new("sh");
                command.arg("-c").arg(line);
                command
            }
        }
    }
}

impl fmt::Display for PluginCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Executable(path) => write!(f, "{}", path.display()),
            Self::Shell(line) => f.write_str(line),
        }
    }
}

/// A running plugin with its stdin and stdout taken out of the [`Child`].
pub(super) struct PluginProcess {
    pub(super) child: Child,
    pub(super) stdin: ChildStdin,
    pub(super) stdout: ChildStdout,
}

/// Starts `command` with piped stdin and stdout. The process is killed when `child` drops.
pub(super) fn spawn(command: &PluginCommand) -> Result<PluginProcess, PluginHostError> {
    let failed = |source| PluginHostError::Spawn {
        plugin: command.to_string(),
        source,
    };
    let mut child = command
        .to_command()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // Never inherit stderr: plugin logs would corrupt the TUI's raw-mode screen.
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(failed)?;
    // Both pipes were requested above, so they are always present.
    let not_piped = |stream| failed(io::Error::other(format!("{stream} was not piped")));
    let stdin = child.stdin.take().ok_or_else(|| not_piped("stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| not_piped("stdout"))?;
    Ok(PluginProcess {
        child,
        stdin,
        stdout,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program_and_args(command: &PluginCommand) -> (String, Vec<String>) {
        let command = command.to_command();
        let std = command.as_std();
        let args = std
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        (std.get_program().to_string_lossy().into_owned(), args)
    }

    #[test]
    fn cli_arg_naming_an_existing_file_with_spaces_runs_it_directly() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("Application Support").join("my plugin");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "#!/bin/sh\n").unwrap();

        let command = PluginCommand::from_cli_arg(path.to_str().unwrap());
        assert_eq!(command, PluginCommand::Executable(path));
    }

    #[test]
    fn cli_arg_with_whitespace_is_a_shell_command_line() {
        let command = PluginCommand::from_cli_arg("node /tmp/plugin.js --flag");
        assert_eq!(
            command,
            PluginCommand::Shell("node /tmp/plugin.js --flag".into())
        );
    }

    #[test]
    fn cli_arg_without_whitespace_is_an_executable() {
        let command = PluginCommand::from_cli_arg("my-plugin");
        assert_eq!(command, PluginCommand::Executable("my-plugin".into()));
    }

    #[test]
    fn executable_runs_without_shell_or_arguments() {
        let command = PluginCommand::Executable("/opt/My Plugins/agent".into());
        assert_eq!(
            program_and_args(&command),
            ("/opt/My Plugins/agent".into(), Vec::new())
        );
    }

    #[test]
    fn shell_line_runs_through_sh_c() {
        let command = PluginCommand::Shell("node plugin.js --flag".into());
        assert_eq!(
            program_and_args(&command),
            (
                "sh".into(),
                vec!["-c".into(), "node plugin.js --flag".into()]
            )
        );
    }

    #[test]
    fn display_shows_the_path_or_command_line() {
        let executable = PluginCommand::Executable("/opt/agent".into());
        let shell = PluginCommand::Shell("node plugin.js".into());
        assert_eq!(
            (executable.to_string(), shell.to_string()),
            ("/opt/agent".into(), "node plugin.js".into())
        );
    }
}
