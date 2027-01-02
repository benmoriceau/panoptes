//! Building [`SessionSnapshot`]s from discovered Antigravity state.

use super::AGENT_ID;
use super::annotations::AnnotationData;
use super::discovery::{AppDirKind, HubDaemonRecord, ProcessKind};
use super::peers::LinkActivity;
use super::start_prompt::split_title;
use super::summary_db::{DbSummaryRow, parse_timestamp_ms, parse_workspace_cwd};
use super::transcript::TranscriptMetadata;
use panoptes_dash_core::provider_support::process::is_process_alive;
use panoptes_dash_core::provider_support::text::clean_prompt_text;
use panoptes_dash_protocol::title::{
    SessionTitleInputs, contains_worker_registration, resolve_session_title,
};
use panoptes_dash_protocol::{SessionSnapshot, SessionStatus, WaitingKind};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// How long a session whose process exited while its DB row still says it is running stays
/// listed (as closed, "process exited") even when `recent_hours` would hide it, including in
/// live-only mode. After that it ages out like any other closed session.
const STALE_RUNNING_GRACE_MS: u64 = 3_600_000;

/// How long an in-turn shell command must run before showing `waiting on command`.
const IN_TURN_COMMAND_DELAY_MS: u64 = 10_000;

/// Which Antigravity product surface owns a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Surface {
    Cli,
    Ide,
}

impl Surface {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Cli => "Antigravity CLI",
            Self::Ide => "Antigravity IDE",
        }
    }

    pub fn surface_slug(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Ide => "ide",
        }
    }

    pub fn entrypoint(self) -> &'static str {
        match self {
            Self::Cli => "agy",
            Self::Ide => "antigravity-ide",
        }
    }
}

/// Resolves whether a session belongs to Antigravity CLI (`agy`) or Antigravity IDE.
pub(super) fn resolve_surface(
    app_dir_kind: AppDirKind,
    db: Option<&DbSummaryRow>,
    proc_kind: Option<ProcessKind>,
) -> Surface {
    if proc_kind == Some(ProcessKind::AgyHub) {
        return Surface::Ide;
    }
    if proc_kind == Some(ProcessKind::AgyCli) {
        return Surface::Cli;
    }
    if db.is_some_and(is_cli_row) {
        return Surface::Cli;
    }
    if app_dir_kind == AppDirKind::Cli {
        return Surface::Cli;
    }
    Surface::Ide
}

/// Returns `true` when the summary DB row says the conversation was started from the CLI.
pub(super) fn is_cli_row(row: &DbSummaryRow) -> bool {
    row.source == "CORTEX_TRAJECTORY_SOURCE_CLI" || row.app_data_dir == "antigravity-cli"
}

/// Returns `true` when the summary DB row says the conversation is still running, cancelling,
/// or waiting on user input.
pub(super) fn is_db_active(row: &DbSummaryRow) -> bool {
    !row.killed
        && (matches!(
            row.status.as_str(),
            "CASCADE_RUN_STATUS_RUNNING"
                | "CASCADE_RUN_STATUS_BUSY"
                | "CASCADE_RUN_STATUS_CANCELING"
        ) || row.not_fully_idle
            || row.has_waiting_steps)
}

/// Resolved live status, optional detail, optional waiting kind, and optional pending question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResolvedStatus {
    pub status: SessionStatus,
    pub detail: Option<String>,
    pub waiting_kind: Option<WaitingKind>,
    pub pending_question: Option<String>,
}

