//! Launching a new coding-agent command inside a terminal tab, pane or window.
//!
//! Inspects the current process's parent chain (via [`process::inspect_process_chain`] and
//! [`host::detect_host_terminal`]) so a new session opens inside the terminal the user is
//! already using:
//! - inside `tmux`: `tmux new-window -c <cwd> -- <program> <args…>` (no shell interpolation),
//!   with `-t <session id>:` when it is opened beside another session;
//! - in `WezTerm`: `wezterm cli spawn --cwd <cwd> -- <program> <args…>`;
//! - in `kitty`: `kitty @ launch --type=tab --cwd <cwd> -- <program> <args…>`;
//! - in `iTerm2` (macOS): AppleScript creating a tab (or window) with the command line built by
//!   [`shell_command_line`] passed as `argv`, never spliced into script source;
//! - in `Terminal.app` or another macOS host (macOS fallback): AppleScript `do script` with
//!   the same command line passed as `argv`.

use super::TerminalEnv;
use super::backends::osascript::run_osascript;
use super::backends::{kitty, tmux, wezterm};
use super::error::TerminalError;
use super::host::{HostDetection, HostTerminal, detect_host_terminal};
use super::process;
use super::runner::CommandSpec;
use super::shell_line::shell_command_line;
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
    /// Optional PID of a live anchor session (e.g. a group's Control Plane) whose terminal
    /// window or tmux session this launch should co-locate with. When `None` or co-location
    /// fails, launching falls back to the caller's own host terminal.
    pub anchor_pid: Option<u32>,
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

/// Opens a new tab in the iTerm2 window hosting `item 1 of argv` (TTY) and runs
/// `item 2 of argv` in the new tab's session.
const ITERM2_COLOCATE_SCRIPT: &str = r#"on run argv
  set targetTty to item 1 of argv
  set cmd to item 2 of argv
  tell application "iTerm"
    set foundId to -1
    repeat with w in (get every window)
      set wid to id of w
      repeat with t in (get every tab of window id wid)
        repeat with s in (get every session of t)
          if (tty of s) is targetTty then
            set foundId to wid
            exit repeat
          end if
        end repeat
        if foundId is not -1 then exit repeat
      end repeat
      if foundId is not -1 then exit repeat
    end repeat
    if foundId is -1 then return "not_found"

    set targetWin to window id foundId
    tell targetWin
      set newTab to (create tab with default profile)
    end tell
    tell current session of newTab
      write text cmd
    end tell
    activate
    return "ok"
  end tell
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

/// Opens a new tab in the Terminal.app window hosting `item 1 of argv` (TTY) via System Events
/// (Cmd+T), verifies that the window's tab count increased and that the selected tab is not
/// the anchor TTY, and only then runs `item 2 of argv` in the newly created tab.
const TERMINAL_APP_COLOCATE_SCRIPT: &str = r#"on run argv
  set targetTty to item 1 of argv
  set cmd to item 2 of argv
  tell application "Terminal"
    set foundId to -1
    repeat with w in (get every window)
      set wid to id of w
      repeat with t in (get every tab of window id wid)
        if (tty of t) is targetTty then
          set foundId to wid
          exit repeat
        end if
      end repeat
      if foundId is not -1 then exit repeat
    end repeat
    if foundId is -1 then return "not_found"

    set targetWin to window id foundId
    set prevCount to count of tabs of targetWin
    try
      if miniaturized of targetWin then set miniaturized of targetWin to false
    end try
    activate
    set index of targetWin to 1
    set frontmost of targetWin to true
    set raiseDeadline to 10
    repeat while ((id of window 1) is not foundId) and (raiseDeadline > 0)
      delay 0.05
      set raiseDeadline to raiseDeadline - 1
    end repeat
  end tell
  try
    tell application "System Events"
      tell process "Terminal"
        set frontmost to true
        keystroke "t" using command down
      end tell
    end tell
  on error errMsg number errNum
    return "keystroke_error:" & errNum & ":" & errMsg
  end try
  tell application "Terminal"
    set targetWin to window id foundId
    set deadline to 20
    repeat while ((count of tabs of targetWin) <= prevCount) and (deadline > 0)
      delay 0.05
      set deadline to deadline - 1
    end repeat
    if (count of tabs of targetWin) <= prevCount then
      return "tab_not_created"
    end if
    set newTab to selected tab of targetWin
    if (tty of newTab) is targetTty then
      return "same_tab"
    end if
    do script cmd in newTab
    return "ok"
  end tell
end run"#;

/// How the reply of [`TERMINAL_APP_COLOCATE_SCRIPT`] starts when pressing Cmd+T failed. The
/// AppleScript error number, a colon and the error message follow.
const KEYSTROKE_ERROR: &str = "keystroke_error:";

