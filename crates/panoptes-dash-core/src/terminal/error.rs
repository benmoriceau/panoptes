//! Why focusing or typing into a session's terminal failed.

use super::runner::RunError;
use thiserror::Error;

/// A failure to locate, focus or type into a session's terminal.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum TerminalError {
    /// The session has ended.
    #[error("session is closed")]
    SessionClosed,
    /// The session reports no process ID, so its terminal cannot be located.
    #[error("session has no live PID")]
    NoLivePid,
    /// `ps` knows no process with the session's PID.
    #[error("process {pid} not found")]
    ProcessNotFound {
        /// The PID that was looked up.
        pid: u32,
    },
    /// The session's host terminal needs a TTY to find the tab, and the session has none.
    #[error("{host} session has no TTY")]
    NoTty {
        /// The host terminal, e.g. `"Terminal.app"`.
        host: &'static str,
    },
    /// No known terminal could be identified for the session.
    #[error("could not determine a scriptable host terminal for pid {pid}")]
    UnknownHost {
        /// The session's PID.
        pid: u32,
    },
    /// The host terminal has no tab, pane or window for the session.
    #[error("{0}")]
    TargetNotFound(String),
    /// macOS did not let `Cmd+T` be pressed in Terminal.app, the only way to open a tab in one of
    /// its windows.
    #[error("could not press Cmd+T in Terminal.app: {message} ({number})")]
    TabKeystroke {
        /// The AppleScript error number, which says why. Unlike the message it is not translated.
        number: i32,
        /// What macOS said, in the user's language.
        message: String,
    },
    /// The host terminal cannot do this, at least not on this OS.
    #[error("{0}")]
    Unsupported(String),
    /// A launch command holds a control character that a shell's line editor would act on.
    #[error("cannot type the {what} into a shell: it contains the control character U+{:04X}", u32::from(*.ch))]
    UntypableCharacter {
        /// The part of the command, e.g. `"working directory"`.
        what: &'static str,
        /// The control character.
        ch: char,
    },
    /// An external command could not be run (not installed, timed out, I/O error).
    #[error(transparent)]
    Run(#[from] RunError),
    /// An external command ran and reported failure.
    #[error("{command} failed{}", stderr_suffix(.stderr))]
    CommandFailed {
        /// The command, e.g. `"tmux send-keys"`.
        command: String,
        /// What it printed on stderr (may be empty).
        stderr: String,
    },
    /// An external command printed output that could not be parsed.
    #[error("invalid output from {command}: {detail}")]
    InvalidOutput {
        /// The command, e.g. `"wezterm cli list"`.
        command: String,
        /// What was wrong with it.
        detail: String,
    },
    /// The macOS Automation permission prompt is most likely waiting for the user.
    #[error(
        "{0}; macOS may be asking for Automation permission (System Settings > Privacy & Security > Automation)"
    )]
    AutomationPermission(RunError),
}

fn stderr_suffix(stderr: &str) -> String {
    if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_failure_shows_stderr_when_present() {
        let err = TerminalError::CommandFailed {
            command: "tmux send-keys".into(),
            stderr: "no server running".into(),
        };
        assert_eq!(err.to_string(), "tmux send-keys failed: no server running");
    }

    #[test]
    fn command_failure_without_stderr_has_no_dangling_colon() {
        let err = TerminalError::CommandFailed {
            command: "osascript".into(),
            stderr: String::new(),
        };
        assert_eq!(err.to_string(), "osascript failed");
    }
}
