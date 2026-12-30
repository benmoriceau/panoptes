//! tmux: finds the pane by TTY, then selects it or types into it with `send-keys`.
//!
//! Sessions, windows and panes are targeted by id (`$3`, `@5`, `%14`), and names are only shown.
//! tmux reads some characters of a name as target syntax, and takes a name that is gone (closed or
//! renamed since it was listed) for the start of another one. An id always means the same thing.

use super::{SessionTarget, TerminalBackend, run_checked, succeeded};
use crate::terminal::TerminalEnv;
use crate::terminal::error::TerminalError;
use crate::terminal::message::SanitizedMessage;
use crate::terminal::process::normalize_tty;
use crate::terminal::runner::CommandSpec;
use std::borrow::Cow;
use std::time::Duration;

const LIST_PANES_FORMAT: &str =
    "#{pane_tty}\t#{session_name}\t#{window_index}\t#{pane_id}\t#{session_id}\t#{window_id}";
const LIST_CLIENTS_FORMAT: &str = "#{client_tty}\t#{client_pid}\t#{session_id}";

/// Pause between typing the last line and pressing Enter.
const TMUX_SUBMIT_DELAY: Duration = Duration::from_millis(60);

/// The tmux multiplexer.
#[derive(Debug, Clone, Copy, Default)]
pub struct Tmux;

/// A tmux pane, from `tmux list-panes`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TmuxPane {
    session_name: String,
    window_index: String,
    pane_id: String,
    session_id: String,
    window_id: String,
}

impl TmuxPane {
    fn description(&self) -> String {
        format!("tmux {}:{}", self.session_name, self.window_index)
    }
}

/// A tmux client attached to a session, from `tmux list-clients`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TmuxClient {
    tty: Option<String>,
    pid: Option<u32>,
}

/// What focusing a tmux pane found out about where it is displayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxFocus {
    /// e.g. `"tmux main:0"`.
    pub description: String,
    /// TTY of a client attached to the pane's session: the tab to bring to the front.
    pub client_tty: Option<String>,
    /// PID of that client, whose ancestors reveal the outer terminal application.
    pub client_pid: Option<u32>,
}

impl Tmux {
    /// Selects the pane whose TTY is `tty` and switches a client to it. `None` when tmux is
    /// not installed, not running, or has no such pane.
    pub fn focus_pane(&self, env: &TerminalEnv<'_>, tty: &str) -> Option<TmuxFocus> {
        let pane = find_pane(env, tty)?;
        // A window can be in several sessions, so its id alone would not say in which one.
        let window = format!("{}:{}", pane.session_id, pane.window_id);
        // Best effort: each step can fail harmlessly (e.g. `switch-client` when the dashboard
        // itself runs outside tmux), and the pane is still the best target we have.
        for step in [
            vec!["select-window", "-t", &window],
            vec!["select-pane", "-t", &pane.pane_id],
            vec!["switch-client", "-t", &pane.session_id],
        ] {
            succeeded(env, &CommandSpec::new("tmux").args(step));
        }
        let client = find_client(env, &pane.session_id);
        Some(TmuxFocus {
            description: pane.description(),
            client_tty: client.as_ref().and_then(|c| c.tty.clone()),
            client_pid: client.and_then(|c| c.pid),
        })
    }

    /// Types `message` into the pane whose TTY is `tty`, then presses Enter once. `Ok(None)`
    /// when tmux is not installed, not running, or has no such pane.
    ///
    /// Lines are typed literally (`send-keys -l`) and joined with `C-j`, which inserts a
    /// newline in the agent's input box without submitting it.
    pub fn send_to_pane(
        &self,
        env: &TerminalEnv<'_>,
        tty: &str,
        message: &SanitizedMessage,
    ) -> Result<Option<String>, TerminalError> {
        let Some(pane) = find_pane(env, tty) else {
            return Ok(None);
        };
        let send_keys = || CommandSpec::new("tmux").args(["send-keys", "-t", &pane.pane_id]);
        let lines: Vec<&str> = message.as_str().split('\n').collect();
        for (idx, line) in lines.iter().enumerate() {
            if !line.is_empty() {
                let literal = escape_trailing_semicolon(line);
                let spec = send_keys().args(["-l", "--", literal.as_ref()]);
                run_checked(env, "tmux send-keys", &spec)?;
            }
            if idx + 1 < lines.len() {
                run_checked(env, "tmux send-keys C-j", &send_keys().arg("C-j"))?;
            }
        }
        env.runner.pause(TMUX_SUBMIT_DELAY);
        run_checked(env, "tmux send-keys Enter", &send_keys().arg("Enter"))?;
        Ok(Some(pane.description()))
    }
}

