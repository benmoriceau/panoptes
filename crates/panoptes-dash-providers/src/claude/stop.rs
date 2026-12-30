//! Stop-time verification: proof that a PID is still the session's own Claude Code process.
//!
//! Restarting a session sends `SIGTERM` to the PID in its pid file. That file can outlive its
//! process, and the OS may since have given the PID to any other program. A process is
//! therefore only stopped on positive evidence:
//! - it was already running at the pid file's `startedAt`: whoever had the PID at that moment
//!   wrote the file, and is still the one that has it;
//! - or, when the pid file has no `startedAt`, its command is the Claude Code CLI.
//!
//! Evidence that cannot be obtained (`ps` is missing, fails, or takes too long) counts as none.
//! This is stricter than sending a message (`send`), which goes on when `ps` cannot tell:
//! stopping the wrong process cannot be undone.

use super::discovery::PidSessionRecord;
use super::process_start::{pid_file_predates_process, process_start_ms};
use super::send::{read_live_record, refresh_snapshot};
use panoptes_dash_core::error::{RestartSessionError, SendError};
use panoptes_dash_core::terminal::{CommandRunner, CommandSpec};
use panoptes_dash_protocol::SessionSnapshot;
use std::path::Path;
use std::time::Duration;

/// How long `ps` may take.
const PS_TIMEOUT: Duration = Duration::from_secs(2);

/// Why a live process was not shown to be the session's own.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
enum IdentityError {
    #[error(
        "process {pid} seems to have started after the session did, so it may be another program"
    )]
    StartedLater { pid: u32 },
    #[error("cannot tell when process {pid} started, so it may be another program")]
    UnknownStart { pid: u32 },
    #[error("cannot tell what process {pid} runs, so it may be another program")]
    UnknownCommand { pid: u32 },
    #[error("process {pid} does not look like Claude Code, so it may be another program")]
    OtherCommand { pid: u32 },
}

/// Re-reads the pid file of `session` and returns the PID to stop, or `None` when the process
/// has exited already. That the PID is still the session's is checked last, so that stopping it
/// can follow immediately.
///
/// # Errors
/// - [`RestartSessionError::NotFound`]: not a Claude Code session, or the pid file no longer
///   describes this session (or cannot be parsed to tell).
/// - [`RestartSessionError::WaitingForInput`]: the session is blocked on a prompt.
/// - [`RestartSessionError::NotRestartable`]: the pid file cannot be read, or nothing proves
///   that its PID still belongs to the session's process.
pub(super) fn process_to_stop(
    sessions_dir: &Path,
    session: &SessionSnapshot,
    runner: &dyn CommandRunner,
    now_ms: u64,
) -> Result<Option<u32>, RestartSessionError> {
    let live = read_live_record(sessions_dir, session).and_then(|record| {
        refresh_snapshot(session, &record)?;
        Ok(record)
    });
    match live {
        Ok(record) => {
            prove_identity(&record, runner, now_ms)
                .map_err(|err| RestartSessionError::NotRestartable(err.to_string()))?;
            Ok(Some(record.pid))
        }
        Err(SendError::Closed) => Ok(None),
        Err(SendError::WaitingForInput { detail }) => {
            Err(RestartSessionError::WaitingForInput { detail })
        }
        Err(SendError::NotFound) => Err(RestartSessionError::NotFound),
        Err(SendError::Delivery(reason)) => Err(RestartSessionError::NotRestartable(reason)),
        Err(other) => Err(RestartSessionError::StopFailed(other.to_string())),
    }
}

/// Checks that the process now running as `record.pid` is the one that wrote `record`.
fn prove_identity(
    record: &PidSessionRecord,
    runner: &dyn CommandRunner,
    now_ms: u64,
) -> Result<(), IdentityError> {
    let pid = record.pid;
    if let Some(started_at) = record.started_at {
        let process_start =
            process_start_ms(runner, pid, now_ms).ok_or(IdentityError::UnknownStart { pid })?;
        if pid_file_predates_process(started_at, process_start) {
            return Err(IdentityError::StartedLater { pid });
        }
        return Ok(());
    }
    let command = process_command(runner, pid).ok_or(IdentityError::UnknownCommand { pid })?;
    if !runs_claude_code(&command) {
        tracing::debug!(pid, command, "not recognised as Claude Code");
        return Err(IdentityError::OtherCommand { pid });
    }
    Ok(())
}

