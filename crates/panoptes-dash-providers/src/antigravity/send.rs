//! Send-time target re-verification for Antigravity sessions.
//!
//! Only live terminal-hosted Antigravity CLI (`agy`) sessions may receive typed keystrokes.
//! Before typing, this module re-verifies the presence lock, `lsof` owner PID, `ps` command
//! line (refusing Antigravity IDE processes and reused PIDs), and latest disk state. A summary
//! database or transcript that exists but cannot be read is a refusal: it may say that the
//! session is blocked on a prompt.

use super::AGENT_ID;
use super::discovery::{
    AppDir, ProcessKind, inspect_process_kind, is_lock_held, is_valid_session_id,
    query_lock_owners, read_live_hub_daemons, transcript_path,
};
use super::snapshot::resolve_live_status;
use super::summary_db::{DbSummaryRow, SEND_BUSY_TIMEOUT, read_summary_db};
use super::transcript::TranscriptMetadata;
use panoptes_dash_core::error::SendError;
use panoptes_dash_core::provider_support::jsonl::IncrementalFile;
use panoptes_dash_core::provider_support::process::is_process_alive;
use panoptes_dash_core::terminal::CommandRunner;
use panoptes_dash_protocol::{SessionSnapshot, SessionStatus};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

const IDE_SEND_REFUSAL: &str = "direct message delivery is only supported for terminal Antigravity CLI (agy) sessions, not Antigravity IDE (press 's' to switch to the session)";

/// Checks that the process of `session` is still the terminal `agy` that runs it: it is alive,
/// it is the one that holds the presence lock, and its command is the Antigravity CLI. Returns
/// its PID and the data directory of the lock.
///
/// # Errors
/// - [`SendError::Closed`]: no process holds the lock, or it has exited.
/// - [`SendError::NotFound`]: another process holds the lock, or it is not Antigravity.
/// - [`SendError::Delivery`]: the session runs in the IDE, or `lsof` or `ps` cannot tell.
pub(super) fn verify_owner<'a>(
    app_dirs: &'a [AppDir],
    runner: &dyn CommandRunner,
    session: &SessionSnapshot,
) -> Result<(u32, &'a AppDir), SendError> {
    if session.agent_id != AGENT_ID || !is_valid_session_id(&session.session_id) {
        return Err(SendError::NotFound);
    }
    let pid = session.pid.ok_or(SendError::Closed)?;

    let (app_dir, lock_path) = app_dirs
        .iter()
        .find_map(|dir| {
            let lock = dir
                .path
                .join("presence")
                .join(format!("{}.lock", session.session_id));
            (lock.is_file() && is_lock_held(&lock)).then_some((dir, lock))
        })
        .ok_or(SendError::Closed)?;

    if !is_process_alive(pid) {
        return Err(SendError::Closed);
    }

    let owners = query_lock_owners(runner, std::slice::from_ref(&lock_path))
        .map_err(|err| SendError::Delivery(format!("cannot verify presence lock owner: {err}")))?;
    match owners.get(&lock_path) {
        None => return Err(SendError::Closed),
        Some(&owner_pid) if owner_pid != pid => return Err(SendError::NotFound),
        Some(_) => {}
    }

    let hub_pids: HashSet<u32> = read_live_hub_daemons(&app_dir.path)
        .into_iter()
        .map(|h| h.pid)
        .collect();
    match inspect_process_kind(runner, pid, &hub_pids) {
        Ok(ProcessKind::AgyCli) => {}
        Ok(ProcessKind::AgyHub) => return Err(SendError::Delivery(IDE_SEND_REFUSAL.to_string())),
        Ok(ProcessKind::Other) => return Err(SendError::NotFound),
        Ok(ProcessKind::Missing) => return Err(SendError::Closed),
        Err(err) => {
            return Err(SendError::Delivery(format!(
                "cannot verify target process: {err}"
            )));
        }
    }
    Ok((pid, app_dir))
}

const SUMMARY_DB: &str = "conversation_summaries.db";

/// The rows of the summary database in `app_dir`; none when there is no such file.
fn read_summaries(
    runner: &dyn CommandRunner,
    app_dir: &Path,
) -> Result<HashMap<String, DbSummaryRow>, SendError> {
    let db_path = app_dir.join(SUMMARY_DB);
    match db_path.try_exists() {
        Ok(false) => Ok(HashMap::new()),
        Ok(true) => read_summary_db(runner, &db_path, SEND_BUSY_TIMEOUT).ok_or_else(|| {
            SendError::Unverified(format!("cannot read {SUMMARY_DB} with sqlite3 or python3"))
        }),
        Err(err) => Err(SendError::Unverified(format!(
            "cannot read {SUMMARY_DB}: {err}"
        ))),
    }
}

/// Re-verifies `session` live on disk and via OS process state before typing into it.
///
/// A session the summary database does not list (yet) passes: polls list it too, its presence
/// lock shows that it runs, and its transcript is checked like that of any other.
///
/// # Errors
/// As [`verify_owner`], or:
/// - [`SendError::WaitingForInput`]: it is blocked on a prompt.
/// - [`SendError::Unverified`]: the summary database or the transcript exists but cannot be
///   read, so that it is not known whether the session was killed or is blocked on a prompt.
pub(super) fn verify_send_target(
    app_dirs: &[AppDir],
    runner: &dyn CommandRunner,
    session: &SessionSnapshot,
) -> Result<SessionSnapshot, SendError> {
    let (pid, app_dir) = verify_owner(app_dirs, runner, session)?;

    let db_rows = read_summaries(runner, &app_dir.path)?;
    let db_row = db_rows.get(&session.session_id);
    if db_row.is_some_and(|row| row.killed) {
        return Err(SendError::Closed);
    }

    let tr_path = transcript_path(&app_dir.path, &session.session_id);
    let mut tr_file = IncrementalFile::<TranscriptMetadata>::default();
    let transcript = match tr_file.refresh(&tr_path) {
        Ok(transcript) => Some(transcript),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => {
            return Err(SendError::Unverified(format!(
                "cannot read its transcript: {err}"
            )));
        }
    };

    let live = resolve_live_status(db_row, transcript);
    if live.status == SessionStatus::WaitingForInput
        && let Some(detail) = live.detail
    {
        return Err(SendError::WaitingForInput { detail });
    }
    if !live.status.is_open() {
        return Err(SendError::Closed);
    }

    Ok(SessionSnapshot {
        pid: Some(pid),
        status: live.status,
        status_detail: live.detail,
        pending_question: live.pending_question,
        ..session.clone()
    })
}
