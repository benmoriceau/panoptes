//! Unit and integration tests for [`AntigravityAdapter`].

use super::annotations::AnnotationData;
use super::discovery::AppDirKind;
use super::snapshot::{resolve_live_status, resolve_title};
use super::state::LOCK_PROBE_RETRY_MS;
use super::summary_db::DbSummaryRow;
use super::test_support::{
    AntigravityHome, DEAD_PID, HeldLock, NOW_MS, OTHER_LIVE_PID, RecordingLaunch,
    RecordingTerminate, db_row, live_pid, lsof_output, session_snapshot, set_mtime_ms,
};
use super::transcript::{TranscriptMetadata, TranscriptStep};
use super::*;
use panoptes_dash_core::adapter::{
    AdapterRegistry, AgentAdapter, LaunchOptions, ModelChoice, PollContext, ReopenOptions,
};
use panoptes_dash_core::engine::DashboardEngine;
use panoptes_dash_core::error::{
    AdapterError, RestartSessionError, ResumeSessionError, SendError, StartSessionError,
};
use panoptes_dash_core::terminal::testing::FakeRunner;
use panoptes_dash_core::terminal::{CommandOutput, sanitize_message};
use panoptes_dash_protocol::{LinkDirection, MessageRole, SessionStatus};
use rstest::rstest;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const RECENT: PollContext = PollContext { recent_hours: 24 };

fn find<'a>(sessions: &'a [SessionSnapshot], id: &str) -> &'a SessionSnapshot {
    sessions
        .iter()
        .find(|s| s.session_id == id)
        .unwrap_or_else(|| panic!("session {id} missing from {sessions:#?}"))
}

#[cfg(unix)]
#[tokio::test]
async fn discovers_live_cli_live_ide_background_ide_and_closed_history() {
    let home = AntigravityHome::new();
    let cli_lock = home.hold_lock("antigravity", "cli-live");
    let ide_lock = home.hold_lock("antigravity", "ide-live");
    let _stale_lock = home.write_lock_file("antigravity", "closed-hist");

    let pid_cli = live_pid();
    let hub_pid = 1;
    let pid_ide = hub_pid;
    home.write_hub_daemon("antigravity", 61697, hub_pid, "1.2.3");
    home.write_db_stub("antigravity");

    let db_rows = json!([
        db_row(
            "cli-live",
            json!({
                "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
                "app_data_dir": "antigravity",
                "status": "CASCADE_RUN_STATUS_IDLE",
                "title": "CLI task"
            })
        ),
        db_row(
            "ide-live",
            json!({
                "source": "",
                "app_data_dir": "antigravity",
                "status": "CASCADE_RUN_STATUS_IDLE",
                "title": "IDE open tab"
            })
        ),
        db_row(
            "ide-bg-running",
            json!({
                "source": "",
                "app_data_dir": "antigravity",
                "status": "CASCADE_RUN_STATUS_RUNNING",
                "not_fully_idle": 1,
                "title": "Background IDE tab"
            })
        ),
        db_row(
            "closed-hist",
            json!({
                "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
                "app_data_dir": "antigravity-cli",
                "status": "CASCADE_RUN_STATUS_IDLE",
                "last_modified_time": "2026-12-10 05:00:00+00:00",
                "title": "Closed CLI"
            })
        ),
        db_row(
            "archived-old",
            json!({
                "status": "CASCADE_RUN_STATUS_IDLE",
                "last_modified_time": "2026-12-10 05:00:00+00:00",
                "title": "Archived"
            })
        ),
        db_row(
            "too-old",
            json!({
                "status": "CASCADE_RUN_STATUS_IDLE",
                "last_modified_time": "2026-12-01 00:00:00+00:00",
                "title": "Stale week-old"
            })
        )
    ]);
    home.write_annotation("antigravity", "archived-old", "archived: true\n");

    let runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok(db_rows.to_string()))
        .on_program(
            "lsof",
            lsof_output(&[(pid_cli, &cli_lock.path), (pid_ide, &ide_lock.path)]),
        )
        .on_prefix(
            &["ps", "-o", "args=", "-p", &pid_cli.to_string()],
            CommandOutput::ok("/Users/dev/.gemini/bin/agy --project repo"),
        );

    let (adapter, _) = home.recording_adapter(runner);
    let sessions = adapter.poll_sessions(&RECENT).await.unwrap();

    let cli = find(&sessions, "cli-live");
    assert_eq!(cli.agent_display_name, "Antigravity CLI");
    assert_eq!(cli.status, SessionStatus::Idle);
    assert_eq!(cli.pid, Some(pid_cli));
    assert_eq!(cli.metadata.get("surface").unwrap(), "cli");
    assert_eq!(cli.metadata.get("entrypoint").unwrap(), "agy");
    assert_eq!(cli.cwd.as_deref(), Some("/tmp/fixture/repo"));

    let ide = find(&sessions, "ide-live");
    assert_eq!(ide.agent_display_name, "Antigravity IDE");
    assert_eq!(ide.status, SessionStatus::Idle);
    assert_eq!(ide.metadata.get("surface").unwrap(), "ide");

    let bg = find(&sessions, "ide-bg-running");
    assert_eq!(bg.agent_display_name, "Antigravity IDE");
    assert_eq!(bg.status, SessionStatus::Working);
    assert_eq!(bg.pid, Some(hub_pid));
    assert_eq!(bg.metadata.get("ls_version").unwrap(), "1.2.3");

    let closed = find(&sessions, "closed-hist");
    assert_eq!(closed.agent_display_name, "Antigravity CLI");
    assert_eq!(closed.status, SessionStatus::Close);
    assert_eq!(closed.pid, None);

    assert!(sessions.iter().all(|s| s.session_id != "archived-old"));
    assert!(sessions.iter().all(|s| s.session_id != "too-old"));

    // `--recent-hours 0` drops normal closed history while keeping live sessions.
    let active_only = adapter
        .poll_sessions(&PollContext { recent_hours: 0 })
        .await
        .unwrap();
    assert!(active_only.iter().any(|s| s.session_id == "cli-live"));
    assert!(active_only.iter().all(|s| s.session_id != "closed-hist"));
}

#[tokio::test]
async fn stale_running_db_row_without_live_hub_marks_process_exited() {
    let home = AntigravityHome::new();
    home.write_hub_daemon("antigravity", 61697, DEAD_PID, "1.0.0");
    home.write_db_stub("antigravity");
    let rows = json!([db_row(
        "crashed-ide",
        json!({
            "status": "CASCADE_RUN_STATUS_RUNNING",
            "not_fully_idle": 1,
            "title": "Crashed IDE run"
        })
    )]);
    let runner = FakeRunner::new().on_program("sqlite3", CommandOutput::ok(rows.to_string()));
    let (adapter, _) = home.recording_adapter(runner);

    let sessions = adapter
        .poll_sessions(&PollContext { recent_hours: 0 })
        .await
        .unwrap();
    let crashed = find(&sessions, "crashed-ide");
    assert_eq!(crashed.status, SessionStatus::Close);
    assert_eq!(crashed.status_detail.as_deref(), Some("process exited"));
    assert_eq!(crashed.pid, None);
}

#[cfg(unix)]
#[tokio::test]
async fn deduplicates_sessions_across_multiple_app_data_dirs() {
    let home = AntigravityHome::new();
    let _cli_lock = home.hold_lock("antigravity", "shared-id");
    let pid = live_pid();

    home.write_db_stub("antigravity");
    home.write_db_stub("antigravity-cli");
    let unified_rows = json!([db_row(
        "shared-id",
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "title": "Unified live"
        })
    )]);
    let cli_rows = json!([db_row(
        "shared-id",
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "app_data_dir": "antigravity-cli",
            "title": "Old CLI copy"
        })
    )]);

    let runner = FakeRunner::new()
        .on(
            |spec| {
                spec.program == "sqlite3" && spec.args.iter().any(|a| a.contains("antigravity-cli"))
            },
            CommandOutput::ok(cli_rows.to_string()),
        )
        .on(
            |spec| {
                spec.program == "sqlite3"
                    && !spec.args.iter().any(|a| a.contains("antigravity-cli"))
            },
            CommandOutput::ok(unified_rows.to_string()),
        )
        .on_program("lsof", CommandOutput::ok(format!("p{pid}\nf12\nn/none\n")))
        .on_program("ps", CommandOutput::ok("/bin/agy"));

    let (adapter, _) = home.recording_adapter(runner);
    let sessions = adapter.poll_sessions(&RECENT).await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title, "Unified live");
    assert_eq!(sessions[0].status, SessionStatus::Idle);
}

#[tokio::test]
async fn missing_root_is_empty_and_file_root_errors() {
    let tmp = tempfile::TempDir::new().unwrap();
    let missing = AntigravityAdapter::new(tmp.path().join("does-not-exist"));
    assert!(missing.poll_sessions(&RECENT).await.unwrap().is_empty());

    let file_path = tmp.path().join("not-a-dir");
    fs::write(&file_path, "x").unwrap();
    let bad = AntigravityAdapter::new(file_path);
    assert!(bad.poll_sessions(&RECENT).await.is_err());
}

#[tokio::test]
async fn direct_app_dir_fallback_works_without_sqlite_db() {
    let home = AntigravityHome::new();
    let cli_dir = home.app_dir("antigravity-cli");
    let tr_path = home.write_transcript(
        "antigravity-cli",
        "s-direct",
        &[
            json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "created_at": "2026-12-10T06:28:00Z",
                "content": "<USER_REQUEST>\nRefactor protocol\n</USER_REQUEST>"
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-12-10T06:28:05Z",
                "model": "gemini-4-carbon-high",
                "input_tokens": 500,
                "output_tokens": 120,
                "content": "Done."
            }),
        ],
    );
    set_mtime_ms(&tr_path, NOW_MS - 60_000);

    let (adapter, _) = (
        AntigravityAdapter::with_env(
            cli_dir,
            super::state::AntigravityEnv {
                deliver: Box::new(|_, _| unreachable!()),
                launch: Box::new(|_| unreachable!()),
                check_launch: Box::new(|_| unreachable!()),
                terminate: Box::new(|_| unreachable!()),
                runner: Arc::new(FakeRunner::new()),
                clock: Arc::new(panoptes_dash_core::clock::FixedClock(NOW_MS)),
            },
        ),
        (),
    );
    let sessions = adapter.poll_sessions(&RECENT).await.unwrap();
    let s = find(&sessions, "s-direct");
    assert_eq!(s.agent_display_name, "Antigravity CLI");
    assert_eq!(s.title, "Refactor protocol");
    assert_eq!(s.status, SessionStatus::Close);
    assert_eq!(s.usage.as_ref().unwrap().total_tokens, 620);

    let conv = adapter.get_conversation("s-direct").await.unwrap();
    assert_eq!(conv.messages.len(), 2);
    assert_eq!(conv.messages[0].role, MessageRole::User);
    assert_eq!(conv.messages[0].content, "Refactor protocol");
    assert_eq!(conv.messages[1].role, MessageRole::Assistant);
}

#[rstest]
#[case::waiting_tool(
    "CASCADE_RUN_STATUS_RUNNING",
    false,
    Some(("RUN_COMMAND", "WAITING", Some("run_command"))),
    false,
    SessionStatus::WaitingForInput,
    Some("confirm run_command")
)]
#[case::pending_generic(
    "CASCADE_RUN_STATUS_RUNNING",
    false,
    Some(("CODE_ACTION", "PENDING", None)),
    false,
    SessionStatus::WaitingForInput,
    Some("tool confirmation")
)]
#[case::ask_question(
    "CASCADE_RUN_STATUS_IDLE",
    false,
    Some(("PLANNER_RESPONSE", "DONE", Some("ask_question"))),
    true,
    SessionStatus::WaitingForInput,
    Some("question prompt")
)]
#[case::canceling(
    "CASCADE_RUN_STATUS_CANCELING",
    true,
    None,
    false,
    SessionStatus::Working,
    Some("cancelling")
)]
#[case::running_shell(
    "CASCADE_RUN_STATUS_RUNNING",
    true,
    Some(("RUN_COMMAND", "RUNNING", None)),
    false,
    SessionStatus::Working,
    Some("shell command")
)]
#[case::running_generic(
    "CASCADE_RUN_STATUS_RUNNING",
    true,
    Some(("PLANNER_RESPONSE", "GENERATING", None)),
    false,
    SessionStatus::Working,
    None
)]
#[case::idle(
    "CASCADE_RUN_STATUS_IDLE",
    false,
    Some(("PLANNER_RESPONSE", "DONE", None)),
    false,
    SessionStatus::Idle,
    None
)]
fn resolves_live_statuses(
    #[case] db_status: &str,
    #[case] not_fully_idle: bool,
    #[case] step: Option<(&str, &str, Option<&str>)>,
    #[case] awaiting_question: bool,
    #[case] expected_status: SessionStatus,
    #[case] expected_detail: Option<&str>,
) {
    let db = DbSummaryRow {
        status: db_status.to_string(),
        not_fully_idle,
        ..Default::default()
    };
    let mut tr = TranscriptMetadata::default();
    if let Some((stype, sstatus, tool)) = step {
        tr.apply_step(TranscriptStep {
            step_index: Some(0),
            step_type: Some(stype.to_string()),
            status: Some(sstatus.to_string()),
            ..Default::default()
        });
        tr.last_tool_name = tool.map(str::to_string);
    }
    tr.awaiting_question = awaiting_question;

    let live = resolve_live_status(Some(&db), Some(&tr), NOW_MS);
    assert_eq!(live.status, expected_status);
    assert_eq!(live.detail.as_deref(), expected_detail);
    if live.status == SessionStatus::WaitingForInput && live.pending_question.is_none() {
        assert!(live.detail.is_some());
    }
}

