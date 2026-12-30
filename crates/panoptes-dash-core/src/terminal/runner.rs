//! Running external commands with a hard timeout and a limit on their output, behind a trait
//! tests can fake, and stopping them all when the process exits ([`cancel_commands`]).

use crate::display_text::clean_text;
use std::io::{self, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};
use thiserror::Error;

/// How long any external command may run before it is killed.
///
/// `osascript` can block indefinitely while macOS shows its Automation permission prompt;
/// without a limit the UI would show "Sending…" forever.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Most bytes accepted from a command on each of stdout and stderr.
///
/// Most commands print a few lines (`ps`, `osascript`) or up to some hundred kilobytes
/// (`tmux list-panes`, `lsof`, `kitty @ ls`, the usage lookups). The largest output is
/// `sqlite3 -json` listing every Antigravity conversation, at about a kilobyte each: this is
/// room for some thirty thousand of them.
pub const MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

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
    /// The program was killed, or not started at all, because of [`cancel_commands`].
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

/// Set by [`cancel_commands`], never cleared.
static CANCELLED: AtomicBool = AtomicBool::new(false);

/// Kills every command that a [`SystemRunner`] of this process is running, and makes every later
/// one fail without starting, with [`RunError::Cancelled`].
///
/// This cannot be undone: it is for a process about to exit, which must neither wait for a slow
/// command nor leave it behind. First let whatever must not be cut short finish (a message
/// being typed, a session being stopped to be relaunched), since its commands stop too.
///
/// Returns at once. Each command is killed and reaped by the thread running it, within a few
/// milliseconds.
pub fn cancel_commands() {
    CANCELLED.store(true, Ordering::Relaxed);
}

/// The production [`CommandRunner`]: spawns real processes, and kills them on timeout, when they
/// print more than [`MAX_OUTPUT_BYTES`], or on [`cancel_commands`].
#[derive(Debug, Clone, Copy)]
pub struct SystemRunner {
    poll_interval: Duration,
    max_output_bytes: usize,
    cancelled: &'static AtomicBool,
}

impl SystemRunner {
    /// A runner that checks for exit every 10 ms.
    pub const fn new() -> Self {
        Self::cancelled_by(&CANCELLED)
    }

