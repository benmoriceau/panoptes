//! Apple Terminal.app, driven by AppleScript and matched by tab TTY.

use super::osascript::{NOT_FOUND, run_osascript};
use super::{SessionTarget, TerminalBackend, bracketed};
use crate::terminal::TerminalEnv;
use crate::terminal::error::TerminalError;
use crate::terminal::message::SanitizedMessage;

const HOST: &str = "Terminal.app";

/// Selects the tab whose TTY is `item 1 of argv` and raises its window. The window is held by
/// its immutable `id`, because raising it reorders `every window`.
pub(super) const TERMINAL_APP_FOCUS_SCRIPT: &str = r#"on run argv
  set targetTty to item 1 of argv
  tell application "Terminal"
    set foundId to -1
    set foundTabIdx to -1
    repeat with w in (get every window)
      set wid to id of w
      set ti to 0
      repeat with t in (get every tab of window id wid)
        set ti to ti + 1
        if (tty of t) is targetTty then
          set foundId to wid
          set foundTabIdx to ti
          exit repeat
        end if
      end repeat
      if foundId is not -1 then exit repeat
    end repeat
    if foundId is -1 then return "not_found"

    set targetWin to window id foundId
    set targetTab to tab foundTabIdx of targetWin
    set selected of targetTab to true
    set selected tab of targetWin to targetTab
    try
      if miniaturized of targetWin then set miniaturized of targetWin to false
    end try
    activate
    set index of targetWin to 1
    set frontmost of targetWin to true
    if (id of window 1) is foundId then
      return "ok"
    end if
    return "mismatch"
  end tell
end run"#;

/// Types `item 2 of argv` into the tab whose TTY is `item 1 of argv`, without activating
/// Terminal.
///
/// Exactly one submit: `do script` always types its text *followed by a Return* (that is how
/// it "runs a command" in a shell), so the Return after the closing `ESC [201~` is the submit.
/// An earlier version followed this with `delay 0.08` and `do script "" in targetTab` to press
/// Enter, which, given that built-in Return, sent a second Enter into the agent's input box.
/// (Not verifiable from tests: if a real Terminal ever leaves the message unsubmitted, its
/// terminator is not a Return and a separate submit is needed after all.)
pub(super) const TERMINAL_APP_SEND_SCRIPT: &str = r#"on run argv
  set targetTty to item 1 of argv
  set bracketedMsg to item 2 of argv
  tell application "Terminal"
    set foundId to -1
    set foundTabIdx to -1
    repeat with w in (get every window)
      set wid to id of w
      set ti to 0
      repeat with t in (get every tab of window id wid)
        set ti to ti + 1
        if (tty of t) is targetTty then
          set foundId to wid
          set foundTabIdx to ti
          exit repeat
        end if
      end repeat
      if foundId is not -1 then exit repeat
    end repeat
    if foundId is -1 then return "not_found"

    set targetWin to window id foundId
    set targetTab to tab foundTabIdx of targetWin
    do script bracketedMsg in targetTab
    return "ok"
  end tell
end run"#;

/// Apple Terminal.app (macOS only).
#[derive(Debug, Clone, Copy, Default)]
pub struct TerminalApp;

impl TerminalBackend for TerminalApp {
    fn focus(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
    ) -> Result<String, TerminalError> {
        let tty = target.require_tty(HOST)?;
        if !env.platform.is_macos() {
            return Err(TerminalError::Unsupported(
                "Terminal.app switching is only supported on macOS".into(),
            ));
        }
        match run_osascript(env, TERMINAL_APP_FOCUS_SCRIPT, &[tty])?.as_str() {
            "ok" => Ok(format!("{HOST} {tty}")),
            other => Err(tab_not_found(tty, other)),
        }
    }

    fn send_text(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
        message: &SanitizedMessage,
    ) -> Result<String, TerminalError> {
        let tty = target.require_tty(HOST)?;
        if !env.platform.is_macos() {
            return Err(TerminalError::Unsupported(
                "Terminal.app delivery is only supported on macOS".into(),
            ));
        }
        match run_osascript(env, TERMINAL_APP_SEND_SCRIPT, &[tty, &bracketed(message)])?.as_str() {
            "ok" => Ok(format!("{HOST} {tty}")),
            other => Err(tab_not_found(tty, other)),
        }
    }
}

