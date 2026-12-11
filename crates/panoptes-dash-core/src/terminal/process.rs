//! Walking a process's parent chain with `ps`.

use super::TerminalEnv;
use super::error::TerminalError;
use super::runner::CommandSpec;
use std::collections::HashSet;

/// How many ancestors are inspected at most; real chains are a handful deep.
pub const MAX_CHAIN_DEPTH: usize = 24;

/// One row of `ps -o pid=,ppid=,tty=,comm=`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcEntry {
    /// Process ID.
    pub pid: u32,
    /// Parent process ID.
    pub ppid: u32,
    /// Controlling terminal as a `/dev/…` path, if any.
    pub tty: Option<String>,
    /// Executable path or name (may contain spaces).
    pub comm: String,
}

/// Returns `start_pid` and its ancestors, nearest first, stopping before `launchd`/`init`,
/// on a cycle, or after [`MAX_CHAIN_DEPTH`] entries.
///
/// # Errors
/// [`TerminalError::ProcessNotFound`] when `ps` does not know `start_pid`, or the
/// [`TerminalError::Run`] of a `ps` run that could not complete.
pub fn inspect_process_chain(
    env: &TerminalEnv<'_>,
    start_pid: u32,
) -> Result<Vec<ProcEntry>, TerminalError> {
    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    let mut cur = start_pid;

    while chain.len() < MAX_CHAIN_DEPTH && cur > 1 && seen.insert(cur) {
        let Some(entry) = ps_entry(env, cur)? else {
            break;
        };
        cur = entry.ppid;
        chain.push(entry);
    }

    if chain.is_empty() {
        return Err(TerminalError::ProcessNotFound { pid: start_pid });
    }
    Ok(chain)
}

/// The first controlling TTY found walking up the chain (the session's own TTY).
pub fn first_tty(chain: &[ProcEntry]) -> Option<String> {
    chain.iter().find_map(|p| p.tty.clone())
}

/// Looks up one process; `None` if `ps` does not know it.
fn ps_entry(env: &TerminalEnv<'_>, pid: u32) -> Result<Option<ProcEntry>, TerminalError> {
    let spec = CommandSpec::new("ps").args(["-o", "pid=,ppid=,tty=,comm=", "-p", &pid.to_string()]);
    let output = env.runner.run(&spec)?;
    if !output.success {
        return Ok(None);
    }
    Ok(output
        .stdout_text()
        .lines()
        .find(|l| !l.trim().is_empty())
        .and_then(parse_ps_line))
}

/// Parses `"  pid ppid tty comm with spaces"`.
pub fn parse_ps_line(line: &str) -> Option<ProcEntry> {
    let (pid_tok, rest) = split_first_ws_token(line)?;
    let (ppid_tok, rest) = split_first_ws_token(rest)?;
    let (tty_tok, rest) = split_first_ws_token(rest)?;
    let comm = rest.trim();
    if comm.is_empty() {
        return None;
    }
    Some(ProcEntry {
        pid: pid_tok.parse().ok()?,
        ppid: ppid_tok.parse().ok()?,
        tty: normalize_tty(tty_tok),
        comm: comm.to_string(),
    })
}

/// Splits off the first whitespace-delimited token, returning it and the untrimmed rest.
fn split_first_ws_token(s: &str) -> Option<(&str, &str)> {
    let start_trimmed = s.trim_start();
    if start_trimmed.is_empty() {
        return None;
    }
    match start_trimmed.find(char::is_whitespace) {
        Some(idx) => Some(start_trimmed.split_at(idx)),
        None => Some((start_trimmed, "")),
    }
}

