//! Process-liveness, termination, and model-name validation helpers shared across built-in
//! providers.

use crate::display_text::has_unsafe_chars;
use crate::error::{ModelNameError, TerminateError};
use std::time::{Duration, Instant};

/// Maximum length of a model identifier or alias.
pub const MAX_MODEL_NAME_LEN: usize = 128;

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
///
/// # Errors
/// [`TerminateError::InvalidPid`] or [`TerminateError::Signal`].
#[cfg(unix)]
pub fn send_sigterm(pid: u32) -> Result<(), TerminateError> {
    let target = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or(TerminateError::InvalidPid(pid))?;
    match rustix::process::kill_process(target, rustix::process::Signal::TERM) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(errno) => Err(TerminateError::Signal {
            pid,
            source: errno.into(),
        }),
    }
}

/// Non-Unix fallback: cannot signal processes.
///
/// # Errors
/// Always [`TerminateError::Unsupported`].
#[cfg(not(unix))]
pub fn send_sigterm(_pid: u32) -> Result<(), TerminateError> {
    Err(TerminateError::Unsupported)
}

/// Sends `SIGTERM` to `pid` and polls until it exits or `timeout` elapses.
///
/// Blocking: must be called on Tokio's blocking pool.
///
/// # Errors
/// As [`send_sigterm`], or [`TerminateError::StillRunning`].
pub fn terminate_and_wait(pid: u32, timeout: Duration) -> Result<(), TerminateError> {
    send_sigterm(pid)?;
    let deadline = Instant::now() + timeout;
    while is_process_alive(pid) {
        if Instant::now() >= deadline {
            return Err(TerminateError::StillRunning { pid, timeout });
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Validates and normalizes a model identifier or alias.
///
/// # Errors
/// [`ModelNameError`] for a blank name, a leading `-` (which could be parsed as a CLI flag),
/// whitespace, control characters, invisible ones that disguise the name (typing it would drop
/// them, and so select another model), and names longer than [`MAX_MODEL_NAME_LEN`].
pub fn validate_model_name(raw: &str) -> Result<String, ModelNameError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ModelNameError::Empty);
    }
    if trimmed.len() > MAX_MODEL_NAME_LEN {
        return Err(ModelNameError::TooLong);
    }
    if trimmed.starts_with('-') {
        return Err(ModelNameError::LeadingDash);
    }
    if trimmed.contains(char::is_whitespace) || has_unsafe_chars(trimmed) {
        return Err(ModelNameError::ForbiddenCharacter);
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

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

    #[cfg(unix)]
    #[test]
    fn a_number_that_is_no_pid_is_not_signalled() {
        for pid in [0, u32::MAX] {
            assert!(matches!(
                send_sigterm(pid),
                Err(TerminateError::InvalidPid(refused)) if refused == pid
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_process_that_has_exited_counts_as_stopped() {
        terminate_and_wait(DEAD_PID, Duration::ZERO).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_process_that_outlives_the_timeout_is_reported() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        // The signal ends the child, but it exists until its parent, this test, waits for it.
        let err = terminate_and_wait(child.id(), Duration::ZERO).unwrap_err();
        assert!(matches!(err, TerminateError::StillRunning { pid, .. } if pid == child.id()));
        assert_eq!(
            err.to_string(),
            format!("process {} did not exit within 0s", child.id())
        );
        assert!(!child.wait().unwrap().success());
    }

    #[rstest]
    #[case::alias("opus", "opus")]
    #[case::trimmed("  claude-opus-4-5[1m] ", "claude-opus-4-5[1m]")]
    fn model_names_are_trimmed(#[case] raw: &str, #[case] expected: &str) {
        assert_eq!(validate_model_name(raw).as_deref(), Ok(expected));
    }

    #[rstest]
    #[case::blank("  ", ModelNameError::Empty, "model name cannot be empty")]
    #[case::too_long(
        &"m".repeat(MAX_MODEL_NAME_LEN + 1),
        ModelNameError::TooLong,
        "model name is too long (max 128 characters)"
    )]
    #[case::option(
        "--help",
        ModelNameError::LeadingDash,
        "model name must not start with '-'"
    )]
    #[case::two_words(
        "opus now",
        ModelNameError::ForbiddenCharacter,
        "model name must not contain whitespace, control or invisible characters"
    )]
    #[case::control_character(
        "opus\u{1b}",
        ModelNameError::ForbiddenCharacter,
        "model name must not contain whitespace, control or invisible characters"
    )]
    #[case::zero_width_space(
        "opus\u{200B}",
        ModelNameError::ForbiddenCharacter,
        "model name must not contain whitespace, control or invisible characters"
    )]
    #[case::right_to_left_override(
        "\u{202E}supo",
        ModelNameError::ForbiddenCharacter,
        "model name must not contain whitespace, control or invisible characters"
    )]
    fn unusable_model_names_are_refused(
        #[case] raw: &str,
        #[case] expected: ModelNameError,
        #[case] message: &str,
    ) {
        assert_eq!(expected.to_string(), message);
        assert_eq!(validate_model_name(raw), Err(expected));
    }
}
