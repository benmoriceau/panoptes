//! Synthetic fixtures and test doubles for the Antigravity provider tests.

use super::state::AntigravityEnv;
use super::{AGENT_ID, AntigravityAdapter};
use panoptes_dash_core::clock::FixedClock;
use panoptes_dash_core::error::StartSessionError;
use panoptes_dash_core::provider_support::CheckLaunch;
use panoptes_dash_core::terminal::testing::FakeRunner;
use panoptes_dash_core::terminal::{CommandOutput, LaunchCommand};
use panoptes_dash_protocol::{SendMessageResult, SessionSnapshot, SessionStatus};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use tempfile::TempDir;

/// A PID that does not correspond to a running process.
pub(super) const DEAD_PID: u32 = 999_999_999;

/// `init`/`launchd`: a PID that is alive and is not this test process.
pub(super) const OTHER_LIVE_PID: u32 = 1;

/// Fixed timestamp used across deterministic unit tests (2026-12-10T06:30:00Z).
pub(super) const NOW_MS: u64 = 1_796_884_200_000;

/// This test process's PID (guaranteed alive).
pub(super) fn live_pid() -> u32 {
    std::process::id()
}

/// An exclusive `flock` held on a presence lockfile for the lifetime of this guard.
pub(super) struct HeldLock {
    file: File,
    pub path: PathBuf,
}

/// Releases the lock at once. Closing the file is not enough: a process that a parallel test is
/// just starting has a copy of it until it runs, and would keep the lock for that long.
#[cfg(unix)]
impl Drop for HeldLock {
    fn drop(&mut self) {
        let _ = rustix::fs::flock(&self.file, rustix::fs::FlockOperation::Unlock);
    }
}

/// Synthetic `~/.gemini` directory for isolated Antigravity provider tests.
pub(super) struct AntigravityHome {
    dir: TempDir,
}

impl AntigravityHome {
    pub fn new() -> Self {
        Self {
            dir: TempDir::new().expect("create temp dir"),
        }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn app_dir(&self, name: &str) -> PathBuf {
        let p = self.path().join(name);
        fs::create_dir_all(&p).unwrap();
        p
    }

    /// Creates a non-empty placeholder `conversation_summaries.db` so `read_summary_db`
    /// invokes `FakeRunner`'s scripted `sqlite3` / `python3` rules.
    pub fn write_db_stub(&self, app_dir: &str) -> PathBuf {
        let db = self.app_dir(app_dir).join("conversation_summaries.db");
        fs::write(&db, b"sqlite-stub").unwrap();
        db
    }

    pub fn write_annotation(&self, app_dir: &str, session_id: &str, body: &str) -> PathBuf {
        let dir = self.app_dir(app_dir).join("annotations");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{session_id}.pbtxt"));
        fs::write(&path, body).unwrap();
        path
    }

    pub fn write_transcript(&self, app_dir: &str, session_id: &str, steps: &[Value]) -> PathBuf {
        let path = self
            .app_dir(app_dir)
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
        fs::write(&path, body).unwrap();
        path
    }

    pub fn append_transcript(&self, path: &Path, steps: &[Value]) {
        let mut body = fs::read_to_string(path).unwrap();
        for step in steps {
            body.push_str(&step.to_string());
            body.push('\n');
        }
        fs::write(path, body).unwrap();
    }

    pub fn write_hub_daemon(&self, app_dir: &str, port: u16, pid: u32, version: &str) -> PathBuf {
        let dir = self.app_dir(app_dir).join("daemon");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("hub_{port}.json"));
        fs::write(
            &path,
            json!({
                "pid": pid,
                "httpsPort": port,
                "httpPort": port + 1,
                "lsVersion": version,
                "csrfToken": "synthetic-never-logged"
            })
            .to_string(),
        )
        .unwrap();
        path
    }

    pub fn write_lock_file(&self, app_dir: &str, session_id: &str) -> PathBuf {
        let dir = self.app_dir(app_dir).join("presence");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{session_id}.lock"));
        fs::write(&path, b"").unwrap();
        path
    }

