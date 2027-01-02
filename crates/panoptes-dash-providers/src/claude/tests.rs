//! End-to-end tests of `ClaudeAdapter` over a temporary `~/.claude` directory.

use super::discovery::pid_file_path;
use super::test_support::{
    ClaudeHome, DEAD_PID, OTHER_LIVE_PID, PidJson, RecordingDelivery, append_line, live_pid,
    ps_reporting, session_snapshot, set_mtime,
};
use super::*;
use panoptes_dash_core::adapter::{
    AdapterRegistry, AgentAdapter, LaunchOptions, ModelChoice, PollContext, ReopenOptions,
};
use panoptes_dash_core::clock::{Clock, SystemClock};
use panoptes_dash_core::engine::DashboardEngine;
use panoptes_dash_core::error::{
    AdapterError, RestartSessionError, ResumeSessionError, SendError, SetModelError,
    StartSessionError,
};
use panoptes_dash_core::terminal::CommandOutput;
use panoptes_dash_core::terminal::testing::FakeRunner;
use panoptes_dash_protocol::{LinkDirection, MessageRole, SessionEndpoint, SessionStatus};
use rstest::rstest;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, UNIX_EPOCH};

const RECENT: PollContext = PollContext { recent_hours: 24 };

const NO_OPTIONS: LaunchOptions = LaunchOptions { anchor_pid: None };

async fn poll(adapter: &ClaudeAdapter) -> Vec<SessionSnapshot> {
    adapter.poll_sessions(&RECENT).await.unwrap()
}

fn find<'a>(sessions: &'a [SessionSnapshot], session_id: &str) -> &'a SessionSnapshot {
    sessions
        .iter()
        .find(|s| s.session_id == session_id)
        .unwrap_or_else(|| panic!("session {session_id} not listed"))
}

fn waiting_session_home() -> ClaudeHome {
    let home = ClaudeHome::new();
    home.write_pid_file(
        &PidJson::new(live_pid(), "sess-wait")
            .set("cwd", "/Users/test/minesweeper")
            .set("startedAt", 1_700_000_000_000u64)
            .set("kind", "interactive")
            .set("name", "minesweeper-b0")
            .set("nameSource", "derived")
            .set("status", "waiting")
            .set("waitingFor", "permission prompt")
            .set("statusUpdatedAt", 1_700_000_005_000u64),
    );
    home.write_transcript(
        "-Users-test-minesweeper",
        "sess-wait",
        include_str!("testdata/status_waiting.jsonl"),
    );
    home
}

#[tokio::test]
async fn waiting_session_reports_its_prompt_and_live_pid() {
    let home = waiting_session_home();
    let sessions = poll(&home.adapter()).await;
    let session = find(&sessions, "sess-wait");
    assert_eq!(session.status, SessionStatus::WaitingForInput);
    assert_eq!(session.status_detail.as_deref(), Some("permission prompt"));
    assert_eq!(session.pid, Some(live_pid()));
}

#[tokio::test]
async fn title_ignores_a_slash_command_last_prompt() {
    let home = waiting_session_home();
    let sessions = poll(&home.adapter()).await;
    assert_eq!(
        find(&sessions, "sess-wait").title,
        "create a commandline minesweeper game"
    );
}

#[tokio::test]
async fn session_with_a_dead_pid_is_closed_without_pid() {
    let home = ClaudeHome::new();
    home.write_pid_file(
        &PidJson::new(DEAD_PID, "sess-dead")
            .set("status", "busy")
            .set("name", "dead-session"),
    );
    let sessions = poll(&home.adapter()).await;
    let session = find(&sessions, "sess-dead");
    assert_eq!(session.status, SessionStatus::Close);
    assert_eq!(session.pid, None);
}

#[tokio::test]
async fn status_follows_pid_file_updates() {
    let home = ClaudeHome::new();
    let adapter = home.adapter();
    let mut statuses = Vec::new();
    for status in ["busy", "shell", "idle"] {
        home.write_pid_file(&PidJson::new(live_pid(), "s").set("status", status));
        let session = poll(&adapter).await.remove(0);
        statuses.push((session.status, session.status_detail));
    }
    assert_eq!(
        statuses,
        [
            (SessionStatus::Working, None),
            (SessionStatus::Working, Some("shell command".into())),
            (SessionStatus::Idle, None),
        ]
    );
}

#[tokio::test]
async fn title_picks_up_an_appended_ai_title() {
    let home = ClaudeHome::new();
    home.write_pid_file(&PidJson::new(live_pid(), "sess-snake").set("cwd", "/Users/test/snake"));
    let transcript = home.write_transcript(
        "-Users-test-snake",
        "sess-snake",
        include_str!("testdata/snake_initial.jsonl"),
    );
    let adapter = home.adapter();
    assert_eq!(poll(&adapter).await[0].title, "Create a snake CLI");

    append_line(
        &transcript,
        &json!({ "type": "ai-title", "aiTitle": "Snake game CLI tool" }),
    );

    assert_eq!(poll(&adapter).await[0].title, "Snake game CLI tool");
}

#[tokio::test]
async fn lists_recently_closed_sessions_from_transcripts() {
    let home = ClaudeHome::new();
    home.write_transcript(
        "-Users-test-roblox",
        "7808a74b-030a-41d1-8605-783572bf682c",
        include_str!("testdata/closed_roblox.jsonl"),
    );
    let sessions = poll(&home.adapter()).await;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].status, SessionStatus::Close);
    assert_eq!(
        sessions[0].title,
        "Multiplayer army attacks between kingdoms"
    );
}

#[tokio::test]
async fn history_scan_is_off_with_zero_recent_hours() {
    let home = ClaudeHome::new();
    home.write_transcript("p", "closed", include_str!("testdata/closed_roblox.jsonl"));
    let sessions = home
        .adapter()
        .poll_sessions(&PollContext { recent_hours: 0 })
        .await
        .unwrap();
    assert!(sessions.is_empty());
}

#[test]
fn transcripts_older_than_the_window_are_not_listed() {
    let home = ClaudeHome::new();
    let path = home.write_transcript("p", "closed", include_str!("testdata/closed_roblox.jsonl"));
    let modified = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    set_mtime(&path, modified);
    let modified_ms = 1_800_000_000_000u64;
    let hour_ms = 3_600_000;
    let adapter = home.adapter();

    let listed_at = |now_ms| adapter.state.poll_sessions(RECENT, now_ms).unwrap().len();

    assert_eq!(listed_at(modified_ms + 23 * hour_ms), 1);
    assert_eq!(listed_at(modified_ms + 25 * hour_ms), 0);
}

#[tokio::test]
async fn closed_transcripts_without_a_conversation_are_not_listed() {
    let home = ClaudeHome::new();
    home.write_transcript("p", "empty", include_str!("testdata/empty_closed.jsonl"));
    assert!(poll(&home.adapter()).await.is_empty());
}

