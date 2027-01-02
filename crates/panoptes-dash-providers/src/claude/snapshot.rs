//! Building [`SessionSnapshot`]s from pid-file records and transcript metadata.

use super::discovery::{LiveStatus, PidSessionRecord};
use super::model_catalog::ModelCatalog;
use super::transcript::TranscriptMetadata;
use super::usage::{UsageLedger, build_session_usage};
use super::{AGENT_DISPLAY_NAME, AGENT_ID};
use panoptes_dash_protocol::title::{SessionTitleInputs, resolve_session_title};
use panoptes_dash_protocol::{SessionSnapshot, SessionStatus, WaitingKind};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// How long an in-turn shell command must run before showing `waiting on command`.
const IN_TURN_COMMAND_DELAY_MS: u64 = 10_000;

/// Subagent transcript data folded into a parent session snapshot.
#[derive(Default)]
pub(super) struct SubagentData<'a> {
    /// Number of discovered subagent transcript files.
    pub count: usize,
    /// Usage ledgers parsed from those subagent transcripts.
    pub ledgers: Vec<&'a UsageLedger>,
    /// Latest timestamp or mtime across subagent transcripts.
    pub latest_activity_ms: Option<u64>,
}

/// A session found through its pid file (running, or exited without cleaning up).
pub(super) struct LiveSession<'a> {
    pub record: &'a PidSessionRecord,
    pub alive: bool,
    pub transcript: Option<&'a TranscriptMetadata>,
    pub subagents: SubagentData<'a>,
}

impl LiveSession<'_> {
    /// Builds the snapshot. `now_ms` stands in for the update time when neither the pid file
    /// nor the transcript has one.
    pub fn snapshot(&self, catalog: &ModelCatalog, now_ms: u64) -> SessionSnapshot {
        let rec = self.record;
        let tr = self.transcript;
        let LiveStatus {
            mut status,
            mut detail,
            mut waiting_kind,
        } = rec.live_status(self.alive);
        let mut pending_question = None;
        if self.alive
            && let Some(tr) = tr
        {
            let waiting_on_command =
                status == SessionStatus::Working && waiting_kind == Some(WaitingKind::Command);
            if tr.pending_question_tool_id.is_some() {
                if status == SessionStatus::Idle || waiting_on_command {
                    status = SessionStatus::WaitingForInput;
                    detail = Some("question prompt".to_string());
                    waiting_kind = None;
                }
                pending_question = tr.pending_question.clone();
            } else if (status == SessionStatus::Idle || waiting_on_command)
                && tr.pending_question.is_some()
            {
                status = SessionStatus::WaitingForInput;
                detail = None;
                waiting_kind = None;
                pending_question = tr.pending_question.clone();
            } else if status == SessionStatus::WaitingForInput {
                pending_question = tr.pending_question.clone();
            } else if status == SessionStatus::Working
                && waiting_kind.is_none()
                && tr.oldest_pending_bash_ms().is_some_and(|started| {
                    now_ms.saturating_sub(started) >= IN_TURN_COMMAND_DELAY_MS
                })
            {
                waiting_kind = Some(WaitingKind::Command);
                detail = Some("shell command".to_string());
            }
        }
        let (usage, subagent_cost_usd) = build_session_usage(
            tr.map(|t| &t.usage),
            &self.subagents.ledgers,
            catalog,
            status.is_open(),
        );
        let base_updated = rec
            .status_updated_at
            .or(rec.updated_at)
            .or_else(|| tr.and_then(|t| t.updated_at_ms));
        let updated_at_ms = match (base_updated, self.subagents.latest_activity_ms) {
            (Some(a), Some(b)) => a.max(b),
            (a, b) => a.or(b).unwrap_or(now_ms),
        };
        let mut metadata = live_metadata(rec, tr);
        insert_subagent_metadata(&mut metadata, self.subagents.count, subagent_cost_usd);
        SessionSnapshot {
            session_id: rec.session_id.clone(),
            agent_id: AGENT_ID.to_string(),
            agent_display_name: AGENT_DISPLAY_NAME.to_string(),
            title: resolve_title(Some(rec), tr),
            status,
            status_detail: detail,
            waiting_kind,
            pending_question,
            cwd: rec.cwd.clone().or_else(|| tr.and_then(|t| t.cwd.clone())),
            pid: self.alive.then_some(rec.pid),
            started_at_ms: rec.started_at.or_else(|| tr.and_then(|t| t.started_at_ms)),
            updated_at_ms,
            peer_name: rec.name.clone(),
            group_id: None,
            usage,
            metadata,
        }
    }
}

