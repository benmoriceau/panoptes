//! Typing a message into a session's terminal without stealing focus.

use super::TerminalEnv;
use super::backends::{SessionTarget, Tmux, backend_for};
use super::error::TerminalError;
use super::host::detect_host_terminal;
use super::message::{SanitizedMessage, ensure_sendable, sanitize_message};
use super::process::{first_tty, inspect_process_chain};
use crate::error::SendError;
use panoptes_dash_protocol::{SendMessageResult, SessionSnapshot};

/// Validates `raw_message` and types it into `session`'s terminal tab or tmux pane, then
/// submits it once, without stealing window focus.
///
/// # Errors
/// [`SendError::Closed`] / [`SendError::WaitingForInput`] when the session cannot take input,
/// [`SendError::InvalidMessage`] for a blank or over-long message, and
/// [`SendError::Delivery`] when the terminal cannot be found or typed into.
pub fn deliver_message(
    session: &SessionSnapshot,
    raw_message: &str,
) -> Result<SendMessageResult, SendError> {
    deliver_message_with(&TerminalEnv::system(), session, raw_message)
}

/// [`deliver_message`] in a given environment.
///
/// # Errors
/// As [`deliver_message`].
pub fn deliver_message_with(
    env: &TerminalEnv<'_>,
    session: &SessionSnapshot,
    raw_message: &str,
) -> Result<SendMessageResult, SendError> {
    ensure_sendable(session)?;
    let message = sanitize_message(raw_message)?;
    let pid = session
        .pid
        .ok_or_else(|| SendError::Delivery(TerminalError::NoLivePid.to_string()))?;
    let delivery = type_into_terminal(env, pid, &message)
        .map_err(|err| SendError::Delivery(err.to_string()))?;
    Ok(SendMessageResult {
        ok: true,
        delivery: Some(delivery),
    })
}