#[rstest]
#[case::annotation_wins(
    Some("User Title"),
    "DB Title",
    (Some("First"), Some("Last")),
    "/slash",
    "agent",
    Some("/a/b"),
    "User Title"
)]
#[case::db_title(
    None,
    "DB Title",
    (Some("First"), Some("Last")),
    "preview",
    "agent",
    Some("/a/b"),
    "DB Title"
)]
#[case::first_prompt(
    None,
    "",
    (Some("First"), Some("Last")),
    "preview",
    "agent",
    Some("/a/b"),
    "First"
)]
#[case::last_prompt(None, "", (None, Some("Last")), "preview", "agent", Some("/a/b"), "Last")]
#[case::db_preview_non_slash(
    None,
    "",
    (None, None),
    "Preview text",
    "agent",
    Some("/a/b"),
    "Preview text"
)]
#[case::agent_name_over_slash_preview(
    None,
    "",
    (None, None),
    "/clear",
    "research",
    Some("/a/b"),
    "research"
)]
#[case::cwd_basename(
    None,
    "",
    (None, None),
    "/help",
    "",
    Some("/Users/dev/my-repo"),
    "my-repo"
)]
#[case::fallback_untitled(None, "", (None, None), "", "", None, "Untitled session")]
fn resolves_title_priority(
    #[case] ann_title: Option<&str>,
    #[case] db_title: &str,
    #[case] prompts: (Option<&str>, Option<&str>),
    #[case] db_preview: &str,
    #[case] agent_name: &str,
    #[case] cwd: Option<&str>,
    #[case] expected: &str,
) {
    let (first_prompt, last_prompt) = prompts;
    let ann = AnnotationData {
        title: ann_title.map(str::to_string),
        ..Default::default()
    };
    let db = DbSummaryRow {
        title: db_title.to_string(),
        preview: db_preview.to_string(),
        agent_name: agent_name.to_string(),
        ..Default::default()
    };
    let mut tr = TranscriptMetadata::default();
    tr.first_user_prompt = first_prompt.map(str::to_string);
    tr.last_user_prompt = last_prompt.map(str::to_string);
    assert_eq!(
        resolve_title(Some(&ann), Some(&db), Some(&tr), cwd),
        expected
    );
}

#[test]
fn worker_registration_title_comes_from_second_prompt_in_antigravity() {
    use super::transcript::TranscriptStep;

    let ann = AnnotationData {
        title: Some("Register with panoptes control plane".into()),
        ..Default::default()
    };
    let db = DbSummaryRow {
        title: "Register with panoptes control plane".into(),
        preview: "[Group Control Plane]\nYou are a worker session...".into(),
        ..Default::default()
    };

    // After only prompt #1 (registration): must not show "Register with panoptes control plane".
    let mut tr = TranscriptMetadata::default();
    tr.apply_step(
        TranscriptStep::parse(
            &json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "content": "<USER_REQUEST>\n[Group Control Plane]\nYou are a worker session in the panoptes group \"Backend\".\n</USER_REQUEST>"
            })
            .to_string(),
        )
        .unwrap(),
    );
    assert!(tr.started_with_worker_registration);
    assert_eq!(tr.first_user_prompt, None);
    assert_eq!(
        resolve_title(Some(&ann), Some(&db), Some(&tr), Some("/Users/dev/app")),
        "app"
    );

    // After prompt #2 (first human prompt): title comes from prompt #2.
    tr.apply_step(
        TranscriptStep::parse(
            &json!({
                "step_index": 2,
                "type": "USER_INPUT",
                "content": "<USER_REQUEST>\nFix the tile title bug\n</USER_REQUEST>"
            })
            .to_string(),
        )
        .unwrap(),
    );
    assert_eq!(
        resolve_title(Some(&ann), Some(&db), Some(&tr), Some("/Users/dev/app")),
        "Fix the tile title bug"
    );

    // After prompt #3: keeps prompt #2 (the first human prompt).
    tr.apply_step(
        TranscriptStep::parse(
            &json!({
                "step_index": 4,
                "type": "USER_INPUT",
                "content": "<USER_REQUEST>\nRun the tests\n</USER_REQUEST>"
            })
            .to_string(),
        )
        .unwrap(),
    );
    assert_eq!(
        resolve_title(Some(&ann), Some(&db), Some(&tr), Some("/Users/dev/app")),
        "Fix the tile title bug"
    );
}

/// A transcript of user messages, one per step.
fn user_messages(messages: &[&str]) -> TranscriptMetadata {
    use super::transcript::TranscriptStep;

    let mut tr = TranscriptMetadata::default();
    for (index, text) in messages.iter().enumerate() {
        let step = json!({
            "step_index": index,
            "type": "USER_INPUT",
            "content": format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>")
        });
        tr.apply_step(TranscriptStep::parse(&step.to_string()).unwrap());
    }
    tr
}

#[rstest]
#[case::unit("[Panoptes Title] API\n[Group Control Plane]\nYou are Unit API", "API")]
#[case::manager(
    "[Panoptes Title] Factory Manager\nYou are the manager",
    "Factory Manager"
)]
#[case::unit_of_a_factory(
    "[Panoptes Title] Panoptes 2: Lead Backend API Reviewer\n[Group Control Plane]\nYou are",
    "Panoptes 2: Lead Backend API Reviewer"
)]
#[case::not_on_the_first_line("Fix it\n[Panoptes Title] API", "Generated")]
fn the_launch_title_is_read_back_and_beats_a_generated_one(
    #[case] prompt: &str,
    #[case] expected: &str,
) {
    let db = DbSummaryRow {
        title: "Generated".into(),
        preview: prompt.into(),
        ..Default::default()
    };
    let tr = user_messages(&[prompt, "[Panoptes Title] Later"]);
    assert_eq!(resolve_title(None, Some(&db), Some(&tr), None), expected);
}

#[test]
fn prompt_titles_never_show_the_marker() {
    let tr = user_messages(&["[Panoptes Title] Lead\nFix the parser"]);
    assert_eq!(tr.launch_title.as_deref(), Some("Lead"));
    assert_eq!(tr.first_user_prompt.as_deref(), Some("Fix the parser"));
    assert_eq!(tr.last_user_prompt.as_deref(), Some("Fix the parser"));
}

#[test]
fn a_marker_in_the_preview_is_not_shown_as_a_title() {
    let db = DbSummaryRow {
        preview: "[Panoptes Title] API You are…".into(),
        ..Default::default()
    };
    assert_eq!(resolve_title(None, Some(&db), None, Some("/a/app")), "app");
}

#[tokio::test]
async fn start_session_passes_title_rule_and_document_folders() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let docs = home.app_dir("docs");
    fs::write(docs.join("a.md"), "").unwrap();
    let (adapter, launcher) = home.launching_adapter();
    let mut params = panoptes_dash_protocol::StartSessionParams {
        cwd: Some(workspace.display().to_string()),
        prompt: Some("Do it".into()),
        title: Some("API".into()),
        allow_subagents: Some(false),
        context_files: vec![docs.join("a.md").display().to_string()],
        ..Default::default()
    };
    adapter
        .start_session(&params, &LaunchOptions::default())
        .await
        .unwrap();
    let args = launcher.take().remove(0).args;
    assert_eq!(
        args[..2],
        [
            format!("--add-dir={}", docs.display()),
            "--prompt-interactive".into()
        ]
    );
    assert!(args[2].starts_with("[Panoptes Title] API\nDo it\n\nSUB-AGENTS ARE OFF"));
    assert_eq!(args.len(), 3);

    params.title = Some("A\u{7}B".into());
    let refused = adapter
        .start_session(&params, &LaunchOptions::default())
        .await;
    assert!(
        matches!(
            refused,
            Err(AdapterError::StartSession(StartSessionError::InvalidTitle(
                _
            )))
        ),
        "{refused:?}"
    );
    assert!(launcher.take().is_empty());
}

