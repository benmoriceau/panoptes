//! Synchronous core behind [`super::AntigravityAdapter`]: caching, discovery, snapshot
//! construction, link building, transcript reading, verified CLI message delivery, and
//! launching new or resumed CLI sessions.

use super::AGENT_ID;
use super::annotations::{AnnotationData, parse_annotation_pbtxt};
use super::conversation::ConversationState;
use super::discovery::{
    AppDir, HubDaemonRecord, ProcessKind, discover_app_dirs, inspect_process_kind, is_lock_held,
    is_valid_session_id, list_annotation_files, list_brain_transcripts, list_presence_locks,
    query_lock_owners, read_live_hub_daemons, transcript_path,
};
use super::peers::{LinkActivity, build_links};
use super::resume::{resume_args, verify_restart_target, verify_resume_target};
use super::send::verify_send_target;
use super::snapshot::{CandidateInputs, RankedSnapshot, build_snapshot, deduplicate_snapshots};
use super::summary_db::{DbStamp, DbSummaryRow, parse_timestamp_ms, read_summary_db};
use super::transcript::TranscriptMetadata;
use panoptes_dash_core::adapter::{AdapterError, AdapterResult, LaunchOptions, PollContext};
use panoptes_dash_core::clock::{Clock, SystemClock};
use panoptes_dash_core::error::{
    RestartSessionError, ResumeSessionError, SendError, SetModelError, StartSessionError,
};
use panoptes_dash_core::provider_support::jsonl::{IncrementalFile, modified_ms, refresh_cached};
use panoptes_dash_core::provider_support::process::{is_process_alive, validate_model_name};
use panoptes_dash_core::provider_support::{
    CheckLaunch, Deliver, Launch, Terminate, lock_cache_or_reset, resolve_launch_cwd,
    system_check_launch, system_deliver, system_launch, system_terminate,
};
use panoptes_dash_core::terminal::{
    CommandRunner, CommandSpec, LaunchCommand, SanitizedMessage, SystemRunner, sanitize_message,
};
use panoptes_dash_protocol::{
    ModelOption, ProviderQuota, RestartSessionResult, ResumeSessionResult, SendMessageResult,
    SessionConversation, SessionLink, SessionSnapshot, SessionStatus, SetModelResult,
    StartSessionParams, StartSessionResult,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

const MS_PER_HOUR: u64 = 3_600_000;

/// How long a failed `lsof` or `ps` lookup for a presence lock is not retried. Polls run every
/// second and those commands can take seconds on a busy machine, so retrying every poll would
/// keep each one past the engine's poll timeout.
pub(super) const LOCK_PROBE_RETRY_MS: u64 = 30_000;

/// External dependencies of [`AntigravityState`], replaced by fakes in tests.
pub(super) struct AntigravityEnv {
    pub deliver: Deliver,
    pub launch: Launch,
    /// Tells whether `launch` would be refused, before a session is stopped to be relaunched.
    pub check_launch: CheckLaunch,
    pub terminate: Terminate,
    pub runner: Arc<dyn CommandRunner>,
    pub clock: Arc<dyn Clock>,
}

impl AntigravityEnv {
    pub fn system() -> Self {
        Self {
            deliver: system_deliver(),
            launch: system_launch(),
            check_launch: system_check_launch(),
            terminate: system_terminate(),
            runner: Arc::new(SystemRunner::new()),
            clock: Arc::new(SystemClock),
        }
    }
}

#[derive(Default)]
struct CachedDb {
    stamp: DbStamp,
    rows: HashMap<String, DbSummaryRow>,
}

#[derive(Default)]
struct CachedAnnotation {
    len: u64,
    mtime_ms: u64,
    data: AnnotationData,
}

#[derive(Debug, Clone, Copy)]
struct CachedLockOwner {
    pid: u32,
    /// `None` while `ps` has not told what the process is.
    kind: Option<ProcessKind>,
}

#[derive(Default)]
pub(super) struct AntigravityCache {
    dbs: HashMap<PathBuf, CachedDb>,
    annotations: HashMap<PathBuf, CachedAnnotation>,
    lock_owners: HashMap<PathBuf, CachedLockOwner>,
    /// When a failed lock-owner lookup may run again (ms), per presence lock.
    probe_retry_at: HashMap<PathBuf, u64>,
    transcripts: HashMap<PathBuf, IncrementalFile<TranscriptMetadata>>,
    conversations: HashMap<PathBuf, IncrementalFile<ConversationState>>,
    session_transcripts: HashMap<String, PathBuf>,
    link_activities: HashMap<String, LinkActivity>,
}

/// Shared state behind [`super::AntigravityAdapter`].
pub(super) struct AntigravityState {
    root_dir: PathBuf,
    cache: Mutex<AntigravityCache>,
    env: AntigravityEnv,
}

impl AntigravityState {
    pub fn new(root_dir: PathBuf, env: AntigravityEnv) -> Self {
        Self {
            root_dir,
            cache: Mutex::new(AntigravityCache::default()),
            env,
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.env.clock.now_ms()
    }

    pub fn poll_quota(&self) -> Vec<ProviderQuota> {
        super::quota::poll_quota(self.env.runner.as_ref())
    }

    fn lock_cache(&self) -> MutexGuard<'_, AntigravityCache> {
        lock_cache_or_reset(&self.cache, "Antigravity")
    }

    pub fn poll_sessions(
        &self,
        ctx: PollContext,
        now_ms: u64,
    ) -> AdapterResult<Vec<SessionSnapshot>> {
        let app_dirs = discover_app_dirs(&self.root_dir).map_err(|err| {
            AdapterError::io(format!("cannot list {}", self.root_dir.display()), err)
        })?;
        if app_dirs.is_empty() {
            return Ok(Vec::new());
        }
        let cutoff_ms = now_ms.saturating_sub(ctx.recent_hours.saturating_mul(MS_PER_HOUR));

        let mut raw_dirs = Vec::with_capacity(app_dirs.len());
        let mut all_held_locks = Vec::new();
        for app_dir in app_dirs {
            let db_rows = self.refresh_db(&app_dir.path);
            let locks = list_presence_locks(&app_dir.path);
            let mut held_locks = HashSet::new();
            for (id, path) in &locks {
                if is_lock_held(path) {
                    held_locks.insert(id.clone());
                    all_held_locks.push(path.clone());
                }
            }
            let lock_map: HashMap<String, PathBuf> = locks.into_iter().collect();
            let annotations = list_annotation_files(&app_dir.path);
            let transcripts = list_brain_transcripts(&app_dir.path);
            let hub_daemons = read_live_hub_daemons(&app_dir.path);
            raw_dirs.push(DirScan {
                app_dir,
                db_rows,
                lock_map,
                held_locks,
                annotations,
                transcripts,
                hub_daemons,
            });
        }

        let lock_owners = self.resolve_lock_owners(&raw_dirs, &all_held_locks, now_ms);
        let live_sessions = compute_live_sessions(&raw_dirs, &lock_owners);

        let mut guard = self.lock_cache();
        let mut candidates: Vec<RankedSnapshot> = Vec::new();

        for (app_dir_rank, scan) in raw_dirs.into_iter().enumerate() {
            let mut annotation_map: HashMap<String, PathBuf> = HashMap::new();
            for (id, path) in scan.annotations {
                annotation_map.insert(id, path);
            }
            let mut transcript_map: HashMap<String, PathBuf> = HashMap::new();
            for (id, path) in scan.transcripts {
                guard
                    .session_transcripts
                    .entry(id.clone())
                    .or_insert_with(|| path.clone());
                transcript_map.insert(id, path);
            }

            let mut session_ids = BTreeSet::new();
            if let Some(rows) = &scan.db_rows {
                session_ids.extend(rows.keys().cloned());
            }
            session_ids.extend(scan.held_locks.iter().cloned());
            session_ids.extend(annotation_map.keys().cloned());
            session_ids.extend(transcript_map.keys().cloned());

            let primary_hub = scan.hub_daemons.first();

            for session_id in session_ids {
                let db_row = scan.db_rows.as_ref().and_then(|m| m.get(&session_id));
                let lock_held = scan.held_locks.contains(&session_id);
                let owner = lock_held
                    .then(|| scan.lock_map.get(&session_id))
                    .flatten()
                    .and_then(|p| lock_owners.get(p));
                let owner_pid = owner.map(|o| o.pid);
                let hub_pids: HashSet<u32> = scan.hub_daemons.iter().map(|h| h.pid).collect();
                let proc_kind = owner.and_then(|o| {
                    if hub_pids.contains(&o.pid) {
                        Some(ProcessKind::AgyHub)
                    } else {
                        o.kind
                    }
                });

                let ann_data = annotation_map
                    .get(&session_id)
                    .and_then(|path| refresh_annotation(&mut guard.annotations, path))
                    .cloned();

                let tr_path = transcript_map
                    .get(&session_id)
                    .cloned()
                    .unwrap_or_else(|| transcript_path(&scan.app_dir.path, &session_id));
                let tr_mtime = fs::metadata(&tr_path).ok().map(|m| modified_ms(&m));

                let parent_is_live = db_row
                    .map(|row| row.parent_conversation_id.trim())
                    .filter(|id| !id.is_empty())
                    .is_some_and(|parent_id| live_sessions.contains(parent_id));

                // Skip parsing transcripts of obviously stale closed sessions to keep polls fast.
                let db_recent_or_active = db_row.is_none_or(|row| {
                    super::snapshot::is_db_active(row)
                        || (ctx.recent_hours > 0
                            && parse_timestamp_ms(&row.last_modified_time)
                                .is_none_or(|ts| ts >= cutoff_ms))
                });
                let should_read_transcript = lock_held
                    || ((primary_hub.is_some() || parent_is_live)
                        && db_row.is_some_and(super::snapshot::is_db_active))
                    || (ctx.recent_hours > 0
                        && tr_mtime.is_some_and(|m| m >= cutoff_ms)
                        && db_recent_or_active);

                let tr_meta = if should_read_transcript && tr_path.is_file() {
                    refresh_cached(&mut guard.transcripts, &tr_path, "Antigravity")
                } else {
                    None
                };

                // A CLI conversation never runs in the IDE hub: one whose DB row still says it is
                // running after its `agy` process died is stale, not a background hub session.
                let hub_for_session = primary_hub.filter(|_| {
                    proc_kind != Some(ProcessKind::AgyCli)
                        && !db_row.is_some_and(super::snapshot::is_cli_row)
                        && (db_row.is_some_and(super::snapshot::is_db_active)
                            || proc_kind == Some(ProcessKind::AgyHub)
                            || (!lock_held
                                && scan.app_dir.kind != super::discovery::AppDirKind::Cli))
                });

                if let Some(ranked) = build_snapshot(CandidateInputs {
                    session_id: &session_id,
                    app_dir_kind: scan.app_dir.kind,
                    app_dir_rank,
                    db: db_row,
                    annotation: ann_data.as_ref(),
                    transcript: tr_meta,
                    transcript_path: tr_mtime.is_some().then_some(tr_path.as_path()),
                    transcript_mtime_ms: tr_mtime,
                    lock_held,
                    owner_pid,
                    proc_kind,
                    hub_daemon: hub_for_session,
                    parent_is_live,
                    recent_hours: ctx.recent_hours,
                    cutoff_ms,
                    now_ms,
                }) {
                    candidates.push(ranked);
                }
            }
        }

        // Links and the conversation view use the same copy of each session as its snapshot.
        let kept = deduplicate_snapshots(candidates);
        let mut child_counts: HashMap<String, usize> = HashMap::new();
        for ranked in &kept {
            if let Some(parent_id) = &ranked.parent_session_id {
                *child_counts.entry(parent_id.clone()).or_insert(0) += 1;
            }
        }
        let mut link_activities = HashMap::with_capacity(kept.len());
        let mut sessions = Vec::with_capacity(kept.len());
        for mut ranked in kept {
            let session_id = ranked.snapshot.session_id.clone();
            if let Some(&count) = child_counts.get(&session_id)
                && count > 0
            {
                ranked.snapshot.metadata.insert(
                    "subagent_count".to_string(),
                    serde_json::Value::Number(count.into()),
                );
            }
            if let Some(path) = ranked.transcript_path {
                guard.session_transcripts.insert(session_id.clone(), path);
            }
            link_activities.insert(session_id, ranked.activity);
            sessions.push(ranked.snapshot);
        }
        guard.link_activities = link_activities;
        Ok(sessions)
    }

    /// The owner of every held presence lock that is known, from the cache or from fresh
    /// `lsof` and `ps` lookups.
    ///
    /// A lookup is claimed before it runs, and one that fails is not retried for
    /// [`LOCK_PROBE_RETRY_MS`], so neither the next poll nor one overlapping a slow lookup runs
    /// it again. An owner whose process kind `ps` could not tell is kept with no kind, and only
    /// `ps` is retried for it.
    fn resolve_lock_owners(
        &self,
        scans: &[DirScan],
        held_locks: &[PathBuf],
        now_ms: u64,
    ) -> HashMap<PathBuf, CachedLockOwner> {
        let held: HashSet<&PathBuf> = held_locks.iter().collect();
        let (mut owners, to_probe) = {
            let mut guard = self.lock_cache();
            let cache = &mut *guard;
            cache
                .lock_owners
                .retain(|path, owner| held.contains(path) && is_process_alive(owner.pid));
            cache.probe_retry_at.retain(|path, _| held.contains(path));
            let to_probe: HashSet<PathBuf> = held_locks
                .iter()
                .filter(|path| {
                    cache
                        .lock_owners
                        .get(*path)
                        .is_none_or(|owner| owner.kind.is_none())
                        && cache
                            .probe_retry_at
                            .get(*path)
                            .is_none_or(|&retry_at| now_ms >= retry_at)
                })
                .cloned()
                .collect();
            for path in &to_probe {
                cache
                    .probe_retry_at
                    .insert(path.clone(), now_ms.saturating_add(LOCK_PROBE_RETRY_MS));
            }
            (cache.lock_owners.clone(), to_probe)
        };
        if to_probe.is_empty() {
            return owners;
        }

        let unowned: Vec<PathBuf> = to_probe
            .iter()
            .filter(|path| !owners.contains_key(*path))
            .cloned()
            .collect();
        if !unowned.is_empty() {
            match query_lock_owners(&*self.env.runner, &unowned) {
                Ok(found) => {
                    for (path, pid) in found {
                        owners.insert(path, CachedLockOwner { pid, kind: None });
                    }
                }
                Err(err) => tracing::debug!(%err, "lsof lock-owner inspection unavailable"),
            }
        }

        let mut kinds: HashMap<u32, Option<ProcessKind>> = HashMap::new();
        for scan in scans {
            let hub_pids: HashSet<u32> = scan.hub_daemons.iter().map(|h| h.pid).collect();
            for path in scan
                .lock_map
                .values()
                .filter(|path| to_probe.contains(*path))
            {
                let Some(owner) = owners.get_mut(path) else {
                    continue;
                };
                let pid = owner.pid;
                owner.kind = *kinds.entry(pid).or_insert_with(|| {
                    inspect_process_kind(&*self.env.runner, pid, &hub_pids)
                        .inspect_err(
                            |err| tracing::debug!(pid, %err, "ps process inspection failed"),
                        )
                        .ok()
                });
            }
        }

        let mut guard = self.lock_cache();
        for path in &to_probe {
            if let Some(owner) = owners.get(path) {
                guard.lock_owners.insert(path.clone(), *owner);
                if owner.kind.is_some() {
                    guard.probe_retry_at.remove(path);
                }
            }
        }
        owners
    }

    fn refresh_db(&self, app_dir: &Path) -> Option<HashMap<String, DbSummaryRow>> {
        let db_path = app_dir.join("conversation_summaries.db");
        if !db_path.is_file() {
            return Some(HashMap::new());
        }
        let stamp = DbStamp::of(&db_path);
        {
            let guard = self.lock_cache();
            if let Some(cached) = guard.dbs.get(&db_path)
                && cached.stamp == stamp
            {
                return Some(cached.rows.clone());
            }
        }
        let Some(rows) = read_summary_db(&*self.env.runner, &db_path) else {
            // Keep the last good rows (the DB may just be busy): the stamp is left unchanged,
            // so the next poll reads it again.
            return self
                .lock_cache()
                .dbs
                .get(&db_path)
                .map(|cached| cached.rows.clone());
        };
        let mut guard = self.lock_cache();
        guard.dbs.insert(
            db_path,
            CachedDb {
                stamp,
                rows: rows.clone(),
            },
        );
        Some(rows)
    }

    pub fn poll_links(&self, sessions: &[SessionSnapshot]) -> Vec<SessionLink> {
        let guard = self.lock_cache();
        build_links(&guard.link_activities, sessions)
    }

    pub fn conversation(&self, session_id: &str) -> AdapterResult<SessionConversation> {
        let empty = || SessionConversation {
            agent_id: AGENT_ID.to_string(),
            session_id: session_id.to_string(),
            messages: Vec::new(),
        };
        if !is_valid_session_id(session_id) {
            return Ok(empty());
        }
        let Some(path) = self.find_transcript(session_id)? else {
            return Ok(empty());
        };

        let mut guard = self.lock_cache();
        let file = guard.conversations.entry(path.clone()).or_default();
        match file.refresh(&path).map(|state| state.messages()) {
            Ok(messages) => Ok(SessionConversation {
                messages,
                ..empty()
            }),
            Err(err) => {
                guard.conversations.remove(&path);
                if err.kind() == io::ErrorKind::NotFound {
                    Ok(empty())
                } else {
                    Err(AdapterError::io(
                        format!("cannot read {}", path.display()),
                        err,
                    ))
                }
            }
        }
    }

    fn find_transcript(&self, session_id: &str) -> AdapterResult<Option<PathBuf>> {
        if let Some(cached) = self
            .lock_cache()
            .session_transcripts
            .get(session_id)
            .cloned()
            && cached.is_file()
        {
            return Ok(Some(cached));
        }
        let app_dirs = discover_app_dirs(&self.root_dir).map_err(|err| {
            AdapterError::io(format!("cannot list {}", self.root_dir.display()), err)
        })?;
        for dir in app_dirs {
            let candidate = transcript_path(&dir.path, session_id);
            if candidate.is_file() {
                self.lock_cache()
                    .session_transcripts
                    .insert(session_id.to_string(), candidate.clone());
                return Ok(Some(candidate));
            }
        }
        Ok(None)
    }

    pub fn send(
        &self,
        session: &SessionSnapshot,
        message: &SanitizedMessage,
    ) -> Result<SendMessageResult, SendError> {
        let app_dirs = discover_app_dirs(&self.root_dir)
            .map_err(|err| SendError::Delivery(format!("cannot inspect Antigravity dir: {err}")))?;
        let target = verify_send_target(&app_dirs, &*self.env.runner, session)?;
        (self.env.deliver)(&target, message)
    }

    /// Launches a new interactive Antigravity CLI (`agy`) session in a terminal window/tab.
    pub fn start_session(
        &self,
        params: &StartSessionParams,
        options: &LaunchOptions,
    ) -> Result<StartSessionResult, StartSessionError> {
        let cwd = resolve_launch_cwd(params.cwd.as_deref(), dirs::home_dir().as_deref(), None)?;
        let mut args = Vec::new();
        if let Some(model) = params
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let clean = validate_model_name(model).map_err(StartSessionError::InvalidModel)?;
            args.push(format!("--model={clean}"));
        }
        if let Some(prompt) = params
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push("--prompt-interactive".to_string());
            args.push(prompt.to_string());
        }
        let cmd = LaunchCommand {
            program: "agy".to_string(),
            args,
            cwd,
            anchor_pid: options.anchor_pid,
        };
        let launch = (self.env.launch)(&cmd)?;
        Ok(StartSessionResult {
            ok: true,
            session_id: None,
            launch: Some(launch),
        })
    }

    /// Resumes a closed Antigravity CLI conversation: after [`verify_resume_target`], runs
    /// `agy --conversation=<id> [--model=<model>]` in a new terminal window/tab, in the
    /// conversation's workspace (the home directory when it has none). A workspace that no
    /// longer exists is refused rather than replaced, so the agent never works in the wrong
    /// directory.
    pub fn resume_session(
        &self,
        session: &SessionSnapshot,
        model: Option<&str>,
        options: &LaunchOptions,
    ) -> Result<ResumeSessionResult, ResumeSessionError> {
        let app_dirs = discover_app_dirs(&self.root_dir).map_err(|err| {
            ResumeSessionError::Launch(format!("cannot inspect Antigravity dir: {err}"))
        })?;
        verify_resume_target(&app_dirs, session)?;
        let cmd = reopen_command(session, model, options)?;
        let launch = (self.env.launch)(&cmd)?;
        Ok(ResumeSessionResult {
            ok: true,
            launch: Some(launch),
        })
    }

    /// Restarts an Antigravity CLI conversation: if live, re-verifies the presence lock and
    /// `agy` CLI process (refusing IDE hubs), terminates it with `SIGTERM`, and reopens it via
    /// `agy --conversation=<id> [--model=<model>]`.
    ///
    /// Whatever can refuse the restart is checked before the process is stopped, so that a
    /// refused conversation is left running. That it is closed and resumable is checked again
    /// once `agy` has stopped, in case something reopened it meanwhile.
    pub fn restart_session(
        &self,
        session: &SessionSnapshot,
        model: Option<&str>,
        options: &LaunchOptions,
    ) -> Result<RestartSessionResult, RestartSessionError> {
        let app_dirs = discover_app_dirs(&self.root_dir).map_err(|err| {
            RestartSessionError::Launch(format!("cannot inspect Antigravity dir: {err}"))
        })?;
        if session.status.is_open() {
            match verify_send_target(&app_dirs, &*self.env.runner, session) {
                Ok(verified) => {
                    if let Some(pid) = verified.pid {
                        verify_restart_target(&app_dirs, &*self.env.runner, session, pid)?;
                        (self.env.check_launch)(&reopen_command(session, model, options)?)?;
                        (self.env.terminate)(pid).map_err(RestartSessionError::StopFailed)?;
                    }
                }
                Err(SendError::Closed) => {}
                Err(SendError::WaitingForInput { detail }) => {
                    return Err(RestartSessionError::WaitingForInput { detail });
                }
                Err(SendError::NotFound) => return Err(RestartSessionError::NotFound),
                Err(SendError::Delivery(reason)) => {
                    return Err(RestartSessionError::NotRestartable(reason));
                }
                Err(other) => return Err(RestartSessionError::StopFailed(other.to_string())),
            }
        }
        let closed = SessionSnapshot {
            status: SessionStatus::Close,
            pid: None,
            ..session.clone()
        };
        verify_resume_target(&app_dirs, &closed)?;
        let cmd = reopen_command(session, model, options)?;
        let launch = (self.env.launch)(&cmd)?;
        Ok(RestartSessionResult {
            ok: true,
            launch: Some(launch),
        })
    }

    /// Lists available models by running `agy models` through [`CommandRunner`].
    pub fn list_models(&self) -> Vec<ModelOption> {
        let spec = CommandSpec::new("agy").args(["models"]);
        let Ok(output) = self.env.runner.run(&spec) else {
            return Vec::new();
        };
        if !output.success {
            return Vec::new();
        }
        parse_agy_models_output(&output.stdout_text())
    }

    /// Switches the model of a live Antigravity CLI session by typing `/model <model>` into
    /// its verified terminal.
    pub fn set_model(
        &self,
        session: &SessionSnapshot,
        model: &str,
    ) -> Result<SetModelResult, SetModelError> {
        let clean = validate_model_name(model).map_err(SetModelError::InvalidModel)?;
        let app_dirs = discover_app_dirs(&self.root_dir).map_err(|err| {
            SetModelError::Failed(format!("cannot inspect Antigravity dir: {err}"))
        })?;
        let target = verify_send_target(&app_dirs, &*self.env.runner, session)?;
        let command = sanitize_message(&format!("/model {clean}"))?;
        let sent = (self.env.deliver)(&target, &command)?;
        Ok(SetModelResult {
            ok: sent.ok,
            detail: sent.delivery,
        })
    }
}

