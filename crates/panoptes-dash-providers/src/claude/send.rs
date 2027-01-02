//! Send-time verification of a keystroke-delivery target.
//!
//! The snapshot a caller passes in can be a poll interval old, or forged. Before any text is
//! typed into a terminal, the session is re-read from its pid file so that keystrokes only
//! reach a live Claude Code process that still runs this session and is not blocked on a
//! prompt the text could answer. A pid file older than the process now running under its PID
//! (a reused PID) counts as closed.

use super::AGENT_ID;
use super::discovery::{PidFileError, PidSessionRecord, pid_file_path, read_pid_file};
use super::process_start::pid_file_predates_process;
use panoptes_dash_core::error::SendError;
use panoptes_dash_core::provider_support::process::is_process_alive;
use panoptes_dash_protocol::{SessionSnapshot, SessionStatus};
use std::path::Path;

/// Shown when a session waits for input without saying on what.
const UNSPECIFIED_PROMPT: &str = "interactive confirmation";

/// Re-reads `session` from `sessions_dir` and returns it as it stands on disk now.
///
/// `process_start_ms` tells when a process started (ms since the epoch), or `None` when that
/// is unknown. The check against the pid file's `startedAt` is then skipped, so that a failing
/// `ps` does not cut the user off from a session that otherwise checks out. Stopping a process
/// takes proof instead (see `stop`).
///
/// # Errors
/// - [`SendError::Closed`]: no pid, the pid file is gone, the process has exited, or the PID
///   now belongs to a process that started after the pid file was written.
/// - [`SendError::NotFound`]: not a Claude Code session, or the pid file no longer
///   describes this session (or cannot be parsed to tell).
/// - [`SendError::WaitingForInput`]: the session is blocked on a prompt.
/// - [`SendError::Delivery`]: the pid file exists but cannot be read.
pub(super) fn verify_send_target(
    sessions_dir: &Path,
    session: &SessionSnapshot,
    process_start_ms: &dyn Fn(u32) -> Option<u64>,
) -> Result<SessionSnapshot, SendError> {
    let record = read_live_record(sessions_dir, session)?;
    let pid = record.pid;
    if let Some(started_at) = record.started_at
        && let Some(process_start) = process_start_ms(pid)
        && pid_file_predates_process(started_at, process_start)
    {
        tracing::debug!(
            pid,
            started_at,
            process_start,
            "pid reused by another process"
        );
        return Err(SendError::Closed);
    }
    refresh_snapshot(session, &record)
}

/// The pid file of `session`, checked to still describe it and to name a live process. Whether
/// that process is the one that wrote the file is left to the caller.
///
/// # Errors
/// As [`verify_send_target`], except for a reused PID and a session blocked on a prompt.
pub(super) fn read_live_record(
    sessions_dir: &Path,
    session: &SessionSnapshot,
) -> Result<PidSessionRecord, SendError> {
    if session.agent_id != AGENT_ID {
        return Err(SendError::NotFound);
    }
    let pid = session.pid.ok_or(SendError::Closed)?;
    let record = match read_pid_file(&pid_file_path(sessions_dir, pid)) {
        Ok(record) => record,
        Err(PidFileError::Missing) => return Err(SendError::Closed),
        Err(PidFileError::Malformed(_)) => return Err(SendError::NotFound),
        Err(err @ PidFileError::Unreadable(_)) => {
            return Err(SendError::Delivery(format!(
                "cannot verify session {}: {err}",
                session.session_id
            )));
        }
    };
    if record.pid != pid || record.session_id != session.session_id || record.is_background() {
        return Err(SendError::NotFound);
    }
    if !is_process_alive(pid) {
        return Err(SendError::Closed);
    }
    Ok(record)
}