#[test]
fn control_plane_session_keeps_its_own_title_in_antigravity() {
    use super::transcript::TranscriptStep;

    let db = DbSummaryRow {
        title: "Control Plane for Backend".into(),
        ..Default::default()
    };
    let mut tr = TranscriptMetadata::default();
    tr.apply_step(
        TranscriptStep::parse(
            &json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "content": "<USER_REQUEST>\nYou are the Control Plane coordinator for the panoptes session group \"Backend\".\n</USER_REQUEST>"
            })
            .to_string(),
        )
        .unwrap(),
    );
    assert!(!tr.started_with_worker_registration);
    assert_eq!(
        resolve_title(None, Some(&db), Some(&tr), Some("/Users/dev/app")),
        "Control Plane for Backend"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn poll_links_emits_only_panoptes_protocol_links_and_ignores_native_mechanisms() {
    let home = AntigravityHome::new();
    let _p_lock = home.hold_lock("antigravity", "parent-1");
    let _c_lock = home.hold_lock("antigravity", "child-1");
    let _p2_lock = home.hold_lock("antigravity", "peer-2");
    let pid = live_pid();

    home.write_db_stub("antigravity");
    let rows = json!([
        db_row("parent-1", json!({ "title": "Coordinator" })),
        db_row(
            "child-1",
            json!({
                "parent_conversation_id": "parent-1",
                "nesting_depth": 1,
                "agent_name": "browser",
                "step_count": 3,
                "title": "Check UI"
            })
        ),
        db_row("peer-2", json!({ "title": "Worker 2" }))
    ]);
    home.write_transcript(
        "antigravity",
        "parent-1",
        &[
            json!({
                "step_index": 0,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [
                    {
                        "name": "send_message",
                        "args": { "Recipient": "\"child-1\"", "Message": "\"Ignored native\"" }
                    },
                    {
                        "name": "run_command",
                        "args": { "CommandLine": "\"panoptes send --from parent-1 peer-2 \\\"Run integration suite\\\"\"" }
                    }
                ]
            }),
            json!({
                "step_index": 1,
                "type": "USER_INPUT",
                "created_at": "2026-12-10T06:29:20Z",
                "content": "<USER_REQUEST>[Panoptes Peer from claude-code/cc-99] Cross-agent ping</USER_REQUEST>"
            }),
        ],
    );

    let runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok(rows.to_string()))
        .on_program(
            "lsof",
            lsof_output(&[
                (pid, &home.path().join("antigravity/presence/parent-1.lock")),
                (pid, &home.path().join("antigravity/presence/child-1.lock")),
                (pid, &home.path().join("antigravity/presence/peer-2.lock")),
            ]),
        )
        .on_program("ps", CommandOutput::ok("/bin/agy"));

    let (adapter, _) = home.recording_adapter(runner);
    let sessions = adapter.poll_sessions(&RECENT).await.unwrap();
    let parent = find(&sessions, "parent-1");
    assert_eq!(
        parent.metadata.get("subagent_count"),
        Some(&json!(1)),
        "subagent metadata stays intact"
    );
    let child = find(&sessions, "child-1");
    assert_eq!(child.peer_name.as_deref(), Some("browser"));

    let links = adapter.poll_links(&RECENT, &sessions).await.unwrap();
    assert_eq!(links.len(), 2, "{links:#?}");
    assert!(
        !links.iter().any(|l| l.target.session_id == "child-1"),
        "parent_conversation_id and native send_message must not create links: {links:#?}"
    );

    let msg_link = links
        .iter()
        .find(|l| l.target.session_id == "peer-2")
        .unwrap();
    assert_eq!(msg_link.source.session_id, "parent-1");
    assert_eq!(msg_link.direction, LinkDirection::SourceToTarget);
    assert_eq!(
        msg_link.last_message_summary.as_deref(),
        Some("Run integration suite")
    );

    let cross_link = links
        .iter()
        .find(|l| l.source.agent_id == "claude-code")
        .unwrap();
    assert_eq!(cross_link.source.session_id, "cc-99");
    assert_eq!(cross_link.target.session_id, "parent-1");
    assert_eq!(
        cross_link.last_message_summary.as_deref(),
        Some("Cross-agent ping")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn send_message_delivers_to_verified_cli_and_refuses_all_unsafe_targets() {
    let msg = sanitize_message("Continue with tests").unwrap();
    let pid = live_pid();

    // 1. Happy path: live flock + matching lsof owner + agy CLI ps + idle transcript.
    let home = AntigravityHome::new();
    let lock = home.hold_lock("antigravity", "cli-1");
    home.write_transcript(
        "antigravity",
        "cli-1",
        &[json!({
            "step_index": 0,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "content": "Ready"
        })],
    );
    let ok_runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_prefix(
            &["ps", "-o", "args=", "-p", &pid.to_string()],
            CommandOutput::ok("/Users/dev/.gemini/bin/agy --project repo"),
        );
    let (adapter, recorder) = home.recording_adapter(ok_runner);
    let result = adapter
        .send_message(&session_snapshot("cli-1", Some(pid)), &msg, None)
        .await
        .unwrap();
    assert!(result.ok);
    assert_eq!(
        recorder.take(),
        vec![("cli-1".into(), Some(pid), "Continue with tests".into())]
    );

    // 2. Foreign agent_id & path traversal session_id -> NotFound.
    let mut foreign = session_snapshot("cli-1", Some(pid));
    foreign.agent_id = "other".into();
    assert!(matches!(
        adapter.send_message(&foreign, &msg, None).await,
        Err(AdapterError::Send(SendError::NotFound))
    ));
    assert!(matches!(
        adapter
            .send_message(&session_snapshot("../escape", Some(pid)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::NotFound))
    ));

    // 3. No PID -> Closed.
    assert!(matches!(
        adapter
            .send_message(&session_snapshot("cli-1", None), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::Closed))
    ));

    // 4. Dead PID -> Closed.
    assert!(matches!(
        adapter
            .send_message(&session_snapshot("cli-1", Some(DEAD_PID)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::Closed))
    ));

    // 5. Missing / unlocked presence lock -> Closed.
    assert!(matches!(
        adapter
            .send_message(&session_snapshot("missing-lock", Some(pid)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::Closed))
    ));
    home.write_lock_file("antigravity", "unlocked-1");
    assert!(matches!(
        adapter
            .send_message(&session_snapshot("unlocked-1", Some(pid)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::Closed))
    ));

    // 6. Mismatched lsof owner PID -> NotFound.
    let mismatch_runner =
        FakeRunner::new().on_program("lsof", lsof_output(&[(pid + 1, &lock.path)]));
    let (mismatch_adapter, _) = home.recording_adapter(mismatch_runner);
    assert!(matches!(
        mismatch_adapter
            .send_message(&session_snapshot("cli-1", Some(pid)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::NotFound))
    ));

    // 7. Reused PID by non-agy process -> NotFound.
    let reused_runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program("ps", CommandOutput::ok("/bin/zsh"));
    let (reused_adapter, _) = home.recording_adapter(reused_runner);
    assert!(matches!(
        reused_adapter
            .send_message(&session_snapshot("cli-1", Some(pid)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::NotFound))
    ));

    // 8. Vanished process in ps -> Closed.
    let vanished_runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program("ps", CommandOutput::failed(""));
    let (vanished_adapter, _) = home.recording_adapter(vanished_runner);
    assert!(matches!(
        vanished_adapter
            .send_message(&session_snapshot("cli-1", Some(pid)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::Closed))
    ));

    // 9. ps / lsof execution failure -> Delivery error (fail closed).
    let ps_err_runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program_err("ps", FakeRunner::timeout);
    let (ps_err_adapter, _) = home.recording_adapter(ps_err_runner);
    assert!(matches!(
        ps_err_adapter
            .send_message(&session_snapshot("cli-1", Some(pid)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::Delivery(_)))
    ));

    let lsof_err_runner = FakeRunner::new().on_program_err("lsof", FakeRunner::not_installed);
    let (lsof_err_adapter, _) = home.recording_adapter(lsof_err_runner);
    assert!(matches!(
        lsof_err_adapter
            .send_message(&session_snapshot("cli-1", Some(pid)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::Delivery(_)))
    ));

    // 10. Antigravity IDE `--hub` process -> Delivery refusal.
    let hub_runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program(
            "ps",
            CommandOutput::ok("/Users/dev/.gemini/bin/agy --hub --hub-port=61697"),
        );
    let (hub_adapter, _) = home.recording_adapter(hub_runner);
    let err = hub_adapter
        .send_message(&session_snapshot("cli-1", Some(pid)), &msg, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, AdapterError::Send(SendError::Delivery(ref m)) if m.contains("Antigravity IDE")),
        "{err:?}"
    );

    // 10b. An Antigravity IDE helper process owning the lock -> the same IDE refusal.
    let helper_runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program(
            "ps",
            CommandOutput::ok(
                "/Applications/Antigravity.app/Contents/Frameworks/Antigravity Helper (Plugin).app/Contents/MacOS/Antigravity Helper (Plugin) --type=utility",
            ),
        );
    let (helper_adapter, helper_recorder) = home.recording_adapter(helper_runner);
    let err = helper_adapter
        .send_message(&session_snapshot("cli-1", Some(pid)), &msg, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, AdapterError::Send(SendError::Delivery(ref m)) if m.contains("Antigravity IDE")),
        "{err:?}"
    );
    assert!(helper_recorder.take().is_empty());

    // 11. daemon/hub_*.json PID -> Delivery refusal even without checking ps args.
    let home_hub = AntigravityHome::new();
    let hub_lock = home_hub.hold_lock("antigravity", "ide-1");
    home_hub.write_hub_daemon("antigravity", 61697, pid, "1.0.0");
    let daemon_runner = FakeRunner::new().on_program("lsof", lsof_output(&[(pid, &hub_lock.path)]));
    let (daemon_adapter, _) = home_hub.recording_adapter(daemon_runner);
    assert!(matches!(
        daemon_adapter
            .send_message(&session_snapshot("ide-1", Some(pid)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::Delivery(_)))
    ));

    // 12. Transcript now WaitingForInput on disk -> WaitingForInput refusal.
    home.write_transcript(
        "antigravity",
        "cli-1",
        &[json!({
            "step_index": 1,
            "type": "ASK_QUESTION",
            "status": "DONE",
            "content": "Proceed?"
        })],
    );
    let wait_runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program("ps", CommandOutput::ok("/bin/agy"));
    let (wait_adapter, _) = home.recording_adapter(wait_runner);
    assert!(matches!(
        wait_adapter
            .send_message(&session_snapshot("cli-1", Some(pid)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::WaitingForInput { .. }))
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn dashboard_engine_tick_publishes_antigravity_sessions_and_links() {
    let home = AntigravityHome::new();
    let lock = home.hold_lock("antigravity", "eng-main");
    let pid = live_pid();
    home.write_db_stub("antigravity");
    let rows = json!([
        db_row(
            "eng-main",
            json!({
                "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
                "title": "Engine test"
            })
        ),
        db_row(
            "eng-sub",
            json!({
                "parent_conversation_id": "eng-main",
                "nesting_depth": 1,
                "agent_name": "research",
                "last_modified_time": "2026-12-10 06:29:00+00:00",
                "title": "Research subtask"
            })
        )
    ]);
    home.write_transcript(
        "antigravity",
        "eng-main",
        &[json!({
            "step_index": 0,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-10T06:29:05Z",
            "tool_calls": [{
                "name": "run_command",
                "args": { "CommandLine": "\"panoptes send --from eng-main eng-sub \\\"Research subtask\\\"\"" }
            }]
        })],
    );
    let runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok(rows.to_string()))
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program("ps", CommandOutput::ok("/bin/agy"));
    let (adapter, _) = home.recording_adapter(runner);

    let mut registry = AdapterRegistry::new();
    registry.register(Arc::new(adapter));
    let mut engine = DashboardEngine::new(registry, RECENT, Duration::from_secs(1));
    let state = engine.tick_once().await;

    assert_eq!(state.providers.len(), 1);
    assert_eq!(state.providers[0].agent_id, "antigravity");
    assert_eq!(state.sessions.len(), 2);
    assert_eq!(state.links.len(), 1);
    assert_eq!(state.groups.len(), 1);
}

#[test]
fn app_dir_kind_names_stay_consistent() {
    assert_eq!(AppDirKind::Cli, AppDirKind::Cli);
}

#[tokio::test]
async fn incremental_transcript_append_updates_usage_and_conversation() {
    let home = AntigravityHome::new();
    let tr_path = home.write_transcript(
        "antigravity-cli",
        "s-inc",
        &[json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "created_at": "2026-12-10T06:28:00Z",
            "content": "<USER_REQUEST>\nFirst turn\n</USER_REQUEST>"
        })],
    );
    set_mtime_ms(&tr_path, NOW_MS - 30_000);

    let (adapter, _) = home.recording_adapter(FakeRunner::new());
    let first = adapter.poll_sessions(&RECENT).await.unwrap();
    assert!(find(&first, "s-inc").usage.is_none());

    home.append_transcript(
        &tr_path,
        &[json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-10T06:29:00Z",
            "model": "gemini-4-carbon-high",
            "input_tokens": 200,
            "output_tokens": 50,
            "content": "Second turn"
        })],
    );
    set_mtime_ms(&tr_path, NOW_MS - 10_000);

    let second = adapter.poll_sessions(&RECENT).await.unwrap();
    assert_eq!(
        find(&second, "s-inc").usage.as_ref().unwrap().total_tokens,
        250
    );
    let conv = adapter.get_conversation("s-inc").await.unwrap();
    assert_eq!(conv.messages.len(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn consecutive_polls_cache_lock_owners_and_process_kinds() {
    let home = AntigravityHome::new();
    let lock = home.hold_lock("antigravity", "cached-cli");
    let pid = live_pid();
    home.write_db_stub("antigravity");
    let rows = json!([db_row(
        "cached-cli",
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "title": "Cached CLI"
        })
    )]);
    let runner = Arc::new(
        FakeRunner::new()
            .on_program("sqlite3", CommandOutput::ok(rows.to_string()))
            .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
            .on_prefix(
                &["ps", "-o", "args=", "-p", &pid.to_string()],
                CommandOutput::ok("/Users/dev/.gemini/bin/agy --project repo"),
            ),
    );
    let (adapter, _) = home.recording_adapter_shared(Arc::clone(&runner), NOW_MS);

    let first = adapter.poll_sessions(&RECENT).await.unwrap();
    assert_eq!(find(&first, "cached-cli").pid, Some(pid));
    let calls_after_first = runner.calls().len();
    assert_eq!(calls_after_first, 3); // sqlite3 + lsof + ps

    let second = adapter.poll_sessions(&RECENT).await.unwrap();
    assert_eq!(find(&second, "cached-cli").pid, Some(pid));
    assert_eq!(
        runner.calls().len(),
        calls_after_first,
        "unchanged poll must not re-run sqlite3, lsof, or ps"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn crashed_cli_session_is_not_attached_to_a_live_ide_hub() {
    let home = AntigravityHome::new();
    // PID 1 always exists, so the hub record counts as a live IDE hub.
    home.write_hub_daemon("antigravity", 61697, 1, "1.2.3");
    home.write_db_stub("antigravity");
    let rows = json!([db_row(
        "crashed-cli",
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "status": "CASCADE_RUN_STATUS_RUNNING",
            "not_fully_idle": 1,
            "title": "Crashed CLI run"
        })
    )]);
    let runner = FakeRunner::new().on_program("sqlite3", CommandOutput::ok(rows.to_string()));
    let (adapter, _) = home.recording_adapter(runner);

    let sessions = adapter.poll_sessions(&RECENT).await.unwrap();
    let crashed = find(&sessions, "crashed-cli");
    assert_eq!(crashed.agent_display_name, "Antigravity CLI");
    assert_eq!(crashed.status, SessionStatus::Close);
    assert_eq!(crashed.status_detail.as_deref(), Some("process exited"));
    assert_eq!(crashed.pid, None);
}

#[tokio::test]
async fn stale_running_row_ages_out_like_other_closed_sessions() {
    let home = AntigravityHome::new();
    home.write_db_stub("antigravity");
    let rows = json!([db_row(
        "crashed-long-ago",
        json!({
            "status": "CASCADE_RUN_STATUS_RUNNING",
            "not_fully_idle": 1,
            "last_modified_time": "2026-12-08 06:30:00+00:00"
        })
    )]);
    let runner = FakeRunner::new().on_program("sqlite3", CommandOutput::ok(rows.to_string()));
    let (adapter, _) = home.recording_adapter(runner);
    let listed =
        |sessions: &[SessionSnapshot]| sessions.iter().any(|s| s.session_id == "crashed-long-ago");

    let live_only = adapter
        .poll_sessions(&PollContext { recent_hours: 0 })
        .await
        .unwrap();
    assert!(!listed(&live_only), "{live_only:#?}");
    let last_day = adapter.poll_sessions(&RECENT).await.unwrap();
    assert!(!listed(&last_day), "{last_day:#?}");

    let last_three_days = adapter
        .poll_sessions(&PollContext { recent_hours: 72 })
        .await
        .unwrap();
    let crashed = find(&last_three_days, "crashed-long-ago");
    assert_eq!(crashed.status, SessionStatus::Close);
    assert_eq!(crashed.status_detail.as_deref(), Some("process exited"));
}

