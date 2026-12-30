//! Adapter trait and registry for coding-agent session providers.

use crate::conversation::Conversation;
use crate::error::{
    RestartSessionError, ResumeSessionError, SendError, SetModelError, SetTitleError,
    StartSessionError,
};
use crate::terminal::SanitizedMessage;
use async_trait::async_trait;
use panoptes_dash_protocol::{
    ModelOption, ProviderManifest, ProviderQuota, RestartSessionResult, ResumeSessionResult,
    SendMessageResult, SessionEndpoint, SessionLink, SessionSnapshot, SetModelResult,
    SetTitleResult, StartSessionParams, StartSessionResult,
};

pub use crate::error::{AdapterError, AdapterResult};
use std::sync::Arc;

/// Parameters passed to every adapter on each poll cycle.
#[derive(Debug, Clone, Copy)]
pub struct PollContext {
    /// Include recently closed sessions modified within this many hours (0 disables history scan).
    pub recent_hours: u64,
}

impl Default for PollContext {
    fn default() -> Self {
        Self { recent_hours: 24 }
    }
}

/// Core-only options for launching a session in a terminal (not part of the plugin wire
/// protocol).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LaunchOptions {
    /// Verified PID of a live session (e.g. a group's Control Plane) whose terminal window or
    /// tmux session the new shell should co-locate with, if any.
    pub anchor_pid: Option<u32>,
}

/// Core abstraction implemented by every built-in coding agent adapter
/// (e.g. built-in coding-agent providers) and by
/// [`StdioPluginAdapter`](crate::plugin_host::StdioPluginAdapter).
///
/// Every fallible method returns an [`AdapterError`]; adapters defined outside this crate
/// wrap their own failures with [`AdapterError::other`].
#[async_trait]
pub trait AgentAdapter: Send + Sync {
    /// Static metadata identifying this coding agent provider.
    fn manifest(&self) -> ProviderManifest;

    /// Collects current (and optionally recently closed) sessions for this agent.
    async fn poll_sessions(&self, ctx: &PollContext) -> AdapterResult<Vec<SessionSnapshot>>;

    /// Collects observed communication links between sessions for this agent.
    async fn poll_links(
        &self,
        _ctx: &PollContext,
        _sessions: &[SessionSnapshot],
    ) -> AdapterResult<Vec<SessionLink>> {
        Ok(Vec::new())
    }

    /// Collects remaining account quotas (session and weekly) for this provider.
    ///
    /// An empty list means that there are none to show, for example because the provider's CLI
    /// is not installed or not logged in; quotas shown so far are then cleared. A check that
    /// failed returns an error (such as [`AdapterError::Quota`]) instead, and the quotas shown
    /// so far are kept for a while. Errors are logged, so they must not hold credentials.
    async fn poll_quota(&self) -> AdapterResult<Vec<ProviderQuota>> {
        Ok(Vec::new())
    }

    /// Fetches the full conversation transcript for a specific session.
    ///
    /// Called again at every dashboard update while the transcript is on screen. An adapter that
    /// keeps the parsed messages should return the ones it holds, not copies.
    async fn get_conversation(&self, session_id: &str) -> AdapterResult<Conversation> {
        Ok(Conversation::empty(self.manifest().agent_id, session_id))
    }

    /// Sends a user message or follow-up instruction to a live session.
    ///
    /// Called only by the engine's send path, with a session this adapter reported itself and
    /// a message the engine already validated (hence [`SanitizedMessage`]). Implementations
    /// should return [`AdapterError::Send`] for failures callers can act on; any other error
    /// reaches callers as [`SendError::Delivery`]. The default implementation fails with
    /// [`SendError::Unsupported`].
    async fn send_message(
        &self,
        _session: &SessionSnapshot,
        _message: &SanitizedMessage,
        _from: Option<&SessionEndpoint>,
    ) -> AdapterResult<SendMessageResult> {
        Err(SendError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into())
    }

    /// Starts a new coding-agent session.
    ///
    /// Called only by the engine's start-session path, when this adapter's manifest declares
    /// `supports_start_session`. Implementations should return [`AdapterError::StartSession`]
    /// for failures callers can act on; any other error reaches callers as
    /// [`StartSessionError::Launch`]. The default implementation fails with
    /// [`StartSessionError::Unsupported`].
    async fn start_session(
        &self,
        _params: &StartSessionParams,
        _options: &LaunchOptions,
    ) -> AdapterResult<StartSessionResult> {
        Err(StartSessionError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into())
    }