/// The command that reopens the conversation of `session` in its workspace, which must still
/// exist (the home directory when it has none).
fn reopen_command(
    session: &SessionSnapshot,
    model: Option<&str>,
    options: &LaunchOptions,
) -> Result<LaunchCommand, ResumeSessionError> {
    let home = dirs::home_dir();
    Ok(LaunchCommand {
        program: "agy".to_string(),
        args: resume_args(&session.session_id, model),
        cwd: resolve_launch_cwd(session.cwd.as_deref(), home.as_deref(), home.as_deref())?,
        anchor_pid: options.anchor_pid,
    })
}

struct DirScan {
    app_dir: AppDir,
    db_rows: Option<HashMap<String, DbSummaryRow>>,
    lock_map: HashMap<String, PathBuf>,
    held_locks: HashSet<String>,
    annotations: Vec<(String, PathBuf)>,
    transcripts: Vec<(String, PathBuf)>,
    hub_daemons: Vec<HubDaemonRecord>,
}

/// Computes the set of currently live session IDs across all scanned `<appDataDir>` roots:
/// sessions with a held live lock, active IDE hub sessions, and transitively any active
/// subagent whose parent session is live.
fn compute_live_sessions(
    scans: &[DirScan],
    lock_owners: &HashMap<PathBuf, CachedLockOwner>,
) -> HashSet<String> {
    let mut live = HashSet::new();
    let mut active_children: Vec<(&str, &str)> = Vec::new();

    for scan in scans {
        for id in &scan.held_locks {
            let owner_alive = scan
                .lock_map
                .get(id)
                .and_then(|p| lock_owners.get(p))
                .is_none_or(|o| is_process_alive(o.pid));
            if owner_alive {
                live.insert(id.clone());
            }
        }
        let has_hub = !scan.hub_daemons.is_empty();
        if let Some(rows) = &scan.db_rows {
            for (id, row) in rows {
                if !super::snapshot::is_db_active(row) {
                    continue;
                }
                if has_hub && !super::snapshot::is_cli_row(row) {
                    live.insert(id.clone());
                }
                let parent = row.parent_conversation_id.trim();
                if !parent.is_empty() {
                    active_children.push((id.as_str(), parent));
                }
            }
        }
    }

    // Propagate liveness from live parents to their active subagents (supports nested subagents).
    loop {
        let mut changed = false;
        for &(child, parent) in &active_children {
            if live.contains(parent) && live.insert(child.to_string()) {
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    live
}

fn refresh_annotation<'a>(
    cache: &'a mut HashMap<PathBuf, CachedAnnotation>,
    path: &Path,
) -> Option<&'a AnnotationData> {
    let meta = fs::metadata(path).ok()?;
    let len = meta.len();
    let mtime_ms = modified_ms(&meta);
    let stale = cache
        .get(path)
        .is_none_or(|entry| entry.len != len || entry.mtime_ms != mtime_ms);
    if stale {
        let raw = fs::read_to_string(path).ok()?;
        let data = parse_annotation_pbtxt(&raw);
        cache.insert(
            path.to_path_buf(),
            CachedAnnotation {
                len,
                mtime_ms,
                data,
            },
        );
    }
    cache.get(path).map(|entry| &entry.data)
}

/// Parses `agy models` stdout (`<id>\t<Display Name>` per line), skipping status lines without
/// a tab separator or with invalid model ids.
pub(super) fn parse_agy_models_output(stdout: &str) -> Vec<ModelOption> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for line in stdout.lines() {
        let Some((raw_id, raw_name)) = line.split_once('\t') else {
            continue;
        };
        let Ok(id) = validate_model_name(raw_id) else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let display_name = raw_name.trim();
        out.push(ModelOption {
            id,
            display_name: (!display_name.is_empty()).then(|| display_name.to_string()),
        });
    }
    out
}
