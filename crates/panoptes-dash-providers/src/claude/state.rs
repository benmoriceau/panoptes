//! The adapter's synchronous core: the cache, every file-system operation, verified message
//! delivery, and launching new or resumed `claude` sessions. Everything here blocks, and runs
//! on Tokio's blocking pool (see `ClaudeAdapter`).

use super::AGENT_ID;
use super::conversation::ConversationState;
use super::discovery::{
    PidSessionRecord, find_transcript_for_cwd, list_project_transcripts, list_subagent_transcripts,
    read_pid_records_cached, transcript_session_id,
};
use super::model_catalog::ModelCatalog;
use super::peers::{PeerSession, compute_links};
use super::process_start::process_start_ms;
use super::resume::{model_args, resume_args, verify_restart_target, verify_resume_target};
use super::send::verify_send_target;
use super::snapshot::{ClosedSession, LiveSession, SessionSet, SubagentData};
use super::stop::process_to_stop;
use super::transcript::TranscriptMetadata;
use crate::transcript_cache::{ConversationCache, TranscriptCache, is_gone};
use panoptes_dash_core::adapter::{
    AdapterError, AdapterResult, LaunchOptions, ModelChoice, PollContext,
};
use panoptes_dash_core::clock::{Clock, SystemClock};
use panoptes_dash_core::error::{
    RestartSessionError, ResumeSessionError, SendError, SetModelError, StartSessionError,
};
use panoptes_dash_core::provider_support::jsonl::modified_ms;
use panoptes_dash_core::provider_support::process::{is_process_alive, validate_model_name};
use panoptes_dash_core::provider_support::{
    CheckLaunch, Deliver, Launch, Terminate, lock_cache_or_reset, resolve_launch_cwd,
    system_check_launch, system_deliver, system_launch, system_terminate,
};
use panoptes_dash_core::terminal::{
    CommandRunner, LaunchCommand, SanitizedMessage, SystemRunner, sanitize_message,
};
use panoptes_dash_protocol::{
    ModelOption, ProviderQuota, RestartSessionResult, ResumeSessionResult, SendMessageResult,
    SessionConversation, SessionLink, SessionSnapshot, SetModelResult, StartSessionParams,
    StartSessionResult,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

const MS_PER_HOUR: u64 = 3_600_000;

/// The provider's links to the outside world, replaced by fakes in tests.
pub(super) struct ClaudeEnv {
    /// Types a verified message into its session's terminal.
    pub deliver: Deliver,
    /// Launches an interactive `claude` CLI session, new or resumed, in a terminal.
    pub launch: Launch,
    /// Tells whether `launch` would be refused, before a session is stopped to be relaunched.
    pub check_launch: CheckLaunch,
    /// Terminates a verified live `claude` process before restarting it.
    pub terminate: Terminate,
    /// Runs `ps` to learn when a process started.
    pub runner: Arc<dyn CommandRunner>,
    /// The current time.
    pub clock: Arc<dyn Clock>,
}

impl ClaudeEnv {
    /// Real terminals, real `ps`, the wall clock.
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

/// Shared state behind `ClaudeAdapter`.
pub(super) struct ClaudeState {
    claude_dir: PathBuf,
    cache: Mutex<ClaudeCache>,
    env: ClaudeEnv,
}

/// Parsed state kept between polls. A successful poll forgets what is gone from disk or no
/// longer needed (see [`ClaudeCache::forget_unused`]).
#[derive(Default)]
pub(super) struct ClaudeCache {
    /// Session metadata per transcript file (parent and subagent).
    transcripts: TranscriptCache<TranscriptMetadata>,
    /// Conversation per transcript file, built on demand for the detail view.
    conversations: ConversationCache<ConversationState>,
    /// Transcript path per session id, for every transcript on disk.
    session_paths: HashMap<String, PathBuf>,
    /// Peer names remembered from pid files. The pid file disappears when its process exits,
    /// so the name is kept for as long as the session can still be listed as closed.
    known_peer_names: HashMap<String, String>,
    /// Last good pid record per pid file path, reused across transient malformed writes.
    pid_records: HashMap<PathBuf, PidSessionRecord>,
    /// Loaded on first poll.
    catalog: Option<ModelCatalog>,
}

impl ClaudeCache {
    /// Indexes the transcripts in `listed` by session id, first dropping the paths of deleted
    /// ones. A path that is not listed may only be in a directory that could not be read, so
    /// it is dropped only when it is known to be gone.
    fn index_transcripts(&mut self, listed: &[PathBuf]) {
        let paths: HashSet<&PathBuf> = listed.iter().collect();
        self.session_paths
            .retain(|_, path| paths.contains(path) || !is_gone(path));
        for path in listed {
            if let Some(session_id) = transcript_session_id(path) {
                self.session_paths
                    .entry(session_id.to_string())
                    .or_insert_with(|| path.clone());
            }
        }
    }

    /// Ends a poll that listed the sessions `found`: drops what it did not need and will not
    /// need again. A peer name is dropped once its session is not listed and has no transcript
    /// it could be listed from.
    fn forget_unused(&mut self, found: &SessionSet) {
        self.transcripts.forget_unused();
        self.conversations.forget_gone();
        let session_paths = &self.session_paths;
        self.known_peer_names.retain(|session_id, _| {
            found.contains(session_id) || session_paths.contains_key(session_id)
        });
    }
}

impl ClaudeState {
    pub fn new(claude_dir: PathBuf, env: ClaudeEnv) -> Self {
        Self {
            claude_dir,
            cache: Mutex::new(ClaudeCache::default()),
            env,
        }
    }

    /// The current time, in ms since the Unix epoch.
    pub fn now_ms(&self) -> u64 {
        self.env.clock.now_ms()
    }

    /// Fetches remaining session and weekly quotas when `claude` is installed and credentials
    /// are available.
    pub fn poll_quota(&self) -> AdapterResult<Vec<ProviderQuota>> {
        Ok(super::quota::poll_quota(
            &self.claude_dir,
            self.env.runner.as_ref(),
            self.now_ms(),
            super::quota::claude_binary_available(),
        )?)
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.claude_dir.join("sessions")
    }

    fn projects_dir(&self) -> PathBuf {
        self.claude_dir.join("projects")
    }

    /// Locks the cache. A panic while it was held leaves it possibly inconsistent, so it is
    /// rebuilt from disk rather than reused (or failing every later call).
    pub fn lock_cache(&self) -> MutexGuard<'_, ClaudeCache> {
        lock_cache_or_reset(&self.cache, "Claude")
    }

    /// Lists live sessions (from pid files) and, if `ctx.recent_hours > 0`, sessions closed
    /// within that window (from transcripts modified since). `now_ms` is the current time.
    pub fn poll_sessions(
        &self,
        ctx: PollContext,
        now_ms: u64,
    ) -> AdapterResult<Vec<SessionSnapshot>> {
        let projects_dir = self.projects_dir();
        let sessions_dir = self.sessions_dir();
        let project_files = list_project_transcripts(&projects_dir)
            .map_err(|err| cannot_list(&projects_dir, err))?;

        let mut guard = self.lock_cache();
        let records = read_pid_records_cached(&sessions_dir, &mut guard.pid_records)
            .map_err(|err| cannot_list(&sessions_dir, err))?;
        guard.index_transcripts(&project_files);
        guard.transcripts.begin_poll();
        let ClaudeCache {
            transcripts,
            session_paths,
            known_peer_names,
            catalog,
            ..
        } = &mut *guard;
        let mut pass = PollPass {
            projects_dir: &projects_dir,
            transcripts,
            session_paths,
            known_peer_names,
            catalog: catalog.get_or_insert_with(|| ModelCatalog::load(&self.claude_dir)),
            now_ms,
        };

        let mut found = SessionSet::default();
        for record in &records {
            found.offer(pass.live_session(record));
        }
        if ctx.recent_hours > 0 {
            let cutoff_ms = now_ms.saturating_sub(ctx.recent_hours.saturating_mul(MS_PER_HOUR));
            for path in &project_files {
                if let Some(snapshot) = pass.closed_session(path, cutoff_ms, &found) {
                    found.offer(snapshot);
                }
            }
        }
        guard.forget_unused(&found);
        Ok(found.into_snapshots())
    }

    /// Detects panoptes-protocol peer links between `sessions`.
    pub fn poll_links(&self, sessions: &[SessionSnapshot]) -> Vec<SessionLink> {
        let mut guard = self.lock_cache();
        let ClaudeCache {
            transcripts,
            session_paths,
            ..
        } = &mut *guard;
        // Bring every listed session's transcript up to date, then read them all together.
        for session in sessions {
            if let Some(path) = session_paths.get(&session.session_id) {
                // Failures are logged and leave no cache entry, so the session simply
                // contributes no peer activity below.
                transcripts.refresh(path, "Claude");
            }
        }
        let peers: Vec<PeerSession<'_>> = sessions
            .iter()
            .map(|session| PeerSession {
                session_id: &session.session_id,
                activity: session_paths
                    .get(&session.session_id)
                    .and_then(|path| transcripts.get(path))
                    .map(|transcript| &transcript.peers),
            })
            .collect();
        compute_links(&peers)
    }

    /// The conversation of `session_id`; empty when its transcript cannot be found.
    pub fn conversation(&self, session_id: &str) -> AdapterResult<SessionConversation> {
        let empty = || SessionConversation {
            agent_id: AGENT_ID.to_string(),
            session_id: session_id.to_string(),
            messages: Vec::new(),
        };
        let Some(path) = self.find_transcript(session_id)? else {
            return Ok(empty());
        };

        match self.lock_cache().conversations.refresh(&path) {
            Ok(state) => Ok(SessionConversation {
                messages: state.messages.clone(),
                ..empty()
            }),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(empty()),
            Err(err) => Err(AdapterError::io(
                format!("cannot read {}", path.display()),
                err,
            )),
        }
    }

    /// The transcript of `session_id`: the indexed path if it still exists, else a rescan.
    fn find_transcript(&self, session_id: &str) -> AdapterResult<Option<PathBuf>> {
        let indexed = self.lock_cache().session_paths.get(session_id).cloned();
        if let Some(path) = indexed.filter(|path| path.is_file()) {
            return Ok(Some(path));
        }
        let projects_dir = self.projects_dir();
        let files = list_project_transcripts(&projects_dir)
            .map_err(|err| cannot_list(&projects_dir, err))?;
        let found = files
            .iter()
            .find(|path| transcript_session_id(path) == Some(session_id))
            .cloned();
        let mut cache = self.lock_cache();
        for path in files {
            if let Some(id) = transcript_session_id(&path) {
                let id = id.to_string();
                cache.session_paths.entry(id).or_insert(path);
            }
        }
        if let Some(path) = &found {
            cache
                .session_paths
                .insert(session_id.to_string(), path.clone());
        }
        Ok(found)
    }

    /// Verifies `session` against its pid file (and its process's start time), then types
    /// `message` into its terminal.
    pub fn send(
        &self,
        session: &SessionSnapshot,
        message: &SanitizedMessage,
    ) -> Result<SendMessageResult, SendError> {
        let process_start = |pid| process_start_ms(&*self.env.runner, pid, self.now_ms());
        let verify = || verify_send_target(&self.sessions_dir(), session, &process_start);
        (self.env.deliver)(message, &verify)
    }

    /// Launches a new interactive `claude` session in a terminal window/tab.
    pub fn start_session(
        &self,
        params: &StartSessionParams,
        options: &LaunchOptions,
    ) -> Result<StartSessionResult, StartSessionError> {
        let cwd = resolve_launch_cwd(params.cwd.as_deref(), dirs::home_dir().as_deref(), None)?;
        let choice = ModelChoice::new(params.model.as_deref(), params.effort.as_deref())
            .validated(
                StartSessionError::InvalidModel,
                StartSessionError::InvalidEffort,
            )?;
        let mut args = model_args(&choice);
        if let Some(title) = params
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if title.chars().any(char::is_control) {
                return Err(StartSessionError::InvalidTitle(
                    "title must not contain control characters".into(),
                ));
            }
            args.push(format!("--name={title}"));
        }
        if params.allow_subagents == Some(false) {
            args.push("--disallowed-tools=Agent,Task".to_string());
        }
        let mut added_dirs: Vec<PathBuf> = Vec::new();
        let cwd_path = Path::new(&cwd);
        for raw in &params.context_files {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.chars().any(char::is_control) {
                return Err(StartSessionError::InvalidContextFile(
                    "context file path must not contain control characters".into(),
                ));
            }
            let raw_path = Path::new(trimmed);
            let resolved = if raw_path.is_absolute() {
                raw_path.to_path_buf()
            } else {
                cwd_path.join(raw_path)
            };
            let dir = if resolved.is_dir() {
                resolved
            } else if let Some(parent) = resolved.parent() {
                if parent.as_os_str().is_empty() {
                    continue;
                }
                parent.to_path_buf()
            } else {
                continue;
            };
            if dir == cwd_path || added_dirs.contains(&dir) {
                continue;
            }
            args.push(format!("--add-dir={}", dir.display()));
            added_dirs.push(dir);
        }
        if let Some(prompt) = params
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if prompt.starts_with('-') {
                args.push("--".to_string());
            }
            args.push(prompt.to_string());
        }
        let cmd = LaunchCommand {
            program: "claude".to_string(),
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

    /// Re-verifies on disk that `session` is closed and resumable, then runs
    /// `claude --resume=<id> [--model=<model>] [--effort=<level>]` in a terminal window/tab, in the directory
    /// Claude Code filed the session under. Refusals are typed [`ResumeSessionError`]s.
    pub fn resume_session(
        &self,
        session: &SessionSnapshot,
        choice: &ModelChoice,
        options: &LaunchOptions,
    ) -> AdapterResult<ResumeSessionResult> {
        let dir =
            verify_resume_target(&self.sessions_dir(), session, |id| self.find_transcript(id))?;
        let cmd = reopen_command(session, &dir, choice, options)?;
        let launch = (self.env.launch)(&cmd).map_err(ResumeSessionError::from)?;
        Ok(ResumeSessionResult {
            ok: true,
            launch: Some(launch),
        })
    }

    /// Restarts `session`: if live, sends `SIGTERM` to its process and waits for it to exit,
    /// then reopens it via `claude --resume=<id> [--model=<model>] [--effort=<level>]`.
    ///
    /// Whatever can refuse the restart is checked before the process is stopped, so that a
    /// refused session is left running. Those checks take time, so the PID is verified again
    /// right before the signal: it must still be the session's own process (see `stop`). That
    /// the session is closed and resumable is checked again once it has stopped, in case
    /// something reopened it meanwhile.
    pub fn restart_session(
        &self,
        session: &SessionSnapshot,
        choice: &ModelChoice,
        options: &LaunchOptions,
    ) -> AdapterResult<RestartSessionResult> {
        if session.status.is_open()
            && let Some(pid) = self.process_to_stop(session)?
        {
            self.check_restart(session, pid, choice, options)
                .map_err(into_restart_refusal)?;
            if let Some(pid) = self.process_to_stop(session)? {
                (self.env.terminate)(pid).map_err(RestartSessionError::StopFailed)?;
            }
        }
        let dir =
            verify_resume_target(&self.sessions_dir(), session, |id| self.find_transcript(id))
                .map_err(into_restart_refusal)?;
        let cmd = reopen_command(session, &dir, choice, options).map_err(into_restart_refusal)?;
        let launch = (self.env.launch)(&cmd).map_err(RestartSessionError::from)?;
        Ok(RestartSessionResult {
            ok: true,
            launch: Some(launch),
        })
    }

    /// The verified live process of `session`, or `None` when it has exited.
    fn process_to_stop(
        &self,
        session: &SessionSnapshot,
    ) -> Result<Option<u32>, RestartSessionError> {
        process_to_stop(
            &self.sessions_dir(),
            session,
            &*self.env.runner,
            self.now_ms(),
        )
    }

    /// Checks, without side effects, that `session` can be reopened once its verified live
    /// process `pid` has been stopped.
    fn check_restart(
        &self,
        session: &SessionSnapshot,
        pid: u32,
        choice: &ModelChoice,
        options: &LaunchOptions,
    ) -> AdapterResult<()> {
        let dir = verify_restart_target(&self.sessions_dir(), session, pid, |id| {
            self.find_transcript(id)
        })?;
        let cmd = reopen_command(session, &dir, choice, options)?;
        (self.env.check_launch)(&cmd).map_err(ResumeSessionError::from)?;
        Ok(())
    }

    /// Lists models from the cached Claude model catalog (reloading from disk so newly
    /// updated CLI catalogs appear immediately).
    pub fn list_models(&self) -> Vec<ModelOption> {
        let catalog = ModelCatalog::load(&self.claude_dir);
        let models = catalog.list_models();
        self.lock_cache().catalog = Some(catalog);
        models
    }

    /// Switches the model of a live Claude Code session by typing `/model <model>` into its
    /// verified terminal. The effort would need a second command, which a confirmation of the
    /// first could swallow, so it is refused.
    pub fn set_model(
        &self,
        session: &SessionSnapshot,
        model: &str,
        effort: Option<&str>,
    ) -> Result<SetModelResult, SetModelError> {
        if effort.is_some() {
            return Err(SetModelError::EffortNeedsRestart);
        }
        let clean = validate_model_name(model).map_err(SetModelError::InvalidModel)?;
        let process_start = |pid| process_start_ms(&*self.env.runner, pid, self.now_ms());
        let verify = || verify_send_target(&self.sessions_dir(), session, &process_start);
        let command = sanitize_message(&format!("/model {clean}"))?;
        let sent = (self.env.deliver)(&command, &verify)?;
        Ok(SetModelResult {
            ok: sent.ok,
            detail: sent.delivery,
        })
    }
}

/// The command that reopens `session` from `dir`, which must still exist.
fn reopen_command(
    session: &SessionSnapshot,
    dir: &str,
    choice: &ModelChoice,
    options: &LaunchOptions,
) -> Result<LaunchCommand, ResumeSessionError> {
    Ok(LaunchCommand {
        program: "claude".to_string(),
        args: resume_args(&session.session_id, choice),
        cwd: resolve_launch_cwd(Some(dir), dirs::home_dir().as_deref(), None)?,
        anchor_pid: options.anchor_pid,
    })
}

/// Reports a refusal to reopen a session as a refusal to restart it.
fn into_restart_refusal(err: impl Into<AdapterError>) -> AdapterError {
    match err.into() {
        AdapterError::ResumeSession(err) => RestartSessionError::from(err).into(),
        other => other,
    }
}

/// The error for a directory that could not be listed.
fn cannot_list(dir: &Path, err: io::Error) -> AdapterError {
    AdapterError::io(format!("cannot list {}", dir.display()), err)
}

/// One poll's view of the cache, borrowed field by field.
struct PollPass<'a> {
    projects_dir: &'a Path,
    transcripts: &'a mut TranscriptCache<TranscriptMetadata>,
    session_paths: &'a mut HashMap<String, PathBuf>,
    known_peer_names: &'a mut HashMap<String, String>,
    catalog: &'a ModelCatalog,
    now_ms: u64,
}

