//! Integration tests for the built-in providers (`claude-code` and `antigravity`) wired through
//! [`register_builtin_providers`] and [`DashboardEngine`].

use panoptes_dash_core::adapter::{AdapterRegistry, PollContext};
use panoptes_dash_core::engine::DashboardEngine;
use panoptes_dash_core::error::SendError;
use panoptes_dash_protocol::{MessageRole, SessionStatus};
use panoptes_dash_providers::register_builtin_providers;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tempfile::TempDir;

const ALPHA: &str = "aaaa1111-0000-4000-8000-000000000001";
const BETA: &str = "aaaa2222-0000-4000-8000-000000000002";
const DEAD: &str = "bbbb3333-0000-4000-8000-000000000003";
const LIVE: &str = "cccc4444-0000-4000-8000-000000000004";

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::write(&target, fs::read(entry.path()).unwrap()).unwrap();
        }
    }
}

fn engine_for(claude_dir: PathBuf, antigravity_dir: PathBuf, recent_hours: u64) -> DashboardEngine {
    let mut registry = AdapterRegistry::new();
    let dirs = BTreeMap::from([
        ("claude-code".to_string(), claude_dir),
        ("antigravity".to_string(), antigravity_dir),
    ]);
    register_builtin_providers(&mut registry, &dirs);
    DashboardEngine::new(
        registry,
        PollContext { recent_hours },
        Duration::from_secs(1),
    )
}

#[tokio::test]
async fn claude_provider_polls_live_closed_and_transcript_sessions() {
    let dir = TempDir::new().unwrap();
    let claude_dir = dir.path().join("claude");
    copy_tree(&fixtures_dir().join("claude"), &claude_dir);
    let pid = std::process::id();
    let record = json!({
        "pid": pid,
        "sessionId": LIVE,
        "cwd": "/tmp/fixture/live",
        "kind": "interactive",
        "name": "live-one",
        "nameSource": "derived",
        "status": "idle",
        "statusUpdatedAt": 1_764_590_000_000u64
    });
    fs::write(
        claude_dir.join("sessions").join(format!("{pid}.json")),
        record.to_string(),
    )
    .unwrap();

    let mut engine = engine_for(claude_dir.clone(), dir.path().join("empty_agy"), 24);
    let svc = engine.conversation_service();
    let state = engine.tick_once().await;

    assert_eq!(state.counts.total, 4);
    assert_eq!(state.counts.idle, 1);
    assert_eq!(state.counts.close, 3);
    assert!(state.errors.is_empty(), "{:?}", state.errors);

    let live = state
        .sessions
        .iter()
        .find(|s| s.session_id == LIVE)
        .unwrap();
    assert_eq!(live.status, SessionStatus::Idle);
    assert_eq!(live.pid, Some(pid));
    assert_eq!(live.peer_name.as_deref(), Some("live-one"));

    let alpha = state
        .sessions
        .iter()
        .find(|s| s.session_id == ALPHA)
        .unwrap();
    assert_eq!(alpha.status, SessionStatus::Close);
    assert_eq!(alpha.title, "Alpha parser refactor");
    assert_eq!(
        alpha.usage.as_ref().and_then(|u| u.model.as_deref()),
        Some("claude-sonnet-4-5")
    );

    let dead = state
        .sessions
        .iter()
        .find(|s| s.session_id == DEAD)
        .unwrap();
    assert_eq!(dead.status, SessionStatus::Close);
    assert_eq!(dead.status_detail.as_deref(), Some("process exited"));

    let conv = svc.get_conversation("claude-code", ALPHA).await.unwrap();
    let roles: Vec<MessageRole> = conv.messages.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        [
            MessageRole::User,
            MessageRole::Assistant,
            MessageRole::Tool,
            MessageRole::Tool,
            MessageRole::Assistant
        ]
    );

    let mut zero_recent = engine_for(claude_dir, dir.path().join("empty_agy"), 0);
    let state = zero_recent.tick_once().await;
    let mut ids: Vec<&str> = state
        .sessions
        .iter()
        .map(|s| s.session_id.as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, [DEAD, LIVE]);
    assert!(state.sessions.iter().all(|s| s.session_id != BETA));
}