/// AppleScript error number for a script that may not control an app, here System Events
/// (`errAEEventNotPermitted`).
const AUTOMATION_DENIED: i32 = -1743;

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
/// When `cmd.anchor_pid` is `Some(pid)`, attempts to open the new shell in the same terminal
/// window or tmux session as `pid`. If co-location fails (dead process, unknown/IDE host,
/// missing window/TTY, or accessibility error), logs a warning and falls back to launching in
/// `host_pid`'s terminal.
///
/// # Errors
/// As [`launch_in_terminal`].
pub fn launch_in_terminal_with(
    env: &TerminalEnv<'_>,
    host_pid: u32,
    cmd: &LaunchCommand,
) -> Result<String, StartSessionError> {
    let cwd = utf8_cwd(cmd)?;

    let mut colocate_note: Option<&'static str> = None;
    if let Some(anchor_pid) = cmd.anchor_pid {
        match anchor_place(env, anchor_pid).and_then(|place| place.open(env, cwd, cmd)) {
            Ok(launched) => return Ok(launched),
            Err(err) => {
                colocate_note = missing_permission(&err);
                tracing::warn!(
                    anchor_pid,
                    error = %err,
                    "co-located terminal launch failed; falling back to default host terminal"
                );
            }
        }
    }

    let launched = host_place(env, host_pid)?
        .open(env, cwd, cmd)
        .map_err(|err| StartSessionError::Launch(err.to_string()))?;

    Ok(match colocate_note {
        Some(note) => format!("{launched}; {note}"),
        None => launched,
    })
}

/// Checks that [`launch_in_terminal`] has a terminal to launch `cmd` in, without opening
/// anything: only processes, and the panes and windows of running terminals, are listed.
///
/// Success does not guarantee the launch, which can still fail in the terminal itself.
///
/// # Errors
/// Those [`launch_in_terminal`] would refuse `cmd` with: [`StartSessionError::InvalidCwd`] if
/// `cmd.cwd` is not valid UTF-8, or [`StartSessionError::Launch`] if no supported terminal is
/// available or `cmd` cannot be typed into its shell.
pub fn check_launch_in_terminal(cmd: &LaunchCommand) -> Result<(), StartSessionError> {
    check_launch_in_terminal_with(&TerminalEnv::system(), std::process::id(), cmd)
}

/// Checks a launch of `cmd` using `env` and inspecting `host_pid` to identify the host terminal.
///
/// # Errors
/// As [`check_launch_in_terminal`].
pub fn check_launch_in_terminal_with(
    env: &TerminalEnv<'_>,
    host_pid: u32,
    cmd: &LaunchCommand,
) -> Result<(), StartSessionError> {
    let cwd = utf8_cwd(cmd)?;
    host_place(env, host_pid)
        .and_then(|place| {
            place
                .check(cwd, cmd)
                .map_err(|err| StartSessionError::Launch(err.to_string()))
        })
        .or_else(|refusal| {
            let beside_anchor = cmd
                .anchor_pid
                .map(|pid| anchor_place(env, pid).and_then(|place| place.check(cwd, cmd)));
            match beside_anchor {
                Some(Ok(())) => Ok(()),
                _ => Err(refusal),
            }
        })
}

fn utf8_cwd(cmd: &LaunchCommand) -> Result<&str, StartSessionError> {
    cmd.cwd
        .to_str()
        .ok_or_else(|| StartSessionError::InvalidCwd("working directory is not valid UTF-8".into()))
}

/// Where a command is launched: a terminal, and optionally the tmux session, window or tab to
/// open it beside.
enum LaunchPlace {
    Tmux { session_id: Option<String> },
    WezTerm { window_id: Option<u64> },
    Kitty { window_id: Option<u64> },
    ITerm2 { beside_tty: Option<String> },
    TerminalApp { beside_tty: Option<String> },
}

impl LaunchPlace {
    /// Whether [`Self::open`] would refuse `cmd` before opening anything: the terminals that
    /// type it into a shell cannot take every character.
    fn check(&self, cwd: &str, cmd: &LaunchCommand) -> Result<(), TerminalError> {
        match self {
            Self::Tmux { .. } | Self::WezTerm { .. } | Self::Kitty { .. } => Ok(()),
            Self::ITerm2 { .. } | Self::TerminalApp { .. } => {
                shell_command_line(cwd, &cmd.program, &cmd.args).map(drop)
            }
        }
    }

