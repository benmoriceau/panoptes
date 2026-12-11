//! Running AppleScript with untrusted values passed as argv, never spliced into the script.

use crate::terminal::TerminalEnv;
use crate::terminal::error::TerminalError;
use crate::terminal::runner::{CommandSpec, RunError};

/// What the delivery and focus scripts return when they find no matching tab or session.
pub(super) const NOT_FOUND: &str = "not_found";

/// The command for `osascript -e <script> -- <args…>`.
///
/// `args` reach the script's `on run argv` handler as a list of strings. They are never
/// interpolated into the script source, so a message cannot inject AppleScript. `--` stops
/// `osascript` from reading an argument that starts with `-` as an option.
pub(super) fn osascript_command(script: &str, args: &[&str]) -> CommandSpec {
    CommandSpec::new("osascript")
        .arg("-e")
        .arg(script)
        .arg("--")
        .args(args.iter().copied())
}

/// Runs `script` and returns its trimmed result.
pub(in crate::terminal) fn run_osascript(
    env: &TerminalEnv<'_>,
    script: &str,
    args: &[&str],
) -> Result<String, TerminalError> {
    let output = match env.runner.run(&osascript_command(script, args)) {
        Ok(output) => output,
        // The only way osascript hangs in practice is the Automation consent prompt.
        Err(err @ RunError::TimedOut { .. }) => {
            return Err(TerminalError::AutomationPermission(err));
        }
        Err(err) => return Err(err.into()),
    };
    if !output.success {
        return Err(TerminalError::CommandFailed {
            command: "osascript".into(),
            stderr: output.stderr_text(),
        });
    }
    Ok(output.stdout_text().trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::CommandOutput;
    use crate::terminal::testing::FakeRunner;

    #[test]
    fn passes_untrusted_values_as_argv_after_a_double_dash() {
        let fake = FakeRunner::new().on_program("osascript", CommandOutput::ok("ok\n"));
        let reply = run_osascript(&fake.env(), "on run argv\nend run", &["-x", "a\"b"]).unwrap();
        assert_eq!(reply, "ok");
        assert_eq!(
            fake.argvs(),
            [vec![
                "osascript",
                "-e",
                "on run argv\nend run",
                "--",
                "-x",
                "a\"b"
            ]]
        );
    }

    #[test]
    fn reports_stderr_when_the_script_fails() {
        let fake = FakeRunner::new().on_program(
            "osascript",
            CommandOutput::failed("execution error: Not authorized (-1743)\n"),
        );
        let err = run_osascript(&fake.env(), "x", &[]).unwrap_err();
        assert_eq!(
            err.to_string(),
            "osascript failed: execution error: Not authorized (-1743)"
        );
    }

    #[test]
    fn explains_a_timeout_as_a_probable_permission_prompt() {
        let fake = FakeRunner::new().on_program_err("osascript", FakeRunner::timeout);
        let err = run_osascript(&fake.env(), "x", &[]).unwrap_err();
        assert!(matches!(err, TerminalError::AutomationPermission(_)));
        assert!(err.to_string().contains("Automation"), "{err}");
    }
}