#[tokio::test]
async fn duplicate_pid_files_prefer_the_live_process() {
    let home = ClaudeHome::new();
    home.write_pid_file(
        &PidJson::new(DEAD_PID, "dup")
            .set("status", "idle")
            .set("statusUpdatedAt", 9_000_000_000u64),
    );
    home.write_pid_file(
        &PidJson::new(live_pid(), "dup")
            .set("status", "working")
            .set("statusUpdatedAt", 1_000_000_000u64),
    );
    let sessions = poll(&home.adapter()).await;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].status, SessionStatus::Working);
    assert_eq!(sessions[0].pid, Some(live_pid()));
}

#[tokio::test]
async fn ignores_background_malformed_and_non_pid_files() {
    let home = ClaudeHome::new();
    home.write_raw_session_file("notes.json", "{}");
    home.write_raw_pid_file(111, "{not-json");
    home.write_pid_file(&PidJson::new(222, "daemon-s").set("kind", "daemon"));
    home.write_pid_file(&PidJson::new(333, "spare-s").set("spare", true));
    assert!(poll(&home.adapter()).await.is_empty());
}

#[tokio::test]
async fn unreadable_sessions_directory_is_an_error() {
    let home = ClaudeHome::new();
    home.write_file("sessions", "not a directory");
    assert!(home.adapter().poll_sessions(&RECENT).await.is_err());
}

#[tokio::test]
async fn usage_deduplicates_streaming_and_ignores_synthetic_turns() {
    let home = ClaudeHome::new();
    home.write_pid_file(&PidJson::new(live_pid(), "usage").set("cwd", "/Users/test/app"));
    home.write_transcript(
        "-Users-test-app",
        "usage",
        include_str!("testdata/usage_streaming.jsonl"),
    );
    let sessions = poll(&home.adapter()).await;
    let usage = sessions[0].usage.clone().expect("usage populated");

    assert_eq!(usage.context_tokens, Some(16_056));
    assert_eq!(usage.context_limit_tokens, Some(1_000_000));
    assert_eq!(
        [
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            usage.cache_creation_tokens
        ],
        [1_010, 600, 10_000, 2_000]
    );
    assert_eq!(usage.total_tokens, 13_610);
    // Opus 5.5: (10*4 + 100*20 + 10000*0.2 + 2000*8) / 1e6 = 0.02004
    // Haiku 5.5 sidechain: (1000*0.1 + 500*0.5) / 1e6 = 0.00035
    let cost = usage.cost_usd.unwrap();
    assert!((cost - 0.02039).abs() < 1e-9, "unexpected cost: {cost}");
}

#[tokio::test]
async fn usage_fuses_a_cost_state_checkpoint_with_later_turns() {
    let home = ClaudeHome::new();
    home.write_transcript(
        "-Users-test-app",
        "usage-closed",
        include_str!("testdata/usage_cost_state.jsonl"),
    );
    let sessions = poll(&home.adapter()).await;
    let usage = sessions[0].usage.clone().expect("closed session usage");

    assert_eq!(
        [
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            usage.cache_creation_tokens
        ],
        [2_050, 51_000, 8_100_000, 200_000]
    );
    assert_eq!(usage.total_tokens, 8_353_050);
    assert_eq!(usage.context_tokens, Some(101_050));
    assert_eq!(usage.context_limit_tokens, Some(1_000_000));
    // 4.50 + m2 ((50*4 + 1000*20 + 100000*0.2) / 1e6 = 0.0402)
    let cost = usage.cost_usd.unwrap();
    assert!(
        (cost - 4.5402).abs() < 1e-9,
        "unexpected fused cost: {cost}"
    );
}

#[tokio::test]
async fn open_session_without_transcript_uses_the_catalog_default_model() {
    let home = ClaudeHome::new();
    home.write_file(
        "cache/model-catalog/prod-cc.json",
        include_str!("testdata/model_catalog.json"),
    );
    home.write_file("settings.json", r#"{ "model": "next" }"#);
    home.write_pid_file(&PidJson::new(live_pid(), "cat-sess").set("status", "idle"));

    let sessions = poll(&home.adapter()).await;
    let usage = sessions[0].usage.clone().unwrap();
    assert_eq!(usage.model.as_deref(), Some("next"));
    assert_eq!(usage.context_limit_tokens, Some(750_000));
}

fn peers_home() -> ClaudeHome {
    let home = ClaudeHome::new();
    home.write_pid_file(
        &PidJson::new(live_pid(), "snake-id")
            .set("cwd", "/Users/test/snake")
            .set("name", "snake-c9")
            .set("status", "idle"),
    );
    home.write_transcript(
        "-Users-test-snake",
        "snake-id",
        include_str!("testdata/peers_snake.jsonl"),
    );
    home.write_transcript(
        "-Users-test-minesweeper",
        "mine-id",
        include_str!("testdata/peers_minesweeper.jsonl"),
    );
    home
}

#[tokio::test]
async fn detects_a_bidirectional_link_counting_each_message_once() {
    let home = peers_home();
    let adapter = home.adapter();
    let sessions = poll(&adapter).await;
    assert_eq!(sessions.len(), 2);

    let links = adapter.poll_links(&RECENT, &sessions).await.unwrap();

    assert_eq!(links.len(), 1);
    assert_eq!(links[0].direction, LinkDirection::Bidirectional);
    // One message from snake, one reply from minesweeper; the failed send is ignored.
    assert_eq!(links[0].message_count, 2);
}

#[tokio::test]
async fn conversation_shows_sent_and_received_peer_messages() {
    let home = peers_home();
    let conversation = home.adapter().get_conversation("snake-id").await.unwrap();
    let labels: Vec<_> = conversation
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Peer)
        .map(|m| m.label.as_deref())
        .collect();
    assert_eq!(
        labels,
        [
            Some("to missing-"),
            Some("to mine-id"),
            Some("from mine-id")
        ]
    );
}

