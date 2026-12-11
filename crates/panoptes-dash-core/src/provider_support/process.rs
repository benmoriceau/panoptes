//! Process-liveness helpers shared across built-in providers.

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
}