#[cfg(unix)]
fn write_transcript(app_dir: &Path, session_id: &str, steps: &[Value]) {
    let path = app_dir
        .join("brain")
        .join(session_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut body = String::new();
    for step in steps {
        body.push_str(&step.to_string());
        body.push('\n');
    }
    fs::write(path, body).unwrap();
}

#[cfg(unix)]
fn write_annotation(app_dir: &Path, session_id: &str, body: &str) {
    let dir = app_dir.join("annotations");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{session_id}.pbtxt")), body).unwrap();
}

#[cfg(unix)]
fn spawn_flock_holder(lock_path: &Path) -> KillOnDrop {
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    let script = r#"import fcntl, sys, time
f = open(sys.argv[1], "w")
fcntl.flock(f.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
print("locked", flush=True)
while True:
    time.sleep(60)"#;
    let mut child = Command::new("python3")
        .args(["-c", script])
        .arg(lock_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("python3 starts to hold synthetic flock");
    let stdout = child.stdout.take().unwrap();
    let mut line = String::new();
    BufReader::new(stdout).read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "locked");
    KillOnDrop(child)
}

#[cfg(unix)]
fn populate_summary_db(db_path: &Path, sql_script: &str) {
    let py = r#"import sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
conn.executescript(sys.argv[2])
conn.commit()
conn.close()"#;
    let out = Command::new("python3")
        .args(["-c", py])
        .arg(db_path)
        .arg(sql_script)
        .output()
        .expect("python3 creates synthetic SQLite db");
    assert!(
        out.status.success(),
        "failed to create synthetic db: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(unix)]
fn setup_antigravity_fixture() -> (TempDir, PathBuf, KillOnDrop) {
    let dir = TempDir::new().unwrap();
    let agy_dir = dir.path().join("antigravity_home");
    let app_dir = agy_dir.join("antigravity");
    fs::create_dir_all(&app_dir).unwrap();

    let lock_path = app_dir.join("presence").join("agy-ide-live-1111.lock");
    let holder = spawn_flock_holder(&lock_path);
    let holder_pid = holder.0.id();

    let daemon_dir = app_dir.join("daemon");
    fs::create_dir_all(&daemon_dir).unwrap();
    fs::write(
        daemon_dir.join("hub_61697.json"),
        json!({
            "pid": holder_pid,
            "httpsPort": 61697,
            "httpPort": 61698,
            "lsVersion": "2.0.0",
            "csrfToken": "fixture-token"
        })
        .to_string(),
    )
    .unwrap();

    let now_rfc = jiff::Timestamp::now().to_string();
    let sql = format!(
        r#"
        CREATE TABLE conversation_summaries (
            conversation_id TEXT PRIMARY KEY,
            title TEXT NOT NULL DEFAULT '',
            preview TEXT NOT NULL DEFAULT '',
            step_count INTEGER NOT NULL DEFAULT 0,
            last_modified_time DATETIME NOT NULL,
            workspace_uris TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT '',
            source TEXT NOT NULL DEFAULT '',
            project_id TEXT NOT NULL DEFAULT '',
            agent_name TEXT NOT NULL DEFAULT '',
            parent_conversation_id TEXT NOT NULL DEFAULT '',
            nesting_depth INTEGER NOT NULL DEFAULT 0,
            not_fully_idle NUMERIC NOT NULL DEFAULT 0,
            killed NUMERIC NOT NULL DEFAULT 0,
            last_user_input_time DATETIME NOT NULL DEFAULT '',
            app_data_dir TEXT NOT NULL DEFAULT '',
            group_id TEXT NOT NULL DEFAULT ''
        );
        INSERT INTO conversation_summaries (
            conversation_id, title, step_count, last_modified_time, workspace_uris,
            status, source, app_data_dir
        ) VALUES
        ('agy-ide-live-1111', 'IDE live session', 3, '{now_rfc}', '["file:///tmp/fixture/ide"]', 'CASCADE_RUN_STATUS_IDLE', '', 'antigravity'),
        ('agy-cli-closed-2222', 'CLI closed session', 2, '{now_rfc}', '["file:///tmp/fixture/cli"]', 'CASCADE_RUN_STATUS_IDLE', 'CORTEX_TRAJECTORY_SOURCE_CLI', 'antigravity-cli');
        INSERT INTO conversation_summaries (
            conversation_id, title, step_count, last_modified_time, workspace_uris,
            status, source, agent_name, parent_conversation_id, nesting_depth, app_data_dir
        ) VALUES
        ('agy-sub-3333', 'Subagent browser check', 2, '{now_rfc}', '["file:///tmp/fixture/ide"]', 'CASCADE_RUN_STATUS_IDLE', '', 'browser', 'agy-ide-live-1111', 1, 'antigravity');
        "#
    );
    populate_summary_db(&app_dir.join("conversation_summaries.db"), &sql);
    write_annotation(
        &app_dir,
        "agy-cli-closed-2222",
        "title: \"CLI custom title\"\n",
    );

    write_transcript(
        &app_dir,
        "agy-ide-live-1111",
        &[
            json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "created_at": now_rfc,
                "content": "<USER_REQUEST>\nInspect workspace\n</USER_REQUEST>\n<ADDITIONAL_METADATA>skip</ADDITIONAL_METADATA>"
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "created_at": now_rfc,
                "model": "gemini-4-carbon-high",
                "input_tokens": 1200,
                "output_tokens": 300,
                "content": "Running checks now.",
                "tool_calls": [{ "name": "read_file", "args": { "Path": "\"/tmp/fixture/ide/README.md\"" } }]
            }),
            json!({
                "step_index": 2,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": now_rfc,
                "tool_calls": [{
                    "name": "run_command",
                    "args": { "CommandLine": "\"panoptes send --from agy-ide-live-1111 agy-sub-3333 \\\"Check subagent output\\\"\"" }
                }]
            }),
        ],
    );
    write_transcript(
        &app_dir,
        "agy-cli-closed-2222",
        &[json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "created_at": now_rfc,
            "content": "<USER_REQUEST>\nRun CLI job\n</USER_REQUEST>"
        })],
    );
    write_transcript(
        &app_dir,
        "agy-sub-3333",
        &[json!({
            "step_index": 0,
            "type": "PLANNER_RESPONSE",
            "created_at": now_rfc,
            "content": "Subagent done."
        })],
    );

    (dir, agy_dir, holder)
}

