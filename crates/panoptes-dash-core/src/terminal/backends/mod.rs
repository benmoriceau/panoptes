//! One [`TerminalBackend`] per host terminal or multiplexer.

mod iterm2;
pub(super) mod kitty;
mod macos_app;
pub(super) mod osascript;
mod terminal_app;
pub(super) mod tmux;
mod tty;
pub(super) mod wezterm;

pub use iterm2::ITerm2;
pub use kitty::Kitty;
#[cfg(test)]
pub(crate) use macos_app::FRONTMOST_BY_PID_SCRIPT;
pub use macos_app::MacosApp;
pub use terminal_app::TerminalApp;
pub use tmux::{Tmux, TmuxFocus};
pub use tty::UnknownTty;
pub use wezterm::WezTerm;

use super::TerminalEnv;
use super::error::TerminalError;
use super::host::HostTerminal;
use super::message::SanitizedMessage;
use std::time::Duration;

/// How long to wait between pasting a message and pressing Enter, so the agent's input box
/// has processed the paste before the submit arrives.
pub(crate) const PASTE_SUBMIT_DELAY: Duration = Duration::from_millis(80);

/// Where a session lives, as far as a backend needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTarget<'a> {
    /// PID used to find the session's window (the agent's own PID, or a tmux client's).
    pub pid: u32,
    /// The TTY whose tab or pane should be targeted.
    pub tty: Option<&'a str>,
}

impl<'a> SessionTarget<'a> {
    /// The TTY, or [`TerminalError::NoTty`] naming `host`.
    pub fn require_tty(&self, host: &'static str) -> Result<&'a str, TerminalError> {
        self.tty.ok_or(TerminalError::NoTty { host })
    }
}

/// A terminal application or multiplexer that can bring a session to the front and type
/// into it. Both operations return a short human-readable description of what was targeted,
/// e.g. `"iTerm2 /dev/ttys005"`.
pub trait TerminalBackend {
    /// Brings the session's tab, pane or window to the front.
    fn focus(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
    ) -> Result<String, TerminalError>;

    /// Types `message` into the session without stealing focus, then submits it exactly once.
    ///
    /// This takes several steps, so the caller makes sure that nothing else types into the same
    /// terminal meanwhile, as [`deliver_message`](crate::terminal::deliver_message) does.
    fn send_text(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
        message: &SanitizedMessage,
    ) -> Result<String, TerminalError>;
}

/// The backend for a detected host terminal.
pub fn backend_for(host: &HostTerminal) -> Box<dyn TerminalBackend> {
    match host {
        HostTerminal::TerminalApp => Box::new(TerminalApp),
        HostTerminal::ITerm2 => Box::new(ITerm2),
        HostTerminal::WezTerm { pid } => Box::new(WezTerm { app_pid: *pid }),
        HostTerminal::Kitty { pid } => Box::new(Kitty { app_pid: *pid }),
        HostTerminal::AppBundle { bundle_path, pid } => Box::new(MacosApp {
            bundle_path: bundle_path.clone(),
            pid: *pid,
        }),
        HostTerminal::Unknown => Box::new(UnknownTty),
    }
}

/// Wraps `message` in bracketed-paste markers so the agent treats it as one paste (embedded
/// newlines do not submit). Sanitizing removed every ESC, so the message cannot end the paste.
fn bracketed(message: &SanitizedMessage) -> String {
    format!("\x1b[200~{message}\x1b[201~")
}

/// Runs `command`, turning a non-zero exit into [`TerminalError::CommandFailed`].
fn run_checked(
    env: &TerminalEnv<'_>,
    command: &str,
    spec: &super::runner::CommandSpec,
) -> Result<super::runner::CommandOutput, TerminalError> {
    let output = env.runner.run(spec)?;
    if output.success {
        Ok(output)
    } else {
        Err(TerminalError::CommandFailed {
            command: command.to_string(),
            stderr: output.stderr_text(),
        })
    }
}

/// Runs a command whose failure is acceptable, reporting only whether it succeeded.
fn succeeded(env: &TerminalEnv<'_>, spec: &super::runner::CommandSpec) -> bool {
    env.runner.run(spec).is_ok_and(|output| output.success)
}

/// Runs a command and parses its stdout as JSON.
fn run_json(
    env: &TerminalEnv<'_>,
    command: &str,
    spec: &super::runner::CommandSpec,
) -> Result<serde_json::Value, TerminalError> {
    let output = run_checked(env, command, spec)?;
    serde_json::from_slice(&output.stdout).map_err(|err| TerminalError::InvalidOutput {
        command: command.to_string(),
        detail: err.to_string(),
    })
}