impl PollPass<'_> {
    /// Snapshot of a session that has a pid file.
    fn live_session(&mut self, record: &PidSessionRecord) -> SessionSnapshot {
        let alive = is_process_alive(record.pid);
        if let Some(name) = &record.name {
            self.known_peer_names
                .insert(record.session_id.clone(), name.clone());
        }
        let path = self.transcript_path(record);
        let (sub_paths, sub_mtimes) = match path.as_deref() {
            Some(parent_path) => {
                self.transcripts.refresh(parent_path, "Claude");
                self.refresh_subagents(parent_path)
            }
            None => (Vec::new(), Vec::new()),
        };
        let transcript = path.as_deref().and_then(|p| self.transcripts.get(p));
        let subagents = build_subagent_data(self.transcripts, &sub_paths, &sub_mtimes);
        let snapshot = LiveSession {
            record,
            alive,
            transcript,
            subagents,
        }
        .snapshot(self.catalog, self.now_ms);
        remember_peer_name(self.known_peer_names, &snapshot);
        snapshot
    }

    /// Snapshot of the closed session in transcript `path`, unless it was modified before
    /// `cutoff_ms`, is already listed, or has no conversation.
    fn closed_session(
        &mut self,
        path: &Path,
        cutoff_ms: u64,
        found: &SessionSet,
    ) -> Option<SessionSnapshot> {
        let mtime_ms = match fs::metadata(path) {
            Ok(meta) => modified_ms(&meta),
            Err(err) => {
                // Deleted since it was listed: nothing to show.
                tracing::debug!(path = %path.display(), %err, "skipping transcript");
                return None;
            }
        };
        let stem = transcript_session_id(path);
        if mtime_ms < cutoff_ms || stem.is_some_and(|id| found.contains(id)) {
            return None;
        }
        self.transcripts.refresh(path, "Claude")?;
        let (sub_paths, sub_mtimes) = self.refresh_subagents(path);
        let transcript = self.transcripts.get(path)?;
        let session_id = transcript
            .session_id
            .clone()
            .or_else(|| stem.map(str::to_string))
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        if found.contains(&session_id) || !transcript.titles.has_conversation() {
            return None;
        }
        let subagents = build_subagent_data(self.transcripts, &sub_paths, &sub_mtimes);
        let known_peer_name = self.known_peer_names.get(&session_id).cloned();
        let snapshot = ClosedSession {
            session_id,
            transcript,
            subagents,
            known_peer_name,
            mtime_ms,
        }
        .snapshot(self.catalog);
        remember_peer_name(self.known_peer_names, &snapshot);
        Some(snapshot)
    }

    /// Discovers and incrementally refreshes every subagent transcript of `parent_path`.
    fn refresh_subagents(&mut self, parent_path: &Path) -> (Vec<PathBuf>, Vec<Option<u64>>) {
        let paths = list_subagent_transcripts(parent_path);
        let mut mtimes = Vec::with_capacity(paths.len());
        for sub_path in &paths {
            mtimes.push(fs::metadata(sub_path).ok().map(|meta| modified_ms(&meta)));
            self.transcripts.refresh(sub_path, "Claude");
        }
        (paths, mtimes)
    }

    /// The session's transcript: indexed by session id, else where Claude Code writes it
    /// for the session's working directory.
    fn transcript_path(&mut self, record: &PidSessionRecord) -> Option<PathBuf> {
        let path = self
            .session_paths
            .get(&record.session_id)
            .cloned()
            .or_else(|| {
                find_transcript_for_cwd(
                    self.projects_dir,
                    record.cwd.as_deref(),
                    &record.session_id,
                )
            })?;
        self.session_paths
            .insert(record.session_id.clone(), path.clone());
        Some(path)
    }
}