#[tokio::test]
async fn claude_native_peer_transport_produces_no_links() {
    let home = ClaudeHome::new();
    home.write_pid_file(&PidJson::new(live_pid(), "a-sess").set("name", "alpha"));
    home.write_transcript(
        "-a",
        "a-sess",
        concat!(
            r#"{"type":"user","message":{"role":"user","content":"start"}}"#, "\n",
            r#"{"type":"assistant","timestamp":"2026-12-02T14:00:00Z","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"SendMessage","input":{"to":"beta","message":"Native ping"}}]}}"#, "\n",
            r#"{"type":"user","timestamp":"2026-12-02T14:00:01Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"{\"success\":true}"}]}}"#, "\n",
        ),
    );
    home.write_transcript(
        "-b",
        "b-sess",
        concat!(
            r#"{"type":"user","message":{"role":"user","content":"recv"}}"#, "\n",
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t0","content":"This session is beta [xyz]"}]}}"#, "\n",
            r#"{"type":"queue-operation","content":"<cross-session-message from-name=\"alpha\">\nNative ping\n</cross-session-message>"}"#, "\n",
        ),
    );
    let adapter = home.adapter();
    let sessions = poll(&adapter).await;
    assert_eq!(sessions.len(), 2);
    assert!(
        adapter
            .poll_links(&RECENT, &sessions)
            .await
            .unwrap()
            .is_empty()
    );
    let conv = adapter.get_conversation("a-sess").await.unwrap();
    assert!(!conv.messages.iter().any(|m| m.role == MessageRole::Peer));
}

#[tokio::test]
async fn detects_a_one_way_link_to_a_closed_session() {
    let home = ClaudeHome::new();
    home.write_pid_file(&PidJson::new(live_pid(), "dup-sess").set("name", "sender-peer"));
    home.write_transcript(
        "-send",
        "dup-sess",
        include_str!("testdata/one_way_sender.jsonl"),
    );
    home.write_transcript(
        "-recv",
        "recv-sess",
        include_str!("testdata/one_way_receiver.jsonl"),
    );
    let adapter = home.adapter();
    let sessions = poll(&adapter).await;

    let links = adapter.poll_links(&RECENT, &sessions).await.unwrap();

    assert_eq!(links.len(), 1);
    assert_eq!(links[0].direction, LinkDirection::SourceToTarget);
    assert_eq!(links[0].source.session_id, "dup-sess");
    assert_eq!(links[0].target.session_id, "recv-sess");
    assert_eq!(links[0].message_count, 1);
}

#[tokio::test]
async fn conversation_picks_up_appended_turns() {
    let home = ClaudeHome::new();
    let path = home.write_transcript(
        "-Users-test-snake",
        "conv-1",
        include_str!("testdata/conversation_basic.jsonl"),
    );
    let adapter = home.adapter();
    assert_eq!(
        adapter
            .get_conversation("conv-1")
            .await
            .unwrap()
            .messages
            .len(),
        6
    );

    append_line(
        &path,
        &json!({
            "type": "assistant",
            "message": { "id": "msg_2", "role": "assistant", "content": [
                { "type": "text", "text": "Snake game is ready." }
            ]}
        }),
    );

    let messages = adapter.get_conversation("conv-1").await.unwrap().messages;
    assert_eq!(messages.len(), 7);
    assert_eq!(messages[6].content, "Snake game is ready.");
}

#[tokio::test]
async fn unknown_session_has_an_empty_conversation() {
    let home = ClaudeHome::new();
    let conversation = home.adapter().get_conversation("unknown-id").await.unwrap();
    assert_eq!(conversation.agent_id, AGENT_ID);
    assert!(conversation.messages.is_empty());
}

#[tokio::test]
async fn send_delivers_to_the_session_as_read_from_disk() {
    let home = ClaudeHome::new();
    home.write_pid_file(&PidJson::new(live_pid(), "s1").set("status", "busy"));
    let (adapter, delivery) = home.recording_adapter();

    let result = adapter
        .send_message(&session_snapshot("s1", Some(live_pid())), &hello(), None)
        .await
        .unwrap();

    assert!(result.ok);
    let delivered = delivery.delivered();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].text, "hello");
    assert_eq!(delivered[0].session.status, SessionStatus::Working);
}

fn hello() -> SanitizedMessage {
    panoptes_dash_core::terminal::sanitize_message("hello").unwrap()
}

async fn refusal(home: &ClaudeHome, session: &SessionSnapshot) -> SendError {
    refusal_with(home.recording_adapter(), session).await
}

async fn refusal_with(
    (adapter, delivery): (ClaudeAdapter, RecordingDelivery),
    session: &SessionSnapshot,
) -> SendError {
    let err = adapter
        .send_message(session, &hello(), None)
        .await
        .unwrap_err();
    assert!(delivery.delivered().is_empty(), "nothing may be typed");
    match err {
        AdapterError::Send(err) => err,
        other => panic!("untyped send error: {other:?}"),
    }
}

#[tokio::test]
async fn send_refuses_a_pid_reused_since_the_pid_file_was_written() {
    let home = ClaudeHome::new();
    home.write_pid_file(&PidJson::new(live_pid(), "s1").set("startedAt", 1_700_000_000_000u64));
    // The process now running under that pid started five seconds ago.
    let ps = FakeRunner::new().on_prefix(
        &["ps", "-o", "etime=", "-p", &live_pid().to_string()],
        CommandOutput::ok("00:05\n"),
    );
    let session = session_snapshot("s1", Some(live_pid()));
    assert_eq!(
        refusal_with(home.recording_adapter_with_ps(ps), &session).await,
        SendError::Closed
    );
}

#[tokio::test]
async fn send_refuses_a_session_that_started_waiting_since_the_last_poll() {
    let home = ClaudeHome::new();
    home.write_pid_file(
        &PidJson::new(live_pid(), "s1")
            .set("status", "waiting")
            .set("waitingFor", "permission prompt"),
    );
    let stale_idle = session_snapshot("s1", Some(live_pid()));
    assert_eq!(
        refusal(&home, &stale_idle).await,
        SendError::WaitingForInput {
            detail: "permission prompt".into()
        }
    );
}

#[tokio::test]
async fn send_refuses_a_pid_that_belongs_to_another_session() {
    let home = ClaudeHome::new();
    home.write_pid_file(&PidJson::new(live_pid(), "real-session"));
    let forged = session_snapshot("forged", Some(live_pid()));
    assert_eq!(refusal(&home, &forged).await, SendError::NotFound);
}

#[tokio::test]
async fn send_refuses_a_pid_without_a_pid_file() {
    let home = ClaudeHome::new();
    let unregistered = session_snapshot("s1", Some(live_pid()));
    assert_eq!(refusal(&home, &unregistered).await, SendError::Closed);
}

#[tokio::test]
async fn a_session_that_ends_while_its_message_waits_for_its_turn_is_refused() {
    let home = ClaudeHome::new();
    let session = session_snapshot("s1", Some(live_pid()));
    let pid_file = pid_file_path(&home.sessions_dir(), live_pid());
    let (adapter, delivery) = home.recording_adapter();
    let end_the_session = || {
        home.write_pid_file(&PidJson::new(live_pid(), "s1"));
        let pid_file = pid_file.clone();
        delivery.on_wait(move || fs::remove_file(pid_file).unwrap());
    };

    end_the_session();
    let sent = adapter.send_message(&session, &hello(), None).await;
    assert!(
        matches!(sent, Err(AdapterError::Send(SendError::Closed))),
        "{sent:?}"
    );

    end_the_session();
    let switched = adapter.set_model(&session, "opus", None).await;
    assert!(
        matches!(switched, Err(AdapterError::SetModel(SetModelError::Closed))),
        "{switched:?}"
    );
    assert!(delivery.delivered().is_empty(), "nothing may be typed");
}

