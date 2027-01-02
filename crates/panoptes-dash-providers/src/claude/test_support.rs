//! Shared builders and fixtures for the Claude provider tests.

use super::discovery::pid_file_path;
use super::line::TranscriptLine;
use super::state::ClaudeEnv;
use super::{AGENT_DISPLAY_NAME, AGENT_ID, ClaudeAdapter};
use panoptes_dash_core::clock::{FixedClock, SystemClock};
use panoptes_dash_core::error::StartSessionError;
use panoptes_dash_core::provider_support::CheckLaunch;
use panoptes_dash_core::provider_support::jsonl::LineSink;
use panoptes_dash_core::terminal::testing::FakeRunner;
use panoptes_dash_core::terminal::{CommandOutput, LaunchCommand};
use panoptes_dash_protocol::{SendMessageResult, SessionSnapshot, SessionStatus};
use proptest::prelude::*;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use tempfile::TempDir;

/// A pid that cannot belong to a running process (beyond macOS and Linux pid ranges).
pub(super) const DEAD_PID: u32 = 999_999_999;

/// `init`/`launchd`: a pid that is alive and is not the test process.
pub(super) const OTHER_LIVE_PID: u32 = 1;

/// The test process itself: a pid that is guaranteed alive.
pub(super) fn live_pid() -> u32 {
    std::process::id()
}

/// A temporary `~/.claude` directory.
pub(super) struct ClaudeHome {
    dir: TempDir,
}

impl ClaudeHome {
    pub fn new() -> Self {
        Self {
            dir: TempDir::new().expect("create temp dir"),
        }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.path().join("sessions")
    }

    /// An environment that reaches nothing outside this directory: no terminal, no process, and
    /// a `ps` that knows nothing.
    pub fn env(&self) -> ClaudeEnv {
        ClaudeEnv {
            deliver: Box::new(|_, verify| {
                verify()?;
                Ok(SendMessageResult {
                    ok: true,
                    delivery: Some("recorded".into()),
                })
            }),
            launch: Box::new(|_| Ok("recorded-terminal".into())),
            check_launch: Box::new(|_| Ok(())),
            terminate: Box::new(|_| Ok(())),
            runner: Arc::new(FakeRunner::new().on_program("ps", CommandOutput::failed(""))),
            clock: Arc::new(SystemClock),
        }
    }

    /// An adapter over this directory whose deliveries are recorded, never typed into a
    /// real terminal.
    pub fn adapter(&self) -> ClaudeAdapter {
        self.recording_adapter().0
    }

    /// Like [`Self::adapter`], with the clock fixed at `now_ms`.
    pub fn adapter_at(&self, now_ms: u64) -> ClaudeAdapter {
        let env = ClaudeEnv {
            clock: Arc::new(FixedClock(now_ms)),
            ..self.env()
        };
        ClaudeAdapter::with_env(self.path().to_path_buf(), env)
    }

    /// Like [`Self::adapter`], also returning the delivery recorder. `ps` never knows when a
    /// process started, so the PID-reuse check is skipped.
    pub fn recording_adapter(&self) -> (ClaudeAdapter, RecordingDelivery) {
        self.recording_adapter_with_ps(
            FakeRunner::new().on_program("ps", CommandOutput::failed("")),
        )
    }

    /// Like [`Self::recording_adapter`], with `ps` answered by `runner`.
    pub fn recording_adapter_with_ps(
        &self,
        runner: FakeRunner,
    ) -> (ClaudeAdapter, RecordingDelivery) {
        let recorder = RecordingDelivery::default();
        let sink = recorder.clone();
        let env = ClaudeEnv {
            deliver: Box::new(move |message, verify| {
                verify()?;
                sink.wait_for_turn();
                sink.record(&verify()?, message.as_str());
                Ok(SendMessageResult {
                    ok: true,
                    delivery: Some("recorded".into()),
                })
            }),
            runner: Arc::new(runner),
            ..self.env()
        };
        (
            ClaudeAdapter::with_env(self.path().to_path_buf(), env),
            recorder,
        )
    }

