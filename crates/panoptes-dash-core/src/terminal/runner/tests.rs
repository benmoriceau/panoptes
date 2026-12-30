//! Tests of [`SystemRunner`] against real commands.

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