/// A poll blocked on the file system must not stall the async runtime: with a single
/// runtime thread, another task still runs while the poll waits.
#[test]
fn polling_never_blocks_the_async_runtime() {
    let home = ClaudeHome::new();
    let adapter = home.adapter();
    let state = Arc::clone(&adapter.state);
    // Hold the cache so the poll's blocking work cannot finish until we let it.
    let held = state.lock_cache();

    let (progress_tx, progress_rx) = std::sync::mpsc::channel();
    let runtime_thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let poll = tokio::spawn(async move { adapter.poll_sessions(&RECENT).await });
            tokio::task::yield_now().await;
            let other = tokio::spawn(async { "other task ran" }).await.unwrap();
            progress_tx.send(other).unwrap();
            poll.await.unwrap()
        })
    });

    // The timeout only bounds a failing run; a passing run returns immediately.
    let progress = progress_rx.recv_timeout(Duration::from_secs(30));
    drop(held);
    assert_eq!(progress, Ok("other task ran"));
    assert!(runtime_thread.join().unwrap().unwrap().is_empty());
}

#[test]
fn a_panic_while_holding_the_cache_does_not_break_later_polls() {
    let home = ClaudeHome::new();
    home.write_pid_file(&PidJson::new(live_pid(), "s1"));
    let adapter = home.adapter();
    let state = Arc::clone(&adapter.state);
    let panicked = std::thread::spawn(move || {
        let _guard = state.lock_cache();
        panic!("simulated parser bug");
    })
    .join();
    assert!(panicked.is_err());

    let sessions = adapter.state.poll_sessions(RECENT, 0).unwrap();
    assert_eq!(sessions.len(), 1);
}

#[tokio::test]
async fn start_session_launches_claude_with_cwd_and_optional_prompt() {
    let home = ClaudeHome::new();
    let (adapter, launcher) = home.launching_adapter();
    assert!(adapter.manifest().supports_start_session);

    let res = adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams {
                cwd: Some(home.path().display().to_string()),
                prompt: Some("Audit tests".into()),
                model: Some("opus".into()),
                ..Default::default()
            },
            &panoptes_dash_core::adapter::LaunchOptions {
                anchor_pid: Some(4321),
            },
        )
        .await
        .unwrap();
    assert!(res.ok);
    assert_eq!(res.launch.as_deref(), Some("recorded-terminal"));

    // Leading dash prompt is guarded with `--` so it cannot be interpreted as a CLI flag.
    adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams {
                cwd: Some(home.path().display().to_string()),
                prompt: Some("-p not-a-flag".into()),
                ..Default::default()
            },
            &panoptes_dash_core::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap();

    // Blank prompt launches interactive `claude` with no arguments.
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

    let launched = launcher.launched();
    assert_eq!(launched.len(), 3);
    assert_eq!(launched[0].program, "claude");
    assert_eq!(launched[0].args, ["--model=opus", "Audit tests"]);
    assert_eq!(launched[0].cwd, home.path());
    assert_eq!(launched[0].anchor_pid, Some(4321));
    assert_eq!(launched[1].args, ["--", "-p not-a-flag"]);
    assert_eq!(launched[1].anchor_pid, None);
    assert!(launched[2].args.is_empty());
}

#[tokio::test]
async fn start_session_passes_the_effort_after_the_model() {
    let home = ClaudeHome::new();
    let (adapter, launcher) = home.launching_adapter();
    let mut params = panoptes_dash_protocol::StartSessionParams {
        cwd: Some(home.path().display().to_string()),
        model: Some("opus".into()),
        effort: Some("high".into()),
        ..Default::default()
    };
    adapter.start_session(&params, &NO_OPTIONS).await.unwrap();
    assert_eq!(
        launcher.launched()[0].args,
        ["--model=opus", "--effort=high"]
    );

    params.effort = Some("--yolo".into());
    let refused = adapter.start_session(&params, &NO_OPTIONS).await;
    assert!(
        matches!(
            refused,
            Err(AdapterError::StartSession(
                StartSessionError::InvalidEffort(_)
            ))
        ),
        "{refused:?}"
    );
    assert_eq!(launcher.launched().len(), 1);
}

#[tokio::test]
async fn an_effort_is_never_typed_into_a_live_session() {
    let home = ClaudeHome::new();
    home.write_pid_file(&PidJson::new(live_pid(), "s1"));
    let (adapter, delivery) = home.recording_adapter();
    let session = session_snapshot("s1", Some(live_pid()));

    let refused = adapter.set_model(&session, "opus", Some("high")).await;

    assert!(
        matches!(
            refused,
            Err(AdapterError::SetModel(SetModelError::EffortNeedsRestart))
        ),
        "{refused:?}"
    );
    assert!(delivery.delivered().is_empty());
}

#[tokio::test]
async fn start_session_passes_title_subagent_policy_and_deduplicated_context_dirs() {
    let home = ClaudeHome::new();
    let workspace = home.path().join("workspace");
    let docs_a = home.path().join("docs-a");
    let docs_b = home.path().join("docs-b");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&docs_a).unwrap();
    fs::create_dir_all(&docs_b).unwrap();
    let file_in_cwd = workspace.join("README.md");
    let doc_a1 = docs_a.join("spec.md");
    let doc_a2 = docs_a.join("api.md");
    let doc_b = docs_b.join("notes.md");

    let (adapter, launcher) = home.launching_adapter();

    // allow_subagents = false adds --disallowed-tools=Agent,Task; external docs add deduplicated
    // --add-dir flags; files directly in cwd are skipped.
    for file in [&file_in_cwd, &doc_a1, &doc_a2, &doc_b] {
        fs::write(file, "").unwrap();
    }
    adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams {
                cwd: Some(workspace.display().to_string()),
                prompt: Some("Implement API".into()),
                title: Some("  Panoptes 2: Backend API  ".into()),
                allow_subagents: Some(false),
                context_files: vec![
                    file_in_cwd.display().to_string(),
                    doc_a1.display().to_string(),
                    doc_a2.display().to_string(),
                    docs_b.display().to_string(),
                    doc_b.display().to_string(),
                ],
                ..Default::default()
            },
            &panoptes_dash_core::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap();

    // allow_subagents = true omits --disallowed-tools.
    adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams {
                cwd: Some(workspace.display().to_string()),
                title: Some("Reviewer".into()),
                allow_subagents: Some(true),
                ..Default::default()
            },
            &panoptes_dash_core::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap();

    let launched = launcher.launched();
    assert_eq!(launched.len(), 2);
    assert_eq!(
        launched[0].args,
        vec![
            "--name=Panoptes 2: Backend API".to_string(),
            "--disallowed-tools=Agent,Task".to_string(),
            format!("--add-dir={}", docs_a.display()),
            format!("--add-dir={}", docs_b.display()),
            "Implement API".to_string(),
        ]
    );
    assert_eq!(launched[1].args, vec!["--name=Reviewer".to_string()]);
}