    #[cfg(unix)]
    pub fn hold_lock(&self, app_dir: &str, session_id: &str) -> HeldLock {
        let path = self.write_lock_file(app_dir, session_id);
        let file = File::options().read(true).write(true).open(&path).unwrap();
        rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive)
            .expect("acquire exclusive flock on synthetic presence lock");
        HeldLock { file, path }
    }

    /// An environment that reaches no terminal or process, running commands through `runner`.
    pub fn env(&self, runner: FakeRunner) -> AntigravityEnv {
        AntigravityEnv {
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
            runner: Arc::new(runner),
            clock: Arc::new(FixedClock(NOW_MS)),
        }
    }

    pub fn recording_adapter(&self, runner: FakeRunner) -> (AntigravityAdapter, RecordingDelivery) {
        self.recording_adapter_shared(Arc::new(runner), NOW_MS)
    }

    pub fn recording_adapter_shared(
        &self,
        runner: Arc<FakeRunner>,
        now_ms: u64,
    ) -> (AntigravityAdapter, RecordingDelivery) {
        let recorder = RecordingDelivery::default();
        let sink = recorder.clone();
        let env = AntigravityEnv {
            deliver: Box::new(move |message, verify| {
                verify()?;
                sink.wait_for_turn();
                sink.record(&verify()?, message.as_str());
                Ok(SendMessageResult {
                    ok: true,
                    delivery: Some("recorded".into()),
                })
            }),
            runner,
            clock: Arc::new(FixedClock(now_ms)),
            ..self.env(FakeRunner::new())
        };
        (
            AntigravityAdapter::with_env(self.path().to_path_buf(), env),
            recorder,
        )
    }

    pub fn launching_adapter(&self) -> (AntigravityAdapter, RecordingLaunch) {
        self.launching_adapter_with(FakeRunner::new())
    }

    /// An adapter whose terminal launches are recorded, running commands through `runner`.
    pub fn launching_adapter_with(
        &self,
        runner: FakeRunner,
    ) -> (AntigravityAdapter, RecordingLaunch) {
        let (adapter, launcher, _) = self.restarting_adapter(runner);
        (adapter, launcher)
    }

    /// Like [`Self::launching_adapter_with`], also returning the recorder of stopped
    /// processes. No process is signalled; [`RecordingTerminate::on_stop`] says what stopping
    /// one changes.
    pub fn restarting_adapter(
        &self,
        runner: FakeRunner,
    ) -> (AntigravityAdapter, RecordingLaunch, RecordingTerminate) {
        let launcher = RecordingLaunch::default();
        let sink = launcher.clone();
        let terminator = RecordingTerminate::default();
        let terminate_sink = terminator.clone();
        let env = AntigravityEnv {
            launch: Box::new(move |cmd| {
                sink.record(cmd);
                Ok("recorded-terminal".into())
            }),
            check_launch: launcher.checker(),
            terminate: Box::new(move |pid| {
                terminate_sink.record(pid);
                Ok(())
            }),
            ..self.env(runner)
        };
        (
            AntigravityAdapter::with_env(self.path().to_path_buf(), env),
            launcher,
            terminator,
        )
    }
}

type RecordedDelivery = (String, Option<u32>, String);

type Hook = Box<dyn FnOnce() + Send>;

/// Records every delivered `(session_id, pid, message)` tuple instead of touching a terminal.
#[derive(Clone, Default)]
pub(super) struct RecordingDelivery {
    sent: Arc<Mutex<Vec<RecordedDelivery>>>,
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

    fn record(&self, session: &SessionSnapshot, message: &str) {
        self.sent.lock().unwrap().push((
            session.session_id.clone(),
            session.pid,
            message.to_string(),
        ));
    }

    pub fn take(&self) -> Vec<RecordedDelivery> {
        std::mem::take(&mut *self.sent.lock().unwrap())
    }
}

/// Records every [`LaunchCommand`] passed to the fake terminal launcher.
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

    pub fn take(&self) -> Vec<LaunchCommand> {
        std::mem::take(&mut *self.launched.lock().unwrap())
    }
}

/// Records every pid the fake process termination was asked to stop.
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

    pub fn take(&self) -> Vec<u32> {
        std::mem::take(&mut *self.stopped.lock().unwrap())
    }
}

pub(super) fn set_mtime_ms(path: &Path, ms: u64) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_millis(ms))
        .unwrap();
}

pub(super) fn lsof_output(entries: &[(u32, &Path)]) -> CommandOutput {
    let mut out = String::new();
    for (pid, path) in entries {
        out.push_str(&format!("p{pid}\nf12\nn{}\n", path.display()));
    }
    CommandOutput::ok(out)
}

pub(super) fn session_snapshot(session_id: &str, pid: Option<u32>) -> SessionSnapshot {
    SessionSnapshot {
        session_id: session_id.to_string(),
        agent_id: AGENT_ID.to_string(),
        agent_display_name: "Antigravity CLI".to_string(),
        title: "Synthetic session".to_string(),
        status: SessionStatus::Idle,
        status_detail: None,
        waiting_kind: None,
        pending_question: None,
        cwd: Some("/tmp/repo".to_string()),
        pid,
        started_at_ms: Some(NOW_MS - 60_000),
        updated_at_ms: NOW_MS - 1_000,
        peer_name: None,
        group_id: None,
        usage: None,
        metadata: BTreeMap::new(),
    }
}

pub(super) fn db_row(id: &str, overrides: Value) -> Value {
    let mut base = json!({
        "conversation_id": id,
        "title": "",
        "preview": "",
        "step_count": 2,
        "last_modified_time": "2026-12-10 06:29:00.000000+00:00",
        "workspace_uris": "[\"file:///tmp/fixture/repo\"]",
        "status": "CASCADE_RUN_STATUS_IDLE",
        "source": "",
        "project_id": "proj-1",
        "agent_name": "",
        "parent_conversation_id": "",
        "nesting_depth": 0,
        "not_fully_idle": 0,
        "killed": 0,
        "last_user_input_time": "",
        "app_data_dir": "antigravity",
        "group_id": ""
    });
    if let (Some(base_obj), Some(over_obj)) = (base.as_object_mut(), overrides.as_object()) {
        for (k, v) in over_obj {
            base_obj.insert(k.clone(), v.clone());
        }
    }
    base
}
