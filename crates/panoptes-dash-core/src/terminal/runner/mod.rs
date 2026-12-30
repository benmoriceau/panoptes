//! Running external commands with a hard timeout and a limit on their output, behind a trait
//! tests can fake, and stopping them all when the process exits ([`cancel_commands`]).
//!
//! A command that is stopped goes with every process it started: each one runs in a process group
//! of its own, which is killed as a whole.
//!
//! [`SystemRunner`], which runs the commands for real, is here. Its parts:
//!
//! - `command`: what a command, its output, its failure and a [`CommandRunner`] are.
//! - `process_group`: keeping track of the running commands, and killing them.
//! - `pipes`: the threads that write the stdin of a command and read what it prints.

mod command;
mod pipes;
mod process_group;
#[cfg(all(test, unix))]
mod tests;

pub use command::{CommandOutput, CommandRunner, CommandSpec, DEFAULT_COMMAND_TIMEOUT, RunError};
pub use process_group::cancel_commands;

use pipes::{PipeState, collect, read_all, spawn_io, write_all};
use process_group::{COMMANDS, Commands, Started};
use std::io;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

/// Most bytes accepted from a command on each of stdout and stderr.
///
/// Most commands print a few lines (`ps`, `osascript`) or up to some hundred kilobytes
/// (`tmux list-panes`, `lsof`, `kitty @ ls`, the usage lookups). The largest output is
/// `sqlite3 -json` listing every Antigravity conversation, at about a kilobyte each: this is
/// room for some thirty thousand of them.
pub const MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

/// The production [`CommandRunner`]: spawns real processes, and kills them on timeout, when they
/// print more than [`MAX_OUTPUT_BYTES`], or on [`cancel_commands`].
///
/// A command is killed together with the processes it started. Once it has exited by itself, it
/// is finished: what it leaves running in the background (say, a terminal it launched) is
/// neither waited for nor killed.
#[derive(Debug, Clone, Copy)]
pub struct SystemRunner {
    poll_interval: Duration,
    max_output_bytes: usize,
    commands: &'static Commands,
}

impl SystemRunner {
    /// A runner that checks for exit every 10 ms.
    pub const fn new() -> Self {
        Self::of(&COMMANDS)
    }

    /// A runner whose commands are among `commands`, so that a test can cancel its own only.
    const fn of(commands: &'static Commands) -> Self {
        Self {
            poll_interval: Duration::from_millis(10),
            max_output_bytes: MAX_OUTPUT_BYTES,
            commands,
        }
    }
}

/// How waiting for a command ended.
enum Waited {
    Exited(ExitStatus),
    OverLimit,
    TimedOut,
    Cancelled,
}

impl Default for SystemRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandRunner for SystemRunner {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, RunError> {
        let pipes = Arc::new(PipeState::default());
        let result = self.run_with(spec, &pipes);
        pipes.closing.store(true, Ordering::Relaxed);
        result
    }
}

impl SystemRunner {
    fn run_with(
        &self,
        spec: &CommandSpec,
        pipes: &Arc<PipeState>,
    ) -> Result<CommandOutput, RunError> {
        let program = spec.program.clone();
        if self.commands.is_cancelled() {
            return Err(RunError::Cancelled { program });
        }
        let io_err = |source| RunError::Io {
            program: program.clone(),
            source,
        };
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .stdin(if spec.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut started = self
            .commands
            .start(&mut command)
            .map_err(|source| RunError::Spawn {
                program: program.clone(),
                source,
            })?;

        // Write stdin and drain both pipes on helper threads, so neither side can block the
        // timeout loop below on a full pipe.
        let stdin_done = match (spec.stdin.clone(), started.child.stdin.take()) {
            (Some(bytes), Some(pipe)) => {
                let pipes = Arc::clone(pipes);
                Some(spawn_io(move || write_all(pipe, &bytes, &pipes)))
            }
            _ => None,
        };
        let limit = self.max_output_bytes;
        let too_large = || RunError::OutputTooLarge {
            program: program.clone(),
            limit,
        };
        let stdout = started.child.stdout.take().map(|pipe| {
            let pipes = Arc::clone(pipes);
            spawn_io(move || read_all(pipe, limit, &pipes))
        });
        let stderr = started.child.stderr.take().map(|pipe| {
            let pipes = Arc::clone(pipes);
            spawn_io(move || read_all(pipe, limit, &pipes))
        });

        let timed_out = || RunError::TimedOut {
            program: program.clone(),
            timeout: spec.timeout,
        };
        let deadline = Instant::now() + spec.timeout;
        let stopped = match self.wait_until(&mut started, deadline, &pipes.over_limit) {
            Ok(Waited::Exited(status)) => Ok(status),
            Ok(Waited::OverLimit) => Err(too_large()),
            Ok(Waited::TimedOut) => Err(timed_out()),
            Ok(Waited::Cancelled) => Err(RunError::Cancelled {
                program: program.clone(),
            }),
            Err(source) => Err(io_err(source)),
        };
        let status = stopped.inspect_err(|_| started.kill_and_reap())?;

        let settle_by = Instant::now() + SETTLE_TIME;
        if let Some(done) = stdin_done {
            let written = collect(&done, pipes, settle_by).ok_or_else(timed_out)?;
            // A command that exits without reading all its stdin reports that via its status;
            // a write error only matters when the command claims success.
            if status.success() {
                written.map_err(io_err)?;
            }
        }
        let output = |done: Option<Receiver<io::Result<Vec<u8>>>>| match done {
            Some(done) => collect(&done, pipes, settle_by)
                .ok_or_else(timed_out)?
                .map_err(io_err),
            None => Ok(Vec::new()),
        };
        let stdout = output(stdout)?;
        let stderr = output(stderr)?;
        // The command may have exited before the readers got to the end of its output.
        if pipes.over_limit.load(Ordering::Relaxed) {
            return Err(too_large());
        }
        Ok(CommandOutput {
            success: status.success(),
            stdout,
            stderr,
        })
    }

    /// Polls `started` until it exits, has printed too much (`over_limit`), `deadline` passes or
    /// the commands are cancelled.
    fn wait_until(
        &self,
        started: &mut Started,
        deadline: Instant,
        over_limit: &AtomicBool,
    ) -> io::Result<Waited> {
        loop {
            if let Some(status) = started.try_wait()? {
                // Cancelling kills the command from another thread, which looks like a failure.
                return Ok(if self.commands.is_cancelled() && !status.success() {
                    Waited::Cancelled
                } else {
                    Waited::Exited(status)
                });
            }
            if self.commands.is_cancelled() {
                return Ok(Waited::Cancelled);
            }
            if over_limit.load(Ordering::Relaxed) {
                return Ok(Waited::OverLimit);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(Waited::TimedOut);
            }
            thread::sleep(self.poll_interval.min(deadline - now));
        }
    }
}

/// How long the pipes of a command that has exited may take to reach their end.
///
/// They normally do at once. A process that the command left in the background can hold them
/// open for as long as it lives; by then, all that the command itself wrote has been read.
const SETTLE_TIME: Duration = Duration::from_millis(250);