#[tokio::test]
async fn start_session_refuses_control_chars_in_title_and_context_files() {
    let home = ClaudeHome::new();
    let (adapter, launcher) = home.launching_adapter();

    let err = adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams {
                cwd: Some(home.path().display().to_string()),
                title: Some("Bad\nName".into()),
                ..Default::default()
            },
            &panoptes_dash_core::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        AdapterError::StartSession(panoptes_dash_core::error::StartSessionError::InvalidTitle(
            _
        ))
    ));

    let err = adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams {
                cwd: Some(home.path().display().to_string()),
                context_files: vec!["/tmp/bad\x1bfile.md".into()],
                ..Default::default()
            },
            &panoptes_dash_core::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        AdapterError::StartSession(
            panoptes_dash_core::error::StartSessionError::InvalidContextFile(_)
        )
    ));
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn start_session_refuses_nonexistent_directory() {
    let home = ClaudeHome::new();
    let (adapter, launcher) = home.launching_adapter();
    let missing = home.path().join("does-not-exist");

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
    assert!(launcher.launched().is_empty());
}

/// A closed session that started in `project` and was last working in `project/sub`.
fn closed_session_in(home: &ClaudeHome, session_id: &str, project: &Path) {
    let line = |cwd: &Path, role: &str| {
        json!({
            "type": role,
            "sessionId": session_id,
            "cwd": cwd,
            "timestamp": "2026-12-02T12:00:00Z",
            "message": { "role": role, "content": "Fix the build" },
        })
    };
    let jsonl = format!(
        "{}\n{}\n",
        line(project, "user"),
        line(&project.join("sub"), "assistant")
    );
    let project_dir = project.display().to_string().replace(['/', '\\'], "-");
    home.write_transcript(&project_dir, session_id, &jsonl);
}

#[tokio::test]
async fn closed_session_is_resumed_with_claude_in_its_project_directory() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(project.join("sub")).unwrap();
    closed_session_in(&home, "resume-me", &project);
    let (adapter, launcher) = home.launching_adapter();
    assert!(adapter.manifest().supports_resume_session);

    let mut registry = AdapterRegistry::new();
    registry.register(Arc::new(adapter));
    let mut engine = DashboardEngine::new(registry, RECENT, Duration::from_secs(1));
    let state = engine.tick_once().await;
    let session = find(&state.sessions, "resume-me");
    assert_eq!(session.status, SessionStatus::Close);
    assert_eq!(session.cwd, Some(project.join("sub").display().to_string()));

    let endpoint = SessionEndpoint {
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
    let launched = launcher.launched();
    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].program, "claude");
    assert_eq!(launched[0].args, ["--resume=resume-me"]);
    assert_eq!(launched[0].cwd, project);
}

#[tokio::test]
async fn session_reopened_since_the_last_poll_is_not_resumed_twice() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "reopened", &project);
    let (adapter, launcher) = home.launching_adapter();
    let session = find(&poll(&adapter).await, "reopened").clone();
    assert_eq!(session.status, SessionStatus::Close);

    home.write_pid_file(&PidJson::new(live_pid(), "reopened"));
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
            err,
            AdapterError::ResumeSession(ResumeSessionError::StillOpen)
        ),
        "{err:?}"
    );
    assert!(launcher.launched().is_empty());
}

/// A pid file that cannot be parsed may be the one of a process that runs the session.
#[tokio::test]
async fn session_is_not_resumed_while_a_live_process_has_a_malformed_pid_file() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "maybe-live", &project);
    let (adapter, launcher) = home.launching_adapter();
    let session = find(&poll(&adapter).await, "maybe-live").clone();
    let reopen = ReopenOptions::default();
    let resume = || adapter.resume_session(&session, &reopen, &NO_OPTIONS);

    home.write_raw_pid_file(live_pid(), r#"{"pid":"#);
    let err = resume().await.unwrap_err();
    assert!(matches!(err, AdapterError::Io { .. }), "{err:?}");
    assert!(launcher.launched().is_empty());

    // Nothing runs under a dead process's pid file.
    fs::remove_file(home.sessions_dir().join(format!("{}.json", live_pid()))).unwrap();
    home.write_raw_pid_file(DEAD_PID, r#"{"pid":"#);
    resume().await.unwrap();
    assert_eq!(launcher.launched().len(), 1);
}

#[tokio::test]
async fn session_whose_project_was_deleted_is_not_resumed_elsewhere() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(project.join("sub")).unwrap();
    closed_session_in(&home, "orphan", &project);
    let (adapter, launcher) = home.launching_adapter();
    let session = find(&poll(&adapter).await, "orphan").clone();
    fs::remove_dir_all(&project).unwrap();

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
    assert!(launcher.launched().is_empty());
}

/// The pid file of a session the test process has been running for a minute.
fn live_pid_file(session_id: &str, project: &Path) -> PidJson {
    PidJson::new(live_pid(), session_id)
        .set("status", "idle")
        .set("startedAt", SystemClock.now_ms() - 60_000)
        .set("cwd", project.display().to_string())
}

/// Has the test process run `session_id` in `project`, and returns the session as polled.
async fn live_session_in(
    home: &ClaudeHome,
    adapter: &ClaudeAdapter,
    session_id: &str,
    project: &Path,
) -> SessionSnapshot {
    home.write_pid_file(&live_pid_file(session_id, project));
    let session = find(&poll(adapter).await, session_id).clone();
    assert_eq!(session.status, SessionStatus::Idle);
    assert_eq!(session.pid, Some(live_pid()));
    session
}

async fn restart_refusal(
    adapter: &ClaudeAdapter,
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

#[tokio::test]
async fn restart_stops_the_process_once_and_resumes_in_the_project_directory() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(project.join("sub")).unwrap();
    closed_session_in(&home, "restart-me", &project);
    let (adapter, launcher, terminator) = home.restarting_adapter();
    assert!(adapter.manifest().supports_restart_session);
    let session = live_session_in(&home, &adapter, "restart-me", &project.join("sub")).await;

    let res = adapter
        .restart_session(
            &session,
            &ModelChoice::new(Some("opus"), Some("high")).into(),
            &LaunchOptions {
                anchor_pid: Some(4321),
            },
        )
        .await
        .unwrap();

    assert!(res.ok);
    assert_eq!(res.launch.as_deref(), Some("recorded-terminal"));
    assert_eq!(terminator.stopped(), [live_pid()]);
    let launched = launcher.launched();
    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].program, "claude");
    assert_eq!(
        launched[0].args,
        ["--resume=restart-me", "--model=opus", "--effort=high"]
    );
    assert_eq!(launched[0].cwd, project);
    assert_eq!(launched[0].anchor_pid, Some(4321));
}