    /// Reopens a closed session, typically by running the agent's own "resume" command in a
    /// new terminal tab.
    ///
    /// Called only by the engine's resume path, when this adapter's manifest declares
    /// `supports_resume_session`, with a closed session exactly as this adapter's own poll
    /// last reported it. Implementations should re-check on disk that the session can still
    /// be resumed (and is not running again) before launching anything, and return
    /// [`AdapterError::ResumeSession`] for failures callers can act on; any other error
    /// reaches callers as [`ResumeSessionError::Launch`]. The default implementation fails
    /// with [`ResumeSessionError::Unsupported`].
    async fn resume_session(
        &self,
        _session: &SessionSnapshot,
        _model: Option<&str>,
        _options: &LaunchOptions,
    ) -> AdapterResult<ResumeSessionResult> {
        Err(ResumeSessionError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into())
    }

    /// Restarts a session: terminates any live process after re-verifying it on disk, waits for
    /// exit, and reopens it with the agent's resume command (optionally with `model`).
    ///
    /// Implementations check everything that can refuse the restart *before* terminating the
    /// process, so that a refused session is left running, and re-check that the session is
    /// closed before launching.
    ///
    /// Called only by the engine's restart path, when this adapter's manifest declares
    /// `supports_restart_session`, with the session exactly as this adapter's own poll last
    /// reported it.
    async fn restart_session(
        &self,
        _session: &SessionSnapshot,
        _model: Option<&str>,
        _options: &LaunchOptions,
    ) -> AdapterResult<RestartSessionResult> {
        Err(RestartSessionError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into())
    }

    /// Lists available models for this provider.
    ///
    /// Defaults to an empty list when the provider does not expose a model catalog.
    async fn list_models(&self) -> AdapterResult<Vec<ModelOption>> {
        Ok(Vec::new())
    }

    /// Changes the model of a live session (for example, by typing `/model <model>` into its
    /// terminal after re-verifying the target).
    ///
    /// Called only by the engine's model-selection path, when this adapter's manifest declares
    /// `supports_model_selection`, with the session exactly as this adapter's own poll last
    /// reported it.
    async fn set_model(
        &self,
        _session: &SessionSnapshot,
        _model: &str,
    ) -> AdapterResult<SetModelResult> {
        Err(SetModelError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into())
    }

    /// Sets a concise functional title (at most 5 words) for a session.
    ///
    /// Called only by the engine's title-setting path when this adapter's manifest declares
    /// `supports_set_title`.
    async fn set_title(
        &self,
        _session: &SessionSnapshot,
        _title: &str,
    ) -> AdapterResult<SetTitleResult> {
        Err(SetTitleError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into())
    }

    /// Why this provider can answer nothing now, for one that can stop, like a plugin.
    ///
    /// While it is stopped, the state its poll last reported for a session may be out of date.
    /// The engine then refuses to act on the session with this reason, rather than with one that
    /// it takes from that state.
    fn not_running(&self) -> Option<String> {
        None
    }

    /// Optional graceful shutdown hook.
    async fn shutdown(&self) {}
}

/// Registry holding all active built-in and 3rd-party agent adapters.
#[derive(Default, Clone)]
pub struct AdapterRegistry {
    adapters: Vec<Arc<dyn AgentAdapter>>,
}

