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
        let not_found = format!("no supported terminal window matched {tty}");
        first_success(env, not_found, |backend| backend.focus(env, target))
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
        first_success(env, no_host, |backend| {
            backend.send_text(env, target, message)
        })
    }
}

/// Runs `attempt` on each running scriptable terminal until one succeeds.
///
/// When none does, a terminal that could not be asked (e.g. for lack of the macOS Automation
/// permission) explains more than one that answered it has no such tab, because the tab may
/// well be there. So its error is returned, and `not_found` only without any.
fn first_success(
    env: &TerminalEnv<'_>,
    not_found: String,
    attempt: impl Fn(&dyn TerminalBackend) -> Result<String, TerminalError>,
) -> Result<String, TerminalError> {
    let mut failure = None;
    for backend in running_scriptable_terminals(env) {
        match attempt(backend.as_ref()) {
            Ok(done) => return Ok(done),
            Err(TerminalError::TargetNotFound(_)) => {}
            Err(err) => {
                tracing::debug!(error = %err, "could not look for the session in a running terminal");
                failure.get_or_insert(err);
            }
        }
    }
    Err(failure.unwrap_or(TerminalError::TargetNotFound(not_found)))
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
    use rstest::rstest;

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

    const DENIED: &str = "execution error: Not authorized to send Apple events (-1743)";

    /// Focuses, then sends to [`TARGET`], and returns both outcomes.
    fn focus_and_send(fake: &FakeRunner) -> [Result<String, String>; 2] {
        let msg = sanitize_message("hi").unwrap();
        [
            UnknownTty.focus(&fake.env(), &TARGET),
            UnknownTty.send_text(&fake.env(), &TARGET, &msg),
        ]
        .map(|outcome| outcome.map_err(|err| err.to_string()))
    }

    #[rstest]
    #[case::first_denied(CommandOutput::failed(DENIED), CommandOutput::ok("not_found"))]
    #[case::second_denied(CommandOutput::ok("not_found"), CommandOutput::failed(DENIED))]
    fn a_terminal_that_could_not_be_asked_is_reported(
        #[case] terminal_app: CommandOutput,
        #[case] iterm2: CommandOutput,
    ) {
        let fake = running(&["Terminal", "iTerm2"])
            .on_script("tell application \"Terminal\"", terminal_app)
            .on_script("tell application \"iTerm\"", iterm2);
        for outcome in focus_and_send(&fake) {
            assert_eq!(outcome, Err(format!("osascript failed: {DENIED}")));
        }
        let scripts = fake.argvs().iter().filter(|a| a[0] == "osascript").count();
        assert_eq!(scripts, 4, "both terminals are tried each time");
    }

    #[test]
    fn a_pending_permission_prompt_is_reported() {
        let fake = FakeRunner::new()
            .on_program("pgrep", CommandOutput::ok("1\n"))
            .on_program_err("osascript", FakeRunner::timeout);
        for outcome in focus_and_send(&fake) {
            let err = outcome.unwrap_err();
            assert!(err.contains("Automation permission"), "{err}");
        }
    }

    #[test]
    fn a_terminal_that_could_not_be_asked_does_not_stop_the_search() {
        let fake = running(&["Terminal", "iTerm2"])
            .on_script(
                "tell application \"Terminal\"",
                CommandOutput::failed(DENIED),
            )
            .on_script("tell application \"iTerm\"", CommandOutput::ok("ok"));
        for outcome in focus_and_send(&fake) {
            assert_eq!(outcome, Ok("iTerm2 /dev/ttys005".into()));
        }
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