impl TerminalBackend for Tmux {
    fn focus(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
    ) -> Result<String, TerminalError> {
        let tty = target.require_tty("tmux")?;
        self.focus_pane(env, tty)
            .map(|focus| focus.description)
            .ok_or_else(|| pane_not_found(tty))
    }

    fn send_text(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
        message: &SanitizedMessage,
    ) -> Result<String, TerminalError> {
        let tty = target.require_tty("tmux")?;
        self.send_to_pane(env, tty, message)?
            .ok_or_else(|| pane_not_found(tty))
    }
}

fn pane_not_found(tty: &str) -> TerminalError {
    TerminalError::TargetNotFound(format!("no tmux pane found for {tty}"))
}

/// The id (e.g. `$3`) of the session holding the pane whose TTY is `tty`.
pub(in crate::terminal) fn find_session_for_tty(
    env: &TerminalEnv<'_>,
    tty: &str,
) -> Option<String> {
    find_pane(env, tty).map(|pane| pane.session_id)
}

fn find_pane(env: &TerminalEnv<'_>, tty: &str) -> Option<TmuxPane> {
    let spec = CommandSpec::new("tmux").args(["list-panes", "-a", "-F", LIST_PANES_FORMAT]);
    // Not installed, or no server running: either way there is no pane to target.
    let output = env.runner.run(&spec).ok().filter(|out| out.success)?;
    parse_tmux_pane_match(&output.stdout_text(), tty)
}

fn find_client(env: &TerminalEnv<'_>, session_id: &str) -> Option<TmuxClient> {
    let spec = CommandSpec::new("tmux").args(["list-clients", "-F", LIST_CLIENTS_FORMAT]);
    let output = env.runner.run(&spec).ok().filter(|out| out.success)?;
    parse_tmux_client_match(&output.stdout_text(), session_id)
}

/// tmux reads an argument ending in `;` as "end of command" and drops the `;`, even after
/// `--`; a trailing `\;` instead becomes a literal `;`. Escape so the line is typed verbatim.
fn escape_trailing_semicolon(line: &str) -> Cow<'_, str> {
    match line.strip_suffix(';') {
        Some(head) => Cow::Owned(format!("{head}\\;")),
        None => Cow::Borrowed(line),
    }
}

fn parse_tmux_pane_match(stdout: &str, tty: &str) -> Option<TmuxPane> {
    stdout.lines().find_map(|line| {
        let mut parts = line.split('\t');
        let (p_tty, session_name, window_index, pane_id, session_id, window_id) = (
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
        );
        (p_tty.trim() == tty).then(|| TmuxPane {
            session_name: session_name.to_string(),
            window_index: window_index.to_string(),
            pane_id: pane_id.to_string(),
            session_id: session_id.to_string(),
            window_id: window_id.trim_end().to_string(),
        })
    })
}

