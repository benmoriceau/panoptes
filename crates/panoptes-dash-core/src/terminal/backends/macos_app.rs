//! Any other macOS app (e.g. an IDE's integrated terminal): can be activated, not typed into.

use super::osascript::run_osascript;
use super::{SessionTarget, TerminalBackend, run_checked};
use crate::terminal::TerminalEnv;
use crate::terminal::error::TerminalError;
use crate::terminal::message::SanitizedMessage;
use crate::terminal::runner::CommandSpec;
use std::path::Path;

/// Brings the process with unix id `item 1 of argv` to the front.
pub(crate) const FRONTMOST_BY_PID_SCRIPT: &str = r#"on run argv
  set targetPid to (item 1 of argv) as integer
  tell application "System Events"
    set frontmost of first process whose unix id is targetPid to true
  end tell
end run"#;

/// A macOS `.app` bundle hosting the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacosApp {
    /// Path of the `.app` bundle, used by `open -a` when the process cannot be raised by PID.
    pub bundle_path: String,
    /// PID of the app's process.
    pub pid: u32,
}

impl MacosApp {
    fn app_name(&self) -> String {
        Path::new(&self.bundle_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("App")
            .to_string()
    }
}

impl TerminalBackend for MacosApp {
    /// Raises the app by PID through System Events, falling back to `open -a <bundle>`.
    fn focus(
        &self,
        env: &TerminalEnv<'_>,
        _target: &SessionTarget<'_>,
    ) -> Result<String, TerminalError> {
        if !env.platform.is_macos() {
            return Err(TerminalError::Unsupported(format!(
                "activating app bundle {} is only supported on macOS",
                self.bundle_path
            )));
        }
        let pid = self.pid.to_string();
        if run_osascript(env, FRONTMOST_BY_PID_SCRIPT, &[&pid]).is_err() {
            // System Events may not list the process (or may lack permission); `open -a`
            // activates the app without needing either.
            let open = CommandSpec::new("open").args(["-a", &self.bundle_path]);
            run_checked(env, "open -a", &open)?;
        }
        Ok(self.app_name())
    }

    fn send_text(
        &self,
        _env: &TerminalEnv<'_>,
        _target: &SessionTarget<'_>,
        _message: &SanitizedMessage,
    ) -> Result<String, TerminalError> {
        Err(TerminalError::Unsupported(format!(
            "direct message delivery is not supported for {} terminals without tmux (press 's' to switch to the session)",
            self.app_name()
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
        tty: Some("/dev/ttys009"),
    };

    fn vscode() -> MacosApp {
        MacosApp {
            bundle_path: "/Applications/Visual Studio Code.app".into(),
            pid: 300,
        }
    }

    #[test]
    fn focus_raises_the_app_process_by_pid() {
        let fake = FakeRunner::new().on_program("osascript", CommandOutput::ok(""));
        assert_eq!(
            vscode().focus(&fake.env(), &TARGET).unwrap(),
            "Visual Studio Code"
        );
        assert_eq!(
            fake.argvs(),
            [vec![
                "osascript",
                "-e",
                FRONTMOST_BY_PID_SCRIPT,
                "--",
                "300"
            ]]
        );
    }

    #[test]
    fn focus_falls_back_to_open_a_when_system_events_fails() {
        let fake = FakeRunner::new()
            .on_program("osascript", CommandOutput::failed("not allowed"))
            .on_program("open", CommandOutput::ok(""));
        assert_eq!(
            vscode().focus(&fake.env(), &TARGET).unwrap(),
            "Visual Studio Code"
        );
        assert_eq!(
            fake.argvs()[1],
            ["open", "-a", "/Applications/Visual Studio Code.app"]
        );
    }

    #[test]
    fn focus_fails_when_both_activation_paths_fail() {
        let fake = FakeRunner::new()
            .on_program("osascript", CommandOutput::failed(""))
            .on_program("open", CommandOutput::failed("Unable to find application"));
        let err = vscode().focus(&fake.env(), &TARGET).unwrap_err();
        assert_eq!(
            err.to_string(),
            "open -a failed: Unable to find application"
        );
    }

    #[test]
    fn focus_is_unsupported_off_macos() {
        let fake = FakeRunner::new().on_os(Platform::Other);
        let err = vscode().focus(&fake.env(), &TARGET).unwrap_err();
        assert!(matches!(err, TerminalError::Unsupported(_)));
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn refuses_to_type_into_an_app_without_tmux() {
        let fake = FakeRunner::new();
        let msg = sanitize_message("hi").unwrap();
        let err = vscode().send_text(&fake.env(), &TARGET, &msg).unwrap_err();
        assert_eq!(
            err.to_string(),
            "direct message delivery is not supported for Visual Studio Code terminals without tmux (press 's' to switch to the session)"
        );
        assert!(fake.calls().is_empty());
    }
}