/// Turns a `ps`/`tmux` TTY column into a `/dev/…` path; `??`, `?` and `-` mean "none".
pub fn normalize_tty(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "??" || trimmed == "?" || trimmed == "-" {
        None
    } else if trimmed.starts_with("/dev/") {
        Some(trimmed.to_string())
    } else {
        Some(format!("/dev/{trimmed}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::{FakeRunner, proc};
    use rstest::rstest;

    #[test]
    fn parses_ps_lines_with_spaces_in_app_paths() {
        let entry = parse_ps_line(
            "  11130 79875 ttys005  /Applications/Example IDE.app/Contents/MacOS/Electron  ",
        )
        .unwrap();
        assert_eq!(
            entry,
            proc(
                11130,
                79875,
                Some("/dev/ttys005"),
                "/Applications/Example IDE.app/Contents/MacOS/Electron"
            )
        );
    }

    #[test]
    fn parses_daemon_rows_without_a_tty() {
        let daemon = parse_ps_line(
            "704 1 ?? /System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
        )
        .unwrap();
        assert_eq!((daemon.pid, daemon.ppid, daemon.tty), (704, 1, None));
    }

    #[test]
    fn treats_a_dash_tty_as_none() {
        let entry = parse_ps_line("10 1 - /bin/zsh").unwrap();
        assert_eq!(entry.tty, None);
        assert_eq!(entry.comm, "/bin/zsh");
    }

    #[rstest]
    #[case::empty("")]
    #[case::non_numeric_pid("abc 1 ttys001 zsh")]
    #[case::non_numeric_ppid("10 abc ttys001 zsh")]
    #[case::missing_comm("10 1 ttys001   ")]
    fn rejects_malformed_ps_lines(#[case] line: &str) {
        assert_eq!(parse_ps_line(line), None);
    }

    #[rstest]
    #[case::empty("", None)]
    #[case::blank("   \t ", None)]
    #[case::single("abc", Some(("abc", "")))]
    #[case::leading_space("  123  rest", Some(("123", "  rest")))]
    fn splits_the_first_token(#[case] input: &str, #[case] expected: Option<(&str, &str)>) {
        assert_eq!(split_first_ws_token(input), expected);
    }

    #[rstest]
    #[case::bare("ttys005", Some("/dev/ttys005"))]
    #[case::padded(" ttys001 ", Some("/dev/ttys001"))]
    #[case::already_a_path("/dev/ttys002", Some("/dev/ttys002"))]
    #[case::macos_none("??", None)]
    #[case::linux_none("?", None)]
    #[case::dash("-", None)]
    #[case::empty("", None)]
    fn normalizes_tty_names(#[case] raw: &str, #[case] expected: Option<&str>) {
        assert_eq!(normalize_tty(raw).as_deref(), expected);
    }

    #[test]
    fn walks_the_parent_chain_until_launchd() {
        let fake = FakeRunner::new().with_processes(&[
            proc(500, 400, Some("/dev/ttys010"), "agent-cli"),
            proc(400, 1, None, "/bin/zsh"),
        ]);
        let chain = inspect_process_chain(&fake.env(), 500).unwrap();
        assert_eq!(chain.iter().map(|p| p.pid).collect::<Vec<_>>(), [500, 400]);
        assert_eq!(
            fake.argvs(),
            [
                vec!["ps", "-o", "pid=,ppid=,tty=,comm=", "-p", "500"],
                vec!["ps", "-o", "pid=,ppid=,tty=,comm=", "-p", "400"],
            ]
        );
    }

    #[test]
    fn stops_at_a_cycle() {
        let fake =
            FakeRunner::new().with_processes(&[proc(10, 20, None, "a"), proc(20, 10, None, "b")]);
        let chain = inspect_process_chain(&fake.env(), 10).unwrap();
        assert_eq!(chain.len(), 2);
    }

    #[test]
    fn stops_after_the_maximum_depth() {
        let procs: Vec<_> = (2..100).map(|pid| proc(pid, pid + 1, None, "sh")).collect();
        let fake = FakeRunner::new().with_processes(&procs);
        let chain = inspect_process_chain(&fake.env(), 2).unwrap();
        assert_eq!(chain.len(), MAX_CHAIN_DEPTH);
    }

    #[test]
    fn stops_when_ps_no_longer_knows_the_parent() {
        let fake = FakeRunner::new()
            .with_processes(&[proc(10, 20, None, "a")])
            .on_prefix(&["ps", "-o", "pid=,ppid=,tty=,comm=", "-p", "20"], {
                crate::terminal::CommandOutput::failed("")
            });
        let chain = inspect_process_chain(&fake.env(), 10).unwrap();
        assert_eq!(chain.len(), 1);
    }

    #[rstest]
    #[case::kernel(0)]
    #[case::launchd(1)]
    fn refuses_pids_zero_and_one_without_running_ps(#[case] pid: u32) {
        let fake = FakeRunner::new();
        let err = inspect_process_chain(&fake.env(), pid).unwrap_err();
        assert!(matches!(err, TerminalError::ProcessNotFound { .. }));
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn reports_an_unknown_pid_as_not_found() {
        let fake = FakeRunner::new().on_program("ps", crate::terminal::CommandOutput::failed(""));
        let err = inspect_process_chain(&fake.env(), 999_999).unwrap_err();
        assert_eq!(err.to_string(), "process 999999 not found");
    }

    #[test]
    fn first_tty_is_the_nearest_one() {
        let chain = [proc(3, 2, None, "a"), proc(2, 1, Some("/dev/ttys004"), "b")];
        assert_eq!(first_tty(&chain).as_deref(), Some("/dev/ttys004"));
    }

    #[cfg(unix)]
    #[test]
    fn real_ps_finds_the_test_process_itself() {
        let chain = inspect_process_chain(&TerminalEnv::system(), std::process::id()).unwrap();
        assert_eq!(chain[0].pid, std::process::id());
    }
}
