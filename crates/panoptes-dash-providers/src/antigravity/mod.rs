//! Built-in provider for Antigravity CLI (`agy`) and Antigravity IDE sessions.
//!
//! Antigravity stores local state under `~/.gemini` across up to three `<appDataDir>`
//! subdirectories (`antigravity/`, `antigravity-cli/`, `antigravity-ide/`), or directly inside
//! a single `<appDataDir>` passed via `--antigravity-dir`:
//! - `conversation_summaries.db`: SQLite metadata index (`summary_db`), queried via
//!   `CommandRunner` (`sqlite3` with `PRAGMA query_only = ON`, or `python3` fallback);
//! - `annotations/<id>.pbtxt`: user titles, `archived`, `plan_execute`, and view times
//!   (`annotations`);
//! - `presence/<id>.lock` & `daemon/hub_*.json`: `flock`-locked presence files, `lsof`/`ps`
//!   process inspection, and active IDE language-server records (`discovery`);
//! - `brain/<id>/.system_generated/logs/transcript.jsonl`: incremental step logs
//!   (`panoptes_dash_core::provider_support::jsonl`, `transcript`, `conversation`, `usage`,
//!   panoptes-protocol `peers`).
//!
//! `start_prompt` puts what `agy` has no start option for into the first prompt.
//! `models` groups the output of `agy models` into models with effort levels.
//!
//! `state` does all the work, keeping what it parsed in `cache`.
//!
//! All blocking I/O runs on Tokio's blocking pool (`tokio::task::spawn_blocking`). Message
//! sending (`send`) is supported strictly for live terminal `agy` CLI sessions after send-time
//! re-verification of the presence lock, `lsof` owner PID, `ps` command line, and disk status.
//! Closed `agy` CLI conversations are resumed with `agy --conversation=<id>` in a new terminal
//! tab, after the checks in `resume` (still on disk, not running again, not an IDE
//! conversation). A live one is restarted by stopping `agy` first, right after verifying again
//! that the PID holds the presence lock and runs `agy`.

mod annotations;
mod cache;
mod conversation;
mod discovery;
mod models;
mod peers;
mod quota;
mod resume;
mod send;
mod snapshot;
mod start_prompt;
mod state;
mod summary_db;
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
use panoptes_dash_core::error::{
    RestartSessionError, ResumeSessionError, SendError, SetModelError, StartSessionError,
};
use panoptes_dash_core::provider_support::run_blocking;
use panoptes_dash_core::terminal::SanitizedMessage;
use panoptes_dash_protocol::{
    ModelOption, PROTOCOL_VERSION, ProviderManifest, ProviderQuota, RestartSessionResult,
    ResumeSessionResult, SendMessageResult, SessionConversation, SessionEndpoint, SessionLink,
    SessionSnapshot, SetModelResult, StartSessionParams, StartSessionResult,
};
use state::{AntigravityEnv, AntigravityState};
use std::path::PathBuf;
use std::sync::Arc;

/// Canonical provider identifier for Antigravity (`agy` CLI and Antigravity IDE).
pub const AGENT_ID: &str = "antigravity";

/// Human-readable provider name shown in `ProviderManifest`.
pub const AGENT_DISPLAY_NAME: &str = "Antigravity";

/// Built-in adapter reading local Antigravity CLI and Antigravity IDE state.
#[derive(Clone)]
pub struct AntigravityAdapter {
    state: Arc<AntigravityState>,
}

impl AntigravityAdapter {
    /// Creates an adapter reading Antigravity state under `antigravity_dir` (normally
    /// `~/.gemini`, or a single `<appDataDir>` directly).
    pub fn new(antigravity_dir: PathBuf) -> Self {
        Self::with_env(antigravity_dir, AntigravityEnv::system())
    }

    /// Creates an adapter using `~/.gemini` (or `./.gemini` when there is no home directory).
    pub fn default_location() -> Self {
        let dir = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".gemini");
        Self::new(dir)
    }

    fn with_env(antigravity_dir: PathBuf, env: AntigravityEnv) -> Self {
        Self {
            state: Arc::new(AntigravityState::new(antigravity_dir, env)),
        }
    }
}

#[async_trait]
impl AgentAdapter for AntigravityAdapter {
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
            supports_subagent_block: false,
        }
    }

    fn session_id_var(&self) -> Option<&'static str> {
        Some("ANTIGRAVITY_CONVERSATION_ID")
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
        let resumed =
            tokio::task::spawn_blocking(move || state.resume_session(&session, &reopen, &options))
                .await
                .map_err(|err| ResumeSessionError::Launch(format!("resume task failed: {err}")))?;
        Ok(resumed?)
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
        let restarted =
            tokio::task::spawn_blocking(move || state.restart_session(&session, &reopen, &options))
                .await
                .map_err(|err| {
                    RestartSessionError::Launch(format!("restart task failed: {err}"))
                })?;
        Ok(restarted?)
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