    /// An adapter whose launches are recorded instead of opening a real terminal.
    pub fn launching_adapter(&self) -> (ClaudeAdapter, RecordingLaunch) {
        let (adapter, launcher, _) = self.restarting_adapter();
        (adapter, launcher)
    }

    /// Like [`Self::launching_adapter`], also returning the recorder of stopped processes.
    /// No process is signalled: "stopping" one removes its pid file, as if it had exited.
    /// `ps` describes every process as a `claude` that has been running for an hour.
    pub fn restarting_adapter(&self) -> (ClaudeAdapter, RecordingLaunch, RecordingTerminate) {
        self.restarting_adapter_with_ps(ps_reporting("01:00:00\n", "claude\n"))
    }

    /// Like [`Self::restarting_adapter`], with `ps` answered by `runner`.
    pub fn restarting_adapter_with_ps(
        &self,
        runner: FakeRunner,
    ) -> (ClaudeAdapter, RecordingLaunch, RecordingTerminate) {
        let launcher = RecordingLaunch::default();
        let launch_sink = launcher.clone();
        let terminator = RecordingTerminate::default();
        let terminate_sink = terminator.clone();
        let sessions_dir = self.sessions_dir();
        let env = ClaudeEnv {
            launch: Box::new(move |cmd| {
                launch_sink.record(cmd);
                Ok("recorded-terminal".into())
            }),
            check_launch: launcher.checker(),
            terminate: Box::new(move |pid| {
                fs::remove_file(pid_file_path(&sessions_dir, pid)).unwrap();
                terminate_sink.record(pid);
                Ok(())
            }),
            runner: Arc::new(runner),
            ..self.env()
        };
        (
            ClaudeAdapter::with_env(self.path().to_path_buf(), env),
            launcher,
            terminator,
        )
    }

    pub fn write_pid_file(&self, file: &PidJson) {
        self.write_raw_pid_file(file.pid(), &file.to_string());
    }

    pub fn write_raw_pid_file(&self, pid: u32, body: &str) {
        self.write_raw_session_file(&format!("{pid}.json"), body);
    }

    pub fn write_raw_session_file(&self, name: &str, body: &str) {
        fs::create_dir_all(self.sessions_dir()).unwrap();
        fs::write(self.sessions_dir().join(name), body).unwrap();
    }

    /// Writes `projects/<project>/<session_id>.jsonl` and returns its path.
    pub fn write_transcript(&self, project: &str, session_id: &str, jsonl: &str) -> PathBuf {
        let dir = self.path().join("projects").join(project);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{session_id}.jsonl"));
        fs::write(&path, jsonl).unwrap();
        path
    }

    pub fn write_file(&self, rel: &str, body: &str) {
        let path = self.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
}

/// A `ps` that gives every process this elapsed time and this command line.
pub(super) fn ps_reporting(elapsed: &str, command: &str) -> FakeRunner {
    FakeRunner::new()
        .on_prefix(&["ps", "-o", "etime="], CommandOutput::ok(elapsed))
        .on_prefix(&["ps", "-ww", "-o", "args="], CommandOutput::ok(command))
}

/// Appends one JSON line to a transcript.
pub(super) fn append_line(path: &Path, line: &Value) {
    let mut content = fs::read_to_string(path).unwrap();
    content.push_str(&line.to_string());
    content.push('\n');
    fs::write(path, content).unwrap();
}

/// Sets a file's modification time.
pub(super) fn set_mtime(path: &Path, time: SystemTime) {
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

/// Contents of a `sessions/<pid>.json` file.
pub(super) struct PidJson(Map<String, Value>);

impl PidJson {
    pub fn new(pid: u32, session_id: &str) -> Self {
        let mut map = Map::new();
        map.insert("pid".into(), json!(pid));
        map.insert("sessionId".into(), json!(session_id));
        Self(map)
    }

    pub fn set(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.0.insert(key.into(), value.into());
        self
    }

    pub fn pid(&self) -> u32 {
        self.0["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .unwrap()
    }
}

impl fmt::Display for PidJson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", Value::Object(self.0.clone()))
    }
}

/// An idle Claude Code session as a caller would pass it to `send_message`.
pub(super) fn session_snapshot(session_id: &str, pid: Option<u32>) -> SessionSnapshot {
    SessionSnapshot {
        session_id: session_id.into(),
        agent_id: AGENT_ID.into(),
        agent_display_name: AGENT_DISPLAY_NAME.into(),
        title: "t".into(),
        status: SessionStatus::Idle,
        status_detail: None,
        waiting_kind: None,
        pending_question: None,
        cwd: None,
        pid,
        started_at_ms: None,
        updated_at_ms: 0,
        peer_name: None,
        group_id: None,
        usage: None,
        metadata: BTreeMap::new(),
    }
}

/// A message handed to the fake terminal delivery.
#[derive(Debug, Clone)]
pub(super) struct DeliveredMessage {
    pub session: SessionSnapshot,
    pub text: String,
}

type Hook = Box<dyn FnOnce() + Send>;

/// Fake terminal delivery that records every call.
#[derive(Clone, Default)]
pub(super) struct RecordingDelivery {
    delivered: Arc<Mutex<Vec<DeliveredMessage>>>,
    on_wait: Arc<Mutex<Option<Hook>>>,
}

impl RecordingDelivery {
    /// Runs `hook` while the next message waits for its turn to be typed.
    pub fn on_wait(&self, hook: impl FnOnce() + Send + 'static) {
        *self.on_wait.lock().unwrap() = Some(Box::new(hook));
    }

