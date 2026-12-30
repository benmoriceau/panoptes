//! Locating, focusing and typing into the terminal that hosts a live agent session.
//!
//! The pieces, from the bottom up:
//!
//! - [`runner`]: every external command (`ps`, `tmux`, `osascript`, `wezterm`, `kitty`, …) goes
//!   through a [`CommandRunner`]. The production [`SystemRunner`] kills commands that overrun
//!   their timeout or print too much, and all of them once the process exits
//!   ([`cancel_commands`]), each with the processes it started; tests substitute a fake that
//!   records the exact argv and stdin.
//! - [`process`]: walks the `ps` parent chain from a session's PID.
//! - [`host`]: decides from that chain which terminal hosts the session, and whether it runs
//!   inside `tmux`.
//! - [`backends`]: one [`TerminalBackend`] per host (tmux, Terminal.app, iTerm2, WezTerm, kitty,
//!   other macOS apps, an unidentified TTY), each able to focus the session and type into it.
//! - Orchestration: [`focus_session`] brings a session's tab to the front;
//!   [`deliver_message`] validates a message ([`sanitize_message`], [`ensure_sendable`]) and
//!   types it into the session without stealing focus, one message at a time per terminal
//!   ([`DeliveryLocks`]); [`launch_in_terminal`] opens a new
//!   terminal tab/pane/window running a coding-agent CLI, and [`check_launch_in_terminal`]
//!   tells beforehand whether there is a terminal to open it in.

pub mod backends;
mod deliver;
mod delivery_lock;
mod error;
mod focus;
pub mod host;
mod launch;
mod message;
pub mod process;
pub mod runner;
mod shell_line;

#[cfg(any(test, feature = "test-support"))]
pub mod testing;

pub use backends::{SessionTarget, TerminalBackend};
pub use deliver::{VerifyTarget, deliver_message, deliver_message_with};
pub use delivery_lock::DeliveryLocks;
pub use error::TerminalError;
pub use focus::{SwitchOutcome, focus_session, focus_session_with};
pub use launch::{
    LaunchCommand, check_launch_in_terminal, check_launch_in_terminal_with, launch_in_terminal,
    launch_in_terminal_with,
};
pub use message::{MAX_MESSAGE_CHARS, SanitizedMessage, ensure_sendable, sanitize_message};
pub use runner::{
    CommandOutput, CommandRunner, CommandSpec, DEFAULT_COMMAND_TIMEOUT, MAX_OUTPUT_BYTES, RunError,
    SystemRunner, cancel_commands,
};

/// The operating system family, which decides which backends can work at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// macOS: AppleScript-driven terminals (Terminal.app, iTerm2) and app activation work.
    MacOs,
    /// Any other OS: only the CLI-driven backends (tmux, WezTerm, kitty) work.
    Other,
}

impl Platform {
    /// The platform this binary was compiled for.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Other
        }
    }

    /// Whether this is macOS.
    pub const fn is_macos(self) -> bool {
        matches!(self, Self::MacOs)
    }
}

/// Everything a backend needs from the outside world: how to run commands, and which OS it is.
#[derive(Clone, Copy)]
pub struct TerminalEnv<'a> {
    /// Runs external commands (and paces them).
    pub runner: &'a dyn CommandRunner,
    /// The OS the commands run on.
    pub platform: Platform,
}

static SYSTEM_RUNNER: SystemRunner = SystemRunner::new();

impl TerminalEnv<'static> {
    /// The real environment: [`SystemRunner`] on the current [`Platform`].
    pub fn system() -> Self {
        Self {
            runner: &SYSTEM_RUNNER,
            platform: Platform::current(),
        }
    }
}

impl std::fmt::Debug for TerminalEnv<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalEnv")
            .field("platform", &self.platform)
            .finish_non_exhaustive()
    }
}