/// Restarting must never kill a program that got the PID of a session's process.
#[rstest]
#[case::started_after_the_session("00:01\n", "claude\n", true, "started after the session")]
#[case::unknown_start("", "claude\n", true, "cannot tell when process")]
#[case::other_command("01:00:00\n", "/bin/zsh -l\n", false, "does not look like Claude Code")]
#[case::unknown_command("01:00:00\n", "", false, "cannot tell what process")]
#[tokio::test]
async fn restart_stops_no_process_that_may_not_be_the_sessions(
    #[case] elapsed: &str,
    #[case] command: &str,
    #[case] with_started_at: bool,
    #[case] expected: &str,
) {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "unproven", &project);
    let (adapter, launcher, terminator) =
        home.restarting_adapter_with_ps(ps_reporting(elapsed, command));
    let session = live_session_in(&home, &adapter, "unproven", &project).await;
    if !with_started_at {
        home.write_pid_file(&PidJson::new(live_pid(), "unproven"));
    }

    let err = restart_refusal(&adapter, &session).await;

    assert!(
        matches!(&err, RestartSessionError::NotRestartable(reason) if reason.contains(expected)),
        "{err:?}"
    );
    assert!(terminator.stopped().is_empty());
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn restart_stops_no_process_when_ps_does_not_run() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "unproven", &project);
    let (adapter, launcher, terminator) = home
        .restarting_adapter_with_ps(FakeRunner::new().on_program_err("ps", FakeRunner::timeout));
    let session = live_session_in(&home, &adapter, "unproven", &project).await;

    let err = restart_refusal(&adapter, &session).await;

    assert!(
        matches!(err, RestartSessionError::NotRestartable(_)),
        "{err:?}"
    );
    assert!(terminator.stopped().is_empty());
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn restart_without_a_start_time_stops_a_process_that_runs_claude() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "no-start", &project);
    let (adapter, launcher, terminator) =
        home.restarting_adapter_with_ps(ps_reporting("", "claude --model=opus\n"));
    let session = live_session_in(&home, &adapter, "no-start", &project).await;
    home.write_pid_file(&PidJson::new(live_pid(), "no-start"));

    adapter
        .restart_session(
            &session,
            &ReopenOptions::default(),
            &LaunchOptions::default(),
        )
        .await
        .unwrap();

    assert_eq!(terminator.stopped(), [live_pid()]);
    assert_eq!(launcher.launched().len(), 1);
}

/// Checking that the session can be reopened takes time, in which its process can exit and its
/// PID go to another program.
#[tokio::test]
async fn restart_checks_the_process_again_right_before_stopping_it() {
    let home = Arc::new(ClaudeHome::new());
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "racing", &project);
    let reused = Arc::new(AtomicBool::new(false));
    let is_reused = Arc::clone(&reused);
    let runner = ps_reporting("01:00:00\n", "claude\n").on(
        move |_| is_reused.load(Ordering::SeqCst),
        CommandOutput::ok("00:01\n"),
    );
    let (adapter, launcher, terminator) = home.restarting_adapter_with_ps(runner);
    let session = live_session_in(&home, &adapter, "racing", &project).await;

    launcher.on_check(move || reused.store(true, Ordering::SeqCst));

    let err = restart_refusal(&adapter, &session).await;
    assert!(
        matches!(&err, RestartSessionError::NotRestartable(reason)
            if reason.contains("started after the session")),
        "{err:?}"
    );
    assert!(terminator.stopped().is_empty());
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn restart_stops_nothing_when_the_session_exits_during_the_checks() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "exiting", &project);
    let (adapter, launcher, terminator) = home.restarting_adapter();
    let session = live_session_in(&home, &adapter, "exiting", &project).await;
    let pid_file = home.sessions_dir().join(format!("{}.json", live_pid()));
    launcher.on_check(move || fs::remove_file(pid_file).unwrap());

    adapter
        .restart_session(
            &session,
            &ReopenOptions::default(),
            &LaunchOptions::default(),
        )
        .await
        .unwrap();

    assert!(terminator.stopped().is_empty());
    assert_eq!(launcher.launched().len(), 1);
}

#[tokio::test]
async fn restart_of_a_session_that_exited_since_the_last_poll_stops_nothing() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "exited", &project);
    let (adapter, launcher, terminator) = home.restarting_adapter();
    let session = live_session_in(&home, &adapter, "exited", &project).await;
    fs::remove_file(home.sessions_dir().join(format!("{}.json", live_pid()))).unwrap();

    adapter
        .restart_session(
            &session,
            &ReopenOptions::default(),
            &LaunchOptions::default(),
        )
        .await
        .unwrap();

    assert!(terminator.stopped().is_empty());
    assert_eq!(launcher.launched().len(), 1);
}

#[tokio::test]
async fn restart_leaves_a_session_without_a_transcript_running() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    let (adapter, launcher, terminator) = home.restarting_adapter();
    let session = live_session_in(&home, &adapter, "fresh", &project).await;

    assert_eq!(
        restart_refusal(&adapter, &session).await,
        RestartSessionError::NotRestartable("the conversation is no longer on disk".into())
    );
    assert!(terminator.stopped().is_empty());
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn restart_leaves_a_session_in_an_unknown_directory_running() {
    let home = ClaudeHome::new();
    home.write_transcript("-work-app", "nowhere", "{}\n");
    home.write_pid_file(&PidJson::new(live_pid(), "nowhere").set("status", "idle"));
    let (adapter, launcher, terminator) = home.restarting_adapter();
    let session = find(&poll(&adapter).await, "nowhere").clone();
    assert_eq!(session.cwd, None);

    assert_eq!(
        restart_refusal(&adapter, &session).await,
        RestartSessionError::NotRestartable("the directory the session ran in is unknown".into())
    );
    assert!(terminator.stopped().is_empty());
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn restart_leaves_a_session_whose_project_was_deleted_running() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "orphan", &project);
    let (adapter, launcher, terminator) = home.restarting_adapter();
    let session = live_session_in(&home, &adapter, "orphan", &project).await;
    fs::remove_dir_all(&project).unwrap();

    let err = restart_refusal(&adapter, &session).await;

    assert!(
        matches!(&err, RestartSessionError::NotRestartable(reason)
            if reason.contains("working directory")),
        "{err:?}"
    );
    assert!(terminator.stopped().is_empty());
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn restart_leaves_a_session_with_no_terminal_to_reopen_it_in_running() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "no-terminal", &project);
    let (adapter, launcher, terminator) = home.restarting_adapter();
    let session = live_session_in(&home, &adapter, "no-terminal", &project).await;
    launcher.refuse(StartSessionError::Launch("no supported terminal".into()));

    assert_eq!(
        restart_refusal(&adapter, &session).await,
        RestartSessionError::Launch("no supported terminal".into())
    );
    assert!(terminator.stopped().is_empty());
    assert!(launcher.launched().is_empty());
}