    fn wait_for_turn(&self) {
        if let Some(hook) = self.on_wait.lock().unwrap().take() {
            hook();
        }
    }

    fn record(&self, session: &SessionSnapshot, text: &str) {
        self.delivered.lock().unwrap().push(DeliveredMessage {
            session: session.clone(),
            text: text.to_string(),
        });
    }

    pub fn delivered(&self) -> Vec<DeliveredMessage> {
        self.delivered.lock().unwrap().clone()
    }
}

/// Fake terminal launcher that records every [`LaunchCommand`].
#[derive(Clone, Default)]
pub(super) struct RecordingLaunch {
    launched: Arc<Mutex<Vec<LaunchCommand>>>,
    refusal: Arc<Mutex<Option<StartSessionError>>>,
    on_check: Arc<Mutex<Option<Hook>>>,
}

impl RecordingLaunch {
    /// Has the check made ahead of a launch refuse with `err` from now on.
    pub fn refuse(&self, err: StartSessionError) {
        *self.refusal.lock().unwrap() = Some(err);
    }

    /// Runs `hook` during the next check made ahead of a launch.
    pub fn on_check(&self, hook: impl FnOnce() + Send + 'static) {
        *self.on_check.lock().unwrap() = Some(Box::new(hook));
    }

    fn checker(&self) -> CheckLaunch {
        let refusal = Arc::clone(&self.refusal);
        let on_check = Arc::clone(&self.on_check);
        Box::new(move |_| {
            if let Some(hook) = on_check.lock().unwrap().take() {
                hook();
            }
            refusal.lock().unwrap().clone().map_or(Ok(()), Err)
        })
    }

    fn record(&self, cmd: &LaunchCommand) {
        self.launched.lock().unwrap().push(cmd.clone());
    }

    pub fn launched(&self) -> Vec<LaunchCommand> {
        self.launched.lock().unwrap().clone()
    }
}

/// Fake process termination that records every pid it was asked to stop.
#[derive(Clone, Default)]
pub(super) struct RecordingTerminate {
    stopped: Arc<Mutex<Vec<u32>>>,
    on_stop: Arc<Mutex<Option<Hook>>>,
}

impl RecordingTerminate {
    /// Runs `hook` once the next process has been stopped.
    pub fn on_stop(&self, hook: impl FnOnce() + Send + 'static) {
        *self.on_stop.lock().unwrap() = Some(Box::new(hook));
    }

    fn record(&self, pid: u32) {
        self.stopped.lock().unwrap().push(pid);
        if let Some(hook) = self.on_stop.lock().unwrap().take() {
            hook();
        }
    }