#[cfg(unix)]
#[tokio::test]
async fn links_and_conversation_follow_the_kept_copy_of_a_session() {
    let home = AntigravityHome::new();
    let parent_lock = home.hold_lock("antigravity", "parent-1");
    let child_lock = home.hold_lock("antigravity", "child-1");
    let pid = live_pid();

    home.write_db_stub("antigravity");
    home.write_db_stub("antigravity-cli");
    let unified_rows = json!([
        db_row("parent-1", json!({ "title": "Coordinator" })),
        db_row(
            "child-1",
            json!({
                "parent_conversation_id": "parent-1",
                "nesting_depth": 1,
                "title": "Live child"
            })
        )
    ]);
    // An older, closed copy of the child left in the legacy CLI dir, scanned after `antigravity/`.
    let legacy_rows = json!([db_row(
        "child-1",
        json!({ "app_data_dir": "antigravity-cli", "title": "Old copy" })
    )]);
    let live_tr = home.write_transcript(
        "antigravity",
        "child-1",
        &[json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "created_at": "2026-12-10T06:29:00Z",
            "content": "<USER_REQUEST>[Panoptes Peer from antigravity/parent-1] Live reply</USER_REQUEST>"
        })],
    );
    set_mtime_ms(&live_tr, NOW_MS - 60_000);
    let legacy_tr = home.write_transcript(
        "antigravity-cli",
        "child-1",
        &[json!({
            "step_index": 0,
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-10T06:20:00Z",
            "content": "Old reply"
        })],
    );
    set_mtime_ms(&legacy_tr, NOW_MS - 600_000);

    let runner = FakeRunner::new()
        .on(
            |spec| {
                spec.program == "sqlite3" && spec.args.iter().any(|a| a.contains("antigravity-cli"))
            },
            CommandOutput::ok(legacy_rows.to_string()),
        )
        .on(
            |spec| {
                spec.program == "sqlite3"
                    && !spec.args.iter().any(|a| a.contains("antigravity-cli"))
            },
            CommandOutput::ok(unified_rows.to_string()),
        )
        .on_program(
            "lsof",
            lsof_output(&[(pid, &parent_lock.path), (pid, &child_lock.path)]),
        )
        .on_program("ps", CommandOutput::ok("/bin/agy"));
    let (adapter, _) = home.recording_adapter(runner);

    let sessions = adapter.poll_sessions(&RECENT).await.unwrap();
    let child = find(&sessions, "child-1");
    assert_eq!(child.title, "Live child");
    assert!(child.status.is_open());

    let links = adapter.poll_links(&RECENT, &sessions).await.unwrap();
    assert!(
        links
            .iter()
            .any(|l| l.source.session_id == "parent-1" && l.target.session_id == "child-1"),
        "{links:#?}"
    );

    let conv = adapter.get_conversation("child-1").await.unwrap();
    assert_eq!(conv.messages.len(), 1);
    assert_eq!(conv.messages[0].content, "Live reply");
}

#[cfg(unix)]
#[tokio::test]
async fn live_cli_session_before_its_first_step_is_idle_and_sendable() {
    let home = AntigravityHome::new();
    let lock = home.hold_lock("antigravity", "fresh-cli");
    let pid = live_pid();
    home.write_db_stub("antigravity");
    let rows = json!([db_row(
        "fresh-cli",
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "status": "CASCADE_RUN_STATUS_UNSPECIFIED",
            "step_count": 0
        })
    )]);
    let runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok(rows.to_string()))
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program("ps", CommandOutput::ok("/bin/agy"));
    let (adapter, recorder) = home.recording_adapter(runner);

    let sessions = adapter.poll_sessions(&RECENT).await.unwrap();
    let fresh = find(&sessions, "fresh-cli");
    assert_eq!(fresh.status, SessionStatus::Idle);
    assert_eq!(fresh.pid, Some(pid));

    let msg = sanitize_message("First prompt").unwrap();
    adapter.send_message(fresh, &msg, None).await.unwrap();
    assert_eq!(
        recorder.take(),
        vec![("fresh-cli".into(), Some(pid), "First prompt".into())]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn send_refuses_a_session_whose_db_row_is_killed() {
    let home = AntigravityHome::new();
    let lock = home.hold_lock("antigravity", "killed-cli");
    let pid = live_pid();
    home.write_db_stub("antigravity");
    let rows = json!([db_row(
        "killed-cli",
        json!({ "source": "CORTEX_TRAJECTORY_SOURCE_CLI", "killed": 1 })
    )]);
    let runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok(rows.to_string()))
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program("ps", CommandOutput::ok("/bin/agy"));
    let (adapter, recorder) = home.recording_adapter(runner);

    let msg = sanitize_message("Continue").unwrap();
    assert!(matches!(
        adapter
            .send_message(&session_snapshot("killed-cli", Some(pid)), &msg, None)
            .await,
        Err(AdapterError::Send(SendError::Closed))
    ));
    assert!(recorder.take().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn failed_lock_owner_lookup_is_retried_only_after_a_backoff() {
    let home = AntigravityHome::new();
    let _lock = home.hold_lock("antigravity", "slow-lsof");
    home.write_db_stub("antigravity");
    let rows = json!([db_row(
        "slow-lsof",
        json!({ "source": "CORTEX_TRAJECTORY_SOURCE_CLI" })
    )]);
    let runner = Arc::new(
        FakeRunner::new()
            .on_program("sqlite3", CommandOutput::ok(rows.to_string()))
            .on_program_err("lsof", FakeRunner::timeout),
    );
    let (adapter, _) = home.recording_adapter_shared(Arc::clone(&runner), NOW_MS);
    let lsof_runs = || runner.runs().iter().filter(|s| s.program == "lsof").count();

    let first = adapter.state.poll_sessions(RECENT, NOW_MS).unwrap();
    let session = find(&first, "slow-lsof");
    assert!(session.status.is_open());
    assert_eq!(session.pid, None);
    assert_eq!(lsof_runs(), 1);

    adapter.state.poll_sessions(RECENT, NOW_MS + 1_000).unwrap();
    assert_eq!(
        lsof_runs(),
        1,
        "a failed lsof must not run again on the next poll"
    );

    adapter
        .state
        .poll_sessions(RECENT, NOW_MS + LOCK_PROBE_RETRY_MS)
        .unwrap();
    assert_eq!(lsof_runs(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn failed_process_lookup_keeps_the_owner_and_backs_off() {
    let home = AntigravityHome::new();
    let lock = home.hold_lock("antigravity", "slow-ps");
    let pid = live_pid();
    home.write_db_stub("antigravity");
    let rows = json!([db_row(
        "slow-ps",
        json!({ "source": "CORTEX_TRAJECTORY_SOURCE_CLI" })
    )]);
    let runner = Arc::new(
        FakeRunner::new()
            .on_program("sqlite3", CommandOutput::ok(rows.to_string()))
            .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
            .on_program_err("ps", FakeRunner::timeout),
    );
    let (adapter, _) = home.recording_adapter_shared(Arc::clone(&runner), NOW_MS);
    let runs_of = |program: &str| {
        runner
            .runs()
            .iter()
            .filter(|s| s.program == program)
            .count()
    };

    let first = adapter.state.poll_sessions(RECENT, NOW_MS).unwrap();
    assert_eq!(find(&first, "slow-ps").pid, Some(pid));
    assert_eq!((runs_of("lsof"), runs_of("ps")), (1, 1));

    let second = adapter.state.poll_sessions(RECENT, NOW_MS + 1_000).unwrap();
    assert_eq!(find(&second, "slow-ps").pid, Some(pid));
    assert_eq!((runs_of("lsof"), runs_of("ps")), (1, 1));

    adapter
        .state
        .poll_sessions(RECENT, NOW_MS + LOCK_PROBE_RETRY_MS)
        .unwrap();
    assert_eq!((runs_of("lsof"), runs_of("ps")), (1, 2));
}

#[tokio::test]
async fn failed_db_reread_keeps_the_last_good_rows() {
    let home = AntigravityHome::new();
    let db = home.write_db_stub("antigravity");
    let rows = json!([db_row("db-only", json!({ "title": "From the DB" }))]);
    let db_busy = Arc::new(AtomicBool::new(false));
    let busy = Arc::clone(&db_busy);
    let runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok(rows.to_string()))
        .on(
            move |spec| spec.program == "sqlite3" && busy.load(Ordering::SeqCst),
            CommandOutput::failed("Error: database is locked"),
        )
        .on_program("python3", CommandOutput::failed("database is locked"));
    let (adapter, _) = home.recording_adapter(runner);

    let first = adapter.poll_sessions(&RECENT).await.unwrap();
    assert_eq!(find(&first, "db-only").title, "From the DB");

    db_busy.store(true, Ordering::SeqCst);
    fs::write(&db, b"sqlite-stub, rewritten").unwrap();
    let second = adapter.poll_sessions(&RECENT).await.unwrap();
    assert_eq!(find(&second, "db-only").title, "From the DB");
}

#[tokio::test]
async fn start_session_launches_agy_with_cwd_and_optional_prompt() {
    let home = AntigravityHome::new();
    let (adapter, launcher) = home.launching_adapter_with(
        FakeRunner::new().on_program("agy", CommandOutput::ok(NEON_MODELS)),
    );
    assert!(adapter.manifest().supports_start_session);

    let res = adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams {
                cwd: Some(home.path().display().to_string()),
                prompt: Some("Refactor parser".into()),
                model: Some("gemini-4-neon".into()),
                effort: Some("high".into()),
                ..Default::default()
            },
            &panoptes_dash_core::adapter::LaunchOptions {
                anchor_pid: Some(8765),
            },
        )
        .await
        .unwrap();
    assert!(res.ok);
    assert_eq!(res.launch.as_deref(), Some("recorded-terminal"));

    adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams {
                cwd: Some(home.path().display().to_string()),
                ..Default::default()
            },
            &panoptes_dash_core::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap();

    let launched = launcher.take();
    assert_eq!(launched.len(), 2);
    assert_eq!(launched[0].program, "agy");
    assert_eq!(
        launched[0].args,
        [
            "--model=gemini-4-neon",
            "--effort=high",
            "--prompt-interactive",
            "Refactor parser"
        ]
    );
    assert_eq!(launched[0].cwd, home.path());
    assert_eq!(launched[0].anchor_pid, Some(8765));
    assert_eq!(launched[1].program, "agy");
    assert!(launched[1].args.is_empty());
    assert_eq!(launched[1].anchor_pid, None);
}

#[tokio::test]
async fn start_session_refuses_nonexistent_directory() {
    let home = AntigravityHome::new();
    let (adapter, launcher) = home.launching_adapter();
    let missing = home.path().join("no-such-workspace");

    let err = adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams {
                cwd: Some(missing.display().to_string()),
                ..Default::default()
            },
            &panoptes_dash_core::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        AdapterError::StartSession(panoptes_dash_core::error::StartSessionError::InvalidCwd(_))
    ));
    assert!(launcher.take().is_empty());
}

/// A closed `agy` conversation in `antigravity-cli` whose summary DB row names `workspace`.
fn closed_cli_conversation(home: &AntigravityHome, id: &str, workspace: &Path) -> FakeRunner {
    home.write_db_stub("antigravity-cli");
    let transcript = home.write_transcript(
        "antigravity-cli",
        id,
        &[json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "created_at": "2026-12-10T06:28:00Z",
            "content": "<USER_REQUEST>\nRefactor the parser\n</USER_REQUEST>"
        })],
    );
    set_mtime_ms(&transcript, NOW_MS - 30_000);
    let rows = json!([db_row(
        id,
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "app_data_dir": "antigravity-cli",
            "workspace_uris": format!("[\"file://{}\"]", workspace.display()),
        })
    )]);
    FakeRunner::new().on_program("sqlite3", CommandOutput::ok(rows.to_string()))
}