#[cfg(unix)]
#[tokio::test]
async fn antigravity_provider_polls_sessions_conversations_clusters_and_refusals() {
    let (dir, agy_dir, _holder) = setup_antigravity_fixture();
    let mut engine = engine_for(dir.path().join("empty_claude"), agy_dir.clone(), 24);
    let svc = engine.conversation_service();
    let state = engine.tick_once().await;

    assert!(state.errors.is_empty(), "{:?}", state.errors);
    assert!(state.providers.iter().any(|p| p.agent_id == "claude-code"));
    assert!(state.providers.iter().any(|p| p.agent_id == "antigravity"));

    let ide = state
        .sessions
        .iter()
        .find(|s| s.session_id == "agy-ide-live-1111")
        .unwrap();
    assert_eq!(ide.agent_id, "antigravity");
    assert_eq!(ide.agent_display_name, "Antigravity IDE");
    assert_eq!(ide.status, SessionStatus::Idle);
    assert_eq!(
        ide.usage.as_ref().and_then(|u| u.model.as_deref()),
        Some("gemini-4-carbon-high")
    );
    assert_eq!(ide.usage.as_ref().map(|u| u.total_tokens), Some(1500));

    let cli = state
        .sessions
        .iter()
        .find(|s| s.session_id == "agy-cli-closed-2222")
        .unwrap();
    assert_eq!(cli.agent_display_name, "Antigravity CLI");
    assert_eq!(cli.title, "CLI custom title");
    assert_eq!(cli.status, SessionStatus::Close);

    assert_eq!(state.links.len(), 1);
    assert_eq!(state.groups.len(), 1);

    let conv = svc
        .get_conversation("antigravity", "agy-ide-live-1111")
        .await
        .unwrap();
    assert_eq!(conv.messages[0].role, MessageRole::User);
    assert_eq!(conv.messages[0].content, "Inspect workspace");
    assert_eq!(conv.messages[1].role, MessageRole::Assistant);
    assert_eq!(conv.messages[2].role, MessageRole::Tool);
    assert_eq!(conv.messages[2].label.as_deref(), Some("read_file"));

    let closed_err = svc.send_message(cli, "Continue").await.unwrap_err();
    assert!(matches!(closed_err, SendError::Closed), "{closed_err:?}");

    let ide_err = svc.send_message(ide, "Continue").await.unwrap_err();
    assert!(ide_err.to_string().contains("Antigravity IDE"), "{ide_err}");

    let mut zero_recent = engine_for(dir.path().join("empty_claude"), agy_dir, 0);
    let state = zero_recent.tick_once().await;
    assert_eq!(state.sessions.len(), 1);
    assert_eq!(state.sessions[0].session_id, "agy-ide-live-1111");
}