/// A session known only from its transcript: it has ended.
pub(super) struct ClosedSession<'a> {
    pub session_id: String,
    pub transcript: &'a TranscriptMetadata,
    pub subagents: SubagentData<'a>,
    /// Peer name remembered from an earlier poll, used when the transcript has none.
    pub known_peer_name: Option<String>,
    /// Transcript modification time, the update time when the transcript has no timestamps.
    pub mtime_ms: u64,
}

impl ClosedSession<'_> {
    /// Builds the snapshot.
    pub fn snapshot(self, catalog: &ModelCatalog) -> SessionSnapshot {
        let tr = self.transcript;
        let (usage, subagent_cost_usd) =
            build_session_usage(Some(&tr.usage), &self.subagents.ledgers, catalog, false);
        let base_updated = tr.updated_at_ms.unwrap_or(self.mtime_ms);
        let updated_at_ms = self
            .subagents
            .latest_activity_ms
            .map_or(base_updated, |sub_ts| base_updated.max(sub_ts));
        let mut metadata = transcript_metadata(tr);
        insert_subagent_metadata(&mut metadata, self.subagents.count, subagent_cost_usd);
        SessionSnapshot {
            session_id: self.session_id,
            agent_id: AGENT_ID.to_string(),
            agent_display_name: AGENT_DISPLAY_NAME.to_string(),
            title: resolve_title(None, Some(tr)),
            status: SessionStatus::Close,
            status_detail: None,
            waiting_kind: None,
            pending_question: None,
            cwd: tr.cwd.clone(),
            pid: None,
            started_at_ms: tr.started_at_ms,
            updated_at_ms,
            peer_name: self.known_peer_name,
            group_id: None,
            usage,
            metadata,
        }
    }
}

fn live_metadata(
    rec: &PidSessionRecord,
    tr: Option<&TranscriptMetadata>,
) -> BTreeMap<String, Value> {
    let mut metadata = BTreeMap::new();
    insert_str(&mut metadata, "kind", rec.kind.as_deref());
    insert_str(&mut metadata, "entrypoint", rec.entrypoint.as_deref());
    let version = rec
        .version
        .as_deref()
        .or_else(|| tr.and_then(|t| t.version.as_deref()));
    insert_str(&mut metadata, "version", version);
    insert_str(
        &mut metadata,
        "git_branch",
        tr.and_then(|t| t.git_branch.as_deref()),
    );
    metadata
}

fn transcript_metadata(tr: &TranscriptMetadata) -> BTreeMap<String, Value> {
    let mut metadata = BTreeMap::new();
    insert_str(&mut metadata, "version", tr.version.as_deref());
    insert_str(&mut metadata, "git_branch", tr.git_branch.as_deref());
    metadata
}

fn insert_str(metadata: &mut BTreeMap<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        metadata.insert(key.to_string(), Value::String(value.to_string()));
    }
}

fn insert_subagent_metadata(
    metadata: &mut BTreeMap<String, Value>,
    subagent_count: usize,
    subagent_cost_usd: f64,
) {
    if subagent_count > 0 {
        metadata.insert(
            "subagent_count".to_string(),
            Value::Number(subagent_count.into()),
        );
    }
    if subagent_cost_usd > 0.0
        && let Some(num) = serde_json::Number::from_f64(subagent_cost_usd)
    {
        metadata.insert("subagent_cost_usd".to_string(), Value::Number(num));
    }
}

