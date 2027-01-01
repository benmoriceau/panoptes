//! Built-in provider for local Claude Code sessions.
//!
//! Claude Code keeps its state under `~/.claude`:
//! - `sessions/<pid>.json`: one file per running process (`discovery`);
//! - `projects/<project>/<session>.jsonl`: append-only transcripts, read incrementally
//!   (`panoptes_dash_core::provider_support::jsonl`, `line`) into session metadata
//!   (`transcript`), the detail-view conversation (`conversation`), panoptes-protocol peer
//!   links (`peers`) and usage (`usage`, `pricing`, `model_catalog`), then turned into snapshots
//!   (`snapshot`);
//! - keystroke delivery re-verifies its target from disk first (`send`), including that the
//!   PID was not reused since the pid file was written (`process_start`);
//! - closed sessions are resumed with `claude --resume=<id>` in a new terminal tab, in the
//!   directory the session was filed under, after the checks in `resume` (not running again,
//!   transcript still on disk);
//! - a live session is restarted by stopping its process first, once `stop` has proof that the
//!   PID is still that process.
//!
//! `state` holds the cache and does all blocking work; this module runs it on Tokio's
//! blocking pool.

mod conversation;
mod discovery;
mod line;
mod model_catalog;
mod peers;
mod process_start;
mod quota;
mod resume;
mod send;
mod snapshot;
mod state;
mod stop;
mod transcript;
mod usage;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use panoptes_dash_core::adapter::{
    AdapterResult, AgentAdapter, LaunchOptions, PollContext, ReopenOptions,
};
use panoptes_dash_core::error::{SendError, SetModelError, StartSessionError};
use panoptes_dash_core::provider_support::run_blocking;
use panoptes_dash_core::terminal::SanitizedMessage;
use panoptes_dash_protocol::{
    ModelOption, PROTOCOL_VERSION, ProviderManifest, ProviderQuota, RestartSessionResult,
    ResumeSessionResult, SendMessageResult, SessionConversation, SessionEndpoint, SessionLink,
    SessionSnapshot, SetModelResult, StartSessionParams, StartSessionResult,
};
use state::{ClaudeEnv, ClaudeState};
use std::path::PathBuf;
use std::sync::Arc;

const AGENT_ID: &str = "claude-code";
const AGENT_DISPLAY_NAME: &str = "Claude Code";

/// Adapter reading local Claude Code state under `~/.claude/sessions/` and
/// `~/.claude/projects/`.
///
/// All file-system work, and message delivery, runs on Tokio's blocking pool: a slow disk or
/// a huge transcript never stalls the async runtime, and callers' timeouts can fire.
/// Clones share the same cache.
#[derive(Clone)]
pub struct ClaudeAdapter {
    state: Arc<ClaudeState>,
}

impl ClaudeAdapter {
    /// An adapter reading Claude Code state under `claude_dir` (normally `~/.claude`).
    pub fn new(claude_dir: PathBuf) -> Self {
        Self::with_env(claude_dir, ClaudeEnv::system())
    }

    /// An adapter reading `~/.claude` (or `./.claude` when there is no home directory).
    pub fn default_location() -> Self {
        let dir = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".claude");
        Self::new(dir)
    }

    fn with_env(claude_dir: PathBuf, env: ClaudeEnv) -> Self {
        Self {
            state: Arc::new(ClaudeState::new(claude_dir, env)),
        }
    }
}

#[async_trait]
impl AgentAdapter for ClaudeAdapter {
    fn manifest(&self) -> ProviderManifest {
        ProviderManifest {
            agent_id: AGENT_ID.to_string(),
            display_name: AGENT_DISPLAY_NAME.to_string(),
            protocol_version: PROTOCOL_VERSION.to_string(),
            supports_poll: true,
            supports_push: false,
            supports_send_message: true,
            supports_start_session: true,
            supports_resume_session: true,
            supports_restart_session: true,
            supports_model_selection: true,
            supports_set_title: false,
            supports_subagent_block: true,
        }
    }