    /// Opens a tab, pane or window here and runs `cmd` in it.
    fn open(
        &self,
        env: &TerminalEnv<'_>,
        cwd: &str,
        cmd: &LaunchCommand,
    ) -> Result<String, TerminalError> {
        match self {
            Self::Tmux { session_id } => launch_tmux(env, session_id.as_deref(), cwd, cmd),
            Self::WezTerm { window_id } => launch_wezterm(env, *window_id, cwd, cmd),
            Self::Kitty { window_id } => launch_kitty(env, *window_id, cwd, cmd),
            Self::ITerm2 { beside_tty: None } => launch_iterm2(env, cwd, cmd),
            Self::ITerm2 {
                beside_tty: Some(tty),
            } => launch_iterm2_colocated(env, tty, cwd, cmd),
            Self::TerminalApp { beside_tty: None } => launch_terminal_app(env, cwd, cmd),
            Self::TerminalApp {
                beside_tty: Some(tty),
            } => launch_terminal_app_colocated(env, tty, cwd, cmd),
        }
    }
}

/// The terminal `host_pid` runs in, or Terminal.app on macOS when it cannot be launched into.
fn host_place(env: &TerminalEnv<'_>, host_pid: u32) -> Result<LaunchPlace, StartSessionError> {
    let detection = process::inspect_process_chain(env, host_pid)
        .map(|chain| detect_host_terminal(&chain))
        .unwrap_or(HostDetection {
            host: HostTerminal::Unknown,
            behind_tmux: false,
        });
    if detection.behind_tmux {
        return Ok(LaunchPlace::Tmux { session_id: None });
    }
    match detection.host {
        HostTerminal::WezTerm { .. } => Ok(LaunchPlace::WezTerm { window_id: None }),
        HostTerminal::Kitty { .. } => Ok(LaunchPlace::Kitty { window_id: None }),
        HostTerminal::ITerm2 if env.platform.is_macos() => {
            Ok(LaunchPlace::ITerm2 { beside_tty: None })
        }
        HostTerminal::TerminalApp | HostTerminal::AppBundle { .. } | HostTerminal::Unknown
            if env.platform.is_macos() =>
        {
            Ok(LaunchPlace::TerminalApp { beside_tty: None })
        }
        _ => Err(StartSessionError::Launch(
            "cannot detect a supported terminal (tmux, WezTerm, kitty, iTerm2, or Terminal.app) \
             to launch a new session"
                .into(),
        )),
    }
}

/// What the user can allow so that the next launch opens beside its anchor, if a missing macOS
/// permission is why this one did not.
fn missing_permission(err: &TerminalError) -> Option<&'static str> {
    match err {
        TerminalError::TabKeystroke {
            number: AUTOMATION_DENIED,
            ..
        } => Some("allow Terminal.app to control System Events (Automation) for tabs"),
        // Refusals to send keystrokes have several numbers, which depend on the macOS version.
        TerminalError::TabKeystroke { .. } => Some("grant Accessibility to Terminal.app for tabs"),
        _ => None,
    }
}

/// The terminal window or tmux session `anchor_pid` runs in, to launch beside it.
fn anchor_place(env: &TerminalEnv<'_>, anchor_pid: u32) -> Result<LaunchPlace, TerminalError> {
    let chain = process::inspect_process_chain(env, anchor_pid)?;
    let detection = detect_host_terminal(&chain);
    let tty = process::first_tty(&chain);

    if detection.behind_tmux {
        let tty = tty.ok_or(TerminalError::NoTty { host: "tmux" })?;
        let session_id = tmux::find_session_for_tty(env, &tty).ok_or_else(|| {
            TerminalError::TargetNotFound(format!("no tmux pane found for {tty}"))
        })?;
        return Ok(LaunchPlace::Tmux {
            session_id: Some(session_id),
        });
    }

    match detection.host {
        HostTerminal::WezTerm { .. } => {
            let tty = tty.ok_or(TerminalError::NoTty { host: "WezTerm" })?;
            let window_id = wezterm::find_window_for_tty(env, &tty)?;
            Ok(LaunchPlace::WezTerm {
                window_id: Some(window_id),
            })
        }
        HostTerminal::Kitty { .. } => {
            let window_id = kitty::find_window(env, anchor_pid)?;
            Ok(LaunchPlace::Kitty {
                window_id: Some(window_id),
            })
        }
        HostTerminal::ITerm2 if env.platform.is_macos() => {
            let tty = tty.ok_or(TerminalError::NoTty { host: "iTerm2" })?;
            Ok(LaunchPlace::ITerm2 {
                beside_tty: Some(tty),
            })
        }
        HostTerminal::TerminalApp if env.platform.is_macos() => {
            let tty = tty.ok_or(TerminalError::NoTty {
                host: "Terminal.app",
            })?;
            Ok(LaunchPlace::TerminalApp {
                beside_tty: Some(tty),
            })
        }
        HostTerminal::AppBundle { bundle_path, .. } => Err(TerminalError::Unsupported(format!(
            "cannot co-locate inside {bundle_path}"
        ))),
        _ => Err(TerminalError::Unsupported(
            "anchor process is not in a supported terminal".into(),
        )),
    }
}