#[tokio::test]
async fn closed_cli_conversation_is_resumed_with_agy_in_its_workspace() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "resume-me", &workspace);
    let (adapter, launcher) = home.launching_adapter_with(runner);
    assert!(adapter.manifest().supports_resume_session);

    let mut registry = AdapterRegistry::new();
    registry.register(Arc::new(adapter));
    let mut engine = DashboardEngine::new(registry, RECENT, Duration::from_secs(1));
    let state = engine.tick_once().await;
    let session = find(&state.sessions, "resume-me");
    assert_eq!(session.status, SessionStatus::Close);
    assert_eq!(session.agent_display_name, "Antigravity CLI");

    let endpoint = panoptes_dash_protocol::SessionEndpoint {
        agent_id: AGENT_ID.into(),
        session_id: "resume-me".into(),
    };
    let res = engine
        .conversation_service()
        .resume_session(&endpoint, &ReopenOptions::default(), None)
        .await
        .unwrap();

    assert!(res.ok);
    assert_eq!(res.launch.as_deref(), Some("recorded-terminal"));
    let launched = launcher.take();
    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].program, "agy");
    assert_eq!(launched[0].args, ["--conversation=resume-me"]);
    assert_eq!(launched[0].cwd, workspace);
}

#[cfg(unix)]
#[rstest]
#[case::last_model(
    None,
    None,
    "gemini-4-neon-high\tNeon (High)\n",
    Some("gemini-4-neon-high")
)]
#[case::effort_alone_is_ignored(
    None,
    Some("low"),
    "gemini-4-neon-high\tNeon (High)\n",
    Some("gemini-4-neon-high")
)]
#[case::withdrawn(None, None, "other\tOther\n", None)]
#[case::explicit(
    Some("other"),
    None,
    "gemini-4-neon-high\tNeon (High)\n",
    Some("other")
)]
#[tokio::test]
async fn a_conversation_is_reopened_on_the_model_it_last_ran_on(
    #[case] model: Option<&str>,
    #[case] effort: Option<&str>,
    #[case] listed: &str,
    #[case] expected: Option<&str>,
    #[values(false, true)] restart: bool,
) {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "keep", &workspace)
        .on_program("agy", CommandOutput::ok(listed));
    let reopen = ModelChoice::new(model, effort).into();
    let options = LaunchOptions::default();
    let on_last_model = |session: &SessionSnapshot| SessionSnapshot {
        usage: Some(panoptes_dash_protocol::SessionUsage {
            model: Some("gemini-4-neon-high".into()),
            ..Default::default()
        }),
        ..session.clone()
    };
    let launched = if restart {
        let live = LiveConversation::open(&home, "keep", runner).await;
        let lock = live.lock;
        live.terminator.on_stop(move || drop(lock));
        let session = on_last_model(&live.session);
        let restarted = live.adapter.restart_session(&session, &reopen, &options);
        restarted.await.unwrap();
        live.launcher.take()
    } else {
        let (adapter, launcher) = home.launching_adapter_with(runner);
        let session = on_last_model(find(&adapter.poll_sessions(&RECENT).await.unwrap(), "keep"));
        let resumed = adapter.resume_session(&session, &reopen, &options);
        resumed.await.unwrap();
        launcher.take()
    };

    let mut args = vec!["--conversation=keep".to_string()];
    args.extend(expected.map(|model| format!("--model={model}")));
    assert_eq!(launched[0].args, args);
}

#[cfg(unix)]
#[tokio::test]
async fn conversation_reopened_since_the_last_poll_is_not_resumed_twice() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "reopened", &workspace);
    let (adapter, launcher) = home.launching_adapter_with(runner);
    let session = find(&adapter.poll_sessions(&RECENT).await.unwrap(), "reopened").clone();
    assert_eq!(session.status, SessionStatus::Close);

    let _lock = home.hold_lock("antigravity-cli", "reopened");
    let err = adapter
        .resume_session(
            &session,
            &ReopenOptions::default(),
            &panoptes_dash_core::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();

    assert!(matches!(
        err,
        AdapterError::ResumeSession(ResumeSessionError::StillOpen)
    ));
    assert!(launcher.take().is_empty());
}

#[tokio::test]
async fn conversation_whose_workspace_was_deleted_is_not_resumed_elsewhere() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "orphan", &workspace);
    let (adapter, launcher) = home.launching_adapter_with(runner);
    let session = find(&adapter.poll_sessions(&RECENT).await.unwrap(), "orphan").clone();
    fs::remove_dir(&workspace).unwrap();

    let err = adapter
        .resume_session(
            &session,
            &ReopenOptions::default(),
            &panoptes_dash_core::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();

    assert!(
        matches!(
            &err,
            AdapterError::ResumeSession(ResumeSessionError::NotResumable(reason))
                if reason.contains("working directory")
        ),
        "{err:?}"
    );
    assert!(launcher.take().is_empty());
}

#[tokio::test]
async fn closed_ide_conversation_is_not_resumed_with_agy() {
    let home = AntigravityHome::new();
    let transcript = home.write_transcript(
        "antigravity-ide",
        "ide-chat",
        &[json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "created_at": "2026-12-10T06:28:00Z",
            "content": "<USER_REQUEST>\nExplain the build\n</USER_REQUEST>"
        })],
    );
    set_mtime_ms(&transcript, NOW_MS - 30_000);
    let (adapter, launcher) = home.launching_adapter();
    let session = find(&adapter.poll_sessions(&RECENT).await.unwrap(), "ide-chat").clone();
    assert_eq!(session.agent_display_name, "Antigravity IDE");

    let err = adapter
        .resume_session(
            &session,
            &ReopenOptions::default(),
            &panoptes_dash_core::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();

    assert!(matches!(
        err,
        AdapterError::ResumeSession(ResumeSessionError::NotResumable(_))
    ));
    assert!(launcher.take().is_empty());
}

/// A live `agy` conversation in `antigravity-cli`, run by the test process, and the recorders of
/// the adapter that polled it.
#[cfg(unix)]
struct LiveConversation {
    adapter: AntigravityAdapter,
    session: SessionSnapshot,
    lock: HeldLock,
    launcher: RecordingLaunch,
    terminator: RecordingTerminate,
}

#[cfg(unix)]
impl LiveConversation {
    /// Takes the presence lock of conversation `id` and polls it, with the commands `runner`
    /// does not script answered as for a live `agy` process.
    async fn open(home: &AntigravityHome, id: &str, runner: FakeRunner) -> Self {
        let lock = home.hold_lock("antigravity-cli", id);
        let runner = runner
            .on_program("lsof", lsof_output(&[(live_pid(), &lock.path)]))
            .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"));
        let (adapter, launcher, terminator) = home.restarting_adapter(runner);
        let session = find(&adapter.poll_sessions(&RECENT).await.unwrap(), id).clone();
        assert_eq!(session.pid, Some(live_pid()));
        Self {
            adapter,
            session,
            lock,
            launcher,
            terminator,
        }
    }

    /// Asserts that restarting is refused without stopping or launching anything.
    async fn refusal_while_running(&self) -> RestartSessionError {
        let err = restart_refusal(&self.adapter, &self.session).await;
        assert!(self.terminator.take().is_empty(), "stopped, then: {err:?}");
        assert!(self.launcher.take().is_empty());
        err
    }
}

#[cfg(unix)]
async fn restart_refusal(
    adapter: &AntigravityAdapter,
    session: &SessionSnapshot,
) -> RestartSessionError {
    match adapter
        .restart_session(
            session,
            &ReopenOptions::default(),
            &LaunchOptions::default(),
        )
        .await
    {
        Err(AdapterError::RestartSession(err)) => err,
        other => panic!("expected a restart refusal, got {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn restart_stops_agy_once_and_reopens_the_conversation_in_its_workspace() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "restart-me", &workspace)
        .on_program("agy", CommandOutput::ok(NEON_MODELS));
    let live = LiveConversation::open(&home, "restart-me", runner).await;
    assert!(live.adapter.manifest().supports_restart_session);
    let lock = live.lock;
    live.terminator.on_stop(move || drop(lock));

    let res = live
        .adapter
        .restart_session(
            &live.session,
            &ModelChoice::new(Some("gemini-4-neon"), Some("high")).into(),
            &LaunchOptions {
                anchor_pid: Some(8765),
            },
        )
        .await
        .unwrap();

    assert!(res.ok);
    assert_eq!(res.launch.as_deref(), Some("recorded-terminal"));
    assert_eq!(live.terminator.take(), [live_pid()]);
    let launched = live.launcher.take();
    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].program, "agy");
    assert_eq!(
        launched[0].args,
        [
            "--conversation=restart-me",
            "--model=gemini-4-neon",
            "--effort=high"
        ]
    );
    assert_eq!(launched[0].cwd, workspace);
    assert_eq!(launched[0].anchor_pid, Some(8765));
}

/// Restarting must never kill a process that is not shown to be the conversation's `agy`, be it
/// before or after checking that the conversation can be reopened.
#[cfg(unix)]
#[rstest]
#[case::lsof_finds_no_owner("lsof", CommandOutput::failed(""))]
#[case::ps_finds_no_process("ps", CommandOutput::failed(""))]
#[case::another_program("ps", CommandOutput::ok("/bin/zsh -l"))]
#[tokio::test]
async fn restart_stops_no_process_that_may_not_be_agy(
    #[case] program: &'static str,
    #[case] answer: CommandOutput,
    #[values(false, true)] from_the_start: bool,
) {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "unproven", &workspace);
    let session = LiveConversation::open(&home, "unproven", runner)
        .await
        .session;

    let lock = home.hold_lock("antigravity-cli", "unproven");
    let changed = Arc::new(AtomicBool::new(from_the_start));
    let is_changed = Arc::clone(&changed);
    let runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok("[]"))
        .on_program("lsof", lsof_output(&[(live_pid(), &lock.path)]))
        .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"))
        .on(
            move |spec| spec.program == program && is_changed.load(Ordering::SeqCst),
            answer,
        );
    let (adapter, launcher, terminator) = home.restarting_adapter(runner);
    launcher.on_check(move || changed.store(true, Ordering::SeqCst));

    let err = restart_refusal(&adapter, &session).await;

    assert!(terminator.take().is_empty(), "stopped, then: {err:?}");
    assert!(launcher.take().is_empty());
}

#[cfg(unix)]
#[rstest]
#[tokio::test]
async fn restart_stops_no_process_when_its_owner_cannot_be_checked(
    #[values("lsof", "ps")] program: &'static str,
) {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "unproven", &workspace);
    let session = LiveConversation::open(&home, "unproven", runner)
        .await
        .session;

    let lock = home.hold_lock("antigravity-cli", "unproven");
    let runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(live_pid(), &lock.path)]))
        .on_program_err(program, FakeRunner::timeout);
    let (adapter, launcher, terminator) = home.restarting_adapter(runner);

    assert!(matches!(
        restart_refusal(&adapter, &session).await,
        RestartSessionError::NotRestartable(_)
    ));
    assert!(terminator.take().is_empty());
    assert!(launcher.take().is_empty());
}

/// Checking that the conversation can be reopened takes time, in which it can be closed.
#[cfg(unix)]
#[tokio::test]
async fn restart_stops_nothing_when_the_conversation_exits_during_the_checks() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "exiting", &workspace);
    let live = LiveConversation::open(&home, "exiting", runner).await;
    let lock = live.lock;
    live.launcher.on_check(move || drop(lock));

    live.adapter
        .restart_session(
            &live.session,
            &ReopenOptions::default(),
            &LaunchOptions::default(),
        )
        .await
        .unwrap();

    assert!(live.terminator.take().is_empty());
    assert_eq!(live.launcher.take().len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn restart_of_a_conversation_that_exited_since_the_last_poll_stops_nothing() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "exited", &workspace);
    let live = LiveConversation::open(&home, "exited", runner).await;
    drop(live.lock);

    live.adapter
        .restart_session(
            &live.session,
            &ReopenOptions::default(),
            &LaunchOptions::default(),
        )
        .await
        .unwrap();

    assert!(live.terminator.take().is_empty());
    assert_eq!(live.launcher.take().len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn restart_leaves_a_conversation_that_is_not_on_disk_running() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "fresh", &workspace);
    fs::remove_dir_all(home.app_dir("antigravity-cli").join("brain")).unwrap();
    let live = LiveConversation::open(&home, "fresh", runner).await;

    assert_eq!(
        live.refusal_while_running().await,
        RestartSessionError::NotRestartable("the conversation is no longer on disk".into())
    );
}

#[cfg(unix)]
#[tokio::test]
async fn restart_leaves_a_conversation_whose_workspace_was_deleted_running() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "orphan", &workspace);
    let live = LiveConversation::open(&home, "orphan", runner).await;
    fs::remove_dir(&workspace).unwrap();

    let err = live.refusal_while_running().await;

    assert!(
        matches!(&err, RestartSessionError::NotRestartable(reason)
            if reason.contains("working directory")),
        "{err:?}"
    );
}