/// Finds the terminal hosting `pid` and types `message` into it; a tmux pane wins over the
/// terminal displaying it.
fn type_into_terminal(
    env: &TerminalEnv<'_>,
    pid: u32,
    message: &SanitizedMessage,
) -> Result<String, TerminalError> {
    let chain = inspect_process_chain(env, pid)?;
    let detection = detect_host_terminal(&chain);
    let tty = first_tty(&chain);

    if detection.behind_tmux
        && let Some(tty) = tty.as_deref()
        && let Some(delivery) = Tmux.send_to_pane(env, tty, message)?
    {
        return Ok(delivery);
    }

    let target = SessionTarget {
        pid,
        tty: tty.as_deref(),
    };
    backend_for(&detection.host).send_text(env, &target, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::{FakeRunner, idle_session, proc, session};
    use crate::terminal::{CommandOutput, MAX_MESSAGE_CHARS};
    use panoptes_dash_protocol::SessionStatus;

    const TERMINAL: &str = "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal";
    const ITERM: &str = "/Applications/iTerm.app/Contents/MacOS/iTerm2";

    fn deliver(fake: &FakeRunner, raw: &str) -> Result<SendMessageResult, SendError> {
        deliver_message_with(&fake.env(), &idle_session(500), raw)
    }

    fn delivered(description: &str) -> SendMessageResult {
        SendMessageResult {
            ok: true,
            delivery: Some(description.into()),
        }
    }

    /// `agent-cli` (pid 500) on `tty`, one level below `host_comm` (pid 400).
    fn hosted_by(tty: &str, host_comm: &str) -> FakeRunner {
        FakeRunner::new().with_processes(&[
            proc(500, 400, Some(tty), "agent-cli"),
            proc(400, 1, None, host_comm),
        ])
    }

    #[test]
    fn refuses_a_closed_session_without_running_anything() {
        let fake = FakeRunner::new();
        let closed = session("agent-alpha", SessionStatus::Close, None, Some(500));
        assert_eq!(
            deliver_message_with(&fake.env(), &closed, "hi"),
            Err(SendError::Closed)
        );
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn refuses_a_session_waiting_on_a_dialog() {
        let fake = FakeRunner::new();
        let waiting = session(
            "agent-alpha",
            SessionStatus::WaitingForInput,
            Some("dialog open"),
            Some(500),
        );
        assert_eq!(
            deliver_message_with(&fake.env(), &waiting, "hi"),
            Err(SendError::WaitingForInput {
                detail: "dialog open".into()
            })
        );
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn refuses_a_blank_message() {
        let fake = FakeRunner::new();
        let err = deliver(&fake, "   \n").unwrap_err();
        assert!(matches!(err, SendError::InvalidMessage(_)));
        assert!(err.to_string().contains("empty"));
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn refuses_an_over_long_message() {
        let fake = FakeRunner::new();
        let err = deliver(&fake, &"x".repeat(MAX_MESSAGE_CHARS + 1)).unwrap_err();
        assert!(matches!(err, SendError::InvalidMessage(_)));
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn refuses_a_session_without_a_pid() {
        let fake = FakeRunner::new();
        let pidless = session("agent-alpha", SessionStatus::Idle, None, None);
        let err = deliver_message_with(&fake.env(), &pidless, "hi").unwrap_err();
        assert_eq!(err, SendError::Delivery("session has no live PID".into()));
    }

    #[test]
    fn types_into_terminal_app() {
        let fake =
            hosted_by("/dev/ttys005", TERMINAL).on_program("osascript", CommandOutput::ok("ok"));
        assert_eq!(
            deliver(&fake, "hi\n"),
            Ok(delivered("Terminal.app /dev/ttys005"))
        );
        let last = fake.argvs().pop().unwrap();
        assert_eq!(last[3..], ["--", "/dev/ttys005", "\x1b[200~hi\x1b[201~"]);
    }

    #[test]
    fn types_into_iterm2() {
        let fake =
            hosted_by("/dev/ttys006", ITERM).on_program("osascript", CommandOutput::ok("ok"));
        assert_eq!(deliver(&fake, "hi"), Ok(delivered("iTerm2 /dev/ttys006")));
    }

    #[test]
    fn types_into_wezterm() {
        let fake = hosted_by(
            "/dev/ttys007",
            "/Applications/WezTerm.app/Contents/MacOS/wezterm-gui",
        )
        .on_prefix(
            &["wezterm", "cli", "list"],
            CommandOutput::ok(r#"[{"pane_id": 4, "tty_name": "/dev/ttys007"}]"#),
        )
        .on_prefix(&["wezterm", "cli", "send-text"], CommandOutput::ok(""));
        assert_eq!(deliver(&fake, "hi"), Ok(delivered("WezTerm /dev/ttys007")));
    }

    #[test]
    fn types_into_kitty() {
        let fake = hosted_by(
            "/dev/ttys008",
            "/Applications/kitty.app/Contents/MacOS/kitty",
        )
        .on_prefix(
            &["kitty", "@", "ls"],
            CommandOutput::ok(r#"[{"tabs":[{"windows":[{"id":3,"pid":500}]}]}]"#),
        )
        .on_prefix(&["kitty", "@", "send-text"], CommandOutput::ok(""));
        assert_eq!(deliver(&fake, "hi"), Ok(delivered("kitty window:3")));
    }

    #[test]
    fn types_into_a_running_terminal_for_an_unknown_host() {
        let fake = FakeRunner::new()
            .with_processes(&[proc(500, 1, Some("/dev/ttys010"), "agent-cli")])
            .on_program("pgrep", CommandOutput::failed(""))
            .on_prefix(&["pgrep", "-xi", "Terminal"], CommandOutput::ok("1"))
            .on_program("osascript", CommandOutput::ok("ok"));
        assert_eq!(
            deliver(&fake, "hi"),
            Ok(delivered("Terminal.app /dev/ttys010"))
        );
    }

    #[test]
    fn prefers_the_tmux_pane_over_the_hosting_app() {
        let fake = FakeRunner::new()
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys011"), "agent-cli"),
                proc(400, 300, None, "/opt/homebrew/bin/tmux"),
                proc(
                    300,
                    1,
                    None,
                    "/Applications/Visual Studio Code.app/Contents/MacOS/Electron",
                ),
            ])
            .on_prefix(
                &["tmux", "list-panes"],
                CommandOutput::ok("/dev/ttys011\tmain\t1\t%3\n"),
            )
            .on_prefix(&["tmux", "send-keys"], CommandOutput::ok(""));
        assert_eq!(deliver(&fake, "hi"), Ok(delivered("tmux main:1")));
        assert!(fake.argvs().iter().all(|argv| argv[0] != "osascript"));
    }

    #[test]
    fn refuses_an_app_bundle_without_tmux_as_a_delivery_error() {
        let fake = hosted_by(
            "/dev/ttys012",
            "/Applications/Visual Studio Code.app/Contents/MacOS/Electron",
        );
        let err = deliver(&fake, "hi").unwrap_err();
        assert!(matches!(err, SendError::Delivery(ref m) if m.contains("Visual Studio Code")));
    }

    #[test]
    fn reports_a_vanished_process() {
        let fake = FakeRunner::new().on_program("ps", CommandOutput::failed(""));
        assert_eq!(
            deliver(&fake, "hi"),
            Err(SendError::Delivery("process 500 not found".into()))
        );
    }

    #[test]
    fn reports_an_unknown_host_without_a_tty() {
        let fake = FakeRunner::new().with_processes(&[proc(500, 1, None, "agent-cli")]);
        assert_eq!(
            deliver(&fake, "hi"),
            Err(SendError::Delivery(
                "could not determine a scriptable host terminal for pid 500".into()
            ))
        );
    }
}