fn launch_tmux(
    env: &TerminalEnv<'_>,
    session_id: Option<&str>,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let mut spec = CommandSpec::new("tmux").arg("new-window");
    if let Some(id) = session_id {
        // The target is a window, `session:window`: with nothing after the colon tmux picks the
        // session's next unused index. Without the colon it could look for a window instead.
        spec = spec.arg("-t").arg(format!("{id}:"));
    }
    spec = spec
        .args([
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
    window_id: Option<u64>,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let mut spec = CommandSpec::new("wezterm").args(["cli", "spawn"]);
    let window_id_str = window_id.map(|id| id.to_string());
    if let Some(id) = window_id_str.as_deref() {
        spec = spec.args(["--window-id", id]);
    }
    spec = spec
        .args(["--cwd", cwd, "--", &cmd.program])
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
    window_id: Option<u64>,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let mut spec = CommandSpec::new("kitty").args(["@", "launch", "--type=tab"]);
    // `launch` matches a tab, where `id:` tries the ids of tabs before those of windows.
    let matcher = window_id.map(|id| format!("window_id:{id}"));
    if let Some(m) = matcher.as_deref() {
        spec = spec.args(["--match", m]);
    }
    spec = spec
        .args(["--cwd", cwd, "--", &cmd.program])
        .args(cmd.args.iter().map(String::as_str));
    run_checked(env, "kitty @ launch", &spec)?;
    Ok("kitty tab".into())
}

fn launch_iterm2(
    env: &TerminalEnv<'_>,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let shell_cmd = shell_command_line(cwd, &cmd.program, &cmd.args)?;
    run_osascript(env, ITERM2_LAUNCH_SCRIPT, &[&shell_cmd])?;
    Ok("iTerm2 tab".into())
}

fn launch_iterm2_colocated(
    env: &TerminalEnv<'_>,
    tty: &str,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let shell_cmd = shell_command_line(cwd, &cmd.program, &cmd.args)?;
    let reply = run_osascript(env, ITERM2_COLOCATE_SCRIPT, &[tty, &shell_cmd])?;
    if reply == "ok" {
        Ok("iTerm2 tab".into())
    } else {
        Err(TerminalError::TargetNotFound(format!(
            "cannot co-locate in iTerm2 window for {tty} ({reply})"
        )))
    }
}

fn launch_terminal_app(
    env: &TerminalEnv<'_>,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let shell_cmd = shell_command_line(cwd, &cmd.program, &cmd.args)?;
    run_osascript(env, TERMINAL_APP_LAUNCH_SCRIPT, &[&shell_cmd])?;
    Ok("Terminal.app window".into())
}

fn launch_terminal_app_colocated(
    env: &TerminalEnv<'_>,
    tty: &str,
    cwd: &str,
    cmd: &LaunchCommand,
) -> Result<String, TerminalError> {
    let shell_cmd = shell_command_line(cwd, &cmd.program, &cmd.args)?;
    let reply = run_osascript(env, TERMINAL_APP_COLOCATE_SCRIPT, &[tty, &shell_cmd])?;
    if reply == "ok" {
        Ok("Terminal.app tab".into())
    } else {
        Err(keystroke_error(&reply).unwrap_or_else(|| {
            TerminalError::TargetNotFound(format!(
                "cannot co-locate in Terminal.app window for {tty} ({reply})"
            ))
        }))
    }
}

/// Reads a [`KEYSTROKE_ERROR`] reply of [`TERMINAL_APP_COLOCATE_SCRIPT`]; `None` for any other.
fn keystroke_error(reply: &str) -> Option<TerminalError> {
    let (number, message) = reply.strip_prefix(KEYSTROKE_ERROR)?.split_once(':')?;
    Some(TerminalError::TabKeystroke {
        number: number.parse().ok()?,
        message: message.to_string(),
    })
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
            anchor_pid: None,
        }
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

    /// `/Applications/<app>` hosting both the caller (pid 500) and an anchor session (pid 900).
    fn macos_host(app: &str) -> FakeRunner {
        FakeRunner::new()
            .on_os(Platform::MacOs)
            .with_processes(&[
                proc(900, 400, Some("/dev/ttys012"), "agy"),
                proc(500, 400, Some("/dev/ttys005"), "panoptes"),
                proc(400, 1, None, &format!("/Applications/{app}")),
            ])
            .on_program("osascript", CommandOutput::ok("ok\n"))
    }

    const ITERM2: &str = "iTerm.app/Contents/MacOS/iTerm2";
    const TERMINAL_APP: &str = "Utilities/Terminal.app/Contents/MacOS/Terminal";

    #[rstest]
    #[case::iterm2(ITERM2, None)]
    #[case::iterm2_colocated(ITERM2, Some(900))]
    #[case::terminal_app(TERMINAL_APP, None)]
    #[case::terminal_app_colocated(TERMINAL_APP, Some(900))]
    fn typed_launches_quote_for_every_login_shell(
        #[case] app: &str,
        #[case] anchor_pid: Option<u32>,
    ) {
        let fake = macos_host(app);
        let cmd = LaunchCommand {
            args: vec![r"a\'; touch pwned #".into()],
            anchor_pid,
            ..sample_cmd()
        };

        launch_in_terminal_with(&fake.env(), 500, &cmd).unwrap();
        assert_eq!(
            fake.argvs().last().unwrap().last().unwrap(),
            r"cd '/tmp/my repo' && 'agent-cli' 'a'\\\''; touch pwned #'"
        );
    }

    #[rstest]
    #[case::iterm2(ITERM2, None)]
    #[case::iterm2_colocated(ITERM2, Some(900))]
    #[case::terminal_app(TERMINAL_APP, None)]
    #[case::terminal_app_colocated(TERMINAL_APP, Some(900))]
    fn typed_launches_refuse_control_characters(
        #[case] app: &str,
        #[case] anchor_pid: Option<u32>,
    ) {
        let bad_cwd = LaunchCommand {
            cwd: PathBuf::from("/tmp/a\u{3}touch pwned"),
            anchor_pid,
            ..sample_cmd()
        };
        let bad_arg = LaunchCommand {
            args: vec!["a\u{1b}b".into()],
            anchor_pid,
            ..sample_cmd()
        };
        for (cmd, reason) in [
            (
                bad_cwd,
                "cannot type the working directory into a shell: it contains the control character U+0003",
            ),
            (
                bad_arg,
                "cannot type the argument into a shell: it contains the control character U+001B",
            ),
        ] {
            let fake = macos_host(app);
            let err = launch_in_terminal_with(&fake.env(), 500, &cmd).unwrap_err();
            assert_eq!(err, StartSessionError::Launch(reason.into()));
            assert!(
                !fake.argvs().iter().any(|argv| argv[0] == "osascript"),
                "nothing may be typed"
            );
        }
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

    #[rstest]
    #[case::tmux(Platform::Other, "/usr/bin/tmux")]
    #[case::wezterm(Platform::Other, "/usr/bin/wezterm-gui")]
    #[case::kitty(Platform::Other, "kitty")]
    #[case::iterm2(Platform::MacOs, "/Applications/iTerm.app/Contents/MacOS/iTerm2")]
    #[case::macos_fallback(Platform::MacOs, "/sbin/launchd")]
    fn checking_a_launch_only_inspects_processes(#[case] os: Platform, #[case] host: &str) {
        let fake = FakeRunner::new().on_os(os).with_processes(&[
            proc(500, 400, Some("/dev/pts/1"), "panoptes"),
            proc(400, 1, None, host),
        ]);

        assert_eq!(
            check_launch_in_terminal_with(&fake.env(), 500, &sample_cmd()),
            Ok(())
        );
        assert!(fake.argvs().iter().all(|argv| argv[0] == "ps"));
    }

    #[test]
    fn checking_a_launch_refuses_what_launching_refuses() {
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[proc(500, 1, None, "panoptes")]);
        let check = check_launch_in_terminal_with(&fake.env(), 500, &sample_cmd()).unwrap_err();
        let launch = launch_in_terminal_with(&fake.env(), 500, &sample_cmd()).unwrap_err();
        assert_eq!(check, launch);
    }

    /// Only iTerm2 and Terminal.app have the command typed into a shell, which refuses control
    /// characters; a session must not be stopped for a relaunch that will be refused.
    #[rstest]
    #[case::typed_into_iterm2(
        Platform::MacOs,
        "/Applications/iTerm.app/Contents/MacOS/iTerm2",
        false
    )]
    #[case::typed_into_terminal_app(Platform::MacOs, "/sbin/launchd", false)]
    #[case::passed_as_argv(Platform::Other, "/usr/bin/tmux", true)]
    fn checking_a_launch_refuses_what_cannot_be_typed(
        #[case] os: Platform,
        #[case] host: &str,
        #[case] accepted: bool,
    ) {
        let fake = FakeRunner::new().on_os(os).with_processes(&[
            proc(500, 400, Some("/dev/pts/1"), "panoptes"),
            proc(400, 1, None, host),
        ]);
        let cmd = LaunchCommand {
            cwd: "/tmp/a\u{3}b".into(),
            ..sample_cmd()
        };

        let check = check_launch_in_terminal_with(&fake.env(), 500, &cmd);

        assert_eq!(check.is_ok(), accepted, "{check:?}");
        assert!(fake.argvs().iter().all(|argv| argv[0] == "ps"));
        if !accepted {
            assert_eq!(
                check,
                launch_in_terminal_with(&fake.env(), 500, &cmd).map(drop)
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn checking_a_launch_refuses_a_directory_that_is_not_utf8() {
        use std::os::unix::ffi::OsStringExt;
        let cmd = LaunchCommand {
            cwd: std::ffi::OsString::from_vec(b"/tmp/\xff".to_vec()).into(),
            ..sample_cmd()
        };
        assert!(matches!(
            check_launch_in_terminal_with(&FakeRunner::new().env(), 500, &cmd),
            Err(StartSessionError::InvalidCwd(_))
        ));
    }

    /// Off macOS, a dashboard outside any supported terminal can still launch beside an anchor
    /// that is in one, as long as the anchor's window or tmux session is found.
    #[rstest]
    #[case::found("/dev/pts/4\tcp-group\t1\t%7\t$2\t@3\n", true)]
    #[case::not_found("", false)]
    fn checking_a_launch_accepts_the_anchors_terminal(#[case] panes: &str, #[case] ok: bool) {
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[
                proc(900, 800, Some("/dev/pts/4"), "claude"),
                proc(800, 1, None, "/usr/bin/tmux"),
                proc(500, 1, None, "panoptes"),
            ])
            .on_prefix(&["tmux", "list-panes"], CommandOutput::ok(panes));

        let check = check_launch_in_terminal_with(&fake.env(), 500, &colocated_cmd(900));
        assert_eq!(check.is_ok(), ok, "{check:?}");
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

    fn colocated_cmd(anchor_pid: u32) -> LaunchCommand {
        LaunchCommand {
            anchor_pid: Some(anchor_pid),
            ..sample_cmd()
        }
    }

    /// The session is named by its id and the target ends with a colon. tmux would take the name
    /// `0`, which it gives to the first session, for the window 0; `=main` and `$HOME` start with
    /// characters it reads as target syntax.
    #[rstest]
    #[case::named("cp-group")]
    #[case::default_numeric_name("0")]
    #[case::exact_match_prefix("=main")]
    #[case::id_prefix("$HOME")]
    fn colocates_in_tmux_session_of_anchor_pid(#[case] name: &str) {
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[
                proc(900, 800, Some("/dev/pts/4"), "claude"),
                proc(800, 1, None, "/usr/bin/tmux"),
                proc(500, 400, Some("/dev/pts/1"), "panoptes"),
                proc(400, 1, None, "/usr/bin/wezterm-gui"),
            ])
            .on_prefix(
                &["tmux", "list-panes"],
                CommandOutput::ok(format!("/dev/pts/4\t{name}\t1\t%7\t$2\t@3\n")),
            )
            .on_prefix(
                &["tmux", "new-window"],
                CommandOutput::ok(format!("{name}:2\n")),
            );

        let launched = launch_in_terminal_with(&fake.env(), 500, &colocated_cmd(900)).unwrap();
        assert_eq!(launched, format!("tmux {name}:2"));
        assert_eq!(
            fake.argvs().last().unwrap(),
            &[
                "tmux",
                "new-window",
                "-t",
                "$2:",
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
    fn colocates_in_wezterm_window_of_anchor_pid() {
        let panes = serde_json::json!([
            { "pane_id": 1, "window_id": 10, "tty_name": "/dev/pts/1" },
            { "pane_id": 2, "window_id": 42, "tty_name": "/dev/pts/4" }
        ])
        .to_string();
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[
                proc(900, 800, Some("/dev/pts/4"), "claude"),
                proc(800, 1, None, "/usr/bin/wezterm-gui"),
            ])
            .on_prefix(&["wezterm", "cli", "list"], CommandOutput::ok(panes))
            .on_prefix(&["wezterm", "cli", "spawn"], CommandOutput::ok("99\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &colocated_cmd(900)).unwrap();
        assert_eq!(launched, "WezTerm pane 99");
        assert_eq!(
            fake.argvs().last().unwrap(),
            &[
                "wezterm",
                "cli",
                "spawn",
                "--window-id",
                "42",
                "--cwd",
                "/tmp/my repo",
                "--",
                "agent-cli",
                "Fix the bug",
            ]
        );
    }

    #[test]
    fn colocates_in_kitty_window_of_anchor_pid() {
        let tree = serde_json::json!([{
            "tabs": [{
                "windows": [
                    { "id": 77, "pid": 850, "foreground_processes": [{ "pid": 900 }] }
                ]
            }]
        }])
        .to_string();
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[
                proc(900, 850, Some("/dev/pts/4"), "claude"),
                proc(850, 800, Some("/dev/pts/4"), "-zsh"),
                proc(800, 1, None, "kitty"),
            ])
            .on_prefix(&["kitty", "@", "ls"], CommandOutput::ok(tree))
            .on_prefix(&["kitty", "@", "launch"], CommandOutput::ok("88\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &colocated_cmd(900)).unwrap();
        assert_eq!(launched, "kitty tab");
        assert_eq!(
            fake.argvs().last().unwrap(),
            &[
                "kitty",
                "@",
                "launch",
                "--type=tab",
                "--match",
                "window_id:77",
                "--cwd",
                "/tmp/my repo",
                "--",
                "agent-cli",
                "Fix the bug",
            ]
        );
    }

    #[test]
    fn colocates_in_iterm2_window_of_anchor_pid() {
        let fake = FakeRunner::new()
            .on_os(Platform::MacOs)
            .with_processes(&[
                proc(900, 800, Some("/dev/ttys012"), "agy"),
                proc(
                    800,
                    1,
                    None,
                    "/Applications/iTerm.app/Contents/MacOS/iTerm2",
                ),
            ])
            .on_program("osascript", CommandOutput::ok("ok\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &colocated_cmd(900)).unwrap();
        assert_eq!(launched, "iTerm2 tab");
        assert_eq!(
            fake.argvs().last().unwrap(),
            &[
                "osascript",
                "-e",
                ITERM2_COLOCATE_SCRIPT,
                "--",
                "/dev/ttys012",
                "cd '/tmp/my repo' && 'agent-cli' 'Fix the bug'",
            ]
        );
    }

    #[test]
    fn colocates_in_terminal_app_window_of_anchor_pid() {
        let fake = FakeRunner::new()
            .on_os(Platform::MacOs)
            .with_processes(&[
                proc(900, 800, Some("/dev/ttys020"), "agy"),
                proc(
                    800,
                    1,
                    None,
                    "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
                ),
            ])
            .on_program("osascript", CommandOutput::ok("ok\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &colocated_cmd(900)).unwrap();
        assert_eq!(launched, "Terminal.app tab");
        assert_eq!(
            fake.argvs().last().unwrap(),
            &[
                "osascript",
                "-e",
                TERMINAL_APP_COLOCATE_SCRIPT,
                "--",
                "/dev/ttys020",
                "cd '/tmp/my repo' && 'agent-cli' 'Fix the bug'",
            ]
        );
    }

    #[test]
    fn terminal_app_colocate_script_guards_against_injecting_into_cp_tab() {
        assert!(TERMINAL_APP_COLOCATE_SCRIPT.contains("set targetWin to window id foundId"));
        assert!(
            TERMINAL_APP_COLOCATE_SCRIPT.contains("set prevCount to count of tabs of targetWin")
        );
        let raise_wait = TERMINAL_APP_COLOCATE_SCRIPT
            .find("(id of window 1) is not foundId")
            .expect("must wait for targetWin to become front window");
        let frontmost = TERMINAL_APP_COLOCATE_SCRIPT
            .find("set frontmost to true\n        keystroke \"t\" using command down")
            .expect("must make Terminal process frontmost before Cmd+T");
        let tab_check = TERMINAL_APP_COLOCATE_SCRIPT
            .find("return \"tab_not_created\"")
            .expect("must check tab count increased");
        let same_tab_check = TERMINAL_APP_COLOCATE_SCRIPT
            .find("return \"same_tab\"")
            .expect("must verify new tab TTY differs from anchor TTY");
        let do_script = TERMINAL_APP_COLOCATE_SCRIPT
            .find("do script cmd in newTab")
            .expect("must run cmd in newTab");
        assert_eq!(
            TERMINAL_APP_COLOCATE_SCRIPT.matches("do script").count(),
            1,
            "must only run do script once"
        );
        assert!(raise_wait < frontmost);
        assert!(frontmost < tab_check);
        assert!(tab_check < do_script);
        assert!(same_tab_check < do_script);
    }

    #[rstest]
    #[case::keystrokes_denied(
        "keystroke_error:1002:osascript is not allowed to send keystrokes",
        "Terminal.app window; grant Accessibility to Terminal.app for tabs"
    )]
    #[case::assistive_access_denied_in_another_language(
        "keystroke_error:-25211:Erreur : accès d’aide non autorisé",
        "Terminal.app window; grant Accessibility to Terminal.app for tabs"
    )]
    #[case::automation_denied(
        "keystroke_error:-1743:Not authorized to send Apple events to System Events.",
        "Terminal.app window; allow Terminal.app to control System Events (Automation) for tabs"
    )]
    #[case::tab_not_created("tab_not_created", "Terminal.app window")]
    #[case::same_tab("same_tab", "Terminal.app window")]
    #[case::not_found("not_found", "Terminal.app window")]
    fn terminal_app_colocation_failure_falls_back_to_default_launch(
        #[case] reply: &str,
        #[case] expected: &str,
    ) {
        let fake = FakeRunner::new()
            .on_os(Platform::MacOs)
            .with_processes(&[
                proc(900, 800, Some("/dev/ttys020"), "agy"),
                proc(
                    800,
                    1,
                    None,
                    "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
                ),
                proc(500, 400, Some("/dev/ttys001"), "panoptes"),
                proc(
                    400,
                    1,
                    None,
                    "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
                ),
            ])
            .on_prefix(
                &["osascript", "-e", TERMINAL_APP_COLOCATE_SCRIPT],
                CommandOutput::ok(format!("{reply}\n")),
            )
            .on_prefix(
                &["osascript", "-e", TERMINAL_APP_LAUNCH_SCRIPT],
                CommandOutput::ok("ok\n"),
            );

        let launched = launch_in_terminal_with(&fake.env(), 500, &colocated_cmd(900)).unwrap();
        assert_eq!(launched, expected);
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
    fn a_keystroke_error_keeps_the_number_and_the_whole_message() {
        assert!(TERMINAL_APP_COLOCATE_SCRIPT.contains(&format!(
            "return \"{KEYSTROKE_ERROR}\" & errNum & \":\" & errMsg"
        )));
        let err = keystroke_error("keystroke_error:-1719:System Events: not allowed").unwrap();
        assert!(matches!(
            &err,
            TerminalError::TabKeystroke { number: -1719, message }
                if message == "System Events: not allowed"
        ));
        assert_eq!(
            err.to_string(),
            "could not press Cmd+T in Terminal.app: System Events: not allowed (-1719)"
        );
    }

    #[rstest]
    #[case::other_reply("tab_not_created")]
    #[case::no_number("keystroke_error:denied")]
    #[case::not_a_number("keystroke_error:x:denied")]
    fn other_replies_are_no_keystroke_error(#[case] reply: &str) {
        assert!(keystroke_error(reply).is_none());
    }

    #[test]
    fn dead_anchor_pid_falls_back_to_host_pid() {
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[
                proc(500, 400, Some("/dev/pts/1"), "panoptes"),
                proc(400, 1, None, "/usr/bin/tmux"),
            ])
            .on_prefix(
                &["ps", "-o", "pid=,ppid=,tty=,comm=", "-p", "9999"],
                CommandOutput::failed(""),
            )
            .on_prefix(&["tmux", "new-window"], CommandOutput::ok("main:1\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &colocated_cmd(9999)).unwrap();
        assert_eq!(launched, "tmux main:1");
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
    fn ide_or_unknown_anchor_falls_back_to_host_pid() {
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[
                proc(900, 800, Some("/dev/pts/4"), "agy"),
                proc(
                    800,
                    1,
                    None,
                    "/Applications/Example IDE.app/Contents/MacOS/Electron",
                ),
                proc(500, 400, Some("/dev/pts/1"), "panoptes"),
                proc(400, 1, None, "/usr/bin/wezterm-gui"),
            ])
            .on_prefix(&["wezterm", "cli", "spawn"], CommandOutput::ok("7\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &colocated_cmd(900)).unwrap();
        assert_eq!(launched, "WezTerm pane 7");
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
    fn missing_wezterm_or_kitty_target_falls_back_to_host_pid() {
        let fake = FakeRunner::new()
            .on_os(Platform::Other)
            .with_processes(&[
                proc(900, 800, Some("/dev/pts/9"), "claude"),
                proc(800, 1, None, "/usr/bin/wezterm-gui"),
                proc(500, 400, Some("/dev/pts/1"), "panoptes"),
                proc(400, 1, None, "/usr/bin/wezterm-gui"),
            ])
            .on_prefix(&["wezterm", "cli", "list"], CommandOutput::ok("[]"))
            .on_prefix(&["wezterm", "cli", "spawn"], CommandOutput::ok("3\n"));

        let launched = launch_in_terminal_with(&fake.env(), 500, &colocated_cmd(900)).unwrap();
        assert_eq!(launched, "WezTerm pane 3");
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
}
