//! Bringing a session's terminal tab (and tmux pane) to the front.

use super::TerminalEnv;
use super::backends::{SessionTarget, Tmux, TmuxFocus, backend_for};
use super::error::TerminalError;
use super::host::{HostTerminal, detect_host_terminal};
use super::process::{first_tty, inspect_process_chain};
use panoptes_dash_protocol::SessionSnapshot;

/// Result returned when focusing a session's host terminal succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchOutcome {
    /// What was focused, e.g. `"iTerm2 /dev/ttys003, tmux main:0"`.
    pub description: String,
}

/// Switches OS / terminal focus to the tab and window running `session`.
///
/// # Errors
/// [`TerminalError`] when the session is closed or has no PID, or its terminal cannot be
/// found or focused.
pub fn focus_session(session: &SessionSnapshot) -> Result<SwitchOutcome, TerminalError> {
    focus_session_with(&TerminalEnv::system(), session)
}

/// [`focus_session`] in a given environment.
///
/// # Errors
/// As [`focus_session`].
pub fn focus_session_with(
    env: &TerminalEnv<'_>,
    session: &SessionSnapshot,
) -> Result<SwitchOutcome, TerminalError> {
    if !session.status.is_open() {
        return Err(TerminalError::SessionClosed);
    }
    let pid = session.pid.ok_or(TerminalError::NoLivePid)?;
    let chain = inspect_process_chain(env, pid)?;
    let detection = detect_host_terminal(&chain);
    let mut place = Placement {
        host: detection.host,
        tty: first_tty(&chain),
        window_pid: pid,
    };

    // Inside tmux, select the pane first; the tab to raise is then the attached client's.
    let tmux = if detection.behind_tmux {
        place.tty.clone().and_then(|tty| Tmux.focus_pane(env, &tty))
    } else {
        None
    };
    if let Some(focus) = &tmux {
        place.move_to_client(env, focus);
    }

    let target = SessionTarget {
        pid: place.window_pid,
        tty: place.tty.as_deref(),
    };
    let host_desc = backend_for(&place.host).focus(env, &target)?;
    let description = match tmux {
        Some(focus) => format!("{host_desc}, {}", focus.description),
        None => host_desc,
    };
    Ok(SwitchOutcome { description })
}

/// Where the session is displayed: which terminal, which TTY, and which PID owns the window.
struct Placement {
    host: HostTerminal,
    tty: Option<String>,
    window_pid: u32,
}

impl Placement {
    /// Retargets to the tmux client showing the pane, and to the terminal hosting that client.
    fn move_to_client(&mut self, env: &TerminalEnv<'_>, focus: &TmuxFocus) {
        if let Some(client_tty) = &focus.client_tty {
            self.tty = Some(client_tty.clone());
        }
        let Some(client_pid) = focus.client_pid else {
            return;
        };
        self.window_pid = client_pid;
        // If the client's ancestry cannot be read, keep the host found from the session.
        if let Ok(client_chain) = inspect_process_chain(env, client_pid) {
            let outer = detect_host_terminal(&client_chain).host;
            if outer != HostTerminal::Unknown {
                self.host = outer;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::backends::FRONTMOST_BY_PID_SCRIPT as FRONTMOST;
    use crate::terminal::testing::{FakeRunner, idle_session, proc, session};
    use crate::terminal::{CommandOutput, Platform};
    use panoptes_dash_protocol::SessionStatus;

    const TERMINAL: &str = "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal";
    const ITERM: &str = "/Applications/iTerm.app/Contents/MacOS/iTerm2";

    fn focus(fake: &FakeRunner, pid: u32) -> Result<SwitchOutcome, TerminalError> {
        focus_session_with(&fake.env(), &idle_session(pid))
    }

    fn osascript_args(fake: &FakeRunner) -> Vec<Vec<String>> {
        fake.argvs()
            .into_iter()
            .filter(|argv| argv[0] == "osascript")
            .map(|argv| argv[3..].to_vec())
            .collect()
    }

    #[test]
    fn refuses_a_closed_session_without_running_anything() {
        let fake = FakeRunner::new();
        let closed = session("agent-alpha", SessionStatus::Close, None, Some(5));
        let err = focus_session_with(&fake.env(), &closed).unwrap_err();
        assert!(matches!(err, TerminalError::SessionClosed));
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn refuses_a_session_without_a_pid() {
        let fake = FakeRunner::new();
        let pidless = session("agent-alpha", SessionStatus::Idle, None, None);
        let err = focus_session_with(&fake.env(), &pidless).unwrap_err();
        assert_eq!(err.to_string(), "session has no live PID");
    }

    #[test]
    fn focuses_a_terminal_app_tab_by_tty() {
        let fake = FakeRunner::new()
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys005"), "agent-cli"),
                proc(400, 1, None, TERMINAL),
            ])
            .on_program("osascript", CommandOutput::ok("ok"));
        assert_eq!(
            focus(&fake, 500).unwrap().description,
            "Terminal.app /dev/ttys005"
        );
        assert_eq!(osascript_args(&fake), [["--", "/dev/ttys005"]]);
    }

    #[test]
    fn focuses_an_iterm2_session_by_tty() {
        let fake = FakeRunner::new()
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys006"), "agent-cli"),
                proc(400, 1, None, ITERM),
            ])
            .on_script("tell application \"iTerm\"", CommandOutput::ok("ok"));
        assert_eq!(
            focus(&fake, 500).unwrap().description,
            "iTerm2 /dev/ttys006"
        );
    }