/// Resolves live status, optional detail, optional waiting kind, and optional pending question
/// for an open session.
///
/// Invariant: whenever [`SessionStatus::WaitingForInput`] is returned for a blocking
/// confirmation/dialog prompt, `detail` is `Some(non_empty)` so `terminal::ensure_sendable`
/// blocks accidental typing. When the agent ended its turn with a plain-text question (no
/// blocking tool dialog), `detail` is `None` and `pending_question` is `Some(...)`, so the
/// dashboard highlights the question while still letting the user type an answer.
pub(super) fn resolve_live_status(
    db: Option<&DbSummaryRow>,
    transcript: Option<&TranscriptMetadata>,
    now_ms: u64,
) -> ResolvedStatus {
    let resolved = |status, detail, waiting_kind, pending_question| ResolvedStatus {
        status,
        detail,
        waiting_kind,
        pending_question,
    };

    if let Some(tr) = transcript {
        if matches!(tr.last_step_status.as_deref(), Some("WAITING" | "PENDING")) {
            let detail = match tr.last_tool_name.as_deref() {
                Some(tool) if !tool.is_empty() => format!("confirm {tool}"),
                _ => "tool confirmation".to_string(),
            };
            return resolved(SessionStatus::WaitingForInput, Some(detail), None, None);
        }
        if tr.awaiting_question {
            return resolved(
                SessionStatus::WaitingForInput,
                Some("question prompt".to_string()),
                None,
                tr.pending_question.clone(),
            );
        }
        if tr.awaiting_plan_approval {
            return resolved(
                SessionStatus::WaitingForInput,
                Some("plan approval".to_string()),
                None,
                None,
            );
        }
    }

    if db.is_some_and(|r| !r.killed && r.has_waiting_steps) {
        let detail = match transcript.and_then(|t| t.last_tool_name.as_deref()) {
            Some(tool) if !tool.is_empty() => format!("confirm {tool}"),
            _ => "tool confirmation".to_string(),
        };
        return resolved(SessionStatus::WaitingForInput, Some(detail), None, None);
    }

    if db.is_some_and(|r| !r.killed && r.status == "CASCADE_RUN_STATUS_CANCELING") {
        return resolved(
            SessionStatus::Working,
            Some("cancelling".to_string()),
            None,
            None,
        );
    }

    if db.is_some_and(is_db_active)
        && let Some(tr) = transcript
        && tr.is_waiting_on_background_command()
    {
        if tr.awaiting_text_answer
            && let Some(question) = tr.pending_question.clone()
        {
            return resolved(SessionStatus::WaitingForInput, None, None, Some(question));
        }
        return resolved(
            SessionStatus::Working,
            Some("shell command".to_string()),
            Some(WaitingKind::Command),
            None,
        );
    }

    let tr_running = transcript
        .and_then(|t| t.last_step_status.as_deref())
        .is_some_and(|s| matches!(s, "RUNNING" | "GENERATING"));
    let tr_mid_turn_ahead =
        transcript.is_some_and(|tr| tr.is_mid_turn() && is_transcript_ahead_of_db(tr, db));
    if db.is_some_and(is_db_active) || tr_running || tr_mid_turn_ahead {
        let long_command = transcript
            .and_then(TranscriptMetadata::oldest_pending_command_ms)
            .is_some_and(|started| now_ms.saturating_sub(started) >= IN_TURN_COMMAND_DELAY_MS);
        let waiting_kind = long_command.then_some(WaitingKind::Command);
        let detail = if long_command {
            Some("shell command".to_string())
        } else {
            transcript
                .filter(|t| {
                    (t.last_step_type.as_deref() == Some("RUN_COMMAND")
                        && t.last_step_status.as_deref() == Some("RUNNING"))
                        || (t.pending_tool_results > 0
                            && t.last_tool_name.as_deref() == Some("run_command"))
                })
                .map(|_| "shell command".to_string())
        };
        return resolved(SessionStatus::Working, detail, waiting_kind, None);
    }

    if let Some(question) = transcript
        .filter(|tr| tr.awaiting_text_answer)
        .and_then(|tr| tr.pending_question.clone())
    {
        return resolved(SessionStatus::WaitingForInput, None, None, Some(question));
    }

    resolved(SessionStatus::Idle, None, None, None)
}

fn is_transcript_ahead_of_db(tr: &TranscriptMetadata, db: Option<&DbSummaryRow>) -> bool {
    let Some(row) = db else {
        return true;
    };
    if row.killed {
        return false;
    }
    if row.step_count > 0
        && let Some(latest_idx) = tr.latest_step_index()
        && latest_idx >= row.step_count
    {
        return true;
    }
    if let (Some(tr_ts), Some(db_ts)) = (
        tr.updated_at_ms,
        parse_timestamp_ms(&row.last_modified_time),
    ) && tr_ts > db_ts
    {
        return true;
    }
    false
}