/// Picks a session title using [`resolve_session_title`].
///
/// For normal and Control Plane sessions, follows the precedence: user-given name, `/rename`
/// custom title, AI title, auto-generated name, summary, agent name, last prompt, first prompt,
/// away summary, any other pid-file name, working directory basename, then `"Untitled session"`.
///
/// For worker sessions started with `[Group Control Plane]`, skips auto-generated titles and
/// uses: user-given name / `/rename` custom title, first human prompt (the second prompt when
/// no task was supplied at launch), last human prompt, working directory basename, then
/// `"Untitled session"`.
pub(super) fn resolve_title(
    pid_rec: Option<&PidSessionRecord>,
    transcript: Option<&TranscriptMetadata>,
) -> String {
    let named_by = |source: &str| {
        pid_rec
            .filter(|rec| rec.name_source.as_deref() == Some(source))
            .and_then(|rec| rec.name.as_deref())
    };
    let titles = transcript.map(|t| &t.titles);
    let cwd = pid_rec
        .and_then(|r| r.cwd.as_deref())
        .or_else(|| transcript.and_then(|t| t.cwd.as_deref()));

    resolve_session_title(&SessionTitleInputs {
        explicit_titles: &[
            named_by("user"),
            titles.and_then(|t| t.custom_title.as_deref()),
        ],
        auto_titles: &[
            titles.and_then(|t| t.ai_title.as_deref()),
            named_by("auto"),
            titles.and_then(|t| t.summary.as_deref()),
            titles.and_then(|t| t.agent_name.as_deref()),
        ],
        first_human_prompt: titles.and_then(|t| t.first_user_prompt.as_deref()),
        last_human_prompt: titles.and_then(|t| t.last_prompt.as_deref()),
        fallback_titles: &[
            titles.and_then(|t| t.away_summary.as_deref()),
            pid_rec.and_then(|r| r.name.as_deref()),
        ],
        cwd,
        started_with_worker_registration: titles
            .is_some_and(|t| t.started_with_worker_registration),
        prefer_last_human_prompt: true,
    })
}

/// Snapshots keyed by session id. When several pid files name the same session, an open
/// one beats a closed one, then the most recently updated wins.
#[derive(Default)]
pub(super) struct SessionSet {
    by_id: HashMap<String, SessionSnapshot>,
}

impl SessionSet {
    /// Adds `snapshot` unless a better one for the same session is already present.
    pub fn offer(&mut self, snapshot: SessionSnapshot) {
        let keep_existing = self
            .by_id
            .get(&snapshot.session_id)
            .is_some_and(|existing| !supersedes(&snapshot, existing));
        if !keep_existing {
            self.by_id.insert(snapshot.session_id.clone(), snapshot);
        }
    }

    /// Whether a snapshot for `session_id` is present.
    pub fn contains(&self, session_id: &str) -> bool {
        self.by_id.contains_key(session_id)
    }

    /// The snapshots, in no particular order.
    pub fn into_snapshots(self) -> Vec<SessionSnapshot> {
        self.by_id.into_values().collect()
    }
}