    pub fn stopped(&self) -> Vec<u32> {
        self.stopped.lock().unwrap().clone()
    }
}

/// The JSON values of a JSONL fixture.
pub(super) fn fixture_values(jsonl: &str) -> Vec<Value> {
    jsonl
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture line is JSON"))
        .collect()
}

/// Folds `lines` into a fresh `S`.
pub(super) fn apply_lines<S: LineSink<Line = TranscriptLine>>(lines: &[Value]) -> S {
    let mut state = S::default();
    for value in lines {
        let line = TranscriptLine::parse(&value.to_string()).expect("line parses");
        state.apply(line);
    }
    state
}

const KEYS: &[&str] = &[
    "type",
    "subtype",
    "role",
    "content",
    "text",
    "name",
    "input",
    "id",
    "tool_use_id",
    "is_error",
    "usage",
    "model",
    "message",
    "to",
    "summary",
    "timestamp",
    "isMeta",
    "isSidechain",
    "input_tokens",
    "output_tokens",
    "cache_creation",
    "modelUsage",
    "totalCostUSD",
    "params",
    "betas",
    "compactMetadata",
    "postTokens",
    "sessionId",
    "cwd",
];

const TYPES: &[&str] = &[
    "user",
    "assistant",
    "system",
    "queue-operation",
    "custom-title",
    "ai-title",
    "summary",
    "agent-name",
    "last-prompt",
    "api-request",
    "cost-state",
    "text",
    "tool_use",
    "tool_result",
];

const WORDS: &[&str] = &[
    "",
    " ",
    "SendMessage",
    "<synthetic>",
    "claude-opus-5-5[1m]",
    "context-1m-2025",
    "2026-12-02T12:00:00Z",
    "{\"success\":true}",
    "This session is peer-x [1]",
    "<cross-session-message from=\"uds:/s\" from-name=\"p\">hi</cross-session-message>",
    "<cross-session-message from=\"",
    "<command-name>/x</command-name><command-args>a</command-args>",
    "<local-command-stdout>out</local-command-stdout>",
    "<system-reminder>r</system-reminder>",
    "local_command",
    "compact_boundary",
    "away_summary",
];

fn arb_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        prop::sample::select(WORDS).prop_map(Value::from),
        prop::sample::select(TYPES).prop_map(Value::from),
        ".{0,12}".prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 32, 6, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::vec((prop::sample::select(KEYS), inner), 0..6).prop_map(|fields| {
                Value::Object(
                    fields
                        .into_iter()
                        .map(|(key, value)| (key.to_string(), value))
                        .collect(),
                )
            }),
        ]
    })
}

fn arb_usage() -> impl Strategy<Value = Value> {
    prop::collection::vec(any::<u64>(), 6).prop_map(|n| {
        json!({
            "input_tokens": n[0],
            "output_tokens": n[1],
            "cache_read_input_tokens": n[2],
            "cache_creation_input_tokens": n[3],
            "cache_creation": { "ephemeral_1h_input_tokens": n[4] },
            "server_tool_use": { "web_search_requests": n[5] },
        })
    })
}

/// Arbitrary transcript lines: free text, arbitrary JSON, and objects shaped like real
/// lines (so they pass the serde layer) with arbitrary content.
pub(super) fn arb_line() -> impl Strategy<Value = String> {
    let word = || prop::sample::select(WORDS);
    let shaped = (
        (prop::sample::select(TYPES), word(), word(), word(), word()),
        (arb_json(), arb_json(), proptest::option::of(arb_usage())),
        (
            any::<bool>(),
            any::<bool>(),
            proptest::option::of(any::<f64>()),
        ),
    )
        .prop_map(|(words, values, flags)| {
            let (kind, subtype, role, id, model) = words;
            let (line_content, content, usage) = values;
            let (meta, sidechain, cost) = flags;
            json!({
                "type": kind,
                "subtype": subtype,
                "isMeta": meta,
                "isSidechain": sidechain,
                "timestamp": id,
                "content": line_content,
                "totalCostUSD": cost,
                "message": {
                    "role": role, "id": id, "model": model, "content": content, "usage": usage
                },
            })
            .to_string()
        });
    prop_oneof![
        1 => ".*",
        1 => arb_json().prop_map(|value| value.to_string()),
        4 => shaped,
    ]
}