fn tab_not_found(tty: &str, reply: &str) -> TerminalError {
    if reply == NOT_FOUND {
        TerminalError::TargetNotFound(format!("no {HOST} tab found for {tty}"))
    } else {
        TerminalError::TargetNotFound(format!("no {HOST} tab found for {tty} ({reply})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::FakeRunner;
    use crate::terminal::{CommandOutput, Platform, sanitize_message};

    const TARGET: SessionTarget<'static> = SessionTarget {
        pid: 42,
        tty: Some("/dev/ttys005"),
    };

    fn replying(reply: &str) -> FakeRunner {
        FakeRunner::new().on_program("osascript", CommandOutput::ok(format!("{reply}\n")))
    }

    #[test]
    fn send_pastes_the_bracketed_message_into_the_tab_by_tty() {
        let fake = replying("ok");
        let msg = sanitize_message("fix the bug\nthen test").unwrap();
        let delivered = TerminalApp.send_text(&fake.env(), &TARGET, &msg).unwrap();
        assert_eq!(delivered, "Terminal.app /dev/ttys005");
        assert_eq!(
            fake.argvs(),
            [vec![
                "osascript",
                "-e",
                TERMINAL_APP_SEND_SCRIPT,
                "--",
                "/dev/ttys005",
                "\x1b[200~fix the bug\nthen test\x1b[201~",
            ]]
        );
    }

    #[test]
    fn send_script_submits_exactly_once() {
        assert_eq!(TERMINAL_APP_SEND_SCRIPT.matches("do script").count(), 1);
        assert!(TERMINAL_APP_SEND_SCRIPT.contains("do script bracketedMsg in targetTab"));
        assert!(!TERMINAL_APP_SEND_SCRIPT.contains("do script \"\""));
    }

    #[test]
    fn send_script_never_steals_focus() {
        assert!(TERMINAL_APP_SEND_SCRIPT.contains("set targetWin to window id foundId"));
        assert!(!TERMINAL_APP_SEND_SCRIPT.contains("activate"));
        assert!(!TERMINAL_APP_SEND_SCRIPT.contains("frontmost"));
    }

    #[test]
    fn focus_script_raises_the_window_by_its_immutable_id() {
        assert!(TERMINAL_APP_FOCUS_SCRIPT.contains("set targetWin to window id foundId"));
        assert!(TERMINAL_APP_FOCUS_SCRIPT.contains("set index of targetWin to 1"));
        assert!(TERMINAL_APP_FOCUS_SCRIPT.contains("set frontmost of targetWin to true"));
        assert!(!TERMINAL_APP_FOCUS_SCRIPT.contains("set index of w to 1"));
    }

    #[test]
    fn focus_runs_the_focus_script_with_the_tty() {
        let fake = replying("ok");
        let focused = TerminalApp.focus(&fake.env(), &TARGET).unwrap();
        assert_eq!(focused, "Terminal.app /dev/ttys005");
        assert_eq!(
            fake.argvs(),
            [vec![
                "osascript",
                "-e",
                TERMINAL_APP_FOCUS_SCRIPT,
                "--",
                "/dev/ttys005"
            ]]
        );
    }

    #[test]
    fn reports_a_missing_tab() {
        let fake = replying("not_found");
        let err = TerminalApp.focus(&fake.env(), &TARGET).unwrap_err();
        assert_eq!(
            err.to_string(),
            "no Terminal.app tab found for /dev/ttys005"
        );
    }

    #[test]
    fn reports_an_unexpected_reply() {
        let fake = replying("mismatch");
        let err = TerminalApp.focus(&fake.env(), &TARGET).unwrap_err();
        assert_eq!(
            err.to_string(),
            "no Terminal.app tab found for /dev/ttys005 (mismatch)"
        );
    }

    #[test]
    fn requires_a_tty() {
        let fake = FakeRunner::new();
        let target = SessionTarget { pid: 42, tty: None };
        let msg = sanitize_message("hi").unwrap();
        let err = TerminalApp
            .send_text(&fake.env(), &target, &msg)
            .unwrap_err();
        assert_eq!(err.to_string(), "Terminal.app session has no TTY");
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn is_unsupported_off_macos() {
        let fake = FakeRunner::new().on_os(Platform::Other);
        let msg = sanitize_message("hi").unwrap();
        let err = TerminalApp
            .send_text(&fake.env(), &TARGET, &msg)
            .unwrap_err();
        assert!(matches!(err, TerminalError::Unsupported(_)));
        assert!(fake.calls().is_empty());
    }
}