impl AdapterRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self {
            adapters: Vec::new(),
        }
    }

    /// Adds `adapter` after the already registered ones.
    ///
    /// Its `agent_id` must be new: [`Self::find`] returns the first adapter with an id, so a
    /// second one could never be sent to. The plugin host checks this before it accepts a plugin
    /// ([`PluginHostError::AgentIdTaken`](crate::plugin_host::PluginHostError::AgentIdTaken)).
    pub fn register(&mut self, adapter: Arc<dyn AgentAdapter>) {
        self.adapters.push(adapter);
    }

    /// Every registered adapter, in registration order.
    pub fn adapters(&self) -> &[Arc<dyn AgentAdapter>] {
        &self.adapters
    }

    /// The manifest of every registered adapter, in registration order.
    pub fn manifests(&self) -> Vec<ProviderManifest> {
        self.adapters.iter().map(|a| a.manifest()).collect()
    }

    /// The first registered adapter whose manifest has `agent_id`.
    pub fn find(&self, agent_id: &str) -> Option<Arc<dyn AgentAdapter>> {
        self.adapters
            .iter()
            .find(|a| a.manifest().agent_id == agent_id)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_protocol::PROTOCOL_VERSION;

    struct MinimalAdapter {
        id: &'static str,
        name: &'static str,
    }

    #[async_trait]
    impl AgentAdapter for MinimalAdapter {
        fn manifest(&self) -> ProviderManifest {
            ProviderManifest {
                agent_id: self.id.into(),
                display_name: self.name.into(),
                protocol_version: PROTOCOL_VERSION.into(),
                supports_poll: true,
                supports_push: false,
                supports_send_message: false,
                supports_start_session: false,
                supports_resume_session: false,
                supports_restart_session: false,
                supports_model_selection: false,
                supports_set_title: false,
            }
        }

        async fn poll_sessions(&self, _ctx: &PollContext) -> AdapterResult<Vec<SessionSnapshot>> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn poll_context_default_has_24h() {
        assert_eq!(PollContext::default().recent_hours, 24);
    }

    fn minimal() -> MinimalAdapter {
        MinimalAdapter {
            id: "mini",
            name: "Mini",
        }
    }

    #[tokio::test]
    async fn default_poll_links_is_empty() {
        let links = minimal()
            .poll_links(&PollContext::default(), &[])
            .await
            .unwrap();
        assert!(links.is_empty());
    }

    #[tokio::test]
    async fn default_poll_quota_is_empty() {
        assert!(minimal().poll_quota().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn default_conversation_is_empty() {
        let conv = minimal().get_conversation("sess-99").await.unwrap();
        assert_eq!(conv.agent_id, "mini");
        assert_eq!(conv.session_id, "sess-99");
        assert!(conv.messages.is_empty());
    }

    #[tokio::test]
    async fn default_send_message_is_unsupported() {
        let message = crate::terminal::sanitize_message("hello").unwrap();
        let err = minimal()
            .send_message(
                &crate::test_support::session("mini", "sess-99").build(),
                &message,
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            AdapterError::Send(SendError::Unsupported { agent_id }) if agent_id == "mini"
        ));
    }

    #[tokio::test]
    async fn default_start_session_is_unsupported() {
        let err = minimal()
            .start_session(&StartSessionParams::default(), &LaunchOptions::default())
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            AdapterError::StartSession(StartSessionError::Unsupported { agent_id }) if agent_id == "mini"
        ));
    }

    #[tokio::test]
    async fn default_resume_session_is_unsupported() {
        let closed = crate::test_support::session("mini", "sess-99")
            .status(panoptes_dash_protocol::SessionStatus::Close)
            .build();
        let err = minimal()
            .resume_session(&closed, None, &LaunchOptions::default())
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            AdapterError::ResumeSession(ResumeSessionError::Unsupported { agent_id }) if agent_id == "mini"
        ));
    }

    #[tokio::test]
    async fn default_restart_and_model_methods_are_unsupported_or_empty() {
        let sess = crate::test_support::session("mini", "sess-99").build();
        let err = minimal()
            .restart_session(&sess, None, &LaunchOptions::default())
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            AdapterError::RestartSession(RestartSessionError::Unsupported { agent_id }) if agent_id == "mini"
        ));
        assert!(minimal().list_models().await.unwrap().is_empty());
        let err = minimal().set_model(&sess, "opus").await.unwrap_err();
        assert!(matches!(
            err,
            AdapterError::SetModel(SetModelError::Unsupported { agent_id }) if agent_id == "mini"
        ));
    }

    #[tokio::test]
    async fn default_shutdown_completes() {
        minimal().shutdown().await;
    }

    #[test]
    fn adapter_registry_preserves_order_and_finds_by_id() {
        let mut reg = AdapterRegistry::new();
        assert!(reg.adapters().is_empty());
        assert!(reg.manifests().is_empty());
        assert!(reg.find("alpha").is_none());

        reg.register(Arc::new(MinimalAdapter {
            id: "alpha",
            name: "Alpha",
        }));
        reg.register(Arc::new(MinimalAdapter {
            id: "beta",
            name: "Beta",
        }));

        assert_eq!(reg.adapters().len(), 2);
        let manifests = reg.manifests();
        assert_eq!(manifests.len(), 2);
        assert_eq!(manifests[0].agent_id, "alpha");
        assert_eq!(manifests[1].agent_id, "beta");

        assert_eq!(reg.find("beta").unwrap().manifest().display_name, "Beta");
        assert!(reg.find("missing").is_none());
    }
}