#[cfg(unix)]
#[rstest]
#[case::subagent("parent_session_id", "parent-1", "subagent conversations")]
#[case::listed_as_an_ide_conversation("surface", "ide", "Antigravity IDE")]
#[tokio::test]
async fn restart_leaves_a_conversation_agy_cannot_reopen_running(
    #[case] key: &str,
    #[case] value: &str,
    #[case] expected: &str,
) {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "kind", &workspace);
    let mut live = LiveConversation::open(&home, "kind", runner).await;
    live.session.metadata.insert(key.into(), json!(value));

    let err = live.refusal_while_running().await;

    assert!(
        matches!(&err, RestartSessionError::NotRestartable(reason) if reason.contains(expected)),
        "{err:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn restart_never_stops_the_ide_hub() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "in-the-hub", &workspace);
    let live = LiveConversation::open(&home, "in-the-hub", runner).await;
    home.write_hub_daemon("antigravity-cli", 61697, live_pid(), "1.2.3");

    let err = live.refusal_while_running().await;

    assert!(
        matches!(&err, RestartSessionError::NotRestartable(reason)
            if reason.contains("Antigravity IDE")),
        "{err:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn restart_never_stops_a_conversation_waiting_for_input() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "waiting", &workspace);
    let live = LiveConversation::open(&home, "waiting", runner).await;
    assert_ne!(live.session.status, SessionStatus::WaitingForInput);
    home.write_transcript(
        "antigravity-cli",
        "waiting",
        &[json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{ "name": "exit_plan_mode", "args": {} }]
        })],
    );

    assert_eq!(
        live.refusal_while_running().await,
        RestartSessionError::WaitingForInput {
            detail: "plan approval".into()
        }
    );
}

#[cfg(unix)]
#[tokio::test]
async fn restart_leaves_a_conversation_with_no_terminal_to_reopen_it_in_running() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "no-terminal", &workspace);
    let live = LiveConversation::open(&home, "no-terminal", runner).await;
    live.launcher
        .refuse(StartSessionError::Launch("no supported terminal".into()));

    assert_eq!(
        live.refusal_while_running().await,
        RestartSessionError::Launch("no supported terminal".into())
    );
}

/// Stopping `agy` would not close the conversation, so it is not stopped for nothing.
#[cfg(unix)]
#[tokio::test]
async fn restart_leaves_a_conversation_another_process_also_has_open_running() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let polled = closed_cli_conversation(&home, "shared", &workspace);
    let session = LiveConversation::open(&home, "shared", polled)
        .await
        .session;

    let cli_lock = home.hold_lock("antigravity-cli", "shared");
    let other_lock = home.hold_lock("antigravity-ide", "shared");
    let runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok("[]"))
        .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"))
        .on_program(
            "lsof",
            lsof_output(&[
                (live_pid(), &cli_lock.path),
                (OTHER_LIVE_PID, &other_lock.path),
            ]),
        );
    let (adapter, launcher, terminator) = home.restarting_adapter(runner);

    assert_eq!(
        restart_refusal(&adapter, &session).await,
        ResumeSessionError::StillOpen.into()
    );
    assert!(terminator.take().is_empty());
    assert!(launcher.take().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn restart_does_not_launch_a_conversation_reopened_while_it_was_stopping() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "reopened", &workspace);
    // Its presence lock stays held after the process was stopped.
    let live = LiveConversation::open(&home, "reopened", runner).await;

    assert_eq!(
        restart_refusal(&live.adapter, &live.session).await,
        ResumeSessionError::StillOpen.into()
    );
    assert_eq!(live.terminator.take(), [live_pid()]);
    assert!(live.launcher.take().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn live_cli_subagent_is_active_reads_transcript_and_refuses_send_and_resume() {
    let home = AntigravityHome::new();
    let parent_lock = home.hold_lock("antigravity-cli", "parent-cli");
    let pid_parent = live_pid();
    home.write_db_stub("antigravity-cli");

    let db_rows = json!([
        db_row(
            "parent-cli",
            json!({
                "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
                "app_data_dir": "antigravity-cli",
                "status": "CASCADE_RUN_STATUS_RUNNING",
                "title": "Parent CLI task"
            })
        ),
        db_row(
            "child-sub",
            json!({
                "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
                "app_data_dir": "antigravity-cli",
                "status": "CASCADE_RUN_STATUS_RUNNING",
                "parent_conversation_id": "parent-cli",
                "agent_name": "researcher",
                "title": "Subagent worker"
            })
        )
    ]);

    home.write_transcript(
        "antigravity-cli",
        "parent-cli",
        &[json!({
            "step_index": 0,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "model": "claude-opus-4-6",
            "input_tokens": 100_000,
            "output_tokens": 10_000
        })],
    );
    home.write_transcript(
        "antigravity-cli",
        "child-sub",
        &[json!({
            "step_index": 0,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "RUNNING",
            "model": "claude-haiku-4-5-20251001",
            "input_tokens": 200_000,
            "output_tokens": 20_000
        })],
    );

    let runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok(db_rows.to_string()))
        .on_program("lsof", lsof_output(&[(pid_parent, &parent_lock.path)]))
        .on_prefix(
            &["ps", "-o", "args=", "-p", &pid_parent.to_string()],
            CommandOutput::ok("/Users/dev/.gemini/bin/agy --project repo"),
        );

    let (adapter, delivered) = home.recording_adapter(runner);
    // Live-only mode (`recent_hours: 0`) must still show the active child and read its transcript.
    let sessions = adapter
        .poll_sessions(&PollContext { recent_hours: 0 })
        .await
        .unwrap();

    let parent = find(&sessions, "parent-cli");
    assert_eq!(parent.status, SessionStatus::Working);
    assert_eq!(parent.pid, Some(pid_parent));
    assert_eq!(parent.metadata.get("subagent_count"), Some(&json!(1)));
    // Parent usage must NOT double-count child tokens.
    let parent_usage = parent.usage.as_ref().unwrap();
    assert_eq!(parent_usage.input_tokens, 100_000);
    assert_eq!(parent_usage.output_tokens, 10_000);
    assert!((parent_usage.cost_usd.unwrap() - 0.75).abs() < 1e-9);

    let child = find(&sessions, "child-sub");
    assert_eq!(child.status, SessionStatus::Working);
    assert_eq!(child.status_detail, None);
    assert_eq!(child.pid, None);
    let child_usage = child.usage.as_ref().unwrap();
    assert_eq!(
        child_usage.model.as_deref(),
        Some("claude-haiku-4-5-20251001")
    );
    assert_eq!(child_usage.input_tokens, 200_000);
    assert_eq!(child_usage.output_tokens, 20_000);
    // Haiku 4.5: 0.2M * $1 + 0.02M * $5 = $0.30.
    assert!((child_usage.cost_usd.unwrap() - 0.30).abs() < 1e-9);

    // Sending to a live subagent without its own CLI lock must be refused.
    let msg = sanitize_message("ping").unwrap();
    let send_err = adapter.send_message(child, &msg, None).await.unwrap_err();
    assert!(
        matches!(send_err, AdapterError::Send(SendError::Closed)),
        "{send_err:?}"
    );
    assert!(delivered.take().is_empty());

    // Resuming a live subagent without its own CLI lock must also be refused.
    let resume_err = adapter
        .resume_session(
            child,
            &ReopenOptions::default(),
            &panoptes_dash_core::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            resume_err,
            AdapterError::ResumeSession(ResumeSessionError::StillOpen)
        ),
        "{resume_err:?}"
    );
}

#[rstest]
#[case::unknown(Some("gemini-4-neon"), "bogus")]
#[case::contradicts_the_slug(Some("gemini-4-neon-high"), "low")]
#[case::no_model(None, "low")]
#[tokio::test]
async fn start_refuses_an_effort_agy_would_reject(
    #[case] model: Option<&str>,
    #[case] effort: &str,
) {
    let home = AntigravityHome::new();
    let (adapter, launcher) = home.launching_adapter();
    let params = panoptes_dash_protocol::StartSessionParams {
        cwd: Some(home.path().display().to_string()),
        model: model.map(str::to_string),
        effort: Some(effort.into()),
        ..Default::default()
    };
    let refused = adapter
        .start_session(&params, &LaunchOptions::default())
        .await;
    assert!(
        matches!(
            refused,
            Err(AdapterError::StartSession(
                StartSessionError::InvalidEffort(_)
            ))
        ),
        "{refused:?}"
    );
    assert!(launcher.take().is_empty());
}

#[tokio::test]
async fn set_model_types_one_slug_or_refuses_the_effort() {
    let home = AntigravityHome::new();
    let id = "10000000-0000-4000-8000-000000000046";
    let session = session_snapshot(id, Some(live_pid()));
    let lock = home.hold_lock("antigravity-cli", id);
    let runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(live_pid(), &lock.path)]))
        .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"))
        .on_program("agy", CommandOutput::ok(NEON_MODELS));
    let (adapter, delivery) = home.recording_adapter(runner);

    for (model, effort) in [("gemini-4-neon", "bogus"), ("gemini-4-neon-high", "low")] {
        let refused = adapter.set_model(&session, model, Some(effort)).await;
        assert!(
            matches!(
                refused,
                Err(AdapterError::SetModel(SetModelError::InvalidEffort(_)))
            ),
            "{refused:?}"
        );
    }
    assert!(delivery.take().is_empty());

    adapter
        .set_model(&session, "gemini-4-neon", Some("low"))
        .await
        .unwrap();
    let typed = delivery.take();
    assert_eq!(typed.len(), 1);
    assert!(
        format!("{typed:?}").contains("/model gemini-4-neon-low"),
        "{typed:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_restart_refused_for_its_effort_leaves_agy_running() {
    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "keep-me", &workspace);
    let live = LiveConversation::open(&home, "keep-me", runner).await;

    let refused = live
        .adapter
        .restart_session(
            &live.session,
            &ModelChoice::new(Some("gemini-4-neon-high"), Some("low")).into(),
            &LaunchOptions::default(),
        )
        .await;

    assert!(
        matches!(
            refused,
            Err(AdapterError::RestartSession(
                RestartSessionError::InvalidEffort(_)
            ))
        ),
        "{refused:?}"
    );
    assert!(live.terminator.take().is_empty());
    assert!(live.launcher.take().is_empty());
}

#[tokio::test]
async fn list_models_parses_agy_models_output() {
    let home = AntigravityHome::new();
    let runner = FakeRunner::new().on_prefix(
        &["agy", "models"],
        CommandOutput::ok(
            "Fetching available models...\n\
             gemini-4-neon-high\tGemini Neon (High)\n\
             claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\n",
        ),
    );
    let (adapter, _) = home.launching_adapter_with(runner);
    let models = adapter.list_models().await.unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "gemini-4-neon");
    assert_eq!(models[0].display_name.as_deref(), Some("Gemini Neon"));
    assert_eq!(models[0].effort_levels, ["high"]);
    assert_eq!(models[1].id, "claude-opus-5-5");
}

#[test]
fn resolves_waiting_steps_plan_approval_and_modern_working_statuses() {
    // DB has_waiting_steps with a pending tool call -> WaitingForInput("confirm <tool>").
    let db_waiting = DbSummaryRow {
        status: "CASCADE_RUN_STATUS_RUNNING".to_string(),
        has_waiting_steps: true,
        ..Default::default()
    };
    let mut tr_cmd = TranscriptMetadata::default();
    tr_cmd.apply_step(
        TranscriptStep::parse(
            &json!({
                "step_index": 5,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{ "name": "run_command", "args": {} }]
            })
            .to_string(),
        )
        .unwrap(),
    );
    let status_pair = |db: Option<&DbSummaryRow>, tr: Option<&TranscriptMetadata>| {
        let r = resolve_live_status(db, tr, NOW_MS);
        (r.status, r.detail)
    };
    assert_eq!(
        status_pair(Some(&db_waiting), Some(&tr_cmd)),
        (
            SessionStatus::WaitingForInput,
            Some("confirm run_command".to_string())
        )
    );
    assert_eq!(
        status_pair(Some(&db_waiting), None),
        (
            SessionStatus::WaitingForInput,
            Some("tool confirmation".to_string())
        )
    );

    // Killed DB row with stale has_waiting_steps is not WaitingForInput.
    let db_killed = DbSummaryRow {
        status: "CASCADE_RUN_STATUS_RUNNING".to_string(),
        has_waiting_steps: true,
        killed: true,
        ..Default::default()
    };
    assert_eq!(
        status_pair(Some(&db_killed), None),
        (SessionStatus::Idle, None)
    );

    // Modern run_command (PLANNER_RESPONSE with pending tool call) while DB is running -> Working("shell command").
    let db_running = DbSummaryRow {
        status: "CASCADE_RUN_STATUS_RUNNING".to_string(),
        not_fully_idle: true,
        ..Default::default()
    };
    assert_eq!(
        status_pair(Some(&db_running), Some(&tr_cmd)),
        (SessionStatus::Working, Some("shell command".to_string()))
    );

    // exit_plan_mode waiting -> WaitingForInput("plan approval"), then clears on GENERIC result.
    let mut tr_plan = TranscriptMetadata::default();
    tr_plan.apply_step(
        TranscriptStep::parse(
            &json!({
                "step_index": 10,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{ "name": "exit_plan_mode", "args": {} }]
            })
            .to_string(),
        )
        .unwrap(),
    );
    let db_idle = DbSummaryRow {
        status: "CASCADE_RUN_STATUS_IDLE".to_string(),
        ..Default::default()
    };
    assert_eq!(
        status_pair(Some(&db_idle), Some(&tr_plan)),
        (
            SessionStatus::WaitingForInput,
            Some("plan approval".to_string())
        )
    );
    tr_plan.apply_step(
        TranscriptStep::parse(
            &json!({
                "step_index": 11,
                "type": "GENERIC",
                "status": "DONE"
            })
            .to_string(),
        )
        .unwrap(),
    );
    assert_eq!(
        status_pair(Some(&db_running), Some(&tr_plan)),
        (SessionStatus::Working, None)
    );
}