fn supersedes(candidate: &SessionSnapshot, existing: &SessionSnapshot) -> bool {
    match (candidate.status.is_open(), existing.status.is_open()) {
        (true, false) => true,
        (false, true) => false,
        _ => candidate.updated_at_ms >= existing.updated_at_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::super::transcript::TitleSources;
    use super::*;
    use rstest::rstest;

    fn pid_record(name: &str, source: &str) -> PidSessionRecord {
        PidSessionRecord {
            name: Some(name.into()),
            name_source: Some(source.into()),
            cwd: Some("/work/from-pid".into()),
            ..PidSessionRecord::default()
        }
    }

    fn all_titles() -> TranscriptMetadata {
        TranscriptMetadata {
            titles: TitleSources {
                custom_title: Some("custom".into()),
                ai_title: Some("ai".into()),
                summary: Some("summary".into()),
                agent_name: Some("agent".into()),
                last_prompt: Some("last".into()),
                first_user_prompt: Some("first".into()),
                away_summary: Some("away".into()),
                ..TitleSources::default()
            },
            cwd: Some("/work/from-tr".into()),
            ..TranscriptMetadata::default()
        }
    }

    /// Removes the first `n` title sources in precedence order.
    fn without_first(n: usize) -> TranscriptMetadata {
        let mut tr = all_titles();
        let t = &mut tr.titles;
        let slots = [
            &mut t.custom_title,
            &mut t.ai_title,
            &mut t.summary,
            &mut t.agent_name,
            &mut t.last_prompt,
            &mut t.first_user_prompt,
            &mut t.away_summary,
        ];
        for slot in slots.into_iter().take(n) {
            *slot = None;
        }
        tr
    }

    #[test]
    fn user_given_name_wins_over_everything() {
        let rec = pid_record("user-name", "user");
        assert_eq!(resolve_title(Some(&rec), Some(&all_titles())), "user-name");
    }

    #[rstest]
    #[case::custom_title(0, "custom")]
    #[case::ai_title(1, "ai")]
    #[case::auto_name(2, "auto-name")]
    fn auto_name_ranks_below_custom_and_ai_titles(#[case] removed: usize, #[case] expected: &str) {
        let rec = pid_record("auto-name", "auto");
        assert_eq!(
            resolve_title(Some(&rec), Some(&without_first(removed))),
            expected
        );
    }

    #[rstest]
    #[case::summary(2, "summary")]
    #[case::agent_name(3, "agent")]
    #[case::last_prompt(4, "last")]
    #[case::first_prompt(5, "first")]
    #[case::away_summary(6, "away")]
    #[case::derived_name(7, "derived-name")]
    fn transcript_titles_rank_above_derived_names(#[case] removed: usize, #[case] expected: &str) {
        let rec = pid_record("derived-name", "derived");
        assert_eq!(
            resolve_title(Some(&rec), Some(&without_first(removed))),
            expected
        );
    }

    #[test]
    fn falls_back_to_the_directory_name() {
        assert_eq!(resolve_title(None, Some(&without_first(7))), "from-tr");
    }

    #[test]
    fn falls_back_to_untitled() {
        let mut tr = without_first(7);
        tr.cwd = None;
        assert_eq!(
            resolve_title(None, Some(&tr)),
            panoptes_dash_protocol::title::UNTITLED_SESSION
        );
    }

    #[test]
    fn worker_session_uses_first_human_prompt_over_ai_title_and_auto_name() {
        let rec = pid_record("Register with panoptes control plane", "auto");
        let mut tr = all_titles();
        tr.titles.custom_title = None;
        tr.titles.ai_title = Some("Register with panoptes control plane".into());
        tr.titles.first_user_prompt = Some("Implement rate limiter".into());
        tr.titles.last_prompt = Some("Add tests".into());
        tr.titles.started_with_worker_registration = true;

        assert_eq!(
            resolve_title(Some(&rec), Some(&tr)),
            "Implement rate limiter"
        );

        // Before the second prompt arrives, falls back to cwd basename rather than the auto title.
        tr.titles.first_user_prompt = None;
        tr.titles.last_prompt = None;
        assert_eq!(resolve_title(Some(&rec), Some(&tr)), "from-pid");

        // An explicit user rename (/rename) still wins.
        tr.titles.custom_title = Some("My custom worker".into());
        assert_eq!(resolve_title(Some(&rec), Some(&tr)), "My custom worker");
    }

    fn snapshot(open: bool, updated_at_ms: u64) -> SessionSnapshot {
        let record = PidSessionRecord {
            session_id: "s".into(),
            updated_at: Some(updated_at_ms),
            ..PidSessionRecord::default()
        };
        LiveSession {
            record: &record,
            alive: open,
            transcript: None,
            subagents: SubagentData::default(),
        }
        .snapshot(&ModelCatalog::default(), 0)
    }

    #[rstest]
    #[case::open_beats_newer_closed(snapshot(true, 1), snapshot(false, 9), 1)]
    #[case::open_replaces_closed(snapshot(false, 9), snapshot(true, 1), 1)]
    #[case::newer_wins(snapshot(true, 1), snapshot(true, 9), 9)]
    #[case::older_loses(snapshot(true, 9), snapshot(true, 1), 9)]
    fn duplicate_sessions_keep_the_open_then_newest(
        #[case] first: SessionSnapshot,
        #[case] second: SessionSnapshot,
        #[case] expected_updated_at_ms: u64,
    ) {
        let mut set = SessionSet::default();
        set.offer(first);
        set.offer(second);
        let kept = set.into_snapshots();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].status.is_open());
        assert_eq!(kept[0].updated_at_ms, expected_updated_at_ms);
    }

    #[test]
    fn live_snapshot_uses_now_when_no_time_is_known() {
        let record = PidSessionRecord::default();
        let session = LiveSession {
            record: &record,
            alive: true,
            transcript: None,
            subagents: SubagentData::default(),
        };
        assert_eq!(
            session
                .snapshot(&ModelCatalog::default(), 1234)
                .updated_at_ms,
            1234
        );
    }

    #[test]
    fn live_snapshot_has_a_pid_only_while_alive() {
        let record = PidSessionRecord {
            pid: 42,
            ..PidSessionRecord::default()
        };
        let snapshot = |alive| {
            LiveSession {
                record: &record,
                alive,
                transcript: None,
                subagents: SubagentData::default(),
            }
            .snapshot(&ModelCatalog::default(), 0)
        };
        assert_eq!(snapshot(true).pid, Some(42));
        assert_eq!(snapshot(false).pid, None);
    }

    #[test]
    fn live_snapshot_metadata_merges_pid_file_and_transcript() {
        let record = PidSessionRecord {
            kind: Some("interactive".into()),
            entrypoint: Some("cli".into()),
            ..PidSessionRecord::default()
        };
        let tr = TranscriptMetadata {
            version: Some("2.0".into()),
            git_branch: Some("main".into()),
            ..TranscriptMetadata::default()
        };
        let snapshot = LiveSession {
            record: &record,
            alive: true,
            transcript: Some(&tr),
            subagents: SubagentData::default(),
        }
        .snapshot(&ModelCatalog::default(), 0);
        let keys: Vec<&str> = snapshot.metadata.keys().map(String::as_str).collect();
        assert_eq!(keys, ["entrypoint", "git_branch", "kind", "version"]);
    }

    #[test]
    fn live_snapshot_promotes_idle_session_with_plain_text_question_to_waiting_for_input() {
        let record = PidSessionRecord {
            pid: 42,
            status: Some("idle".into()),
            ..PidSessionRecord::default()
        };
        let tr = TranscriptMetadata {
            pending_question: Some("Which database should I use?".into()),
            ..TranscriptMetadata::default()
        };
        let snapshot = LiveSession {
            record: &record,
            alive: true,
            transcript: Some(&tr),
            subagents: SubagentData::default(),
        }
        .snapshot(&ModelCatalog::default(), 0);
        assert_eq!(snapshot.status, SessionStatus::WaitingForInput);
        assert_eq!(snapshot.status_detail, None);
        assert_eq!(
            snapshot.pending_question.as_deref(),
            Some("Which database should I use?")
        );
    }

    #[test]
    fn live_snapshot_marks_unanswered_ask_user_question_tool_with_question_prompt_detail() {
        let record = PidSessionRecord {
            pid: 42,
            status: Some("idle".into()),
            ..PidSessionRecord::default()
        };
        let tr = TranscriptMetadata {
            pending_question_tool_id: Some("ask-1".into()),
            pending_question: Some("Keep backwards compatibility?".into()),
            ..TranscriptMetadata::default()
        };
        let snapshot = LiveSession {
            record: &record,
            alive: true,
            transcript: Some(&tr),
            subagents: SubagentData::default(),
        }
        .snapshot(&ModelCatalog::default(), 0);
        assert_eq!(snapshot.status, SessionStatus::WaitingForInput);
        assert_eq!(snapshot.status_detail.as_deref(), Some("question prompt"));
        assert_eq!(
            snapshot.pending_question.as_deref(),
            Some("Keep backwards compatibility?")
        );
    }

    #[test]
    fn live_snapshot_marks_shell_status_as_waiting_on_command() {
        let record = PidSessionRecord {
            pid: 42,
            status: Some("shell".into()),
            ..PidSessionRecord::default()
        };
        let snapshot = LiveSession {
            record: &record,
            alive: true,
            transcript: None,
            subagents: SubagentData::default(),
        }
        .snapshot(&ModelCatalog::default(), 0);
        assert_eq!(snapshot.status, SessionStatus::Working);
        assert_eq!(snapshot.status_detail.as_deref(), Some("shell command"));
        assert_eq!(snapshot.waiting_kind, Some(WaitingKind::Command));
    }

    #[test]
    fn plain_text_question_wins_over_running_shell_command_without_status_detail() {
        let record = PidSessionRecord {
            pid: 42,
            status: Some("shell".into()),
            ..PidSessionRecord::default()
        };
        let tr = TranscriptMetadata {
            pending_question: Some("Which region should I deploy to?".into()),
            ..TranscriptMetadata::default()
        };
        let snapshot = LiveSession {
            record: &record,
            alive: true,
            transcript: Some(&tr),
            subagents: SubagentData::default(),
        }
        .snapshot(&ModelCatalog::default(), 0);
        assert_eq!(snapshot.status, SessionStatus::WaitingForInput);
        assert_eq!(snapshot.status_detail, None);
        assert_eq!(snapshot.waiting_kind, None);
        assert_eq!(
            snapshot.pending_question.as_deref(),
            Some("Which region should I deploy to?")
        );
    }

    #[test]
    fn question_tool_wins_over_running_shell_command_with_blocking_detail() {
        let record = PidSessionRecord {
            pid: 42,
            status: Some("shell".into()),
            ..PidSessionRecord::default()
        };
        let tr = TranscriptMetadata {
            pending_question_tool_id: Some("ask-2".into()),
            pending_question: Some("Proceed with rollout?".into()),
            ..TranscriptMetadata::default()
        };
        let snapshot = LiveSession {
            record: &record,
            alive: true,
            transcript: Some(&tr),
            subagents: SubagentData::default(),
        }
        .snapshot(&ModelCatalog::default(), 0);
        assert_eq!(snapshot.status, SessionStatus::WaitingForInput);
        assert_eq!(snapshot.status_detail.as_deref(), Some("question prompt"));
        assert_eq!(snapshot.waiting_kind, None);
        assert_eq!(
            snapshot.pending_question.as_deref(),
            Some("Proceed with rollout?")
        );
    }

    #[test]
    fn busy_session_with_unanswered_bash_waits_for_ten_second_delay() {
        use super::super::transcript::PendingToolCall;
        use std::collections::HashMap;

        let record = PidSessionRecord {
            pid: 42,
            status: Some("busy".into()),
            ..PidSessionRecord::default()
        };
        let started = 1_700_000_000_000;
        let tr = TranscriptMetadata {
            pending_tool_calls: HashMap::from([(
                "bash-1".into(),
                PendingToolCall {
                    name: "Bash".into(),
                    started_at_ms: Some(started),
                },
            )]),
            ..TranscriptMetadata::default()
        };
        let poll_at = |now_ms| {
            LiveSession {
                record: &record,
                alive: true,
                transcript: Some(&tr),
                subagents: SubagentData::default(),
            }
            .snapshot(&ModelCatalog::default(), now_ms)
        };

        // Just below 10 seconds: stays plain working.
        let early = poll_at(started + IN_TURN_COMMAND_DELAY_MS - 1);
        assert_eq!(early.status, SessionStatus::Working);
        assert_eq!(early.waiting_kind, None);
        assert_eq!(early.status_detail, None);

        // At 10 seconds: shows waiting on command.
        let ready = poll_at(started + IN_TURN_COMMAND_DELAY_MS);
        assert_eq!(ready.status, SessionStatus::Working);
        assert_eq!(ready.waiting_kind, Some(WaitingKind::Command));
        assert_eq!(ready.status_detail.as_deref(), Some("shell command"));
    }
}