    /// A runner stopped by `cancelled`, so that a test does not stop the commands of others.
    const fn cancelled_by(cancelled: &'static AtomicBool) -> Self {
        Self {
            poll_interval: Duration::from_millis(10),
            max_output_bytes: MAX_OUTPUT_BYTES,
            cancelled,
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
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
        let program = spec.program.clone();
        if self.is_cancelled() {
            return Err(RunError::Cancelled { program });
        }
        let io_err = |source| RunError::Io {
            program: program.clone(),
            source,
        };
        let mut child = Command::new(&spec.program)
            .args(&spec.args)
            .stdin(if spec.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| RunError::Spawn {
                program: program.clone(),
                source,
            })?;

        // Write stdin and drain both pipes on helper threads, so neither side can block the
        // timeout loop below on a full pipe.
        let stdin_done = match (spec.stdin.clone(), child.stdin.take()) {
            (Some(bytes), Some(mut pipe)) => Some(spawn_io(move || pipe.write_all(&bytes))),
            _ => None,
        };
        let limit = self.max_output_bytes;
        let over_limit = Arc::new(AtomicBool::new(false));
        let too_large = || RunError::OutputTooLarge {
            program: program.clone(),
            limit,
        };
        let stdout = child.stdout.take().map(|pipe| {
            let over_limit = Arc::clone(&over_limit);
            spawn_io(move || read_all(pipe, limit, &over_limit))
        });
        let stderr = child.stderr.take().map(|pipe| {
            let over_limit = Arc::clone(&over_limit);
            spawn_io(move || read_all(pipe, limit, &over_limit))
        });

        let deadline = Instant::now() + spec.timeout;
        let status = match self.wait_until(&mut child, deadline, &over_limit) {
            Ok(Waited::Exited(status)) => status,
            Ok(Waited::OverLimit) => {
                kill_and_reap(&mut child);
                return Err(too_large());
            }
            Ok(Waited::TimedOut) => {
                kill_and_reap(&mut child);
                return Err(RunError::TimedOut {
                    program,
                    timeout: spec.timeout,
                });
            }
            Ok(Waited::Cancelled) => {
                kill_and_reap(&mut child);
                return Err(RunError::Cancelled { program });
            }
            Err(source) => {
                kill_and_reap(&mut child);
                return Err(io_err(source));
            }
        };

        let timed_out = || RunError::TimedOut {
            program: program.clone(),
            timeout: spec.timeout,
        };
        if let Some(done) = stdin_done {
            let written = collect(&done, deadline).ok_or_else(timed_out)?;
            // A command that exits without reading all its stdin reports that via its status;
            // a write error only matters when the command claims success.
            if status.success() {
                written.map_err(io_err)?;
            }
        }
        let stdout = match stdout {
            Some(rx) => collect(&rx, deadline)
                .ok_or_else(timed_out)?
                .map_err(io_err)?,
            None => Vec::new(),
        };
        let stderr = match stderr {
            Some(rx) => collect(&rx, deadline)
                .ok_or_else(timed_out)?
                .map_err(io_err)?,
            None => Vec::new(),
        };
        // The command may have exited before the readers got to the end of its output.
        if over_limit.load(Ordering::Relaxed) {
            return Err(too_large());
        }
        Ok(CommandOutput {
            success: status.success(),
            stdout,
            stderr,
        })
    }
}

impl SystemRunner {
    /// Polls `child` until it exits, has printed too much (`over_limit`), `deadline` passes or the
    /// runner is cancelled.
    fn wait_until(
        &self,
        child: &mut Child,
        deadline: Instant,
        over_limit: &AtomicBool,
    ) -> io::Result<Waited> {
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(Waited::Exited(status));
            }
            if self.is_cancelled() {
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

/// Reads `pipe` to its end. Past `limit` bytes it sets `over_limit` and stops, which closes the
/// pipe and gives up on what was read.
fn read_all(pipe: impl Read, limit: usize, over_limit: &AtomicBool) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    pipe.take(limit as u64 + 1).read_to_end(&mut buf)?;
    if buf.len() > limit {
        over_limit.store(true, Ordering::Relaxed);
        return Ok(Vec::new());
    }
    Ok(buf)
}

/// Runs `job` on a detached thread and returns a channel carrying its result.
fn spawn_io<T: Send + 'static>(
    job: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Receiver<io::Result<T>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        // The receiver is gone only if `run` already gave up on this command.
        let _ = tx.send(job());
    });
    rx
}

/// Waits for a helper thread's result until `deadline`. `None` means it did not finish in time
/// (e.g. a grandchild process still holds the pipe open).
fn collect<T>(rx: &Receiver<io::Result<T>>, deadline: Instant) -> Option<io::Result<T>> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    rx.recv_timeout(remaining.max(Duration::from_millis(50)))
        .ok()
}