/// The command line of process `pid`, or `None` when `ps` cannot tell.
fn process_command(runner: &dyn CommandRunner, pid: u32) -> Option<String> {
    let spec = CommandSpec::new("ps")
        .args(["-ww", "-o", "args=", "-p", &pid.to_string()])
        .timeout(PS_TIMEOUT);
    match runner.run(&spec) {
        Ok(output) if output.success => {
            Some(output.stdout_text().trim().to_string()).filter(|command| !command.is_empty())
        }
        Ok(output) => {
            tracing::debug!(pid, stderr = %output.stderr_text(), "ps found no command");
            None
        }
        Err(err) => {
            tracing::debug!(pid, %err, "cannot run ps for the process command");
            None
        }
    }
}

/// Programs that run an npm install of Claude Code as a script.
const INTERPRETERS: &[&str] = &["node", "nodejs", "bun"];

/// Whether `command`, a `ps -o args=` command line, runs the Claude Code CLI:
/// - a program named `claude`, alone or with any path: the native installer's
///   `~/.local/bin/claude`, Homebrew, the IDE extensions' bundled binary;
/// - the native installer's binary under its versioned name, `…/claude/versions/2.1.0`;
/// - `node`, `nodejs` or `bun` running a script named `claude`, or one from the
///   `@anthropic-ai/claude-code` package: an npm install.
///
/// Only the program (and an interpreter's script) counts, compared exactly: other programs are
/// often given arguments, or live in directories, with `claude` in their name. `ps` separates
/// words by spaces only, so a program whose own path has a space is not recognised.
fn runs_claude_code(command: &str) -> bool {
    let mut words = command.split_whitespace();
    let Some(program) = words.next() else {
        return false;
    };
    if file_name(program) == "claude" || is_versioned_binary(program) {
        return true;
    }
    INTERPRETERS.contains(&file_name(program))
        && words
            .find(|word| !word.starts_with('-'))
            .is_some_and(|script| {
                file_name(script) == "claude" || script.contains("/@anthropic-ai/claude-code/")
            })
}

/// Whether `path` ends in `/claude/versions/<version>`.
fn is_versioned_binary(path: &str) -> bool {
    path.rsplit_once("/claude/versions/")
        .is_some_and(|(_, version)| {
            version.starts_with(|c: char| c.is_ascii_digit()) && !version.contains('/')
        })
}

