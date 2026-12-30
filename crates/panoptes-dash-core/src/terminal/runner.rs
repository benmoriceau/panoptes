//! Running external commands with a hard timeout and a limit on their output, behind a trait
//! tests can fake, and stopping them all when the process exits ([`cancel_commands`]).
//!
//! A command that is stopped goes with every process it started: each one runs in a process group
//! of its own, which is killed as a whole.

use crate::display_text::clean_text;
use std::io::{self, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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

/// Kills every command that a [`SystemRunner`] of this process is running, along with the
/// processes those started, and makes every later one fail without starting, with
/// [`RunError::Cancelled`].
///
/// This cannot be undone: it is for a process about to exit, which must neither wait for a slow
/// command nor leave it behind. First let whatever must not be cut short finish (a message
/// being typed, a session being stopped to be relaunched), since its commands stop too.
///
/// Returns at once, with the commands killed: the process may exit right away. If it does not,
/// each one is reaped by the thread running it, within a few milliseconds.
pub fn cancel_commands() {
    COMMANDS.cancel();
}

/// The commands of this process.
static COMMANDS: Commands = Commands::new();

/// The commands being run, so that all of them can be stopped at once.
///
/// Each command leads a process group of its own, whose id is its PID. Killing the group also
/// reaches the processes that the command started. It keeps `Ctrl+C` in the terminal from
/// reaching the command too, so the process has to stop its commands itself when it is
/// interrupted.
#[derive(Debug)]
struct Commands {
    /// Set by [`Self::cancel`], never cleared.
    cancelled: AtomicBool,
    /// PIDs of the commands started and not reaped yet. Until then the system gives their
    /// number to no other process, so signalling it cannot hit a stranger.
    unreaped: Mutex<Vec<u32>>,
}

impl Commands {
    const fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            unreaped: Mutex::new(Vec::new()),
        }
    }

    fn cancel(&self) {
        // Before looking at the list: a command added to it later finds the flag set.
        self.cancelled.store(true, Ordering::SeqCst);
        for &pid in self.unreaped().iter() {
            kill_group(pid);
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Starts `command` as the leader of a new process group.
    fn start(&'static self, command: &mut Command) -> io::Result<Started> {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(command, 0);
        let child = command.spawn()?;
        self.unreaped().push(child.id());
        Ok(Started {
            child,
            commands: self,
        })
    }

    fn unreaped(&self) -> MutexGuard<'_, Vec<u32>> {
        self.unreaped.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A command that was started by [`Commands::start`].
#[derive(Debug)]
struct Started {
    child: Child,
    commands: &'static Commands,
}

impl Started {
    /// Reaps the command if it has exited. What it left running is not touched.
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        // The list is locked across both steps, so nobody signals a PID that was just freed.
        let mut unreaped = self.commands.unreaped();
        let status = self.child.try_wait()?;
        if status.is_some() {
            unreaped.retain(|&pid| pid != self.child.id());
        }
        Ok(status)
    }

    /// Kills the command and the processes it started, unless it has been reaped already.
    fn kill_and_reap(&mut self) {
        let pid = self.child.id();
        {
            let mut unreaped = self.commands.unreaped();
            let Some(at) = unreaped.iter().position(|&other| other == pid) else {
                return;
            };
            kill_group(pid);
            unreaped.swap_remove(at);
        }
        // Without process groups, this is what kills the command. Both calls fail only if it
        // is gone, which is the outcome we want anyway; the caller reports what got us here.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Kills every process in the group led by the unreaped command `pid`.
#[cfg(unix)]
fn kill_group(pid: u32) {
    use rustix::process::{Pid, Signal, kill_process_group};
    if let Some(group) = i32::try_from(pid).ok().and_then(Pid::from_raw) {
        // Fails only if every process in the group has exited.
        let _ = kill_process_group(group, Signal::KILL);
    }
}

/// There are no process groups: [`Started::kill_and_reap`] kills the command alone.
#[cfg(not(unix))]
fn kill_group(_pid: u32) {}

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

/// How often a helper thread waiting on a pipe checks whether it still has to.
const CLOSING_CHECK_INTERVAL: Duration = Duration::from_millis(50);

/// The most bytes that a pipe ready for writing is sure to take without blocking: the smallest
/// `PIPE_BUF` that POSIX allows, which is that of macOS.
const PIPE_PIECE: usize = 512;

/// What the helper threads serving the pipes of a command share with the thread running it.
#[derive(Debug, Default)]
struct PipeState {
    /// The command is over: stop as soon as the pipe is not ready, instead of waiting for its
    /// end, which may never come.
    closing: AtomicBool,
    /// The command printed more than is accepted.
    over_limit: AtomicBool,
}

/// Reads `pipe` to its end, or, once the pipes are closing, until nothing is waiting in it. Past
/// `limit` bytes it sets `over_limit` and stops, which closes the pipe and gives up on what was
/// read.
fn read_all(mut pipe: impl Read + Pipe, limit: usize, state: &PipeState) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        // Read before looking at the pipe: what the command wrote before it was over counts.
        let closing = state.closing.load(Ordering::Relaxed);
        let patience = if closing {
            Duration::ZERO
        } else {
            CLOSING_CHECK_INTERVAL
        };
        if !pipe.is_readable_within(patience)? {
            if closing {
                return Ok(output);
            }
            continue;
        }
        match pipe.read(&mut chunk) {
            Ok(0) => return Ok(output),
            Ok(len) => output.extend_from_slice(&chunk[..len]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
        if output.len() > limit {
            state.over_limit.store(true, Ordering::Relaxed);
            return Ok(Vec::new());
        }
    }
}

/// Writes all of `bytes` to `pipe`, then closes it. Fails if the pipes are closing while nobody
/// reads the rest.
fn write_all(mut pipe: impl Write + Pipe, bytes: &[u8], state: &PipeState) -> io::Result<()> {
    for piece in bytes.chunks(PIPE_PIECE) {
        while !pipe.is_writable_within(CLOSING_CHECK_INTERVAL)? {
            if state.closing.load(Ordering::Relaxed) {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "the command did not read all of its input",
                ));
            }
        }
        pipe.write_all(piece)?;
    }
    Ok(())
}

/// Our end of a pipe, which can be waited on for a limited time.
#[cfg(unix)]
trait Pipe: std::os::fd::AsFd + Sized {
    /// Whether a read would return within `timeout`: there is data, or the end of the pipe.
    fn is_readable_within(&self, timeout: Duration) -> io::Result<bool> {
        is_ready_within(self, rustix::event::PollFlags::IN, timeout)
    }

    /// Whether a write of up to [`PIPE_PIECE`] bytes would return within `timeout`.
    fn is_writable_within(&self, timeout: Duration) -> io::Result<bool> {
        is_ready_within(self, rustix::event::PollFlags::OUT, timeout)
    }
}

#[cfg(unix)]
impl<T: std::os::fd::AsFd> Pipe for T {}

#[cfg(unix)]
fn is_ready_within(
    pipe: &impl std::os::fd::AsFd,
    events: rustix::event::PollFlags,
    timeout: Duration,
) -> io::Result<bool> {
    use rustix::event::{PollFd, Timespec, poll};
    let timeout = Timespec::try_from(timeout).map_err(io::Error::other)?;
    loop {
        match poll(&mut [PollFd::new(pipe, events)], Some(&timeout)) {
            Ok(ready) => return Ok(ready > 0),
            Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(err.into()),
        }
    }
}

/// Without `poll`, a helper thread stays blocked on its pipe until the pipe's end.
#[cfg(not(unix))]
trait Pipe {
    fn is_readable_within(&self, _timeout: Duration) -> io::Result<bool> {
        Ok(true)
    }

    fn is_writable_within(&self, _timeout: Duration) -> io::Result<bool> {
        Ok(true)
    }
}

#[cfg(not(unix))]
impl<T> Pipe for T {}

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

/// The result of a helper thread of a command that has exited. When its pipe has not reached its
/// end at `settle_by`, the thread is told to stop there.
///
/// `None` means that it did not even do that, which can only happen without `poll`.
fn collect<T>(
    done: &Receiver<io::Result<T>>,
    pipes: &PipeState,
    settle_by: Instant,
) -> Option<io::Result<T>> {
    /// Far more than a helper thread needs to notice, even on a loaded machine.
    const NOTICE_TIME: Duration = Duration::from_secs(5);

    done.recv_timeout(settle_by.saturating_duration_since(Instant::now()))
        .or_else(|_| {
            pipes.closing.store(true, Ordering::Relaxed);
            done.recv_timeout(NOTICE_TIME)
        })
        .ok()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::provider_support::process::is_process_alive;
    use rstest::rstest;
    use rustix::process::{Pid, Signal, kill_process};
    use std::path::Path;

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

    /// Waits for `condition` to hold, for at most 20 s.
    fn wait_until(what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting: {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn read_pid(file: &Path) -> u32 {
        std::fs::read_to_string(file)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    #[test]
    fn cancelling_kills_and_reaps_the_running_command() {
        static MINE: Commands = Commands::new();
        let dir = tempfile::TempDir::new().unwrap();
        let pid_file = dir.path().join("pid");
        let spec = sh("echo $$ > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"; exec sleep 60")
            .arg("sh")
            .arg(pid_file.to_str().unwrap())
            .timeout(Duration::from_secs(60));

        let command = thread::spawn(move || SystemRunner::of(&MINE).run(&spec));
        wait_until("the command starts", || pid_file.exists());
        let pid = read_pid(&pid_file);
        assert!(is_process_alive(pid));

        let cancelled_at = Instant::now();
        MINE.cancel();
        let err = command.join().unwrap().unwrap_err();

        assert!(
            matches!(err, RunError::Cancelled { ref program } if program == "sh"),
            "{err}"
        );
        assert!(cancelled_at.elapsed() < Duration::from_secs(20));
        // A zombie would still count as alive.
        assert!(!is_process_alive(pid));
        assert!(MINE.unreaped().is_empty());
    }

    /// Ways to stop a command before it is done.
    #[derive(Debug, Clone, Copy)]
    enum Stop {
        Timeout,
        TooMuchOutput,
        Cancel,
    }

    /// The helper would otherwise keep running, and keep the pipes of the command open.
    #[rstest]
    fn stopping_a_command_kills_the_processes_it_started(
        #[values(Stop::Timeout, Stop::TooMuchOutput, Stop::Cancel)] stop: Stop,
    ) {
        static MINE: Commands = Commands::new();
        let dir = tempfile::TempDir::new().unwrap();
        let pid_file = dir.path().join("pid");
        let flood = match stop {
            Stop::TooMuchOutput => "printf %2000s; ",
            _ => "",
        };
        let script = format!(
            "sleep 60 & echo $! > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"; {flood}wait; echo survived"
        );
        let timeout = match stop {
            Stop::Timeout => Duration::from_secs(3),
            _ => Duration::from_secs(60),
        };
        let spec = sh(&script)
            .arg("sh")
            .arg(pid_file.to_str().unwrap())
            .timeout(timeout);
        // Only the case that cancels may do so for the others, which run at the same time.
        let runner = match stop {
            Stop::Cancel => SystemRunner::of(&MINE),
            _ => runner_with_limit(1000),
        };

        let command = thread::spawn(move || runner.run(&spec));
        wait_until("the helper starts", || pid_file.exists());
        if matches!(stop, Stop::Cancel) {
            MINE.cancel();
        }
        let err = command.join().unwrap().unwrap_err();

        match stop {
            Stop::Timeout => assert!(matches!(err, RunError::TimedOut { .. }), "{err}"),
            Stop::TooMuchOutput => assert!(matches!(err, RunError::OutputTooLarge { .. }), "{err}"),
            Stop::Cancel => assert!(matches!(err, RunError::Cancelled { .. }), "{err}"),
        }
        // Its new parent reaps it, a moment after it dies.
        let helper = read_pid(&pid_file);
        wait_until("the helper is gone", || !is_process_alive(helper));
    }

    /// As a command does that launches a terminal which stays open. The process it leaves holds
    /// the pipes, so their end never comes.
    #[test]
    fn a_command_that_succeeds_may_leave_a_process_running() {
        let started_at = Instant::now();
        let out = SystemRunner::new()
            .run(&sh("sleep 60 & echo $!").timeout(Duration::from_secs(30)))
            .unwrap();
        assert!(started_at.elapsed() < Duration::from_secs(20));
        assert!(out.success);

        let left: u32 = out.stdout_text().trim().parse().unwrap();
        assert!(is_process_alive(left));
        kill_process(
            Pid::from_raw(i32::try_from(left).unwrap()).unwrap(),
            Signal::KILL,
        )
        .unwrap();
    }

    #[test]
    fn a_command_leads_its_own_process_group() {
        let out = SystemRunner::new()
            .run(&sh("echo $$; ps -o pgid= -p $$"))
            .unwrap();
        let text = out.stdout_text();
        let ids: Vec<_> = text.split_whitespace().collect();
        assert!(matches!(ids[..], [pid, group] if pid == group), "{text}");
    }

    /// Runs `job` with a pipe state on another thread, checks that it waits, then closes the pipes
    /// and returns its result.
    fn finish_by_closing<T: Send + 'static>(
        job: impl FnOnce(&PipeState) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let state = Arc::new(PipeState::default());
        let shared = Arc::clone(&state);
        let done = spawn_io(move || job(&shared));
        assert!(done.recv_timeout(CLOSING_CHECK_INTERVAL * 4).is_err());
        state.closing.store(true, Ordering::Relaxed);
        done.recv_timeout(Duration::from_secs(20))
            .expect("the thread ends although the other end of the pipe stays open")
    }

    #[test]
    fn a_reader_ends_with_what_was_written_when_the_pipe_never_does() {
        let (reader, mut writer) = io::pipe().unwrap();
        writer.write_all(b"written").unwrap();
        let output = finish_by_closing(move |state| read_all(reader, 1000, state)).unwrap();
        assert_eq!(output, b"written");
        drop(writer);
    }

    #[test]
    fn a_writer_ends_when_nobody_reads_the_pipe() {
        let (reader, writer) = io::pipe().unwrap();
        let more_than_a_pipe_holds = vec![b'x'; 4 * 1024 * 1024];
        let err = finish_by_closing(move |state| write_all(writer, &more_than_a_pipe_holds, state))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        drop(reader);
    }

    #[test]
    fn passes_more_through_the_pipes_than_they_hold() {
        let bytes: Vec<u8> = (0..1_000_000u32).map(|i| i.to_le_bytes()[0]).collect();
        let spec = CommandSpec::new("cat").stdin(bytes.clone());
        let out = SystemRunner::new().run(&spec).unwrap();
        assert!(out.stdout == bytes);
    }

    #[test]
    fn a_cancelled_runner_starts_nothing() {
        static MINE: Commands = Commands::new();
        MINE.cancel();
        let dir = tempfile::TempDir::new().unwrap();
        let marker = dir.path().join("started");
        let spec = CommandSpec::new("touch").arg(marker.to_str().unwrap());

        let err = SystemRunner::of(&MINE).run(&spec).unwrap_err();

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