#[cfg(unix)]
#[tokio::test]
async fn antigravity_keeps_valid_rows_next_to_unexpected_sqlite_types() {
    let dir = TempDir::new().unwrap();
    let agy_dir = dir.path().join("antigravity_home");
    let app_dir = agy_dir.join("antigravity");
    fs::create_dir_all(&app_dir).unwrap();
    let now_rfc = jiff::Timestamp::now().to_string();
    let sql = format!(
        r#"
        CREATE TABLE conversation_summaries (
            conversation_id TEXT PRIMARY KEY,
            title TEXT NOT NULL DEFAULT '',
            preview TEXT NOT NULL DEFAULT '',
            step_count INTEGER NOT NULL DEFAULT 0,
            last_modified_time DATETIME NOT NULL,
            workspace_uris TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT '',
            source TEXT NOT NULL DEFAULT '',
            project_id TEXT NOT NULL DEFAULT '',
            agent_name TEXT NOT NULL DEFAULT '',
            parent_conversation_id TEXT NOT NULL DEFAULT '',
            nesting_depth INTEGER NOT NULL DEFAULT 0,
            not_fully_idle NUMERIC NOT NULL DEFAULT 0,
            killed NUMERIC NOT NULL DEFAULT 0,
            last_user_input_time DATETIME NOT NULL DEFAULT '',
            app_data_dir TEXT NOT NULL DEFAULT '',
            group_id TEXT NOT NULL DEFAULT ''
        );
        INSERT INTO conversation_summaries (
            conversation_id, title, step_count, last_modified_time, status
        ) VALUES
        ('agy-good-5555', 'Typed as expected', 2, '{now_rfc}', 'CASCADE_RUN_STATUS_IDLE'),
        ('agy-odd-6666', 'Odd types', 2.5, 1796884140, 'CASCADE_RUN_STATUS_IDLE');
        "#
    );
    populate_summary_db(&app_dir.join("conversation_summaries.db"), &sql);

    let mut engine = engine_for(dir.path().join("empty_claude"), agy_dir, 24);
    let state = engine.tick_once().await;
    let good = state
        .sessions
        .iter()
        .find(|s| s.session_id == "agy-good-5555")
        .unwrap_or_else(|| panic!("row missing from {state:#?}"));
    assert_eq!(good.title, "Typed as expected");
}