/// Stopping the session's own process would not close it, so it is not stopped for nothing.
#[tokio::test]
async fn restart_leaves_a_session_that_another_process_also_runs_running() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "shared", &project);
    let (adapter, launcher, terminator) = home.restarting_adapter();
    let session = live_session_in(&home, &adapter, "shared", &project).await;
    home.write_pid_file(&PidJson::new(OTHER_LIVE_PID, "shared").set("kind", "daemon-worker"));

    assert_eq!(
        restart_refusal(&adapter, &session).await,
        ResumeSessionError::StillOpen.into()
    );
    assert!(terminator.stopped().is_empty());
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn restart_leaves_a_session_that_another_process_may_also_run_running() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "maybe-shared", &project);
    let (adapter, launcher, terminator) = home.restarting_adapter();
    let session = live_session_in(&home, &adapter, "maybe-shared", &project).await;
    home.write_raw_pid_file(OTHER_LIVE_PID, r#"{"pid":"#);

    let err = adapter
        .restart_session(&session, &ReopenOptions::default(), &NO_OPTIONS)
        .await
        .unwrap_err();

    assert!(matches!(err, AdapterError::Io { .. }), "{err:?}");
    assert!(terminator.stopped().is_empty());
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn restart_never_stops_a_session_waiting_for_input() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "waiting", &project);
    let (adapter, launcher, terminator) = home.restarting_adapter();
    let stale_idle = live_session_in(&home, &adapter, "waiting", &project).await;
    home.write_pid_file(
        &PidJson::new(live_pid(), "waiting")
            .set("status", "waiting")
            .set("waitingFor", "permission prompt"),
    );

    assert_eq!(
        restart_refusal(&adapter, &stale_idle).await,
        RestartSessionError::WaitingForInput {
            detail: "permission prompt".into()
        }
    );
    assert!(terminator.stopped().is_empty());
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn restart_never_stops_a_background_process() {
    let home = ClaudeHome::new();
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "worker", &project);
    home.write_pid_file(&PidJson::new(live_pid(), "worker").set("kind", "daemon-worker"));
    let (adapter, launcher, terminator) = home.restarting_adapter();
    let session = SessionSnapshot {
        cwd: Some(project.display().to_string()),
        ..session_snapshot("worker", Some(live_pid()))
    };

    assert_eq!(
        restart_refusal(&adapter, &session).await,
        RestartSessionError::NotFound
    );
    assert!(terminator.stopped().is_empty());
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn restart_does_not_launch_a_session_reopened_while_it_was_stopping() {
    let home = Arc::new(ClaudeHome::new());
    let project = home.path().join("app");
    fs::create_dir_all(&project).unwrap();
    closed_session_in(&home, "reopened", &project);
    let (adapter, launcher, terminator) = home.restarting_adapter();
    let session = live_session_in(&home, &adapter, "reopened", &project).await;
    let reopening = Arc::clone(&home);
    terminator.on_stop(move || {
        reopening.write_pid_file(&PidJson::new(OTHER_LIVE_PID, "reopened"));
    });

    assert_eq!(
        restart_refusal(&adapter, &session).await,
        ResumeSessionError::StillOpen.into()
    );
    assert_eq!(terminator.stopped(), [live_pid()]);
    assert!(launcher.launched().is_empty());
}

#[tokio::test]
async fn subagent_transcripts_fold_into_parent_usage_without_spawning_extra_tiles() {
    let home = ClaudeHome::new();
    home.write_pid_file(
        &PidJson::new(live_pid(), "sess-sub")
            .set("cwd", "/Users/test/subproj")
            .set("status", "busy")
            .set("statusUpdatedAt", 1_796_896_805_000u64), // 2026-12-10T10:00:05Z
    );
    let parent = home.write_transcript(
        "-Users-test-subproj",
        "sess-sub",
        include_str!("testdata/subagents_parent.jsonl"),
    );
    let sub_dir = parent.with_extension("").join("subagents");
    fs::create_dir_all(&sub_dir).unwrap();
    let haiku_path = sub_dir.join("agent-haiku.jsonl");
    let sonnet_path = sub_dir.join("agent-sonnet.jsonl");
    fs::write(&haiku_path, include_str!("testdata/subagents_haiku.jsonl")).unwrap();
    fs::write(
        &sonnet_path,
        include_str!("testdata/subagents_sonnet.jsonl"),
    )
    .unwrap();
    // Fix mtimes to the fixture epoch so wall-clock mtime doesn't overshadow transcript ts.
    let fixture_time = UNIX_EPOCH + Duration::from_secs(1_796_896_805);
    set_mtime(&haiku_path, fixture_time);
    set_mtime(&sonnet_path, fixture_time);

    let sessions = poll(&home.adapter()).await;
    assert_eq!(
        sessions.len(),
        1,
        "subagents must not become top-level tiles"
    );

    let session = find(&sessions, "sess-sub");
    let usage = session.usage.as_ref().unwrap();
    // Parent main chain ONLY for model, context_tokens, context_limit_tokens.
    assert_eq!(usage.model.as_deref(), Some("claude-opus-4-6"));
    assert_eq!(usage.context_tokens, Some(130_000));
    assert_eq!(usage.context_limit_tokens, Some(1_000_000));

    // Cumulative tokens = parent + Haiku + Sonnet (deduplicated).
    assert_eq!(usage.input_tokens, 100_000 + 50_000 + 200_000);
    assert_eq!(usage.output_tokens, 10_000 + 10_000 + 20_000);
    assert_eq!(usage.cache_read_tokens, 20_000 + 100_000);
    assert_eq!(usage.cache_creation_tokens, 40_000);
    assert_eq!(usage.total_tokens, 350_000 + 40_000 + 120_000 + 40_000);

    // Exact cost: Opus ($0.76) + Haiku ($0.11) + Sonnet ($1.05) = $1.92.
    assert!((usage.cost_usd.unwrap() - 1.92).abs() < 1e-9, "{usage:?}");

    // Metadata keys.
    assert_eq!(session.metadata.get("subagent_count"), Some(&json!(2)));
    let sub_cost = session
        .metadata
        .get("subagent_cost_usd")
        .and_then(|v| v.as_f64())
        .unwrap();
    assert!((sub_cost - 1.16).abs() < 1e-9, "sub_cost={sub_cost}");

    // Parent updated_at_ms advances to latest subagent timestamp (2026-12-10T10:00:25Z).
    assert_eq!(session.updated_at_ms, 1_796_896_825_000);
}

