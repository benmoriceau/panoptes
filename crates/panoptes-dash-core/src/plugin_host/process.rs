//! Plugin processes: starting one, its handshake, and waiting for its end or bringing it about.

use super::Timeouts;
use super::error::PluginHostError;
use super::rpc::RpcClient;
use crate::display_text::{clean_line_in_place, has_control_chars};
use crate::error::error_chain;
use panoptes_dash_protocol::{PluginNotification, ProviderManifest, methods};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tracing::debug;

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

/// A plugin process and the connection to it.
///
/// Every way to end it ([`Self::stopped`], [`Self::shut_down`], [`Self::kill`]) also reaps it and
/// fails the calls that still wait for it. Dropping it only kills it.
pub(super) struct PluginProcess {
    child: Child,
    rpc: Arc<RpcClient>,
    label: String,
}

impl PluginProcess {
    /// Starts `command`. Its notifications go to `events`, once they are let through with
    /// [`RpcClient::accept_pushes`].
    pub(super) fn spawn(
        command: &PluginCommand,
        events: mpsc::Sender<PluginNotification>,
    ) -> Result<Self, PluginHostError> {
        let label = command.to_string();
        let failed = |source| PluginHostError::Spawn {
            plugin: label.clone(),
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
        let rpc = Arc::new(RpcClient::start(stdin, stdout, events, label.clone()));
        Ok(Self { child, rpc, label })
    }

    /// The client that calls this process.
    pub(super) fn rpc(&self) -> &Arc<RpcClient> {
        &self.rpc
    }

    /// Performs `agent.handshake` and returns the manifest, if `check` accepts it. Otherwise the
    /// process is ended.
    pub(super) async fn handshake(
        &mut self,
        timeouts: &Timeouts,
        check: impl FnOnce(&ProviderManifest) -> Result<(), PluginHostError>,
    ) -> Result<ProviderManifest, PluginHostError> {
        let manifest = match self.read_manifest(timeouts.handshake).await {
            Ok(manifest) => manifest,
            Err(err) => {
                self.kill().await;
                return Err(err);
            }
        };
        if let Err(refusal) = check(&manifest) {
            self.shut_down(timeouts.shutdown).await;
            return Err(refusal);
        }
        Ok(manifest)
    }

    async fn read_manifest(&self, timeout: Duration) -> Result<ProviderManifest, PluginHostError> {
        let raw = self
            .rpc
            .call(methods::HANDSHAKE, None, timeout)
            .await
            .map_err(|source| PluginHostError::Handshake {
                plugin: self.label.clone(),
                source,
            })?;
        let mut manifest: ProviderManifest =
            serde_json::from_value(raw).map_err(|source| PluginHostError::InvalidManifest {
                plugin: self.label.clone(),
                source,
            })?;
        if has_control_chars(&manifest.agent_id) {
            return Err(PluginHostError::InvalidAgentId {
                plugin: self.label.clone(),
            });
        }
        clean_line_in_place(&mut manifest.display_name);
        clean_line_in_place(&mut manifest.protocol_version);
        Ok(manifest)
    }

    /// Waits until the process stops being a plugin by itself: it exits, or closes its stdout.
    /// Says which.
    ///
    /// It gets `grace` to exit after closing its stdout, and is then killed: it could not answer
    /// anything any more. After its exit, what it wrote is read for up to `grace`: a process it
    /// left behind may hold its stdout open for good. Cancel safe.
    pub(super) async fn stopped(&mut self, grace: Duration) -> String {
        let exited = tokio::select! {
            status = self.child.wait() => Some(status),
            () = self.rpc.stdout_closed() => {
                self.rpc.close_stdin();
                timeout(grace, self.child.wait()).await.ok()
            }
        };
        let Some(status) = exited else {
            self.kill().await;
            return "it closed its stdout".to_string();
        };
        let _ = timeout(grace, self.rpc.stdout_closed()).await;
        self.disconnect().await;
        describe_exit(status)
    }

    /// Asks the process to end with `agent.shutdown` and the end of its stdin, each for up to
    /// `patience`, then kills it.
    pub(super) async fn shut_down(&mut self, patience: Duration) {
        let label = &self.label;
        if let Err(err) = self.rpc.shutdown(patience).await {
            debug!(plugin = %label, error = %error_chain(&err), "shutdown not acknowledged");
        }
        match timeout(patience, self.child.wait()).await {
            Ok(status) => debug!(plugin = %label, "plugin ended: {}", describe_exit(status)),
            Err(_) => return self.kill().await,
        }
        self.disconnect().await;
    }

    /// Ends the process at once.
    pub(super) async fn kill(&mut self) {
        if let Err(err) = self.child.kill().await {
            debug!(plugin = %self.label, error = %err, "cannot kill plugin");
        }
        self.disconnect().await;
    }

    /// Fails the calls still waiting for the process. Nothing it pushed is forwarded after this.
    async fn disconnect(&self) {
        self.rpc.disconnect();
        self.rpc.stdout_closed().await;
    }
}

fn describe_exit(status: io::Result<ExitStatus>) -> String {
    match status {
        Ok(status) => status.to_string(),
        Err(err) => format!("its exit status is unknown: {err}"),
    }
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