#[test]
fn mid_turn_transcript_ahead_of_stale_idle_db_is_working_but_aborted_turn_is_idle() {
    let status_pair = |db: Option<&DbSummaryRow>, tr: Option<&TranscriptMetadata>| {
        let r = resolve_live_status(db, tr, NOW_MS);
        (r.status, r.detail)
    };
    let mut tr = TranscriptMetadata::default();
    tr.apply_step(
        TranscriptStep::parse(
            &json!({
                "step_index": 5,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-10T06:30:05Z",
                "tool_calls": [{ "name": "run_command", "args": {} }]
            })
            .to_string(),
        )
        .unwrap(),
    );

    // No DB row yet -> Working("shell command").
    assert_eq!(
        status_pair(None, Some(&tr)),
        (SessionStatus::Working, Some("shell command".to_string()))
    );

    // Stale IDLE DB row (step_count=5, older timestamp) -> transcript step_index 5 >= 5 -> Working.
    let stale_db = DbSummaryRow {
        status: "CASCADE_RUN_STATUS_IDLE".to_string(),
        step_count: 5,
        last_modified_time: "2026-12-10 06:30:00+00:00".to_string(),
        ..Default::default()
    };
    assert_eq!(
        status_pair(Some(&stale_db), Some(&tr)),
        (SessionStatus::Working, Some("shell command".to_string()))
    );

    // Up-to-date IDLE DB row (step_count=6, newer timestamp) -> aborted turn is Idle.
    let current_db = DbSummaryRow {
        status: "CASCADE_RUN_STATUS_IDLE".to_string(),
        step_count: 6,
        last_modified_time: "2026-12-10 06:30:10+00:00".to_string(),
        ..Default::default()
    };
    assert_eq!(
        status_pair(Some(&current_db), Some(&tr)),
        (SessionStatus::Idle, None)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn ask_question_lifecycle_transitions_from_waiting_to_working_to_idle_and_allows_send() {
    let home = AntigravityHome::new();
    let lock = home.hold_lock("antigravity-cli", "cli-q");
    let pid = live_pid();
    home.write_db_stub("antigravity-cli");

    let running_rows = json!([db_row(
        "cli-q",
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "app_data_dir": "antigravity-cli",
            "status": "CASCADE_RUN_STATUS_RUNNING",
            "not_fully_idle": 1,
            "has_waiting_steps": 1
        })
    )]);
    let idle_rows = json!([db_row(
        "cli-q",
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "app_data_dir": "antigravity-cli",
            "status": "CASCADE_RUN_STATUS_IDLE",
            "not_fully_idle": 0,
            "has_waiting_steps": 0,
            "step_count": 4,
            "last_modified_time": "2026-12-10 06:30:10+00:00"
        })
    )]);

    // Phase 1: model calls ask_question -> WaitingForInput("question prompt"), send refused.
    home.write_transcript(
        "antigravity-cli",
        "cli-q",
        &[
            json!({ "step_index": 0, "type": "USER_INPUT", "status": "DONE", "content": "Help" }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{ "name": "ask_question", "args": {} }]
            }),
        ],
    );
    let make_adapter = |rows: &serde_json::Value| {
        let runner = FakeRunner::new()
            .on_program("sqlite3", CommandOutput::ok(rows.to_string()))
            .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
            .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"));
        home.recording_adapter(runner)
    };
    let (adapter1, _) = make_adapter(&running_rows);
    let sessions = adapter1.poll_sessions(&RECENT).await.unwrap();
    let s1 = find(&sessions, "cli-q");
    assert_eq!(s1.status, SessionStatus::WaitingForInput);
    assert_eq!(s1.status_detail.as_deref(), Some("question prompt"));

    let msg = sanitize_message("follow up").unwrap();
    assert!(matches!(
        adapter1.send_message(s1, &msg, None).await,
        Err(AdapterError::Send(SendError::WaitingForInput { .. }))
    ));

    // Phase 2: user answers ask_question -> GENERIC tool result written, DB still RUNNING -> Working.
    let working_rows = json!([db_row(
        "cli-q",
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "app_data_dir": "antigravity-cli",
            "status": "CASCADE_RUN_STATUS_RUNNING",
            "not_fully_idle": 1,
            "has_waiting_steps": 0
        })
    )]);
    home.write_transcript(
        "antigravity-cli",
        "cli-q",
        &[
            json!({ "step_index": 0, "type": "USER_INPUT", "status": "DONE", "content": "Help" }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{ "name": "ask_question", "args": {} }]
            }),
            json!({ "step_index": 2, "type": "GENERIC", "status": "DONE", "content": "Option A" }),
        ],
    );
    let (adapter2, _) = make_adapter(&working_rows);
    let sessions = adapter2.poll_sessions(&RECENT).await.unwrap();
    let s2 = find(&sessions, "cli-q");
    assert_eq!(s2.status, SessionStatus::Working);

    // Phase 3: model finishes with final reply and DB goes IDLE -> Idle, send succeeds.
    home.write_transcript(
        "antigravity-cli",
        "cli-q",
        &[
            json!({ "step_index": 0, "type": "USER_INPUT", "status": "DONE", "content": "Help" }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{ "name": "ask_question", "args": {} }]
            }),
            json!({ "step_index": 2, "type": "GENERIC", "status": "DONE", "content": "Option A" }),
            json!({ "step_index": 3, "type": "PLANNER_RESPONSE", "status": "DONE", "content": "Done." }),
        ],
    );
    let (adapter3, delivered) = make_adapter(&idle_rows);
    let sessions = adapter3.poll_sessions(&RECENT).await.unwrap();
    let s3 = find(&sessions, "cli-q");
    assert_eq!(s3.status, SessionStatus::Idle);
    assert_eq!(s3.status_detail, None);

    let sent = adapter3.send_message(s3, &msg, None).await.unwrap();
    assert!(sent.ok);
    assert_eq!(delivered.take().len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn send_refuses_db_has_waiting_steps_and_exit_plan_mode_and_hub_keeps_waiting_live() {
    let home = AntigravityHome::new();
    let lock = home.hold_lock("antigravity-cli", "cli-wait");
    let pid = live_pid();
    let hub_pid = 1;
    home.write_hub_daemon("antigravity", 61697, hub_pid, "1.2.3");
    home.write_db_stub("antigravity");
    home.write_db_stub("antigravity-cli");

    let cli_rows = json!([db_row(
        "cli-wait",
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "app_data_dir": "antigravity-cli",
            "status": "CASCADE_RUN_STATUS_RUNNING",
            "has_waiting_steps": 1
        })
    )]);
    let ide_rows = json!([db_row(
        "ide-wait",
        json!({
            "source": "",
            "app_data_dir": "antigravity",
            "status": "CASCADE_RUN_STATUS_IDLE",
            "not_fully_idle": 0,
            "has_waiting_steps": 1
        })
    )]);
    home.write_transcript(
        "antigravity-cli",
        "cli-wait",
        &[json!({
            "step_index": 0,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{ "name": "run_command", "args": {} }]
        })],
    );

    let runner = FakeRunner::new()
        .on(
            |spec| {
                spec.program == "sqlite3" && spec.args.iter().any(|a| a.contains("antigravity-cli"))
            },
            CommandOutput::ok(cli_rows.to_string()),
        )
        .on(
            |spec| {
                spec.program == "sqlite3"
                    && !spec.args.iter().any(|a| a.contains("antigravity-cli"))
            },
            CommandOutput::ok(ide_rows.to_string()),
        )
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"));
    let (adapter, delivered) = home.recording_adapter(runner);

    let sessions = adapter
        .poll_sessions(&PollContext { recent_hours: 0 })
        .await
        .unwrap();
    let cli = find(&sessions, "cli-wait");
    assert_eq!(cli.status, SessionStatus::WaitingForInput);
    assert_eq!(cli.status_detail.as_deref(), Some("confirm run_command"));

    let ide = find(&sessions, "ide-wait");
    assert_eq!(ide.status, SessionStatus::WaitingForInput);
    assert_eq!(ide.status_detail.as_deref(), Some("tool confirmation"));

    let msg = sanitize_message("continue").unwrap();
    assert!(matches!(
        adapter.send_message(cli, &msg, None).await,
        Err(AdapterError::Send(SendError::WaitingForInput { .. }))
    ));
    assert!(delivered.take().is_empty());

    // Also refuse send when transcript is awaiting exit_plan_mode even if DB has_waiting_steps=0.
    home.write_transcript(
        "antigravity-cli",
        "cli-wait",
        &[json!({
            "step_index": 0,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{ "name": "exit_plan_mode", "args": {} }]
        })],
    );
    let idle_cli_rows = json!([db_row(
        "cli-wait",
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "app_data_dir": "antigravity-cli",
            "status": "CASCADE_RUN_STATUS_IDLE",
            "has_waiting_steps": 0
        })
    )]);
    let plan_runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok(idle_cli_rows.to_string()))
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"));
    let (plan_adapter, plan_delivered) = home.recording_adapter(plan_runner);
    assert!(matches!(
        plan_adapter.send_message(cli, &msg, None).await,
        Err(AdapterError::Send(SendError::WaitingForInput { detail }))
            if detail == "plan approval"
    ));
    assert!(plan_delivered.take().is_empty());
}

#[tokio::test]
async fn plain_text_question_shows_waiting_for_input_and_allows_sending_answer() {
    let home = AntigravityHome::new();
    let id = "10000000-0000-4000-8000-000000000044";
    let pid = std::process::id();
    let lock = home.hold_lock("antigravity-cli", id);
    home.write_db_stub("antigravity-cli");
    home.write_transcript(
        "antigravity-cli",
        id,
        &[
            json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "status": "DONE",
                "content": "<USER_REQUEST>Set up auth</USER_REQUEST>"
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "content": "Should I use OAuth2 or API keys?"
            }),
        ],
    );
    let rows = json!([db_row(
        id,
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "app_data_dir": "antigravity-cli",
            "status": "CASCADE_RUN_STATUS_IDLE",
            "not_fully_idle": 0,
            "has_waiting_steps": 0,
            "step_count": 2
        })
    )]);
    let runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok(rows.to_string()))
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"));
    let (adapter, delivered) = home.recording_adapter(runner);

    let sessions = adapter
        .poll_sessions(&PollContext { recent_hours: 24 })
        .await
        .unwrap();
    let s = find(&sessions, id);
    assert_eq!(s.status, SessionStatus::WaitingForInput);
    assert_eq!(s.status_detail, None);
    assert_eq!(
        s.pending_question.as_deref(),
        Some("Should I use OAuth2 or API keys?")
    );

    // Unlike a blocking confirmation widget, a plain-text question at the normal prompt can be
    // answered directly via `send_message`.
    let msg = sanitize_message("Use OAuth2").unwrap();
    let res = adapter.send_message(s, &msg, None).await.unwrap();
    assert!(res.ok);
    assert_eq!(delivered.take().len(), 1);
}

#[tokio::test]
async fn a_session_that_ends_while_its_message_waits_for_its_turn_is_refused() {
    let home = AntigravityHome::new();
    let id = "10000000-0000-4000-8000-000000000045";
    let session = session_snapshot(id, Some(live_pid()));
    let msg = sanitize_message("hello").unwrap();
    let lock = home.hold_lock("antigravity-cli", id);
    let runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(live_pid(), &lock.path)]))
        .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"));
    let (adapter, delivery) = home.recording_adapter(runner);
    adapter.send_message(&session, &msg, None).await.unwrap();
    assert_eq!(delivery.take().len(), 1);

    // The session releases its presence lock when it ends.
    delivery.on_wait(move || drop(lock));
    let sent = adapter.send_message(&session, &msg, None).await;
    assert!(
        matches!(sent, Err(AdapterError::Send(SendError::Closed))),
        "{sent:?}"
    );

    let lock = home.hold_lock("antigravity-cli", id);
    delivery.on_wait(move || drop(lock));
    let switched = adapter.set_model(&session, "gemini-3-pro", None).await;
    assert!(
        matches!(switched, Err(AdapterError::SetModel(SetModelError::Closed))),
        "{switched:?}"
    );
    assert!(delivery.take().is_empty(), "nothing may be typed");
}

