//! WezTerm, driven by `wezterm cli` and matched by pane TTY.

use super::{
    MacosApp, PASTE_SUBMIT_DELAY, SessionTarget, TerminalBackend, run_checked, run_json, succeeded,
};
use crate::terminal::TerminalEnv;
use crate::terminal::error::TerminalError;
use crate::terminal::message::SanitizedMessage;
use crate::terminal::runner::CommandSpec;

const HOST: &str = "WezTerm";
const WEZTERM_BUNDLE: &str = "/Applications/WezTerm.app";

/// WezTerm; `app_pid` is the WezTerm process seen in the session's ancestry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WezTerm {
    /// PID of the WezTerm process, used to raise its window on macOS.
    pub app_pid: u32,
}

impl TerminalBackend for WezTerm {
    /// Activates the session's pane and, on macOS, raises the WezTerm app.
    fn focus(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
    ) -> Result<String, TerminalError> {
        let pane_focused = target.tty.is_some_and(|tty| {
            find_pane(env, tty).is_ok_and(|pane_id| {
                succeeded(
                    env,
                    &wezterm_cli(["activate-pane", "--pane-id", &pane_id.to_string()]),
                )
            })
        });
        let app_raised = env.platform.is_macos() && self.app().focus(env, target).is_ok();

        match (pane_focused, target.tty) {
            (true, Some(tty)) => Ok(format!("{HOST} {tty}")),
            (true, None) => Ok(format!("{HOST} pane")),
            (false, _) if app_raised => Ok(HOST.to_string()),
            (false, _) => Err(TerminalError::TargetNotFound(format!(
                "could not activate WezTerm pane for pid {}",
                target.pid
            ))),
        }
    }

    /// Pastes the message into the pane (bracketed), waits, then sends one CR unbracketed.
    fn send_text(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
        message: &SanitizedMessage,
    ) -> Result<String, TerminalError> {
        let tty = target.require_tty(HOST)?;
        let pane_id = find_pane(env, tty)?.to_string();
        let paste = wezterm_cli(["send-text", "--pane-id", &pane_id]).stdin(message.as_str());
        run_checked(env, "wezterm cli send-text", &paste)?;
        env.runner.pause(PASTE_SUBMIT_DELAY);
        let submit = wezterm_cli(["send-text", "--no-paste", "--pane-id", &pane_id]).stdin("\r");
        run_checked(env, "wezterm cli send-text", &submit)?;
        Ok(format!("{HOST} {tty}"))
    }
}

impl WezTerm {
    fn app(&self) -> MacosApp {
        MacosApp {
            bundle_path: WEZTERM_BUNDLE.into(),
            pid: self.app_pid,
        }
    }
}

fn wezterm_cli<'a>(args: impl IntoIterator<Item = &'a str>) -> CommandSpec {
    CommandSpec::new("wezterm").arg("cli").args(args)
}

pub(in crate::terminal) fn find_window_for_tty(
    env: &TerminalEnv<'_>,
    tty: &str,
) -> Result<u64, TerminalError> {
    let panes = run_json(
        env,
        "wezterm cli list",
        &wezterm_cli(["list", "--format", "json"]),
    )?;
    find_wezterm_window_for_tty(&panes, tty)
        .ok_or_else(|| TerminalError::TargetNotFound(format!("no WezTerm window found for {tty}")))
}

fn find_wezterm_window_for_tty(panes: &serde_json::Value, target_tty: &str) -> Option<u64> {
    panes.as_array()?.iter().find_map(|p| {
        if p.get("tty_name").and_then(|v| v.as_str()) == Some(target_tty) {
            p.get("window_id").and_then(serde_json::Value::as_u64)
        } else {
            None
        }
    })
}

fn find_pane(env: &TerminalEnv<'_>, tty: &str) -> Result<u64, TerminalError> {
    let panes = run_json(
        env,
        "wezterm cli list",
        &wezterm_cli(["list", "--format", "json"]),
    )?;
    find_wezterm_pane_for_tty(&panes, tty)
        .ok_or_else(|| TerminalError::TargetNotFound(format!("no WezTerm pane found for {tty}")))
}