    fn session_id_var(&self) -> Option<&'static str> {
        Some("CLAUDE_CODE_SESSION_ID")
    }

    async fn poll_sessions(&self, ctx: &PollContext) -> AdapterResult<Vec<SessionSnapshot>> {
        let state = Arc::clone(&self.state);
        let ctx = *ctx;
        run_blocking(AGENT_DISPLAY_NAME, "session poll", move || {
            state.poll_sessions(ctx, state.now_ms())
        })
        .await
    }

    async fn poll_links(
        &self,
        _ctx: &PollContext,
        sessions: &[SessionSnapshot],
    ) -> AdapterResult<Vec<SessionLink>> {
        let state = Arc::clone(&self.state);
        let sessions = sessions.to_vec();
        run_blocking(AGENT_DISPLAY_NAME, "link poll", move || {
            Ok(state.poll_links(&sessions))
        })
        .await
    }

    async fn poll_quota(&self) -> AdapterResult<Vec<ProviderQuota>> {
        let state = Arc::clone(&self.state);
        run_blocking(AGENT_DISPLAY_NAME, "quota poll", move || state.poll_quota()).await
    }

    async fn get_conversation(&self, session_id: &str) -> AdapterResult<SessionConversation> {
        let state = Arc::clone(&self.state);
        let session_id = session_id.to_string();
        run_blocking(AGENT_DISPLAY_NAME, "conversation read", move || {
            state.conversation(&session_id)
        })
        .await
    }

    /// Delivers `message` to the session's terminal after re-reading its pid file: the
    /// caller's snapshot is never trusted. Refusals are typed [`SendError`]s.
    async fn send_message(
        &self,
        session: &SessionSnapshot,
        message: &SanitizedMessage,
        _from: Option<&SessionEndpoint>,
    ) -> AdapterResult<SendMessageResult> {
        let state = Arc::clone(&self.state);
        let session = session.clone();
        let message = message.clone();
        let delivered = tokio::task::spawn_blocking(move || state.send(&session, &message))
            .await
            .map_err(|err| SendError::Delivery(format!("delivery task failed: {err}")))?;
        Ok(delivered?)
    }

    async fn start_session(
        &self,
        params: &StartSessionParams,
        options: &LaunchOptions,
    ) -> AdapterResult<StartSessionResult> {
        let state = Arc::clone(&self.state);
        let params = params.clone();
        let options = *options;
        let started = tokio::task::spawn_blocking(move || state.start_session(&params, &options))
            .await
            .map_err(|err| StartSessionError::Launch(format!("launch task failed: {err}")))?;
        Ok(started?)
    }

    /// Resumes a closed session after re-checking it on disk: the caller's snapshot is only
    /// trusted for its id and working directory. Refusals are typed
    /// [`ResumeSessionError`](panoptes_dash_core::error::ResumeSessionError)s.
    async fn resume_session(
        &self,
        session: &SessionSnapshot,
        reopen: &ReopenOptions,
        options: &LaunchOptions,
    ) -> AdapterResult<ResumeSessionResult> {
        let state = Arc::clone(&self.state);
        let session = session.clone();
        let reopen = reopen.clone();
        let options = *options;
        run_blocking(AGENT_DISPLAY_NAME, "resume", move || {
            state.resume_session(&session, &reopen, &options)
        })
        .await
    }

    async fn restart_session(
        &self,
        session: &SessionSnapshot,
        reopen: &ReopenOptions,
        options: &LaunchOptions,
    ) -> AdapterResult<RestartSessionResult> {
        let state = Arc::clone(&self.state);
        let session = session.clone();
        let reopen = reopen.clone();
        let options = *options;
        run_blocking(AGENT_DISPLAY_NAME, "restart", move || {
            state.restart_session(&session, &reopen, &options)
        })
        .await
    }

    async fn list_models(&self) -> AdapterResult<Vec<ModelOption>> {
        let state = Arc::clone(&self.state);
        run_blocking(AGENT_DISPLAY_NAME, "list models", move || {
            Ok(state.list_models())
        })
        .await
    }

    async fn set_model(
        &self,
        session: &SessionSnapshot,
        model: &str,
        effort: Option<&str>,
    ) -> AdapterResult<SetModelResult> {
        let state = Arc::clone(&self.state);
        let session = session.clone();
        let model = model.to_string();
        let effort = effort.map(str::to_string);
        let res = tokio::task::spawn_blocking(move || {
            state.set_model(&session, &model, effort.as_deref())
        })
        .await
        .map_err(|err| SetModelError::Failed(format!("set_model task failed: {err}")))?;
        Ok(res?)
    }
}