/// Resolves the session title using [`resolve_session_title`]:
/// - Sessions started with a title: that title, read back from the first prompt.
/// - Normal / Control Plane sessions: `annotation.title` → `db.title` →
///   `transcript.first_user_prompt` → `transcript.last_user_prompt` → `db.preview` (ignoring
///   slash commands) → `db.agent_name` → `cwd` basename → `"Untitled session"`.
/// - Worker sessions started with `[Group Control Plane]`: suppresses auto-generated titles
///   (`annotation.title`, `db.title`, `db.preview`, `db.agent_name`) and uses the first human
///   prompt (the second prompt when no task was given at launch) → `cwd` basename →
///   `"Untitled session"`.
pub(super) fn resolve_title(
    annotation: Option<&AnnotationData>,
    db: Option<&DbSummaryRow>,
    transcript: Option<&TranscriptMetadata>,
    cwd: Option<&str>,
) -> String {
    let started_with_worker_registration = transcript
        .is_some_and(|t| t.started_with_worker_registration)
        || db.is_some_and(|r| contains_worker_registration(&r.preview));
    let db_preview = db
        .filter(|r| split_title(&r.preview).0.is_none())
        .and_then(|r| clean_prompt_text(&r.preview));
    resolve_session_title(&SessionTitleInputs {
        explicit_titles: &[transcript.and_then(|t| t.launch_title.as_deref())],
        auto_titles: &[
            annotation.and_then(|a| a.title.as_deref()),
            db.map(|r| r.title.as_str()),
        ],
        first_human_prompt: transcript.and_then(|t| t.first_user_prompt.as_deref()),
        last_human_prompt: transcript.and_then(|t| t.last_user_prompt.as_deref()),
        fallback_titles: &[db_preview.as_deref(), db.map(|r| r.agent_name.as_str())],
        cwd,
        started_with_worker_registration,
        prefer_last_human_prompt: false,
    })
}

/// Inputs gathered for one conversation inside a single `<appDataDir>`.
pub(super) struct CandidateInputs<'a> {
    pub session_id: &'a str,
    pub app_dir_kind: AppDirKind,
    pub app_dir_rank: usize,
    pub db: Option<&'a DbSummaryRow>,
    pub annotation: Option<&'a AnnotationData>,
    pub transcript: Option<&'a TranscriptMetadata>,
    /// The transcript file, when it exists.
    pub transcript_path: Option<&'a Path>,
    pub transcript_mtime_ms: Option<u64>,
    pub lock_held: bool,
    pub owner_pid: Option<u32>,
    pub proc_kind: Option<ProcessKind>,
    pub hub_daemon: Option<&'a HubDaemonRecord>,
    /// Whether this conversation's parent session is currently live.
    pub parent_is_live: bool,
    pub recent_hours: u64,
    pub cutoff_ms: u64,
    pub now_ms: u64,
}

/// A built snapshot paired with tie-breaking rank for multi-dir deduplication, and the data
/// taken from the same `<appDataDir>` that links and the conversation view need, so that they
/// follow whichever copy of the session [`deduplicate_snapshots`] keeps.
pub(super) struct RankedSnapshot {
    pub snapshot: SessionSnapshot,
    pub app_dir_rank: usize,
    pub parent_session_id: Option<String>,
    pub activity: LinkActivity,
    pub transcript_path: Option<PathBuf>,
}