/// The last component of `path`.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::process_start::START_TOLERANCE_MS;
    use crate::claude::test_support::{ClaudeHome, DEAD_PID, PidJson, live_pid, session_snapshot};
    use panoptes_dash_core::clock::{Clock, SystemClock};
    use panoptes_dash_core::terminal::testing::{Call, FakeRunner};
    use panoptes_dash_core::terminal::{CommandOutput, SystemRunner};
    use rstest::rstest;

    const NOW: u64 = 1_700_000_100_000;

    /// 100 seconds ago.
    const STARTED_AT: u64 = 1_700_000_000_000;

    /// `ps` output for a process that started when the pid file says.
    const MATCHING_ELAPSED: &str = "01:40\n";

    fn home(pid_file: PidJson) -> ClaudeHome {
        let home = ClaudeHome::new();
        home.write_pid_file(&pid_file);
        home
    }

    fn with_start() -> PidJson {
        PidJson::new(live_pid(), "s1").set("startedAt", STARTED_AT)
    }

    fn without_start() -> PidJson {
        PidJson::new(live_pid(), "s1")
    }

    fn ps(elapsed: CommandOutput, command: CommandOutput) -> FakeRunner {
        FakeRunner::new()
            .on_prefix(&["ps", "-o", "etime="], elapsed)
            .on_prefix(&["ps", "-ww", "-o", "args="], command)
    }

    fn verify(home: &ClaudeHome, runner: &FakeRunner) -> Result<Option<u32>, RestartSessionError> {
        let session = session_snapshot("s1", Some(live_pid()));
        process_to_stop(&home.sessions_dir(), &session, runner, NOW)
    }

    fn refused(err: IdentityError) -> Result<Option<u32>, RestartSessionError> {
        Err(RestartSessionError::NotRestartable(err.to_string()))
    }

    #[test]
    fn a_process_as_old_as_the_session_is_its_own() {
        // Its command does not matter, and is not asked for.
        let runner = FakeRunner::new()
            .on_prefix(&["ps", "-o", "etime="], CommandOutput::ok(MATCHING_ELAPSED));
        assert_eq!(verify(&home(with_start()), &runner), Ok(Some(live_pid())));
        assert_eq!(runner.calls().len(), 1);
    }

    /// Claude Code registers a session it switched to later than its process started.
    #[test]
    fn a_process_older_than_the_session_is_its_own() {
        let runner = ps(CommandOutput::ok("3-00:00:00\n"), CommandOutput::failed(""));
        assert_eq!(verify(&home(with_start()), &runner), Ok(Some(live_pid())));
    }

    #[test]
    fn a_process_younger_than_the_session_is_another_program() {
        let pid = live_pid();
        let runner = ps(CommandOutput::ok("00:10\n"), CommandOutput::ok("claude\n"));
        const { assert!(NOW - 10_000 > STARTED_AT + START_TOLERANCE_MS) };
        assert_eq!(
            verify(&home(with_start()), &runner),
            refused(IdentityError::StartedLater { pid })
        );
    }

    /// The command does not make up for an unknown start: it is weaker evidence.
    #[rstest]
    #[case::failed(CommandOutput::failed(""))]
    #[case::unexpected_output(CommandOutput::ok("ELAPSED\n"))]
    fn an_unknown_start_time_proves_nothing(#[case] elapsed: CommandOutput) {
        let pid = live_pid();
        let runner = ps(elapsed, CommandOutput::ok("claude\n"));
        assert_eq!(
            verify(&home(with_start()), &runner),
            refused(IdentityError::UnknownStart { pid })
        );
    }

    #[rstest]
    #[case::timeout(FakeRunner::timeout)]
    #[case::not_installed(FakeRunner::not_installed)]
    fn a_ps_that_does_not_run_proves_nothing(
        #[case] err: fn() -> panoptes_dash_core::terminal::RunError,
    ) {
        let pid = live_pid();
        let runner = FakeRunner::new().on_program_err("ps", err);
        assert_eq!(
            verify(&home(with_start()), &runner),
            refused(IdentityError::UnknownStart { pid })
        );
        assert_eq!(
            verify(&home(without_start()), &runner),
            refused(IdentityError::UnknownCommand { pid })
        );
    }

    #[test]
    fn without_a_start_time_the_command_must_be_claude_code() {
        let pid = live_pid();
        let home = home(without_start());
        let with_command = |command| verify(&home, &ps(CommandOutput::ok("00:01\n"), command));

        assert_eq!(with_command(CommandOutput::ok("claude\n")), Ok(Some(pid)));
        assert_eq!(
            with_command(CommandOutput::ok("/bin/zsh -l\n")),
            refused(IdentityError::OtherCommand { pid })
        );
        for unknown in [CommandOutput::failed(""), CommandOutput::ok("\n")] {
            assert_eq!(
                with_command(unknown),
                refused(IdentityError::UnknownCommand { pid })
            );
        }
    }

    /// The options given to `ps` exist here, and its answers are understood.
    #[cfg(unix)]
    #[test]
    fn the_real_ps_knows_this_process() {
        let runner = SystemRunner::new();
        let record = |started_at| PidSessionRecord {
            pid: live_pid(),
            started_at,
            ..PidSessionRecord::default()
        };
        let now = SystemClock.now_ms();

        assert_eq!(prove_identity(&record(Some(now)), &runner, now), Ok(()));
        assert_eq!(
            prove_identity(&record(Some(1)), &runner, now),
            Err(IdentityError::StartedLater { pid: live_pid() })
        );
        assert_eq!(
            prove_identity(&record(None), &runner, now),
            Err(IdentityError::OtherCommand { pid: live_pid() })
        );
        let command = process_command(&runner, live_pid()).unwrap();
        assert!(command.contains("panoptes_dash_providers"), "{command}");
    }

    #[test]
    fn the_command_is_asked_for_untruncated() {
        let runner = ps(CommandOutput::failed(""), CommandOutput::ok("claude\n"));
        verify(&home(without_start()), &runner).unwrap();
        let calls = runner.calls();
        let [Call::Run(spec)] = calls.as_slice() else {
            panic!("expected one command, got {calls:?}");
        };
        assert_eq!(
            spec.argv(),
            ["ps", "-ww", "-o", "args=", "-p", &live_pid().to_string()]
        );
    }

    #[rstest]
    #[case::from_path("claude")]
    #[case::with_arguments("claude --resume=0f6a2c1e --model=opus")]
    #[case::with_a_prompt("claude Role: tests. Stand by.")]
    #[case::native_installer("/Users/dev/.local/bin/claude")]
    #[case::versioned("/home/dev/.local/share/claude/versions/2.1.358 --resume=0f6a2c1e")]
    #[case::homebrew("/opt/homebrew/bin/claude")]
    #[case::ide_extension(
        "/home/dev/.vscode/extensions/anthropic.claude-code-2.1.0/resources/native-binary/claude --output-format stream-json"
    )]
    #[case::npm_bin("node /usr/local/bin/claude")]
    #[case::npm_package(
        "/usr/bin/node --max-old-space-size=8192 /usr/lib/node_modules/@anthropic-ai/claude-code/cli.js -c"
    )]
    #[case::bun("bun /home/dev/.bun/bin/claude")]
    fn recognises_claude_code(#[case] command: &str) {
        assert!(runs_claude_code(command));
    }

    #[rstest]
    #[case::empty("")]
    #[case::shell("-zsh")]
    #[case::shell_mentioning_it("/bin/zsh -c source /home/dev/.claude/snapshot.sh && claude")]
    #[case::editor("vim /home/dev/claude")]
    #[case::program_in_its_directory("/home/dev/.local/share/claude/versions/2.1.358/helper")]
    #[case::not_a_version("/home/dev/.local/share/claude/versions/cleanup")]
    #[case::desktop_app("/Applications/Claude.app/Contents/MacOS/Claude")]
    #[case::desktop_helper("/Applications/Claude.app/Contents/Helpers/chrome-native-host")]
    #[case::similar_name("/usr/local/bin/claude-monitor")]
    #[case::other_script("node /srv/app/server.js claude")]
    #[case::other_agent("agy --prompt-interactive claude")]
    #[case::repl("node")]
    fn recognises_nothing_else(#[case] command: &str) {
        assert!(!runs_claude_code(command));
    }

    #[test]
    fn an_exited_process_leaves_nothing_to_stop() {
        let runner = FakeRunner::new();
        assert_eq!(verify(&ClaudeHome::new(), &runner), Ok(None));

        let home = home(PidJson::new(DEAD_PID, "s1"));
        let session = session_snapshot("s1", Some(DEAD_PID));
        assert_eq!(
            process_to_stop(&home.sessions_dir(), &session, &runner, NOW),
            Ok(None)
        );
    }

    #[test]
    fn a_pid_file_that_cannot_be_read_is_refused() {
        let home = ClaudeHome::new();
        std::fs::create_dir_all(home.sessions_dir().join(format!("{}.json", live_pid()))).unwrap();
        assert!(matches!(
            verify(&home, &FakeRunner::new()),
            Err(RestartSessionError::NotRestartable(_))
        ));
    }
}
