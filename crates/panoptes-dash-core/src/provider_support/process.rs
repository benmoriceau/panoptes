//! Process-liveness, termination, and model-name and effort-level validation helpers shared
//! across built-in providers.

use std::time::{Duration, Instant};

/// Maximum length of a model identifier or alias.
pub const MAX_MODEL_NAME_LEN: usize = 128;

/// Maximum length of an effort level.
pub const MAX_EFFORT_LEVEL_LEN: usize = 32;

/// Checks whether process `pid` exists, using `kill(pid, 0)` (no signal is sent).
#[cfg(unix)]
pub fn is_process_alive(pid: u32) -> bool {
    let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return false;
    };
    match rustix::process::test_kill_process(pid) {
        Ok(()) => true,
        // The process exists but belongs to another user: alive, just not signalable by us.
        Err(err) => err == rustix::io::Errno::PERM,
    }
}

/// Non-Unix fallback: recorded processes are assumed alive.
#[cfg(not(unix))]
pub fn is_process_alive(_pid: u32) -> bool {
    true
}

/// Sends `SIGTERM` to `pid`. Returns `Ok(())` if the signal was delivered or the process had
/// already exited (`ESRCH`).
#[cfg(unix)]
pub fn send_sigterm(pid: u32) -> Result<(), String> {
    let pid = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or_else(|| format!("invalid pid {pid}"))?;
    match rustix::process::kill_process(pid, rustix::process::Signal::TERM) {
        Ok(()) => Ok(()),
        Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(err) => Err(format!(
            "SIGTERM to pid {} failed: {err}",
            pid.as_raw_nonzero()
        )),
    }
}

/// Non-Unix fallback: cannot signal processes.
#[cfg(not(unix))]
pub fn send_sigterm(_pid: u32) -> Result<(), String> {
    Err("stopping a running session is not supported on this platform".into())
}

/// Sends `SIGTERM` to `pid` and polls until it exits or `timeout` elapses.
///
/// Blocking: must be called on Tokio's blocking pool.
pub fn terminate_and_wait(pid: u32, timeout: Duration) -> Result<(), String> {
    send_sigterm(pid)?;
    let deadline = Instant::now() + timeout;
    while is_process_alive(pid) {
        if Instant::now() >= deadline {
            return Err(format!(
                "process {pid} did not exit within {}s",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Validates and normalizes a model identifier or alias.
///
/// Rejects empty strings, leading `-` (which could be parsed as a CLI flag), control
/// characters, whitespace, and names longer than [`MAX_MODEL_NAME_LEN`].
pub fn validate_model_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("model name cannot be empty".into());
    }
    if trimmed.len() > MAX_MODEL_NAME_LEN {
        return Err(format!(
            "model name is too long (max {MAX_MODEL_NAME_LEN} characters)"
        ));
    }
    if trimmed.starts_with('-') {
        return Err("model name must not start with '-'".into());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("model name must not contain whitespace or control characters".into());
    }
    Ok(trimmed.to_string())
}

/// Validates the form of an effort level and trims it. Which levels exist is up to the
/// provider and the model.
///
/// Accepts 1 to [`MAX_EFFORT_LEVEL_LEN`] ASCII letters, digits, `.`, `_` and `-`, not starting
/// with `-` (which could be parsed as a CLI flag).
pub fn validate_effort_level(raw: &str) -> Result<String, String> {
    let level = raw.trim();
    if level.is_empty() {
        return Err("effort level cannot be empty".into());
    }
    if level.len() > MAX_EFFORT_LEVEL_LEN {
        return Err(format!(
            "effort level is too long (max {MAX_EFFORT_LEVEL_LEN} characters)"
        ));
    }
    if level.starts_with('-') {
        return Err("effort level must not start with '-'".into());
    }
    if !level
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("effort level may only contain letters, digits, '.', '_' and '-'".into());
    }
    Ok(level.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::plain("high", Some("high"))]
    #[case::padded("  xhigh ", Some("xhigh"))]
    #[case::other_vocabulary("Level_2.5-b", Some("Level_2.5-b"))]
    #[case::blank("  ", None)]
    #[case::flag("--yolo", None)]
    #[case::inner_space("very high", None)]
    #[case::control("hi\x1bgh", None)]
    #[case::not_ascii("élevé", None)]
    fn effort_levels_are_checked_for_form(#[case] raw: &str, #[case] expected: Option<&str>) {
        assert_eq!(validate_effort_level(raw).ok().as_deref(), expected);
    }

    #[test]
    fn effort_levels_are_limited_in_length() {
        let longest = "a".repeat(MAX_EFFORT_LEVEL_LEN);
        assert_eq!(validate_effort_level(&longest), Ok(longest.clone()));
        assert!(validate_effort_level(&format!("{longest}a")).is_err());
    }

    const DEAD_PID: u32 = 999_999_999;

    #[rstest]
    #[case::zero(0, false)]
    #[case::beyond_pid_range(u32::MAX, false)]
    #[case::no_such_process(DEAD_PID, false)]
    fn dead_or_invalid_pids(#[case] pid: u32, #[case] expected: bool) {
        assert_eq!(is_process_alive(pid), expected);
    }

    #[test]
    fn own_process_is_alive() {
        assert!(is_process_alive(std::process::id()));
    }

    #[cfg(unix)]
    #[test]
    fn processes_of_other_users_are_alive() {
        // pid 1 (init/launchd) runs as root; signalling it fails with EPERM.
        assert!(is_process_alive(1));
    }
}