/// Builds a [`SessionSnapshot`] if the session should be shown in the dashboard.
pub(super) fn build_snapshot(input: CandidateInputs<'_>) -> Option<RankedSnapshot> {
    let owner_alive = input.owner_pid.is_none_or(is_process_alive);
    let has_live_lock = input.lock_held && owner_alive;
    let live_hub_session = input.db.is_some_and(is_db_active) && input.hub_daemon.is_some();
    let live_subagent = !has_live_lock
        && !live_hub_session
        && input.parent_is_live
        && input.db.is_some_and(is_db_active);
    let is_live = has_live_lock || live_hub_session || live_subagent;
    let stale_running = !is_live && input.db.is_some_and(is_db_active);

    let updated_at_ms = resolve_updated_at_ms(&input).unwrap_or(input.now_ms);

    if !is_live {
        if input.annotation.is_some_and(|a| a.archived) {
            return None;
        }
        let has_content = input.db.is_some_and(|r| r.step_count > 0)
            || input.transcript.is_some_and(|t| t.has_steps);
        if !has_content && !stale_running {
            return None;
        }
        let recent = input.recent_hours > 0 && updated_at_ms >= input.cutoff_ms;
        let in_stale_grace =
            stale_running && updated_at_ms >= input.now_ms.saturating_sub(STALE_RUNNING_GRACE_MS);
        if !recent && !in_stale_grace {
            return None;
        }
    }

    let (status, status_detail, waiting_kind, pending_question) = if is_live {
        let live = resolve_live_status(input.db, input.transcript, input.now_ms);
        (
            live.status,
            live.detail,
            live.waiting_kind,
            live.pending_question,
        )
    } else {
        (
            SessionStatus::Close,
            stale_running.then(|| "process exited".to_string()),
            None,
            None,
        )
    };

    // Subagents without their own lock/hub carry `pid: None` so send-time verification
    // never types into an unrelated or parent terminal.
    let pid = if has_live_lock || live_hub_session {
        input
            .owner_pid
            .filter(|p| is_process_alive(*p))
            .or_else(|| input.hub_daemon.map(|h| h.pid))
    } else {
        None
    };

    let surface = resolve_surface(input.app_dir_kind, input.db, input.proc_kind);
    let cwd = input
        .db
        .and_then(|r| parse_workspace_cwd(&r.workspace_uris));
    let title = resolve_title(input.annotation, input.db, input.transcript, cwd.as_deref());
    let started_at_ms = input.transcript.and_then(|t| t.started_at_ms);
    let peer_name = input
        .db
        .map(|r| r.agent_name.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let usage = input.transcript.and_then(|t| t.usage.build_usage());
    let metadata = build_metadata(&input, surface);
    let parent_session_id = input
        .db
        .map(|r| r.parent_conversation_id.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let activity = link_activity(&input);

    Some(RankedSnapshot {
        snapshot: SessionSnapshot {
            session_id: input.session_id.to_string(),
            agent_id: AGENT_ID.to_string(),
            agent_display_name: surface.display_name().to_string(),
            title,
            status,
            status_detail,
            waiting_kind,
            pending_question,
            cwd,
            pid,
            started_at_ms,
            updated_at_ms,
            peer_name,
            group_id: None,
            usage,
            metadata,
        },
        app_dir_rank: input.app_dir_rank,
        parent_session_id,
        activity,
        transcript_path: input.transcript_path.map(Path::to_path_buf),
    })
}

fn link_activity(input: &CandidateInputs<'_>) -> LinkActivity {
    LinkActivity {
        outbound: input
            .transcript
            .map(TranscriptMetadata::outbound_peers)
            .unwrap_or_default(),
        inbound: input
            .transcript
            .map(TranscriptMetadata::inbound_peers)
            .unwrap_or_default(),
    }
}

fn resolve_updated_at_ms(input: &CandidateInputs<'_>) -> Option<u64> {
    let mut best: Option<u64> = None;
    let mut consider = |ts: Option<u64>| {
        if let Some(val) = ts {
            best = Some(best.map_or(val, |prev| prev.max(val)));
        }
    };
    consider(
        input
            .db
            .and_then(|r| parse_timestamp_ms(&r.last_modified_time)),
    );
    consider(input.transcript.and_then(|t| t.updated_at_ms));
    consider(input.transcript_mtime_ms);
    consider(input.annotation.and_then(|a| a.last_user_view_ms));
    best
}

fn build_metadata(input: &CandidateInputs<'_>, surface: Surface) -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    map.insert(
        "surface".to_string(),
        Value::String(surface.surface_slug().to_string()),
    );
    map.insert(
        "entrypoint".to_string(),
        Value::String(surface.entrypoint().to_string()),
    );
    if let Some(db) = input.db {
        insert_non_empty(&mut map, "project_id", &db.project_id);
        insert_non_empty(&mut map, "agent_name", &db.agent_name);
        insert_non_empty(&mut map, "parent_session_id", &db.parent_conversation_id);
    }
    if let Some(version) = input
        .hub_daemon
        .and_then(|h| h.ls_version.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        map.insert("ls_version".to_string(), Value::String(version.to_string()));
    }
    if input.annotation.is_some_and(|a| a.plan_execute) {
        map.insert("plan_execute".to_string(), Value::Bool(true));
    }
    map
}

fn insert_non_empty(map: &mut BTreeMap<String, Value>, key: &str, value: &str) {
    let trimmed = value.trim();
    if !trimmed.is_empty() {
        map.insert(key.to_string(), Value::String(trimmed.to_string()));
    }
}

/// Keeps the best snapshot per `session_id` across multiple `<appDataDir>` roots:
/// open beats closed, newer `updated_at_ms` wins on ties, lower `app_dir_rank` wins on ties.
pub(super) fn deduplicate_snapshots(candidates: Vec<RankedSnapshot>) -> Vec<RankedSnapshot> {
    let mut best: HashMap<String, RankedSnapshot> = HashMap::new();
    for item in candidates {
        match best.get(&item.snapshot.session_id) {
            Some(existing) if !beats(&item, existing) => {}
            _ => {
                best.insert(item.snapshot.session_id.clone(), item);
            }
        }
    }
    best.into_values().collect()
}

fn beats(candidate: &RankedSnapshot, existing: &RankedSnapshot) -> bool {
    let c_open = candidate.snapshot.status.is_open();
    let e_open = existing.snapshot.status.is_open();
    if c_open != e_open {
        return c_open;
    }
    if candidate.snapshot.updated_at_ms != existing.snapshot.updated_at_ms {
        return candidate.snapshot.updated_at_ms > existing.snapshot.updated_at_ms;
    }
    candidate.app_dir_rank < existing.app_dir_rank
}