fn parse_tmux_client_match(stdout: &str, session_id: &str) -> Option<TmuxClient> {
    stdout.lines().find_map(|line| {
        let mut parts = line.split('\t');
        let (c_tty, c_pid, c_session) = (parts.next()?, parts.next()?, parts.next()?);
        (c_session.trim_end() == session_id).then(|| TmuxClient {
            tty: normalize_tty(c_tty),
            pid: c_pid.trim().parse().ok(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::CommandOutput;
    use crate::terminal::message::sanitize_message;
    use crate::terminal::testing::{Call, FakeRunner};
    use rstest::rstest;

    const PANES: &str = "/dev/ttys001\twork\t2\t%14\t$3\t@5\n/dev/ttys005\tmain\t0\t%1\t$0\t@0\n";

    /// The pane in window 0 of a session.
    fn pane(session_name: &str, pane_id: &str, session_id: &str, window_id: &str) -> TmuxPane {
        TmuxPane {
            session_name: session_name.into(),
            window_index: "0".into(),
            pane_id: pane_id.into(),
            session_id: session_id.into(),
            window_id: window_id.into(),
        }
    }

    fn with_panes() -> FakeRunner {
        FakeRunner::new()
            .on_prefix(&["tmux", "list-panes"], CommandOutput::ok(PANES))
            .on_prefix(&["tmux", "send-keys"], CommandOutput::ok(""))
    }

    fn msg(text: &str) -> SanitizedMessage {
        sanitize_message(text).unwrap()
    }

    #[test]
    fn finds_the_pane_by_tty() {
        assert_eq!(
            parse_tmux_pane_match(PANES, "/dev/ttys005"),
            Some(pane("main", "%1", "$0", "@0"))
        );
    }

    #[test]
    fn skips_malformed_pane_rows() {
        let panes = "/dev/ttys001\twork\t2\t%5\t$3\nmalformed\n/dev/ttys002\tdev\t0\t%9\t$1\t@2\n";
        assert_eq!(
            parse_tmux_pane_match(panes, "/dev/ttys002"),
            Some(pane("dev", "%9", "$1", "@2"))
        );
        assert_eq!(parse_tmux_pane_match(panes, "/dev/ttys999"), None);
    }

    #[rstest]
    #[case::attached("$3", Some(TmuxClient { tty: Some("/dev/ttys010".into()), pid: Some(4321) }))]
    #[case::unparsable_fields("$1", Some(TmuxClient { tty: None, pid: None }))]
    #[case::no_client("$33", None)]
    fn finds_the_client_of_a_session(#[case] session: &str, #[case] expected: Option<TmuxClient>) {
        let clients = "/dev/ttys010\t4321\t$3\n??\tbadpid\t$1\n";
        assert_eq!(parse_tmux_client_match(clients, session), expected);
    }

    #[rstest]
    #[case::plain("run tests", "run tests")]
    #[case::trailing("run tests;", "run tests\\;")]
    #[case::only_semicolon(";", "\\;")]
    #[case::double(";;", ";\\;")]
    #[case::already_escaped("a\\;", "a\\\\;")]
    #[case::inner("a; b", "a; b")]
    fn escapes_a_trailing_semicolon(#[case] line: &str, #[case] expected: &str) {
        assert_eq!(escape_trailing_semicolon(line), expected);
    }

    #[test]
    fn types_each_line_literally_joined_by_ctrl_j_then_presses_enter_once() {
        let fake = with_panes();
        let delivered = Tmux
            .send_to_pane(&fake.env(), "/dev/ttys005", &msg("first;\n\n-second"))
            .unwrap();
        assert_eq!(delivered.as_deref(), Some("tmux main:0"));
        assert_eq!(
            fake.argvs(),
            [
                vec!["tmux", "list-panes", "-a", "-F", LIST_PANES_FORMAT],
                vec!["tmux", "send-keys", "-t", "%1", "-l", "--", "first\\;"],
                vec!["tmux", "send-keys", "-t", "%1", "C-j"],
                vec!["tmux", "send-keys", "-t", "%1", "C-j"],
                vec!["tmux", "send-keys", "-t", "%1", "-l", "--", "-second"],
                vec!["tmux", "send-keys", "-t", "%1", "Enter"],
            ]
        );
        assert_eq!(
            fake.calls()[5],
            Call::Pause(TMUX_SUBMIT_DELAY),
            "pause comes right before Enter"
        );
    }

    #[test]
    fn send_returns_none_without_a_matching_pane() {
        let fake = with_panes();
        let delivered = Tmux
            .send_to_pane(&fake.env(), "/dev/ttys099", &msg("hi"))
            .unwrap();
        assert_eq!(delivered, None);
        assert_eq!(fake.argvs().len(), 1, "only list-panes ran");
    }

    #[test]
    fn send_returns_none_when_tmux_is_not_installed() {
        let fake = FakeRunner::new().on_program_err("tmux", FakeRunner::not_installed);
        let delivered = Tmux
            .send_to_pane(&fake.env(), "/dev/ttys005", &msg("hi"))
            .unwrap();
        assert_eq!(delivered, None);
    }

    #[test]
    fn send_reports_a_failing_send_keys_with_its_stderr() {
        let fake = with_panes().on_prefix(
            &["tmux", "send-keys", "-t", "%1", "Enter"],
            CommandOutput::failed("can't find pane: %1\n"),
        );
        let err = Tmux
            .send_to_pane(&fake.env(), "/dev/ttys005", &msg("hi"))
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "tmux send-keys Enter failed: can't find pane: %1"
        );
    }

    #[test]
    fn focus_selects_window_and_pane_switches_client_and_reports_the_client() {
        let fake = with_panes()
            .on_prefix(&["tmux", "select-window"], CommandOutput::ok(""))
            .on_prefix(&["tmux", "select-pane"], CommandOutput::ok(""))
            .on_prefix(
                &["tmux", "switch-client"],
                CommandOutput::failed("no current client"),
            )
            .on_prefix(
                &["tmux", "list-clients"],
                CommandOutput::ok("/dev/ttys020\t777\t$0\n"),
            );
        let focus = Tmux.focus_pane(&fake.env(), "/dev/ttys005").unwrap();
        assert_eq!(
            focus,
            TmuxFocus {
                description: "tmux main:0".into(),
                client_tty: Some("/dev/ttys020".into()),
                client_pid: Some(777),
            }
        );
        assert_eq!(
            fake.argvs()[1..],
            [
                vec!["tmux", "select-window", "-t", "$0:@0"],
                vec!["tmux", "select-pane", "-t", "%1"],
                vec!["tmux", "switch-client", "-t", "$0"],
                vec!["tmux", "list-clients", "-F", LIST_CLIENTS_FORMAT],
            ]
        );
    }

    /// tmux would take the first name for the id of the second session, and `100%` for a pane.
    #[rstest]
    #[case::like_an_id("$1")]
    #[case::like_a_pane("100%")]
    #[case::start_of_another("work")]
    fn a_name_is_never_a_target(#[case] name: &str) {
        let panes =
            format!("/dev/ttys001\t{name}\t0\t%7\t$4\t@9\n/dev/ttys002\twork-2\t0\t%2\t$1\t@1\n");
        let fake = FakeRunner::new()
            .on_program("tmux", CommandOutput::ok(""))
            .on_prefix(&["tmux", "list-panes"], CommandOutput::ok(panes))
            .on_prefix(
                &["tmux", "list-clients"],
                CommandOutput::ok("/dev/ttys030\t1\t$1\n/dev/ttys040\t4\t$4\n"),
            );
        let focus = Tmux.focus_pane(&fake.env(), "/dev/ttys001").unwrap();
        assert_eq!(focus.description, format!("tmux {name}:0"));
        assert_eq!(focus.client_pid, Some(4));
        let targets: Vec<String> = fake
            .argvs()
            .into_iter()
            .filter(|argv| argv.get(2).is_some_and(|arg| arg == "-t"))
            .map(|argv| argv[3].clone())
            .collect();
        assert_eq!(targets, ["$4:@9", "%7", "$4"]);
    }

    #[test]
    fn focus_returns_none_without_a_matching_pane() {
        let fake = with_panes();
        assert_eq!(Tmux.focus_pane(&fake.env(), "/dev/ttys099"), None);
    }

    #[test]
    fn backend_reports_a_missing_pane_as_target_not_found() {
        let fake = with_panes();
        let target = SessionTarget {
            pid: 1,
            tty: Some("/dev/ttys099"),
        };
        let err = Tmux
            .send_text(&fake.env(), &target, &msg("hi"))
            .unwrap_err();
        assert_eq!(err.to_string(), "no tmux pane found for /dev/ttys099");
    }
}