fn find_wezterm_pane_for_tty(panes: &serde_json::Value, target_tty: &str) -> Option<u64> {
    panes.as_array()?.iter().find_map(|p| {
        if p.get("tty_name").and_then(|v| v.as_str()) == Some(target_tty) {
            p.get("pane_id").and_then(serde_json::Value::as_u64)
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::{Call, FakeRunner};
    use crate::terminal::{CommandOutput, Platform, sanitize_message};
    use serde_json::json;

    const TARGET: SessionTarget<'static> = SessionTarget {
        pid: 42,
        tty: Some("/dev/ttys005"),
    };
    const WEZ: WezTerm = WezTerm { app_pid: 900 };

    fn panes_json() -> String {
        json!([
            { "pane_id": 3, "tty_name": "/dev/ttys002" },
            { "pane_id": 7, "tty_name": "/dev/ttys005" }
        ])
        .to_string()
    }

    fn with_panes() -> FakeRunner {
        FakeRunner::new()
            .on_prefix(&["wezterm", "cli", "list"], CommandOutput::ok(panes_json()))
            .on_prefix(&["wezterm", "cli", "send-text"], CommandOutput::ok(""))
            .on_prefix(&["wezterm", "cli", "activate-pane"], CommandOutput::ok(""))
            .on_program("osascript", CommandOutput::ok(""))
    }

    #[test]
    fn finds_panes_by_tty() {
        let panes: serde_json::Value = serde_json::from_str(&panes_json()).unwrap();
        assert_eq!(find_wezterm_pane_for_tty(&panes, "/dev/ttys005"), Some(7));
        assert_eq!(find_wezterm_pane_for_tty(&panes, "/dev/ttys099"), None);
        assert_eq!(
            find_wezterm_pane_for_tty(&json!("bad"), "/dev/ttys005"),
            None
        );
    }

    #[test]
    fn send_pastes_then_pauses_then_sends_one_unbracketed_cr() {
        let fake = with_panes();
        let msg = sanitize_message("hello\nworld").unwrap();
        assert_eq!(
            WEZ.send_text(&fake.env(), &TARGET, &msg).unwrap(),
            "WezTerm /dev/ttys005"
        );
        let calls = fake.calls();
        let [
            Call::Run(list),
            Call::Run(paste),
            Call::Pause(pause),
            Call::Run(submit),
        ] = calls.as_slice()
        else {
            panic!("unexpected calls: {calls:?}");
        };
        assert_eq!(list.argv(), ["wezterm", "cli", "list", "--format", "json"]);
        assert_eq!(
            paste.argv(),
            ["wezterm", "cli", "send-text", "--pane-id", "7"]
        );
        assert_eq!(paste.stdin.as_deref(), Some(&b"hello\nworld"[..]));
        assert_eq!(*pause, PASTE_SUBMIT_DELAY);
        assert_eq!(
            submit.argv(),
            [
                "wezterm",
                "cli",
                "send-text",
                "--no-paste",
                "--pane-id",
                "7"
            ]
        );
        assert_eq!(submit.stdin.as_deref(), Some(&b"\r"[..]));
    }

    #[test]
    fn send_requires_a_tty() {
        let fake = FakeRunner::new();
        let msg = sanitize_message("hi").unwrap();
        let target = SessionTarget { pid: 42, tty: None };
        let err = WEZ.send_text(&fake.env(), &target, &msg).unwrap_err();
        assert_eq!(err.to_string(), "WezTerm session has no TTY");
    }

    #[test]
    fn send_reports_a_missing_pane() {
        let fake = with_panes();
        let msg = sanitize_message("hi").unwrap();
        let target = SessionTarget {
            pid: 42,
            tty: Some("/dev/ttys099"),
        };
        let err = WEZ.send_text(&fake.env(), &target, &msg).unwrap_err();
        assert_eq!(err.to_string(), "no WezTerm pane found for /dev/ttys099");
    }

    #[test]
    fn send_reports_invalid_json() {
        let fake =
            FakeRunner::new().on_prefix(&["wezterm", "cli", "list"], CommandOutput::ok("not json"));
        let msg = sanitize_message("hi").unwrap();
        let err = WEZ.send_text(&fake.env(), &TARGET, &msg).unwrap_err();
        assert!(matches!(err, TerminalError::InvalidOutput { .. }), "{err}");
    }

    #[test]
    fn focus_activates_the_pane_and_raises_the_app_by_its_pid() {
        let fake = with_panes();
        assert_eq!(
            WEZ.focus(&fake.env(), &TARGET).unwrap(),
            "WezTerm /dev/ttys005"
        );
        let argvs = fake.argvs();
        assert_eq!(
            argvs[1],
            ["wezterm", "cli", "activate-pane", "--pane-id", "7"]
        );
        assert_eq!(argvs[2].last().map(String::as_str), Some("900"));
    }

    #[test]
    fn focus_on_macos_settles_for_raising_the_app_when_no_pane_matches() {
        let fake = with_panes();
        let target = SessionTarget {
            pid: 42,
            tty: Some("/dev/ttys099"),
        };
        assert_eq!(WEZ.focus(&fake.env(), &target).unwrap(), "WezTerm");
    }

    #[test]
    fn focus_off_macos_fails_when_no_pane_matches() {
        let fake = with_panes().on_os(Platform::Other);
        let target = SessionTarget {
            pid: 42,
            tty: Some("/dev/ttys099"),
        };
        let err = WEZ.focus(&fake.env(), &target).unwrap_err();
        assert_eq!(
            err.to_string(),
            "could not activate WezTerm pane for pid 42"
        );
        assert!(fake.argvs().iter().all(|argv| argv[0] != "osascript"));
    }
}
