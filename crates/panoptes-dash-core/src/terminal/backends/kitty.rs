//! kitty, driven by its remote control (`kitty @`) and matched by window PID.

use super::{
    MacosApp, PASTE_SUBMIT_DELAY, SessionTarget, TerminalBackend, run_checked, run_json, succeeded,
};
use crate::terminal::TerminalEnv;
use crate::terminal::error::TerminalError;
use crate::terminal::message::SanitizedMessage;
use crate::terminal::runner::CommandSpec;

const HOST: &str = "kitty";
const KITTY_BUNDLE: &str = "/Applications/kitty.app";

/// kitty; `app_pid` is the kitty process seen in the session's ancestry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kitty {
    /// PID of the kitty process, used to raise its window on macOS.
    pub app_pid: u32,
}

impl TerminalBackend for Kitty {
    /// Focuses the kitty window running `target.pid` and, on macOS, raises the kitty app.
    fn focus(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
    ) -> Result<String, TerminalError> {
        let window_focused = find_window(env, target.pid).is_ok_and(|window_id| {
            succeeded(
                env,
                &kitty_remote(["focus-window", "--match", &format!("id:{window_id}")]),
            )
        });
        let app_raised = env.platform.is_macos() && self.app().focus(env, target).is_ok();

        if window_focused {
            Ok(format!("{HOST} pid:{}", target.pid))
        } else if app_raised {
            Ok(HOST.to_string())
        } else {
            Err(TerminalError::TargetNotFound(format!(
                "could not focus kitty window for pid {}",
                target.pid
            )))
        }
    }

    /// Pastes the message (bracketed) into the window, waits, then sends one CR.
    fn send_text(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
        message: &SanitizedMessage,
    ) -> Result<String, TerminalError> {
        let window_id = find_window(env, target.pid)?;
        let matcher = format!("id:{window_id}");
        let paste = kitty_remote([
            "send-text",
            "--match",
            &matcher,
            "--bracketed-paste=enable",
            "--stdin",
        ])
        .stdin(message.as_str());
        run_checked(env, "kitty @ send-text", &paste)?;
        env.runner.pause(PASTE_SUBMIT_DELAY);
        let submit = kitty_remote(["send-text", "--match", &matcher, "--stdin"]).stdin("\r");
        run_checked(env, "kitty @ send-text", &submit)?;
        Ok(format!("{HOST} window:{window_id}"))
    }
}

impl Kitty {
    fn app(&self) -> MacosApp {
        MacosApp {
            bundle_path: KITTY_BUNDLE.into(),
            pid: self.app_pid,
        }
    }
}

fn kitty_remote<'a>(args: impl IntoIterator<Item = &'a str>) -> CommandSpec {
    CommandSpec::new("kitty").arg("@").args(args)
}

pub(in crate::terminal) fn find_window(
    env: &TerminalEnv<'_>,
    pid: u32,
) -> Result<u64, TerminalError> {
    let tree = run_json(env, "kitty @ ls", &kitty_remote(["ls"]))?;
    find_kitty_window_for_pid(&tree, pid).ok_or_else(|| {
        TerminalError::TargetNotFound(format!("no kitty window found for pid {pid}"))
    })
}

