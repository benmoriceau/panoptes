//! A session whose host terminal was not recognised: try the scriptable terminals that are
//! running, matching by TTY.

use super::{ITerm2, SessionTarget, TerminalApp, TerminalBackend, succeeded};
use crate::terminal::TerminalEnv;
use crate::terminal::error::TerminalError;
use crate::terminal::message::SanitizedMessage;
use crate::terminal::runner::CommandSpec;

/// A session with a TTY but no recognised host terminal.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnknownTty;

impl TerminalBackend for UnknownTty {
    fn focus(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
    ) -> Result<String, TerminalError> {
        let tty = target
            .tty
            .ok_or(TerminalError::UnknownHost { pid: target.pid })?;
        if !env.platform.is_macos() {
            return Err(TerminalError::Unsupported(format!(
                "terminal switching for {tty} is not supported on this OS"
            )));
        }
        running_scriptable_terminals(env)
            .iter()
            .find_map(|backend| backend.focus(env, target).ok())
            .ok_or_else(|| {
                TerminalError::TargetNotFound(format!("no supported terminal window matched {tty}"))
            })
    }

    fn send_text(
        &self,
        env: &TerminalEnv<'_>,
        target: &SessionTarget<'_>,
        message: &SanitizedMessage,
    ) -> Result<String, TerminalError> {
        let tty = target
            .tty
            .ok_or(TerminalError::UnknownHost { pid: target.pid })?;
        let no_host = format!(
            "could not determine a scriptable host terminal for pid {} ({tty})",
            target.pid
        );
        if !env.platform.is_macos() {
            return Err(TerminalError::Unsupported(no_host));
        }
        running_scriptable_terminals(env)
            .iter()
            .find_map(|backend| backend.send_text(env, target, message).ok())
            .ok_or(TerminalError::TargetNotFound(no_host))
    }
}

/// Terminal.app and iTerm2, whichever are running. Checking first matters: telling a
/// terminal that is not running to look for a tab would launch it.
fn running_scriptable_terminals(env: &TerminalEnv<'_>) -> Vec<Box<dyn TerminalBackend>> {
    let mut found: Vec<Box<dyn TerminalBackend>> = Vec::new();
    if is_running(env, "Terminal") {
        found.push(Box::new(TerminalApp));
    }
    if is_running(env, "iTerm2") || is_running(env, "iTerm") {
        found.push(Box::new(ITerm2));
    }
    found
}

fn is_running(env: &TerminalEnv<'_>, process_name: &str) -> bool {
    succeeded(env, &CommandSpec::new("pgrep").args(["-xi", process_name]))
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

    fn running(names: &[&'static str]) -> FakeRunner {
        let fake = FakeRunner::new().on_program("pgrep", CommandOutput::failed(""));
        names.iter().fold(fake, |fake, &name| {
            fake.on_prefix(&["pgrep", "-xi", name], CommandOutput::ok("1\n"))
        })
    }

    #[test]
    fn send_tries_terminal_app_then_iterm2() {
        let fake = running(&["Terminal", "iTerm2"])
            .on_script(
                "tell application \"Terminal\"",
                CommandOutput::ok("not_found"),
            )
            .on_script("tell application \"iTerm\"", CommandOutput::ok("ok"));
        let msg = sanitize_message("hi").unwrap();
        assert_eq!(
            UnknownTty.send_text(&fake.env(), &TARGET, &msg).unwrap(),
            "iTerm2 /dev/ttys005"
        );
        let programs: Vec<_> = fake
            .argvs()
            .iter()
            .map(|argv| argv[..2].join(" "))
            .collect();
        assert_eq!(
            programs,
            ["pgrep -xi", "pgrep -xi", "osascript -e", "osascript -e"]
        );
    }

    #[test]
    fn send_never_scripts_a_terminal_that_is_not_running() {
        let fake = running(&[]);
        let msg = sanitize_message("hi").unwrap();
        let err = UnknownTty
            .send_text(&fake.env(), &TARGET, &msg)
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "could not determine a scriptable host terminal for pid 42 (/dev/ttys005)"
        );
        assert!(fake.argvs().iter().all(|argv| argv[0] == "pgrep"));
    }

    #[test]
    fn focus_uses_the_first_running_terminal_with_the_tab() {
        let fake = running(&["Terminal"])
            .on_script("tell application \"Terminal\"", CommandOutput::ok("ok"));
        assert_eq!(
            UnknownTty.focus(&fake.env(), &TARGET).unwrap(),
            "Terminal.app /dev/ttys005"
        );
    }

    #[test]
    fn focus_reports_when_no_terminal_has_the_tab() {
        let fake = running(&[]);
        let err = UnknownTty.focus(&fake.env(), &TARGET).unwrap_err();
        assert_eq!(
            err.to_string(),
            "no supported terminal window matched /dev/ttys005"
        );
    }

    #[test]
    fn requires_a_tty() {
        let fake = FakeRunner::new();
        let target = SessionTarget { pid: 42, tty: None };
        let err = UnknownTty.focus(&fake.env(), &target).unwrap_err();
        assert_eq!(
            err.to_string(),
            "could not determine a scriptable host terminal for pid 42"
        );
    }

    #[test]
    fn is_unsupported_off_macos() {
        let fake = FakeRunner::new().on_os(Platform::Other);
        let msg = sanitize_message("hi").unwrap();
        let err = UnknownTty
            .send_text(&fake.env(), &TARGET, &msg)
            .unwrap_err();
        assert!(matches!(err, TerminalError::Unsupported(_)));
        assert!(fake.calls().is_empty());
    }
}
