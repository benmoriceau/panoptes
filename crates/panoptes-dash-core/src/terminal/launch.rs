//! Launching a new coding-agent command inside a terminal tab, pane or window.
//!
//! Inspects the current process's parent chain (via [`process::inspect_process_chain`] and
//! [`host::detect_host_terminal`]) so a new session opens inside the terminal the user is
//! already using:
//! - inside `tmux`: `tmux new-window -c <cwd> -- <program> <args…>` (no shell interpolation);
//! - in `WezTerm`: `wezterm cli spawn --cwd <cwd> -- <program> <args…>`;
//! - in `kitty`: `kitty @ launch --type=tab --cwd <cwd> -- <program> <args…>`;
//! - in `iTerm2` (macOS): AppleScript creating a tab (or window) with the shell-quoted command
//!   passed as `argv`, never spliced into script source;
//! - in `Terminal.app` or another macOS host (macOS fallback): AppleScript `do script` with
//!   the command passed as `argv`.

use super::TerminalEnv;
use super::backends::osascript::run_osascript;
use super::error::TerminalError;
use super::host::{HostDetection, HostTerminal, detect_host_terminal};
use super::process;
use super::runner::CommandSpec;
use crate::error::StartSessionError;
use std::path::PathBuf;

/// A command to run in a new terminal tab, pane or window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchCommand {
    /// Executable name or path (e.g. `"agent-cli"`).
    pub program: String,
    /// Arguments passed verbatim to `program`.
    pub args: Vec<String>,
    /// Working directory for the launched command.
    pub cwd: PathBuf,
}

/// Opens a new tab in iTerm2 (or a new window if none is open) and runs `item 1 of argv`.
const ITERM2_LAUNCH_SCRIPT: &str = r#"on run argv
  set cmd to item 1 of argv
  tell application "iTerm"
    if (count of windows) is 0 then
      create window with default profile
    else
      tell current window
        create tab with default profile
      end tell
    end if
    tell current session of current window
      write text cmd
    end tell
    activate
  end tell
  return "ok"
end run"#;

/// Opens a new Terminal.app window and runs `item 1 of argv`.
const TERMINAL_APP_LAUNCH_SCRIPT: &str = r#"on run argv
  set cmd to item 1 of argv
  tell application "Terminal"
    do script cmd
    activate
  end tell
  return "ok"
end run"#;

/// Launches `cmd` in a new terminal tab, pane or window for the current process's host.
///
/// # Errors
/// [`StartSessionError::InvalidCwd`] if `cmd.cwd` is not valid UTF-8, or
/// [`StartSessionError::Launch`] if no supported terminal is available or the launch fails.
pub fn launch_in_terminal(cmd: &LaunchCommand) -> Result<String, StartSessionError> {
    launch_in_terminal_with(&TerminalEnv::system(), std::process::id(), cmd)
}

/// Launches `cmd` using `env` and inspecting `host_pid` to identify the host terminal.
///
/// # Errors
/// As [`launch_in_terminal`].
pub fn launch_in_terminal_with(
    env: &TerminalEnv<'_>,
    host_pid: u32,
    cmd: &LaunchCommand,
) -> Result<String, StartSessionError> {
    let cwd = cmd.cwd.to_str().ok_or_else(|| {
        StartSessionError::InvalidCwd("working directory is not valid UTF-8".into())
    })?;
    let detection = process::inspect_process_chain(env, host_pid)
        .map(|chain| detect_host_terminal(&chain))
        .unwrap_or(HostDetection {
            host: HostTerminal::Unknown,
            behind_tmux: false,
        });

    if detection.behind_tmux {
        return launch_tmux(env, cwd, cmd).map_err(launch_err);
    }

    match detection.host {
        HostTerminal::WezTerm { .. } => launch_wezterm(env, cwd, cmd).map_err(launch_err),
        HostTerminal::Kitty { .. } => launch_kitty(env, cwd, cmd).map_err(launch_err),
        HostTerminal::ITerm2 if env.platform.is_macos() => {
            launch_iterm2(env, cwd, cmd).map_err(launch_err)
        }
        HostTerminal::TerminalApp if env.platform.is_macos() => {
            launch_terminal_app(env, cwd, cmd).map_err(launch_err)
        }
        HostTerminal::AppBundle { .. } | HostTerminal::Unknown if env.platform.is_macos() => {
            launch_terminal_app(env, cwd, cmd).map_err(launch_err)
        }
        _ => Err(StartSessionError::Launch(
            "cannot detect a supported terminal (tmux, WezTerm, kitty, iTerm2, or Terminal.app) \
             to launch a new session"
                .into(),
        )),
    }
}

fn launch_err(err: TerminalError) -> StartSessionError {
    StartSessionError::Launch(err.to_string())
}

