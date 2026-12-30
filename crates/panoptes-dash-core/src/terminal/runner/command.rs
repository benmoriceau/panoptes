//! What an external command is and what comes of it: [`CommandSpec`], [`CommandOutput`] and
//! [`RunError`], and the [`CommandRunner`] trait between them.

use crate::display_text::clean_text;
use std::io;
use std::thread;
use std::time::Duration;
use thiserror::Error;

/// How long any external command may run before it is killed.
///
/// `osascript` can block indefinitely while macOS shows its Automation permission prompt;
/// without a limit the UI would show "Sending…" forever.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// One external command invocation: program, argv, optional stdin, and a timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    /// The program to run, looked up on `PATH`.
    pub program: String,
    /// Arguments, passed as argv (never through a shell).
    pub args: Vec<String>,
    /// Bytes written to the command's stdin; `None` gives it an empty stdin.
    pub stdin: Option<Vec<u8>>,
    /// The command is killed once this much time has passed.
    pub timeout: Duration,
}

impl CommandSpec {
    /// A command with no arguments, no stdin and the [`DEFAULT_COMMAND_TIMEOUT`].
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            stdin: None,
            timeout: DEFAULT_COMMAND_TIMEOUT,
        }
    }

    /// Appends one argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Appends several arguments.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Sets the bytes written to stdin.
    #[must_use]
    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(bytes.into());
        self
    }

    /// Overrides the timeout.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The full argv, program first.
    pub fn argv(&self) -> Vec<&str> {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .collect()
    }
}

/// What a finished command produced.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandOutput {
    /// Whether the command exited with status 0.
    pub success: bool,
    /// Everything written to stdout.
    pub stdout: Vec<u8>,
    /// Everything written to stderr.
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    /// A successful run that printed `stdout`.
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            success: true,
            stdout: stdout.into(),
            stderr: Vec::new(),
        }
    }

    /// A failed run that printed `stderr`.
    pub fn failed(stderr: impl Into<Vec<u8>>) -> Self {
        Self {
            success: false,
            stdout: Vec::new(),
            stderr: stderr.into(),
        }
    }

    /// stdout as (lossily decoded) text.
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// stderr as (lossily decoded) text, trimmed and without terminal control codes: it is
    /// quoted in errors and logs.
    pub fn stderr_text(&self) -> String {
        clean_text(&String::from_utf8_lossy(&self.stderr))
            .trim()
            .to_string()
    }
}

/// Why a command could not be run to completion.
#[derive(Debug, Error)]
pub enum RunError {
    /// The program could not be started (usually: not installed).
    #[error("failed to launch {program}: {source}")]
    Spawn {
        /// The program that failed to start.
        program: String,
        /// The OS error.
        #[source]
        source: io::Error,
    },
    /// The program ran longer than its timeout and was killed.
    #[error("{program} did not finish within {} s and was stopped", timeout.as_secs_f32())]
    TimedOut {
        /// The program that was killed.
        program: String,
        /// The timeout it exceeded.
        timeout: Duration,
    },
    /// The program was killed, or not started at all, because of
    /// [`cancel_commands`](super::cancel_commands).
    #[error("{program} was stopped because the process is exiting")]
    Cancelled {
        /// The program that was stopped.
        program: String,
    },
    /// The program printed more than is accepted and was killed.
    #[error("{program} printed more than {limit} bytes and was stopped")]
    OutputTooLarge {
        /// The program that was killed.
        program: String,
        /// The most it may print on stdout or on stderr, in bytes.
        limit: usize,
    },
    /// Talking to the running program failed.
    #[error("I/O error while running {program}: {source}")]
    Io {
        /// The program being run.
        program: String,
        /// The OS error.
        #[source]
        source: io::Error,
    },
}

/// Runs external commands. Every `std::process::Command` in [`crate::terminal`] goes through
/// this trait so tests can assert the exact argv and stdin without touching real terminals.
pub trait CommandRunner: Send + Sync {
    /// Runs `spec` to completion (or until its timeout) and returns its output.
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, RunError>;

    /// Waits between two commands, e.g. so a pasted message is processed before Enter arrives.
    /// Fakes override this to record the pause instead of sleeping.
    fn pause(&self, duration: Duration) {
        thread::sleep(duration);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_text_loses_its_control_codes() {
        let out = CommandOutput::failed("\x1b[31merror:\x1b[0m bad\r\nusage\x07\n");
        assert_eq!(out.stderr_text(), "error: bad\nusage");
    }

    #[test]
    fn builder_records_program_args_stdin_and_timeout() {
        let spec = CommandSpec::new("tmux")
            .args(["send-keys", "-t"])
            .arg("%1")
            .stdin("x")
            .timeout(Duration::from_secs(1));
        assert_eq!(spec.argv(), ["tmux", "send-keys", "-t", "%1"]);
        assert_eq!(spec.stdin.as_deref(), Some(&b"x"[..]));
        assert_eq!(spec.timeout, Duration::from_secs(1));
    }
}