fn kill_and_reap(child: &mut Child) {
    // Both calls fail only if the child already exited and was reaped, which is the outcome
    // we want anyway; the caller reports what got us here.
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::provider_support::process::is_process_alive;

    fn sh(script: &str) -> CommandSpec {
        CommandSpec::new("sh").arg("-c").arg(script)
    }

    #[test]
    fn captures_stdout_stderr_and_exit_status() {
        let out = SystemRunner::new()
            .run(&sh("printf out; printf err >&2; exit 3"))
            .unwrap();
        assert!(!out.success);
        assert_eq!(out.stdout_text(), "out");
        assert_eq!(out.stderr_text(), "err");
    }

    #[test]
    fn stderr_text_loses_its_control_codes() {
        let out = CommandOutput::failed("\x1b[31merror:\x1b[0m bad\r\nusage\x07\n");
        assert_eq!(out.stderr_text(), "error: bad\nusage");
    }

    #[test]
    fn reports_success_for_zero_exit() {
        let out = SystemRunner::new().run(&sh("true")).unwrap();
        assert!(out.success);
    }

    #[test]
    fn pipes_stdin_to_the_command() {
        let spec = CommandSpec::new("cat").stdin(b"hello\r".to_vec());
        let out = SystemRunner::new().run(&spec).unwrap();
        assert_eq!(out.stdout, b"hello\r");
    }

    #[test]
    fn gives_an_empty_stdin_when_none_is_set() {
        let out = SystemRunner::new().run(&CommandSpec::new("cat")).unwrap();
        assert!(out.success);
        assert!(out.stdout.is_empty());
    }

    #[test]
    fn kills_a_command_that_outlives_its_timeout() {
        let spec = CommandSpec::new("sleep")
            .arg("30")
            .timeout(Duration::from_millis(100));
        let started = Instant::now();
        let err = SystemRunner::new().run(&spec).unwrap_err();
        assert!(
            matches!(err, RunError::TimedOut { ref program, .. } if program == "sleep"),
            "{err}"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// A runner that accepts at most `bytes` of output.
    fn runner_with_limit(bytes: usize) -> SystemRunner {
        SystemRunner {
            max_output_bytes: bytes,
            ..SystemRunner::new()
        }
    }

    fn is_too_large(result: &Result<CommandOutput, RunError>, expected: usize) -> bool {
        matches!(result, Err(RunError::OutputTooLarge { limit, .. }) if *limit == expected)
    }

    #[test]
    fn accepts_output_of_exactly_the_limit() {
        let out = runner_with_limit(1000)
            .run(&sh("printf %1000s; printf %1000s >&2"))
            .unwrap();
        assert_eq!((out.stdout.len(), out.stderr.len()), (1000, 1000));
    }

    #[test]
    fn refuses_output_one_byte_over_the_limit_even_after_the_command_exits() {
        for script in ["printf %1001s", "printf %1001s >&2"] {
            let result = runner_with_limit(1000).run(&sh(script));
            assert!(is_too_large(&result, 1000), "{script}");
        }
    }

    #[test]
    fn kills_a_command_that_never_stops_printing() {
        let started = Instant::now();
        let result = runner_with_limit(100_000).run(&CommandSpec::new("yes"));
        assert!(is_too_large(&result, 100_000), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// Closing its pipe would not end this command: it has nothing more to print.
    #[test]
    fn kills_a_command_that_lingers_after_printing_too_much() {
        let dir = tempfile::TempDir::new().unwrap();
        let pid_file = dir.path().join("pid");
        let script = r#"echo $$ > "$1"; printf %2000s; exec sleep 30"#;
        let spec = sh(script).arg("sh").arg(pid_file.to_str().unwrap());

        let started = Instant::now();
        let result = runner_with_limit(1000).run(&spec);

        assert!(is_too_large(&result, 1000), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let pid = pid.trim().parse().unwrap();
        assert!(!crate::provider_support::process::is_process_alive(pid));
    }

    #[test]
    fn cancelling_kills_and_reaps_the_running_command() {
        static CANCELLED: AtomicBool = AtomicBool::new(false);
        let dir = tempfile::TempDir::new().unwrap();
        let pid_file = dir.path().join("pid");
        let spec = sh("echo $$ > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"; exec sleep 60")
            .arg("sh")
            .arg(pid_file.to_str().unwrap())
            .timeout(Duration::from_secs(60));

        let command = thread::spawn(move || SystemRunner::cancelled_by(&CANCELLED).run(&spec));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !pid_file.exists() {
            assert!(Instant::now() < deadline, "the command never started");
            thread::sleep(Duration::from_millis(10));
        }
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(is_process_alive(pid));

        let cancelled_at = Instant::now();
        CANCELLED.store(true, Ordering::Relaxed);
        let err = command.join().unwrap().unwrap_err();

        assert!(
            matches!(err, RunError::Cancelled { ref program } if program == "sh"),
            "{err}"
        );
        assert!(cancelled_at.elapsed() < Duration::from_secs(20));
        // A zombie would still count as alive.
        assert!(!is_process_alive(pid));
    }

    #[test]
    fn a_cancelled_runner_starts_nothing() {
        static CANCELLED: AtomicBool = AtomicBool::new(true);
        let dir = tempfile::TempDir::new().unwrap();
        let marker = dir.path().join("started");
        let spec = CommandSpec::new("touch").arg(marker.to_str().unwrap());

        let err = SystemRunner::cancelled_by(&CANCELLED)
            .run(&spec)
            .unwrap_err();

        assert!(matches!(err, RunError::Cancelled { .. }), "{err}");
        assert!(!marker.exists());
    }

    #[test]
    fn reports_a_missing_program_as_a_spawn_error() {
        let err = SystemRunner::new()
            .run(&CommandSpec::new("panoptes-no-such-program"))
            .unwrap_err();
        assert!(matches!(err, RunError::Spawn { .. }), "{err}");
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