fn launch_tmux(
    env: &TerminalEnv<'_>,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let spec = CommandSpec::new("tmux")
        .args([
            "new-window",
            "-c",
            cwd,
            "-P",
            "-F",
            "#{session_name}:#{window_index}",
            "--",
            &cmd.program,
        ])
        .args(cmd.args.iter().map(String::as_str));
    let output = run_checked(env, "tmux new-window", &spec)?;
    let target = output.stdout_text();
    let target = target.trim();
    if target.is_empty() {
        Ok("tmux window".into())
    } else {
        Ok(format!("tmux {target}"))
    }
}

fn launch_wezterm(
    env: &TerminalEnv<'_>,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let spec = CommandSpec::new("wezterm")
        .args(["cli", "spawn", "--cwd", cwd, "--", &cmd.program])
        .args(cmd.args.iter().map(String::as_str));
    let output = run_checked(env, "wezterm cli spawn", &spec)?;
    let pane = output.stdout_text();
    let pane = pane.trim();
    if pane.is_empty() {
        Ok("WezTerm tab".into())
    } else {
        Ok(format!("WezTerm pane {pane}"))
    }
}

fn launch_kitty(
    env: &TerminalEnv<'_>,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let spec = CommandSpec::new("kitty")
        .args([
            "@",
            "launch",
            "--type=tab",
            "--cwd",
            cwd,
            "--",
            &cmd.program,
        ])
        .args(cmd.args.iter().map(String::as_str));
    run_checked(env, "kitty @ launch", &spec)?;
    Ok("kitty tab".into())
}

fn launch_iterm2(
    env: &TerminalEnv<'_>,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let shell_cmd = posix_shell_command(cwd, &cmd.program, &cmd.args);
    run_osascript(env, ITERM2_LAUNCH_SCRIPT, &[&shell_cmd])?;
    Ok("iTerm2 tab".into())
}

fn launch_terminal_app(
    env: &TerminalEnv<'_>,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let shell_cmd = posix_shell_command(cwd, &cmd.program, &cmd.args);
    run_osascript(env, TERMINAL_APP_LAUNCH_SCRIPT, &[&shell_cmd])?;
    Ok("Terminal.app window".into())
}

fn run_checked(
    env: &TerminalEnv<'_>,
    command: &str,
    spec: &CommandSpec,
) -> Result<super::runner::CommandOutput, TerminalError> {
    let output = env.runner.run(spec)?;
    if output.success {
        Ok(output)
    } else {
        Err(TerminalError::CommandFailed {
            command: command.to_string(),
            stderr: output.stderr_text(),
        })
    }
}

/// Builds a single POSIX-safe command line: `cd '<cwd>' && '<program>' '<arg1>' …`.
///
/// Every token is single-quoted with embedded single quotes escaped as `'\''`, so shell
/// metacharacters (`$`, `` ` ``, `;`, `|`, `&`, `"`, `\`, spaces, newlines) are never
/// interpreted.
pub(crate) fn posix_shell_command(cwd: &str, program: &str, args: &[String]) -> String {
    let mut out = format!(
        "cd {} && {}",
        posix_shell_quote(cwd),
        posix_shell_quote(program)
    );
    for arg in args {
        out.push(' ');
        out.push_str(&posix_shell_quote(arg));
    }
    out
}