/// Builds [`SubagentData`] from already-refreshed subagent transcripts.
fn build_subagent_data<'a>(
    transcripts: &'a TranscriptCache<TranscriptMetadata>,
    sub_paths: &[PathBuf],
    sub_mtimes: &[Option<u64>],
) -> SubagentData<'a> {
    let mut ledgers = Vec::with_capacity(sub_paths.len());
    let mut latest_activity_ms: Option<u64> = None;
    for (path, mtime) in sub_paths.iter().zip(sub_mtimes.iter()) {
        let mut ts = *mtime;
        if let Some(meta) = transcripts.get(path) {
            ledgers.push(&meta.usage);
            if let Some(tr_ts) = meta.updated_at_ms {
                ts = Some(ts.map_or(tr_ts, |m| m.max(tr_ts)));
            }
        }
        if let Some(t) = ts {
            latest_activity_ms = Some(latest_activity_ms.map_or(t, |prev| prev.max(t)));
        }
    }
    SubagentData {
        count: sub_paths.len(),
        ledgers,
        latest_activity_ms,
    }
}

/// Remembers the snapshot's peer name unless one is already known.
fn remember_peer_name(known_peer_names: &mut HashMap<String, String>, snapshot: &SessionSnapshot) {
    if let Some(name) = &snapshot.peer_name {
        known_peer_names
            .entry(snapshot.session_id.clone())
            .or_insert_with(|| name.clone());
    }
}

#[cfg(test)]
mod tests;