/// The id of the window whose shell or foreground process has `pid`.
fn find_kitty_window_for_pid(tree: &serde_json::Value, pid: u32) -> Option<u64> {
    let pid = u64::from(pid);
    let has_pid =
        |v: &serde_json::Value| v.get("pid").and_then(serde_json::Value::as_u64) == Some(pid);
    tree.as_array()?
        .iter()
        .filter_map(|os_win| os_win.get("tabs")?.as_array())
        .flatten()
        .filter_map(|tab| tab.get("windows")?.as_array())
        .flatten()
        .find(|w| {
            has_pid(w)
                || w.get("foreground_processes")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|fg| fg.iter().any(has_pid))
        })
        .and_then(|w| w.get("id")?.as_u64())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::{Call, FakeRunner};
    use crate::terminal::{CommandOutput, Platform, sanitize_message};
    use rstest::rstest;
    use serde_json::json;

    const TARGET: SessionTarget<'static> = SessionTarget {
        pid: 222,
        tty: Some("/dev/ttys005"),
    };
    const KITTY: Kitty = Kitty { app_pid: 800 };

    fn tree() -> serde_json::Value {
        json!([{
            "tabs": [{
                "windows": [
                    { "id": 10, "pid": 111, "foreground_processes": [{ "pid": 222 }] },
                    { "id": 20, "pid": 333, "foreground_processes": [{ "pid": 444 }, { "pid": 555 }] }
                ]
            }]
        }])
    }

    fn with_windows() -> FakeRunner {
        FakeRunner::new()
            .on_prefix(&["kitty", "@", "ls"], CommandOutput::ok(tree().to_string()))
            .on_prefix(&["kitty", "@", "send-text"], CommandOutput::ok(""))
            .on_prefix(&["kitty", "@", "focus-window"], CommandOutput::ok(""))
            .on_program("osascript", CommandOutput::ok(""))
    }

    #[rstest]
    #[case::foreground_process(222, Some(10))]
    #[case::window_shell(333, Some(20))]
    #[case::second_foreground_process(555, Some(20))]
    #[case::unknown(999, None)]
    fn finds_windows_by_pid(#[case] pid: u32, #[case] expected: Option<u64>) {
        assert_eq!(find_kitty_window_for_pid(&tree(), pid), expected);
    }

    #[test]
    fn tolerates_unexpected_json() {
        assert_eq!(find_kitty_window_for_pid(&json!({}), 1000), None);
    }

    #[test]
    fn send_pastes_bracketed_then_pauses_then_sends_one_cr() {
        let fake = with_windows();
        let msg = sanitize_message("hello").unwrap();
        assert_eq!(
            KITTY.send_text(&fake.env(), &TARGET, &msg).unwrap(),
            "kitty window:10"
        );
        let calls = fake.calls();
        let [
            Call::Run(ls),
            Call::Run(paste),
            Call::Pause(pause),
            Call::Run(submit),
        ] = calls.as_slice()
        else {
            panic!("unexpected calls: {calls:?}");
        };
        assert_eq!(ls.argv(), ["kitty", "@", "ls"]);
        assert_eq!(
            paste.argv(),
            [
                "kitty",
                "@",
                "send-text",
                "--match",
                "id:10",
                "--bracketed-paste=enable",
                "--stdin"
            ]
        );
        assert_eq!(paste.stdin.as_deref(), Some(&b"hello"[..]));
        assert_eq!(*pause, PASTE_SUBMIT_DELAY);
        assert_eq!(
            submit.argv(),
            ["kitty", "@", "send-text", "--match", "id:10", "--stdin"]
        );
        assert_eq!(submit.stdin.as_deref(), Some(&b"\r"[..]));
    }

    #[test]
    fn send_reports_a_failing_ls() {
        let fake = FakeRunner::new().on_prefix(
            &["kitty", "@", "ls"],
            CommandOutput::failed("remote control is disabled"),
        );
        let msg = sanitize_message("hello").unwrap();
        let err = KITTY.send_text(&fake.env(), &TARGET, &msg).unwrap_err();
        assert_eq!(
            err.to_string(),
            "kitty @ ls failed: remote control is disabled"
        );
    }

    #[test]
    fn send_reports_a_missing_window() {
        let fake = with_windows();
        let msg = sanitize_message("hello").unwrap();
        let target = SessionTarget {
            pid: 999,
            tty: None,
        };
        let err = KITTY.send_text(&fake.env(), &target, &msg).unwrap_err();
        assert_eq!(err.to_string(), "no kitty window found for pid 999");
    }

    #[test]
    fn focus_focuses_the_window_and_raises_the_app_by_its_pid() {
        let fake = with_windows();
        assert_eq!(KITTY.focus(&fake.env(), &TARGET).unwrap(), "kitty pid:222");
        let argvs = fake.argvs();
        assert_eq!(argvs[1], ["kitty", "@", "focus-window", "--match", "id:10"]);
        assert_eq!(argvs[2].last().map(String::as_str), Some("800"));
    }

    #[test]
    fn focus_off_macos_fails_when_no_window_matches() {
        let fake = with_windows().on_os(Platform::Other);
        let target = SessionTarget {
            pid: 999,
            tty: None,
        };
        let err = KITTY.focus(&fake.env(), &target).unwrap_err();
        assert_eq!(err.to_string(), "could not focus kitty window for pid 999");
    }
}