/// `session` with the status its live process last wrote to `record`.
///
/// # Errors
/// - [`SendError::WaitingForInput`]: the session is blocked on a prompt.
/// - [`SendError::Closed`]: the session has ended.
pub(super) fn refresh_snapshot(
    session: &SessionSnapshot,
    record: &PidSessionRecord,
) -> Result<SessionSnapshot, SendError> {
    let live = record.live_status(true);
    if live.status == SessionStatus::WaitingForInput {
        return Err(SendError::WaitingForInput {
            detail: live
                .detail
                .unwrap_or_else(|| UNSPECIFIED_PROMPT.to_string()),
        });
    }
    if !live.status.is_open() {
        return Err(SendError::Closed);
    }
    Ok(SessionSnapshot {
        pid: Some(record.pid),
        status: live.status,
        status_detail: live.detail,
        ..session.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::super::process_start::START_TOLERANCE_MS;
    use super::super::test_support::{ClaudeHome, DEAD_PID, PidJson, session_snapshot};
    use super::*;
    use rstest::rstest;

    /// Verifies with no process start time available.
    fn verify(home: &ClaudeHome, session: &SessionSnapshot) -> Result<SessionSnapshot, SendError> {
        verify_send_target(&home.sessions_dir(), session, &|_| None)
    }

    /// Verifies as if every process had started at `process_start`.
    fn verify_started(
        home: &ClaudeHome,
        session: &SessionSnapshot,
        process_start: u64,
    ) -> Result<SessionSnapshot, SendError> {
        verify_send_target(&home.sessions_dir(), session, &|_| Some(process_start))
    }

    const STARTED_AT: u64 = 1_700_000_000_000;

    fn home_with_started_at(pid: u32) -> ClaudeHome {
        let home = ClaudeHome::new();
        home.write_pid_file(&PidJson::new(pid, "s1").set("startedAt", STARTED_AT));
        home
    }

    #[test]
    fn pid_reused_by_a_later_process_is_closed() {
        let pid = std::process::id();
        let home = home_with_started_at(pid);
        let reused_at = STARTED_AT + START_TOLERANCE_MS + 60_000;
        assert_eq!(
            verify_started(&home, &session_snapshot("s1", Some(pid)), reused_at),
            Err(SendError::Closed)
        );
    }

    #[test]
    fn pid_file_written_after_its_process_started_is_accepted() {
        let pid = std::process::id();
        let home = home_with_started_at(pid);
        let session = session_snapshot("s1", Some(pid));
        assert!(verify_started(&home, &session, STARTED_AT - 2_000).is_ok());
    }

    #[test]
    fn unknown_process_start_skips_the_reuse_check() {
        let pid = std::process::id();
        let home = home_with_started_at(pid);
        assert!(verify(&home, &session_snapshot("s1", Some(pid))).is_ok());
    }

    #[test]
    fn pid_file_without_started_at_skips_the_reuse_check() {
        let home = ClaudeHome::new();
        let pid = std::process::id();
        home.write_pid_file(&PidJson::new(pid, "s1"));
        let session = session_snapshot("s1", Some(pid));
        assert!(verify_started(&home, &session, u64::MAX).is_ok());
    }

    #[test]
    fn idle_live_session_is_cleared_with_fresh_status() {
        let home = ClaudeHome::new();
        let pid = std::process::id();
        home.write_pid_file(&PidJson::new(pid, "s1").set("status", "busy"));
        let stale = SessionSnapshot {
            status: SessionStatus::Idle,
            ..session_snapshot("s1", Some(pid))
        };

        let verified = verify(&home, &stale).unwrap();

        assert_eq!(verified.status, SessionStatus::Working);
        assert_eq!(verified.pid, Some(pid));
    }

    #[rstest]
    #[case::with_detail(Some("permission prompt"), "permission prompt")]
    #[case::without_detail(None, UNSPECIFIED_PROMPT)]
    fn session_waiting_on_disk_is_refused(
        #[case] waiting_for: Option<&str>,
        #[case] expected: &str,
    ) {
        let home = ClaudeHome::new();
        let pid = std::process::id();
        let mut file = PidJson::new(pid, "s1").set("status", "waiting");
        if let Some(waiting_for) = waiting_for {
            file = file.set("waitingFor", waiting_for);
        }
        home.write_pid_file(&file);
        // The caller's snapshot still says idle: the prompt appeared after the last poll.
        let stale = session_snapshot("s1", Some(pid));

        assert_eq!(
            verify(&home, &stale),
            Err(SendError::WaitingForInput {
                detail: expected.to_string()
            })
        );
    }

    #[test]
    fn shell_session_allows_send_and_prompt_overrides_stale_command_snapshot() {
        let home = ClaudeHome::new();
        let pid = std::process::id();
        home.write_pid_file(&PidJson::new(pid, "s1").set("status", "shell"));
        let cmd_snap = SessionSnapshot {
            status: SessionStatus::Working,
            status_detail: Some("shell command".into()),
            waiting_kind: Some(panoptes_dash_protocol::WaitingKind::Command),
            ..session_snapshot("s1", Some(pid))
        };
        let verified = verify(&home, &cmd_snap).unwrap();
        assert_eq!(verified.status, SessionStatus::Working);

        // Once a permission prompt appears on disk, send is refused even if the caller's
        // snapshot still claims `waiting_kind: Command`.
        home.write_pid_file(
            &PidJson::new(pid, "s1")
                .set("status", "waiting")
                .set("waitingFor", "permission prompt"),
        );
        assert_eq!(
            verify(&home, &cmd_snap),
            Err(SendError::WaitingForInput {
                detail: "permission prompt".into()
            })
        );
    }

    #[test]
    fn missing_pid_file_means_closed() {
        let home = ClaudeHome::new();
        let session = session_snapshot("s1", Some(std::process::id()));
        assert_eq!(verify(&home, &session), Err(SendError::Closed));
    }

    #[test]
    fn session_without_pid_is_closed() {
        let home = ClaudeHome::new();
        assert_eq!(
            verify(&home, &session_snapshot("s1", None)),
            Err(SendError::Closed)
        );
    }

    #[test]
    fn dead_process_is_closed() {
        let home = ClaudeHome::new();
        home.write_pid_file(&PidJson::new(DEAD_PID, "s1"));
        let session = session_snapshot("s1", Some(DEAD_PID));
        assert_eq!(verify(&home, &session), Err(SendError::Closed));
    }

    #[test]
    fn pid_now_running_another_session_is_not_found() {
        let home = ClaudeHome::new();
        let pid = std::process::id();
        home.write_pid_file(&PidJson::new(pid, "other-session"));
        let session = session_snapshot("s1", Some(pid));
        assert_eq!(verify(&home, &session), Err(SendError::NotFound));
    }

    #[test]
    fn pid_file_naming_another_pid_is_not_found() {
        let home = ClaudeHome::new();
        let pid = std::process::id();
        home.write_raw_pid_file(pid, &PidJson::new(1, "s1").to_string());
        let session = session_snapshot("s1", Some(pid));
        assert_eq!(verify(&home, &session), Err(SendError::NotFound));
    }

    #[test]
    fn background_process_is_not_found() {
        let home = ClaudeHome::new();
        let pid = std::process::id();
        home.write_pid_file(&PidJson::new(pid, "s1").set("kind", "daemon"));
        let session = session_snapshot("s1", Some(pid));
        assert_eq!(verify(&home, &session), Err(SendError::NotFound));
    }

    #[test]
    fn malformed_pid_file_is_not_found() {
        let home = ClaudeHome::new();
        let pid = std::process::id();
        home.write_raw_pid_file(pid, "{not json");
        let session = session_snapshot("s1", Some(pid));
        assert_eq!(verify(&home, &session), Err(SendError::NotFound));
    }

    #[test]
    fn sessions_of_other_agents_are_not_found() {
        let home = ClaudeHome::new();
        let pid = std::process::id();
        home.write_pid_file(&PidJson::new(pid, "s1"));
        let foreign = SessionSnapshot {
            agent_id: "other-agent".into(),
            ..session_snapshot("s1", Some(pid))
        };
        assert_eq!(verify(&home, &foreign), Err(SendError::NotFound));
    }
}