    #[test]
    fn focuses_a_wezterm_pane() {
        let fake = FakeRunner::new()
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys007"), "agent-cli"),
                proc(
                    400,
                    1,
                    None,
                    "/Applications/WezTerm.app/Contents/MacOS/wezterm-gui",
                ),
            ])
            .on_prefix(
                &["wezterm", "cli", "list"],
                CommandOutput::ok(r#"[{"pane_id": 4, "tty_name": "/dev/ttys007"}]"#),
            )
            .on_prefix(&["wezterm", "cli", "activate-pane"], CommandOutput::ok(""))
            .on_program("osascript", CommandOutput::ok(""));
        assert_eq!(
            focus(&fake, 500).unwrap().description,
            "WezTerm /dev/ttys007"
        );
        assert_eq!(
            osascript_args(&fake),
            [["--", "400"]],
            "raises WezTerm by its pid"
        );
    }

    #[test]
    fn focuses_a_kitty_window() {
        let fake = FakeRunner::new()
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys008"), "agent-cli"),
                proc(400, 1, None, "/Applications/kitty.app/Contents/MacOS/kitty"),
            ])
            .on_prefix(
                &["kitty", "@", "ls"],
                CommandOutput::ok(r#"[{"tabs":[{"windows":[{"id":3,"pid":500}]}]}]"#),
            )
            .on_prefix(&["kitty", "@", "focus-window"], CommandOutput::ok(""))
            .on_program("osascript", CommandOutput::ok(""));
        assert_eq!(focus(&fake, 500).unwrap().description, "kitty pid:500");
    }

    #[test]
    fn activates_an_ide_app_bundle() {
        let fake = FakeRunner::new()
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys009"), "agent-cli"),
                proc(
                    400,
                    1,
                    None,
                    "/Applications/Example IDE.app/Contents/MacOS/Electron",
                ),
            ])
            .on_program("osascript", CommandOutput::ok(""));
        assert_eq!(focus(&fake, 500).unwrap().description, "Example IDE");
        assert_eq!(
            fake.argvs().last().unwrap(),
            &["osascript", "-e", FRONTMOST, "--", "400"]
        );
    }

    #[test]
    fn falls_back_to_running_terminals_for_an_unknown_host() {
        let fake = FakeRunner::new()
            .with_processes(&[proc(500, 1, Some("/dev/ttys010"), "agent-cli")])
            .on_program("pgrep", CommandOutput::failed(""))
            .on_prefix(&["pgrep", "-xi", "iTerm2"], CommandOutput::ok("1"))
            .on_program("osascript", CommandOutput::ok("ok"));
        assert_eq!(
            focus(&fake, 500).unwrap().description,
            "iTerm2 /dev/ttys010"
        );
    }

    #[test]
    fn reports_an_unknown_host_without_a_tty() {
        let fake = FakeRunner::new().with_processes(&[proc(500, 1, None, "agent-cli")]);
        let err = focus(&fake, 500).unwrap_err();
        assert!(
            matches!(err, TerminalError::UnknownHost { pid: 500 }),
            "{err}"
        );
    }

    #[test]
    fn inside_tmux_focuses_the_pane_then_the_clients_terminal_tab() {
        let fake = FakeRunner::new()
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys011"), "agent-cli"),
                proc(400, 1, None, "/opt/homebrew/bin/tmux"),
                proc(700, 600, Some("/dev/ttys003"), "tmux"),
                proc(600, 1, None, ITERM),
            ])
            .on_prefix(
                &["tmux", "list-panes"],
                CommandOutput::ok("/dev/ttys011\tmain\t2\t%7\t$0\t@3\n"),
            )
            .on_prefix(&["tmux", "select-window"], CommandOutput::ok(""))
            .on_prefix(&["tmux", "select-pane"], CommandOutput::ok(""))
            .on_prefix(&["tmux", "switch-client"], CommandOutput::ok(""))
            .on_prefix(
                &["tmux", "list-clients"],
                CommandOutput::ok("/dev/ttys003\t700\t$0\n"),
            )
            .on_program("osascript", CommandOutput::ok("ok"));
        assert_eq!(
            focus(&fake, 500).unwrap().description,
            "iTerm2 /dev/ttys003, tmux main:2"
        );
        assert_eq!(osascript_args(&fake), [["--", "/dev/ttys003"]]);
    }

    #[test]
    fn inside_tmux_without_a_matching_pane_focuses_the_host_directly() {
        let fake = FakeRunner::new()
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys012"), "agent-cli"),
                proc(400, 300, None, "tmux"),
                proc(300, 1, None, TERMINAL),
            ])
            .on_program_err("tmux", FakeRunner::not_installed)
            .on_program("osascript", CommandOutput::ok("ok"));
        assert_eq!(
            focus(&fake, 500).unwrap().description,
            "Terminal.app /dev/ttys012"
        );
    }

    #[test]
    fn surfaces_host_failures() {
        let fake = FakeRunner::new().on_os(Platform::Other).with_processes(&[
            proc(500, 400, Some("/dev/ttys005"), "agent-cli"),
            proc(400, 1, None, TERMINAL),
        ]);
        let err = focus(&fake, 500).unwrap_err();
        assert!(matches!(err, TerminalError::Unsupported(_)), "{err}");
    }
}