#[tokio::test]
async fn subagent_folding_respects_parent_cost_state_checkpoint_timestamp() {
    let home = ClaudeHome::new();
    home.write_pid_file(
        &PidJson::new(live_pid(), "sess-sub-cp")
            .set("cwd", "/Users/test/subproj")
            .set("status", "busy"),
    );
    let parent = home.write_transcript(
        "-Users-test-subproj",
        "sess-sub-cp",
        include_str!("testdata/subagents_parent_checkpoint.jsonl"),
    );
    let sub_dir = parent.with_extension("").join("subagents");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::write(
        sub_dir.join("agent-haiku.jsonl"),
        include_str!("testdata/subagents_haiku.jsonl"),
    )
    .unwrap();
    fs::write(
        sub_dir.join("agent-sonnet.jsonl"),
        include_str!("testdata/subagents_sonnet.jsonl"),
    )
    .unwrap();

    let sessions = poll(&home.adapter()).await;
    let session = find(&sessions, "sess-sub-cp");
    let usage = session.usage.as_ref().unwrap();

    // Checkpoint at 10:00:15Z already covers Haiku (10:00:12Z); only Sonnet (10:00:25Z) is added.
    assert_eq!(usage.input_tokens, 150_000 + 200_000);
    assert_eq!(usage.output_tokens, 20_000 + 20_000);
    assert_eq!(usage.cache_read_tokens, 120_000);
    assert_eq!(usage.cache_creation_tokens, 40_000);
    assert!((usage.cost_usd.unwrap() - 1.92).abs() < 1e-9, "{usage:?}");
    assert_eq!(session.metadata.get("subagent_count"), Some(&json!(2)));
    let sub_cost = session
        .metadata
        .get("subagent_cost_usd")
        .and_then(|v| v.as_f64())
        .unwrap();
    assert!((sub_cost - 1.16).abs() < 1e-9, "sub_cost={sub_cost}");
}

#[tokio::test]
async fn transient_malformed_pid_file_keeps_live_session_open() {
    let home = ClaudeHome::new();
    let pid = live_pid();
    home.write_pid_file(
        &PidJson::new(pid, "sess-stable")
            .set("cwd", "/Users/test/stable")
            .set("status", "busy"),
    );
    let pid_path = home.path().join("sessions").join(format!("{pid}.json"));
    let adapter = home.adapter();

    let first = poll(&adapter).await;
    assert_eq!(find(&first, "sess-stable").status, SessionStatus::Working);

    // Simulate a truncated mid-write pid file while the process is still alive.
    fs::write(&pid_path, r#"{"pid":"#).unwrap();
    let second = poll(&adapter).await;
    let kept = find(&second, "sess-stable");
    assert_eq!(kept.status, SessionStatus::Working);
    assert_eq!(kept.pid, Some(pid));
}

#[tokio::test]
async fn claude_shell_session_reports_command_wait_and_prompt_refuses_send() {
    use panoptes_dash_protocol::WaitingKind;

    let home = ClaudeHome::new();
    let pid = live_pid();
    home.write_pid_file(
        &PidJson::new(pid, "sess-cmd")
            .set("cwd", "/Users/test/cmdproj")
            .set("status", "shell"),
    );
    let (adapter, delivered) = home.recording_adapter();

    let sessions = poll(&adapter).await;
    let cmd = find(&sessions, "sess-cmd").clone();
    assert_eq!(cmd.status, SessionStatus::Working);
    assert_eq!(cmd.status_detail.as_deref(), Some("shell command"));
    assert_eq!(cmd.waiting_kind, Some(WaitingKind::Command));

    // Sending while waiting on a shell command is allowed.
    let msg = panoptes_dash_core::terminal::sanitize_message("status?").unwrap();
    adapter.send_message(&cmd, &msg, None).await.unwrap();
    assert_eq!(delivered.delivered().len(), 1);

    // A permission prompt wins in both poll and pre-send check.
    home.write_pid_file(
        &PidJson::new(pid, "sess-cmd")
            .set("cwd", "/Users/test/cmdproj")
            .set("status", "waiting")
            .set("waitingFor", "permission prompt"),
    );
    let polled = poll(&adapter).await;
    let waiting = find(&polled, "sess-cmd");
    assert_eq!(waiting.status, SessionStatus::WaitingForInput);
    assert_eq!(waiting.status_detail.as_deref(), Some("permission prompt"));
    assert_eq!(waiting.waiting_kind, None);

    let err = adapter.send_message(&cmd, &msg, None).await;
    assert!(
        matches!(
            err,
            Err(AdapterError::Send(SendError::WaitingForInput { .. }))
        ),
        "{err:?}"
    );
    assert_eq!(delivered.delivered().len(), 1);
}

#[tokio::test]
async fn claude_busy_long_bash_transitions_to_waiting_on_command_at_ten_seconds() {
    use panoptes_dash_protocol::WaitingKind;

    let home = ClaudeHome::new();
    let pid = live_pid();
    let started_ms = 1_796_212_800_000u64; // 2026-12-02T12:00:00Z
    home.write_pid_file(
        &PidJson::new(pid, "sess-long-bash")
            .set("cwd", "/Users/test/longbash")
            .set("status", "busy"),
    );
    let line = json!({
        "type": "assistant",
        "sessionId": "sess-long-bash",
        "timestamp": "2026-12-02T12:00:00Z",
        "message": {
            "role": "assistant",
            "content": [{
                "type": "tool_use",
                "id": "bash-99",
                "name": "Bash",
                "input": { "command": "cargo test --workspace" }
            }]
        }
    });
    home.write_transcript(
        "-Users-test-longbash",
        "sess-long-bash",
        &format!("{line}\n"),
    );

    let early = poll(&home.adapter_at(started_ms + 9_999)).await;
    let s_early = find(&early, "sess-long-bash");
    assert_eq!(s_early.status, SessionStatus::Working);
    assert_eq!(s_early.waiting_kind, None);

    let ready = poll(&home.adapter_at(started_ms + 10_000)).await;
    let s_ready = find(&ready, "sess-long-bash");
    assert_eq!(s_ready.status, SessionStatus::Working);
    assert_eq!(s_ready.waiting_kind, Some(WaitingKind::Command));
    assert_eq!(s_ready.status_detail.as_deref(), Some("shell command"));
}