/// Wraps `value` in POSIX single quotes, escaping any internal `'` as `'\''`.
pub(crate) fn posix_shell_quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::{FakeRunner, proc};
    use crate::terminal::{CommandOutput, Platform};
    use rstest::rstest;

    fn sample_cmd() -> LaunchCommand {
        LaunchCommand {
            program: "agent-cli".into(),
            args: vec!["Fix the bug".into()],
            cwd: PathBuf::from("/tmp/my repo"),
        }
    }

    #[rstest]
    #[case::plain("agent-cli", "'agent-cli'")]
    #[case::spaces("/tmp/my repo", "'/tmp/my repo'")]
    #[case::single_quote("it's", "'it'\\''s'")]
    #[case::metachars("$(rm -rf /) `id`; echo hi", "'$(rm -rf /) `id`; echo hi'")]
    #[case::empty("", "''")]
    fn posix_shell_quote_neutralizes_metacharacters(#[case] raw: &str, #[case] expected: &str) {
        assert_eq!(posix_shell_quote(raw), expected);
    }

    #[test]
    fn posix_shell_command_quotes_cwd_program_and_args() {
        let cmd = posix_shell_command(
            "/tmp/a'b",
            "agy",
            &["--prompt-interactive".into(), "$(whoami)".into()],
        );
        assert_eq!(
            cmd,
            "cd '/tmp/a'\\''b' && 'agy' '--prompt-interactive' '$(whoami)'"
        );
    }

    #[test]
    fn launches_in_tmux_window_with_direct_argv() {
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[
                proc(500, 400, Some("/dev/pts/1"), "panoptes"),
                proc(400, 300, None, "/usr/bin/tmux"),
                proc(300, 1, None, "/bin/zsh"),
            ])
            .on_prefix(&["tmux", "new-window"], CommandOutput::ok("dev:3\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &sample_cmd()).unwrap();
        assert_eq!(launched, "tmux dev:3");
        assert_eq!(
            fake.argvs().last().unwrap(),
            &[
                "tmux",
                "new-window",
                "-c",
                "/tmp/my repo",
                "-P",
                "-F",
                "#{session_name}:#{window_index}",
                "--",
                "agent-cli",
                "Fix the bug",
            ]
        );
    }

    #[test]
    fn launches_in_wezterm_with_direct_argv() {
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[
                proc(500, 400, Some("/dev/pts/1"), "panoptes"),
                proc(400, 1, None, "/usr/bin/wezterm-gui"),
            ])
            .on_prefix(&["wezterm", "cli", "spawn"], CommandOutput::ok("12\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &sample_cmd()).unwrap();
        assert_eq!(launched, "WezTerm pane 12");
        assert_eq!(
            fake.argvs().last().unwrap(),
            &[
                "wezterm",
                "cli",
                "spawn",
                "--cwd",
                "/tmp/my repo",
                "--",
                "agent-cli",
                "Fix the bug",
            ]
        );
    }

    #[test]
    fn launches_in_kitty_tab_with_direct_argv() {
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[
                proc(500, 400, Some("/dev/pts/1"), "panoptes"),
                proc(400, 1, None, "kitty"),
            ])
            .on_prefix(&["kitty", "@", "launch"], CommandOutput::ok("42\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &sample_cmd()).unwrap();
        assert_eq!(launched, "kitty tab");
        assert_eq!(
            fake.argvs().last().unwrap(),
            &[
                "kitty",
                "@",
                "launch",
                "--type=tab",
                "--cwd",
                "/tmp/my repo",
                "--",
                "agent-cli",
                "Fix the bug",
            ]
        );
    }

    #[test]
    fn launches_in_iterm2_via_osascript_argv() {
        let fake = FakeRunner::new()
            .on_os(Platform::MacOs)
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys005"), "panoptes"),
                proc(
                    400,
                    1,
                    None,
                    "/Applications/iTerm.app/Contents/MacOS/iTerm2",
                ),
            ])
            .on_program("osascript", CommandOutput::ok("ok\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &sample_cmd()).unwrap();
        assert_eq!(launched, "iTerm2 tab");
        assert_eq!(
            fake.argvs().last().unwrap(),
            &[
                "osascript",
                "-e",
                ITERM2_LAUNCH_SCRIPT,
                "--",
                "cd '/tmp/my repo' && 'agent-cli' 'Fix the bug'",
            ]
        );
    }

    #[test]
    fn launches_in_terminal_app_and_falls_back_on_macos() {
        let fake = FakeRunner::new()
            .on_os(Platform::MacOs)
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys005"), "panoptes"),
                proc(
                    400,
                    1,
                    None,
                    "/Applications/Example IDE.app/Contents/MacOS/Electron",
                ),
            ])
            .on_program("osascript", CommandOutput::ok("ok\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &sample_cmd()).unwrap();
        assert_eq!(launched, "Terminal.app window");
        assert_eq!(
            fake.argvs().last().unwrap(),
            &[
                "osascript",
                "-e",
                TERMINAL_APP_LAUNCH_SCRIPT,
                "--",
                "cd '/tmp/my repo' && 'agent-cli' 'Fix the bug'",
            ]
        );
    }

    #[test]
    fn refuses_unknown_host_off_macos() {
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[proc(500, 1, None, "panoptes")]);

        let err = launch_in_terminal_with(&fake.env(), 500, &sample_cmd()).unwrap_err();
        assert!(matches!(err, StartSessionError::Launch(_)), "{err:?}");
        assert!(
            err.to_string()
                .contains("cannot detect a supported terminal")
        );
    }

    #[test]
    fn surfaces_command_failure_as_launch_error() {
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[
                proc(500, 400, Some("/dev/pts/1"), "panoptes"),
                proc(400, 1, None, "/usr/bin/tmux"),
            ])
            .on_prefix(
                &["tmux", "new-window"],
                CommandOutput::failed("can't find session\n"),
            );

        let err = launch_in_terminal_with(&fake.env(), 500, &sample_cmd()).unwrap_err();
        assert_eq!(
            err,
            StartSessionError::Launch("tmux new-window failed: can't find session".into())
        );
    }
}