const NEON_MODELS: &str = "gemini-4-neon-low\tNeon (Low)\ngemini-4-neon-high\tNeon (High)\n";

/// `agy models` output with one model at low and high, and one without levels.
const LEVELED_MODELS: &str = "claude-opus-5-5-low\tClaude Opus 5.5 (Low)\n\
    claude-opus-5-5-high\tClaude Opus 5.5 (High)\n\
    plain\tPlain\n";

#[cfg(unix)]
#[rstest]
#[case::level_it_lacks("claude-opus-5-5", "max", LEVELED_MODELS, false)]
#[case::slug_it_lacks("claude-opus-5-5-max", "max", LEVELED_MODELS, false)]
#[case::no_levels_at_all("plain", "high", LEVELED_MODELS, false)]
#[case::listed("claude-opus-5-5", "high", LEVELED_MODELS, true)]
#[case::listed_slug("claude-opus-5-5-high", "high", LEVELED_MODELS, true)]
#[case::custom_model("my-own", "max", LEVELED_MODELS, true)]
#[case::no_list("claude-opus-5-5", "max", "", true)]
#[tokio::test]
async fn a_level_the_model_lacks_is_refused_before_anything_happens(
    #[case] model: &str,
    #[case] effort: &str,
    #[case] listed: &str,
    #[case] accepted: bool,
) {
    let choice = ModelChoice::new(Some(model), Some(effort));
    let reopen = choice.clone().into();
    let options = LaunchOptions::default();

    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "keep-me", &workspace)
        .on_program("agy", CommandOutput::ok(listed));
    let (adapter, launcher) = home.launching_adapter_with(runner);
    let closed = find(&adapter.poll_sessions(&RECENT).await.unwrap(), "keep-me").clone();
    let params = panoptes_dash_protocol::StartSessionParams {
        cwd: Some(workspace.display().to_string()),
        model: choice.model.clone(),
        effort: choice.effort.clone(),
        ..Default::default()
    };
    let started = adapter.start_session(&params, &options).await;
    let resumed = adapter.resume_session(&closed, &reopen, &options).await;
    if accepted {
        started.unwrap();
        resumed.unwrap();
    } else {
        assert!(
            matches!(
                started,
                Err(AdapterError::StartSession(
                    StartSessionError::InvalidEffort(_)
                ))
            ),
            "{started:?}"
        );
        assert!(
            matches!(
                resumed,
                Err(AdapterError::ResumeSession(
                    ResumeSessionError::InvalidEffort(_)
                ))
            ),
            "{resumed:?}"
        );
    }
    assert_eq!(launcher.take().len(), if accepted { 2 } else { 0 });

    let home = AntigravityHome::new();
    let workspace = home.app_dir("workspace");
    let runner = closed_cli_conversation(&home, "keep-me", &workspace)
        .on_program("agy", CommandOutput::ok(listed));
    let live = LiveConversation::open(&home, "keep-me", runner).await;
    let lock = live.lock;
    live.terminator.on_stop(move || drop(lock));
    let restarted = live
        .adapter
        .restart_session(&live.session, &reopen, &options)
        .await;
    if accepted {
        restarted.unwrap();
    } else {
        assert!(
            matches!(
                restarted,
                Err(AdapterError::RestartSession(
                    RestartSessionError::InvalidEffort(_)
                ))
            ),
            "{restarted:?}"
        );
    }
    assert_eq!(live.terminator.take().is_empty(), !accepted);
    assert_eq!(live.launcher.take().is_empty(), !accepted);
}

#[tokio::test]
async fn a_level_the_model_lacks_is_never_typed() {
    let home = AntigravityHome::new();
    let id = "10000000-0000-4000-8000-000000000047";
    let session = session_snapshot(id, Some(live_pid()));
    let lock = home.hold_lock("antigravity-cli", id);
    let runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(live_pid(), &lock.path)]))
        .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"))
        .on_program("agy", CommandOutput::ok(LEVELED_MODELS));
    let (adapter, delivery) = home.recording_adapter(runner);
    let refused = adapter
        .set_model(&session, "claude-opus-5-5", Some("max"))
        .await;
    assert!(
        matches!(
            refused,
            Err(AdapterError::SetModel(SetModelError::InvalidEffort(_)))
        ),
        "{refused:?}"
    );
    assert!(delivery.take().is_empty());
}

#[test]
fn resolve_live_status_waiting_on_background_command_edge_cases() {
    use panoptes_dash_protocol::WaitingKind;

    let db_running = DbSummaryRow {
        status: "CASCADE_RUN_STATUS_RUNNING".to_string(),
        not_fully_idle: true,
        ..Default::default()
    };
    let db_idle = DbSummaryRow {
        status: "CASCADE_RUN_STATUS_IDLE".to_string(),
        ..Default::default()
    };

    let mut tr = TranscriptMetadata::default();
    for step in [
        json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{ "name": "run_command", "args": {} }]
        }),
        json!({
            "step_index": 2,
            "type": "GENERIC",
            "status": "RUNNING",
            "content": "Tool is running as a background task with task id: conv/cmd-1"
        }),
        json!({
            "step_index": 3,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "content": "Listening for events."
        }),
    ] {
        tr.apply_step(TranscriptStep::parse(&step.to_string()).unwrap());
    }

    // Active DB + finished turn + running background command -> Working + Command + "shell command".
    let active = resolve_live_status(Some(&db_running), Some(&tr), NOW_MS);
    assert_eq!(active.status, SessionStatus::Working);
    assert_eq!(active.detail.as_deref(), Some("shell command"));
    assert_eq!(active.waiting_kind, Some(WaitingKind::Command));

    // Idle DB with stale unended task -> Idle (never trapped in waiting on command).
    let stale_idle = resolve_live_status(Some(&db_idle), Some(&tr), NOW_MS);
    assert_eq!(stale_idle.status, SessionStatus::Idle);
    assert_eq!(stale_idle.detail, None);
    assert_eq!(stale_idle.waiting_kind, None);

    // Real blocking prompt (has_waiting_steps) wins over a running background command.
    let db_waiting = DbSummaryRow {
        has_waiting_steps: true,
        ..db_running.clone()
    };
    let blocked = resolve_live_status(Some(&db_waiting), Some(&tr), NOW_MS);
    assert_eq!(blocked.status, SessionStatus::WaitingForInput);
    assert!(blocked.detail.is_some());
    assert_eq!(blocked.waiting_kind, None);

    // Plain-text question while a background command runs -> WaitingForInput without detail.
    let mut tr_question = TranscriptMetadata::default();
    for step in [
        json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{ "name": "run_command", "args": {} }]
        }),
        json!({
            "step_index": 2,
            "type": "GENERIC",
            "status": "RUNNING",
            "content": "Tool is running as a background task with task id: conv/cmd-2"
        }),
        json!({
            "step_index": 3,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "content": "The watcher is up. Which branch should I monitor?"
        }),
    ] {
        tr_question.apply_step(TranscriptStep::parse(&step.to_string()).unwrap());
    }
    let question = resolve_live_status(Some(&db_running), Some(&tr_question), NOW_MS);
    assert_eq!(question.status, SessionStatus::WaitingForInput);
    assert_eq!(question.detail, None);
    assert_eq!(question.waiting_kind, None);
    assert_eq!(
        question.pending_question.as_deref(),
        Some("Which branch should I monitor?")
    );

    // Once the command finishes and the agent resumes working, status is plain Working.
    tr.apply_step(
        TranscriptStep::parse(
            &json!({
                "step_index": 4,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "content": "[Message] timestamp=2027-01-01T00:00:05Z sender=conv/cmd-1 priority=HIGH content=Task id \"conv/cmd-1\" finished with result:\nexit 0"
            })
            .to_string(),
        )
        .unwrap(),
    );
    let resumed = resolve_live_status(Some(&db_running), Some(&tr), NOW_MS);
    assert_eq!(resumed.status, SessionStatus::Working);
    assert_eq!(resumed.waiting_kind, None);
}

#[test]
fn in_turn_run_command_waits_for_ten_second_threshold_and_requires_only_commands() {
    use panoptes_dash_protocol::WaitingKind;

    let db_running = DbSummaryRow {
        status: "CASCADE_RUN_STATUS_RUNNING".to_string(),
        not_fully_idle: true,
        ..Default::default()
    };
    let started_ms = 1_796_884_200_000; // 2026-12-10T06:30:00Z
    let mut tr = TranscriptMetadata::default();
    tr.apply_step(
        TranscriptStep::parse(
            &json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-10T06:30:00Z",
                "tool_calls": [{ "name": "run_command", "args": {} }]
            })
            .to_string(),
        )
        .unwrap(),
    );

    // Just below 10s: stays plain working.
    let early = resolve_live_status(Some(&db_running), Some(&tr), started_ms + 9_999);
    assert_eq!(early.status, SessionStatus::Working);
    assert_eq!(early.waiting_kind, None);

    // At 10s: shows waiting on command.
    let ready = resolve_live_status(Some(&db_running), Some(&tr), started_ms + 10_000);
    assert_eq!(ready.status, SessionStatus::Working);
    assert_eq!(ready.waiting_kind, Some(WaitingKind::Command));
    assert_eq!(ready.detail.as_deref(), Some("shell command"));

    // Mixed pending tools (`run_command` + `read_file`): stays plain working past 10s.
    let mut tr_mixed = TranscriptMetadata::default();
    tr_mixed.apply_step(
        TranscriptStep::parse(
            &json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-10T06:30:00Z",
                "tool_calls": [
                    { "name": "run_command", "args": {} },
                    { "name": "read_file", "args": {} }
                ]
            })
            .to_string(),
        )
        .unwrap(),
    );
    let mixed = resolve_live_status(Some(&db_running), Some(&tr_mixed), started_ms + 30_000);
    assert_eq!(mixed.status, SessionStatus::Working);
    assert_eq!(mixed.waiting_kind, None);
}

#[cfg(unix)]
#[tokio::test]
async fn antigravity_blocking_prompt_wins_over_running_command_in_poll_and_send() {
    use panoptes_dash_protocol::WaitingKind;

    let home = AntigravityHome::new();
    let id = "10000000-0000-4000-8000-000000000088";
    let lock = home.hold_lock("antigravity-cli", id);
    let pid = live_pid();
    home.write_db_stub("antigravity-cli");

    // Start a background command, then call ask_question while the command is still running.
    home.write_transcript(
        "antigravity-cli",
        id,
        &[
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{ "name": "run_command", "args": {} }]
            }),
            json!({
                "step_index": 2,
                "type": "GENERIC",
                "status": "RUNNING",
                "content": "Tool is running as a background task with task id: conv/bg-1"
            }),
            json!({
                "step_index": 3,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{
                    "name": "ask_question",
                    "args": { "questions": [{ "question": "\"Approve deploy?\"" }] }
                }]
            }),
        ],
    );

    let db_rows = json!([db_row(
        id,
        json!({
            "source": "CORTEX_TRAJECTORY_SOURCE_CLI",
            "app_data_dir": "antigravity-cli",
            "status": "CASCADE_RUN_STATUS_RUNNING",
            "not_fully_idle": 1,
            "has_waiting_steps": 1
        })
    )]);
    let runner = FakeRunner::new()
        .on_program("sqlite3", CommandOutput::ok(db_rows.to_string()))
        .on_program("lsof", lsof_output(&[(pid, &lock.path)]))
        .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"));
    let (adapter, delivery) = home.recording_adapter(runner);

    let sessions = adapter.poll_sessions(&RECENT).await.unwrap();
    let polled = find(&sessions, id);
    assert_eq!(polled.status, SessionStatus::WaitingForInput);
    assert_eq!(polled.status_detail.as_deref(), Some("question prompt"));
    assert_eq!(polled.waiting_kind, None);

    // Pre-send re-verification refuses even when handed a stale snapshot claiming command wait.
    let stale_cmd = SessionSnapshot {
        status: SessionStatus::Working,
        status_detail: Some("shell command".into()),
        waiting_kind: Some(WaitingKind::Command),
        ..polled.clone()
    };
    let msg = sanitize_message("proceed").unwrap();
    let err = adapter.send_message(&stale_cmd, &msg, None).await;
    assert!(
        matches!(
            err,
            Err(AdapterError::Send(SendError::WaitingForInput { .. }))
        ),
        "{err:?}"
    );
    assert!(delivery.take().is_empty());
}
