//! iTerm2, driven by AppleScript and matched by session TTY.

use super::osascript::run_osascript;
use super::{SessionTarget, TerminalBackend, bracketed};
use crate::terminal::TerminalEnv;
use crate::terminal::error::TerminalError;
use crate::terminal::message::SanitizedMessage;

const HOST: &str = "iTerm2";

/// Selects the session whose TTY is `item 1 of argv`, its tab and window, and activates iTerm2.
pub(super) const ITERM2_FOCUS_SCRIPT: &str = r#"on run argv
  set targetTty to item 1 of argv
  tell application "iTerm"
    set foundId to -1
    set foundTabIdx to -1
    set foundSessIdx to -1
    repeat with w in (get every window)
      set wid to id of w
      set ti to 0
      repeat with t in (get every tab of window id wid)
        set ti to ti + 1
        set si to 0
        repeat with s in (get every session of t)
          set si to si + 1
          if (tty of s) is targetTty then
            set foundId to wid
            set foundTabIdx to ti
            set foundSessIdx to si
            exit repeat
          end if
        end repeat
        if foundId is not -1 then exit repeat
      end repeat
      if foundId is not -1 then exit repeat
    end repeat
    if foundId is -1 then return "not_found"

    set targetWin to window id foundId
    set targetTab to tab foundTabIdx of targetWin
    set targetSess to session foundSessIdx of targetTab
    select targetTab
    select targetSess
    select targetWin
    activate
    return "ok"
  end tell
end run"#;

/// Writes `item 2 of argv` to the session whose TTY is `item 1 of argv`, then a single
/// carriage return, without activating iTerm2. `newline no` stops `write text` from adding
/// its own newline, so the explicit CR is the only submit.
pub(super) const ITERM2_SEND_SCRIPT: &str = r#"on run argv
  set targetTty to item 1 of argv
  set bracketedMsg to item 2 of argv
  tell application "iTerm"
    set foundId to -1
    set foundTabIdx to -1
    set foundSessIdx to -1
    repeat with w in (get every window)
      set wid to id of w
      set ti to 0
      repeat with t in (get every tab of window id wid)
        set ti to ti + 1
        set si to 0
        repeat with s in (get every session of t)
          set si to si + 1
          if (tty of s) is targetTty then
            set foundId to wid
            set foundTabIdx to ti
            set foundSessIdx to si
            exit repeat
          end if
        end repeat
        if foundId is not -1 then exit repeat
      end repeat
      if foundId is not -1 then exit repeat
    end repeat
    if foundId is -1 then return "not_found"

    set targetWin to window id foundId
    set targetTab to tab foundTabIdx of targetWin
    set targetSess to session foundSessIdx of targetTab
    tell targetSess
      write text bracketedMsg newline no
      delay 0.08
      write text (ASCII character 13) newline no
    end tell
    return "ok"
  end tell
end run"#;

/// iTerm2 (macOS only).
#[derive(Debug, Clone, Copy, Default)]
pub struct ITerm2;

impl TerminalBackend for ITerm2 {
    fn focus(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
    ) -> Result<String, TerminalError> {
        let tty = target.require_tty(HOST)?;
        if !env.platform.is_macos() {
            return Err(TerminalError::Unsupported(
                "iTerm2 switching is only supported on macOS".into(),
            ));
        }
        expect_ok(&run_osascript(env, ITERM2_FOCUS_SCRIPT, &[tty])?, tty)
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
                "iTerm2 delivery is only supported on macOS".into(),
            ));
        }
        let reply = run_osascript(env, ITERM2_SEND_SCRIPT, &[tty, &bracketed(message)])?;
        expect_ok(&reply, tty)
    }
}

fn expect_ok(reply: &str, tty: &str) -> Result<String, TerminalError> {
    if reply == "ok" {
        Ok(format!("{HOST} {tty}"))
    } else {
        Err(TerminalError::TargetNotFound(format!(
            "no {HOST} session found for {tty}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::FakeRunner;
    use crate::terminal::{CommandOutput, Platform, sanitize_message};

    const TARGET: SessionTarget<'static> = SessionTarget {
        pid: 42,
        tty: Some("/dev/ttys007"),
    };

    fn replying(reply: &str) -> FakeRunner {
        FakeRunner::new().on_program("osascript", CommandOutput::ok(format!("{reply}\n")))
    }

    #[test]
    fn send_writes_the_bracketed_message_to_the_session_by_tty() {
        let fake = replying("ok");
        let msg = sanitize_message("hello").unwrap();
        let delivered = ITerm2.send_text(&fake.env(), &TARGET, &msg).unwrap();
        assert_eq!(delivered, "iTerm2 /dev/ttys007");
        assert_eq!(
            fake.argvs(),
            [vec![
                "osascript",
                "-e",
                ITERM2_SEND_SCRIPT,
                "--",
                "/dev/ttys007",
                "\x1b[200~hello\x1b[201~",
            ]]
        );
    }

    #[test]
    fn send_script_submits_exactly_once_and_never_steals_focus() {
        assert!(ITERM2_SEND_SCRIPT.contains("write text bracketedMsg newline no"));
        assert_eq!(ITERM2_SEND_SCRIPT.matches("ASCII character 13").count(), 1);
        assert_eq!(ITERM2_SEND_SCRIPT.matches("newline no").count(), 2);
        assert!(ITERM2_SEND_SCRIPT.contains("set targetWin to window id foundId"));
        assert!(!ITERM2_SEND_SCRIPT.contains("activate"));
        assert!(!ITERM2_SEND_SCRIPT.contains("select "));
    }

    #[test]
    fn focus_script_holds_the_window_by_its_immutable_id() {
        assert!(ITERM2_FOCUS_SCRIPT.contains("set targetWin to window id foundId"));
        assert!(!ITERM2_FOCUS_SCRIPT.contains("select w\n"));
    }

    #[test]
    fn focus_runs_the_focus_script_with_the_tty() {
        let fake = replying("ok");
        assert_eq!(
            ITerm2.focus(&fake.env(), &TARGET).unwrap(),
            "iTerm2 /dev/ttys007"
        );
        assert_eq!(
            fake.argvs(),
            [vec![
                "osascript",
                "-e",
                ITERM2_FOCUS_SCRIPT,
                "--",
                "/dev/ttys007"
            ]]
        );
    }

    #[test]
    fn reports_a_missing_session() {
        let fake = replying("not_found");
        let msg = sanitize_message("hello").unwrap();
        let err = ITerm2.send_text(&fake.env(), &TARGET, &msg).unwrap_err();
        assert_eq!(err.to_string(), "no iTerm2 session found for /dev/ttys007");
    }

    #[test]
    fn is_unsupported_off_macos() {
        let fake = FakeRunner::new().on_os(Platform::Other);
        let err = ITerm2.focus(&fake.env(), &TARGET).unwrap_err();
        assert!(matches!(err, TerminalError::Unsupported(_)));
        assert!(fake.calls().is_empty());
    }
}
