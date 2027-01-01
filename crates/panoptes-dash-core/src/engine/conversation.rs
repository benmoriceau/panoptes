//! Read access to conversation transcripts, sending messages, starting new sessions, and
//! resuming closed ones.

use super::send::{self, SendTargets};
use super::{display, model, restart, resume, start, title};
use crate::adapter::{AdapterError, AdapterRegistry, LaunchOptions, ReopenOptions};
use crate::clock::now_ms;
use crate::error::{
    RestartSessionError, ResumeSessionError, SendError, SetModelError, SetTitleError,
    StartSessionError,
};
use crate::peer_links::PeerLinkStore;
use crate::provider_support::run_blocking;
use panoptes_dash_protocol::peer::peer_message_summary;
use panoptes_dash_protocol::{
    ModelOption, RestartSessionResult, ResumeSessionResult, SendMessageResult, SessionConversation,
    SessionEndpoint, SessionSnapshot, SetModelResult, SetTitleResult, StartSessionParams,
    StartSessionResult,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, PoisonError, RwLock};
use tokio::sync::watch;

/// Conversations pushed through `ConversationSnapshot` notifications, shared between the
/// engine (writer) and every [`ConversationService`] (readers).
#[derive(Clone, Default)]
pub(super) struct PushedConversations(Arc<RwLock<HashMap<SessionEndpoint, SessionConversation>>>);

impl PushedConversations {
    pub(super) fn get(&self, endpoint: &SessionEndpoint) -> Option<SessionConversation> {
        // A poisoned lock only means a writer panicked mid-insert; the map is still usable.
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(endpoint)
            .cloned()
    }

    pub(super) fn insert(&self, endpoint: SessionEndpoint, conversation: SessionConversation) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(endpoint, conversation);
    }

    pub(super) fn remove(&self, endpoint: &SessionEndpoint) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(endpoint);
    }
}

/// Shared handle for reading conversation transcripts and sending messages to sessions.
///
/// Cheap to clone; obtained from [`super::DashboardEngine::conversation_service`].
#[derive(Clone)]
pub struct ConversationService {
    registry: AdapterRegistry,
    pushed: PushedConversations,
    targets: watch::Receiver<Arc<SendTargets>>,
    link_store_path: Option<PathBuf>,
}

impl ConversationService {
    pub(super) fn new(
        registry: AdapterRegistry,
        pushed: PushedConversations,
        targets: watch::Receiver<Arc<SendTargets>>,
        link_store_path: Option<PathBuf>,
    ) -> Self {
        Self {
            registry,
            pushed,
            targets,
            link_store_path,
        }
    }

    /// Returns the transcript of `agent_id/session_id`.
    ///
    /// Asks the session's polling provider first; when it has no messages, falls back to a
    /// pushed `ConversationSnapshot`; otherwise returns an empty conversation. Terminal control
    /// codes are removed from every message (pushed ones were cleaned when they arrived).
    ///
    /// # Errors
    /// The provider's [`AdapterError`] when it fails to read the transcript.
    pub async fn get_conversation(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<SessionConversation, AdapterError> {
        if let Some(adapter) = self.registry.find(agent_id)
            && adapter.manifest().supports_poll
        {
            let mut conversation = adapter.get_conversation(session_id).await?;
            if !conversation.messages.is_empty() {
                // Off the runtime: a transcript can be tens of megabytes.
                return run_blocking("engine", "transcript cleaning", move || {
                    display::clean_conversation(&mut conversation);
                    Ok(conversation)
                })
                .await;
            }
        }

        let endpoint = SessionEndpoint {
            agent_id: agent_id.to_string(),
            session_id: session_id.to_string(),
        };
        Ok(self
            .pushed
            .get(&endpoint)
            .unwrap_or_else(|| SessionConversation {
                agent_id: agent_id.to_string(),
                session_id: session_id.to_string(),
                messages: Vec::new(),
            }))
    }

    /// Sends `message` to the session identified by `session`'s agent and session ids.
    ///
    /// Only the endpoint of `session` is used: the delivery target is re-resolved from the
    /// engine's own polled state (see [`Self::send_to`]).
    ///
    /// # Errors
    /// As [`Self::send_to`].
    pub async fn send_message(
        &self,
        session: &SessionSnapshot,
        message: &str,
    ) -> Result<SendMessageResult, SendError> {
        self.send_message_from(session, message, None).await
    }

    /// Sends `message` to `session`, optionally attributed to peer session `from`.
    ///
    /// # Errors
    /// As [`Self::send_to_from`].
    pub async fn send_message_from(
        &self,
        session: &SessionSnapshot,
        message: &str,
        from: Option<&SessionEndpoint>,
    ) -> Result<SendMessageResult, SendError> {
        let endpoint = SessionEndpoint {
            agent_id: session.agent_id.clone(),
            session_id: session.session_id.clone(),
        };
        self.send_to_from(&endpoint, message, from).await
    }

    /// Sends `message` to `endpoint`.
    ///
    /// The message is sanitized and length-checked, then delivered through the registered
    /// provider for `endpoint.agent_id`, which must declare `supports_send_message`, to the
    /// session exactly as that provider last reported it. Sessions known only from push
    /// notifications (plugins' `session_upsert`) never receive messages.
    ///
    /// # Errors
    /// - [`SendError::InvalidMessage`]: blank or over-long after sanitizing.
    /// - [`SendError::SelfSend`]: `from` equals `endpoint`.
    /// - [`SendError::Unsupported`]: no registered provider for the agent can send.
    /// - [`SendError::NotFound`]: the provider has not reported this session.
    /// - [`SendError::Closed`] / [`SendError::WaitingForInput`]: the session cannot take input.
    /// - [`SendError::Delivery`]: the provider tried and failed.
    pub async fn send_to(
        &self,
        endpoint: &SessionEndpoint,
        message: &str,
    ) -> Result<SendMessageResult, SendError> {
        self.send_to_from(endpoint, message, None).await
    }

    /// Sends `message` to `endpoint`, wrapping it in the canonical panoptes peer envelope and
    /// recording the directed link in the persisted [`PeerLinkStore`] when `from` is `Some`.
    ///
    /// # Errors
    /// As [`Self::send_to`].
    pub async fn send_to_from(
        &self,
        endpoint: &SessionEndpoint,
        message: &str,
        from: Option<&SessionEndpoint>,
    ) -> Result<SendMessageResult, SendError> {
        let targets = Arc::clone(&self.targets.borrow());
        let result = send::deliver(&self.registry, &targets, endpoint, message, from).await?;
        if let (Some(source), Some(path)) = (from, &self.link_store_path) {
            let path = path.clone();
            let source = source.clone();
            let target = endpoint.clone();
            let summary = peer_message_summary(message);
            let ts = now_ms();
            let recorded = tokio::task::spawn_blocking(move || {
                PeerLinkStore::record_message_at(&path, &source, &target, summary, ts)
            })
            .await;
            match recorded {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    tracing::warn!(%err, "failed to record peer link after message delivery");
                }
                Err(err) => {
                    tracing::warn!(%err, "peer link recording task failed");
                }
            }
        }
        Ok(result)
    }

    /// Starts a new session through the registered provider for `agent_id`.
    ///
    /// The provider must declare `supports_start_session`. Optional `cwd` and `prompt` values
    /// are validated and sanitized before reaching the provider. When `co_locate_with` names
    /// an open session reported by a provider's own poll with a PID, the provider is given its
    /// PID as a terminal co-location anchor.
    ///
    /// # Errors
    /// - [`StartSessionError::InvalidCwd`]: working directory contains control characters or
    ///   does not exist.
    /// - [`StartSessionError::InvalidPrompt`]: initial prompt is too long after sanitizing.
    /// - [`StartSessionError::Unsupported`]: no registered provider for `agent_id` supports
    ///   starting sessions.
    /// - [`StartSessionError::Launch`]: the provider tried and failed.
    pub async fn start_session(
        &self,
        agent_id: &str,
        params: &StartSessionParams,
        co_locate_with: Option<&SessionEndpoint>,
    ) -> Result<StartSessionResult, StartSessionError> {
        let targets = Arc::clone(&self.targets.borrow());
        let options = resolve_launch_options(&targets, co_locate_with, None);
        start::launch(&self.registry, agent_id, params, &options).await
    }

    /// Reopens the closed session `endpoint`, through the registered provider for its agent.
    ///
    /// The provider must declare `supports_resume_session`, and the session must be one that
    /// provider's own poll reported as closed: sessions known only from push notifications are
    /// never resumed. The provider receives its own copy of the session, not the caller's.
    /// When `co_locate_with` names an open provider-verified session with a PID, its PID is
    /// passed as a terminal co-location anchor.
    ///
    /// # Errors
    /// - [`ResumeSessionError::Unsupported`]: no registered provider for the agent can resume.
    /// - [`ResumeSessionError::NotFound`]: the provider has not reported this session.
    /// - [`ResumeSessionError::StillOpen`]: the session is running; switch to it instead.
    /// - [`ResumeSessionError::NotResumable`]: the provider cannot resume this session.
    /// - [`ResumeSessionError::Launch`]: the provider tried and failed.
    pub async fn resume_session(
        &self,
        endpoint: &SessionEndpoint,
        reopen: &ReopenOptions,
        co_locate_with: Option<&SessionEndpoint>,
    ) -> Result<ResumeSessionResult, ResumeSessionError> {
        let targets = Arc::clone(&self.targets.borrow());
        let options = resolve_launch_options(&targets, co_locate_with, Some(endpoint));
        resume::resume(&self.registry, &targets, endpoint, reopen, &options).await
    }

    /// Restarts the session `endpoint` (stopping any live process and reopening it), optionally
    /// with the model, effort and restrictions of `reopen`.
    ///
    /// The provider must declare `supports_restart_session`, and the session must be one that
    /// provider's own poll reported. When `co_locate_with` names a different open
    /// provider-verified session with a PID, its PID is passed as a terminal co-location
    /// anchor.
    pub async fn restart_session(
        &self,
        endpoint: &SessionEndpoint,
        reopen: &ReopenOptions,
        co_locate_with: Option<&SessionEndpoint>,
    ) -> Result<RestartSessionResult, RestartSessionError> {
        let targets = Arc::clone(&self.targets.borrow());
        let options = resolve_launch_options(&targets, co_locate_with, Some(endpoint));
        restart::restart(&self.registry, &targets, endpoint, reopen, &options).await
    }

    /// Lists available models advertised by the registered provider for `agent_id`.
    pub async fn list_models(&self, agent_id: &str) -> Result<Vec<ModelOption>, AdapterError> {
        model::list_models(&self.registry, agent_id).await
    }

    /// Changes the model of a live session `endpoint`, and its effort level if given.
    ///
    /// The provider must declare `supports_model_selection`, and the session must be an open
    /// session that provider's own poll reported.
    pub async fn set_model(
        &self,
        endpoint: &SessionEndpoint,
        model: &str,
        effort: Option<&str>,
    ) -> Result<SetModelResult, SetModelError> {
        let targets = Arc::clone(&self.targets.borrow());
        model::set_model(&self.registry, &targets, endpoint, model, effort).await
    }

    /// Sets a concise functional title (at most 5 words) for session `endpoint` through its
    /// provider (`agent.set_title`).
    ///
    /// The provider must declare `supports_set_title`, and the session must be one that
    /// provider's own poll reported.
    pub async fn set_title(
        &self,
        endpoint: &SessionEndpoint,
        title: &str,
    ) -> Result<SetTitleResult, SetTitleError> {
        let targets = Arc::clone(&self.targets.borrow());
        title::set_title(&self.registry, &targets, endpoint, title).await
    }
}

/// Resolves an optional co-location target against provider-verified `targets`.
///
/// Only open sessions reported by a provider's own poll (never pushed notifications) with a
/// known PID yield an `anchor_pid`. Missing, pushed-only, closed, PID-less, or excluded
/// (self) endpoints resolve to `LaunchOptions { anchor_pid: None }`.
pub(super) fn resolve_launch_options(
    targets: &SendTargets,
    co_locate_with: Option<&SessionEndpoint>,
    exclude: Option<&SessionEndpoint>,
) -> LaunchOptions {
    let anchor_pid = co_locate_with
        .filter(|ep| exclude != Some(*ep))
        .and_then(|ep| targets.get(ep))
        .filter(|s| s.status.is_open())
        .and_then(|s| s.pid);
    LaunchOptions { anchor_pid }
}

#[cfg(test)]
mod tests {
    use crate::adapter::{AdapterRegistry, PollContext};
    use crate::engine::DashboardEngine;
    use crate::test_support::{FakeAdapter, conversation, lock};
    use panoptes_dash_protocol::PluginNotification;
    use std::sync::Arc;
    use std::time::Duration;

    async fn engine_with(adapters: Vec<Arc<FakeAdapter>>) -> DashboardEngine {
        let mut registry = AdapterRegistry::new();
        for adapter in adapters {
            registry.register(adapter);
        }
        DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(60))
    }

    async fn push(engine: &mut DashboardEngine, agent_id: &str, session_id: &str, text: &str) {
        engine
            .ingest_sender()
            .try_send(PluginNotification::ConversationSnapshot {
                conversation: conversation(agent_id, session_id, text),
            })
            .unwrap();
        engine.tick_once().await;
    }

    #[tokio::test]
    async fn provider_transcript_wins_over_a_pushed_one() {
        let adapter = Arc::new(FakeAdapter::new("poller").with_conversation(conversation(
            "poller",
            "s1",
            "from adapter",
        )));
        let mut engine = engine_with(vec![adapter]).await;
        push(&mut engine, "poller", "s1", "pushed shadow").await;

        let conv = engine
            .conversation_service()
            .get_conversation("poller", "s1")
            .await
            .unwrap();
        assert_eq!(conv.messages[0].content, "from adapter");
    }

    #[tokio::test]
    async fn empty_provider_transcript_falls_back_to_the_pushed_one() {
        let mut engine = engine_with(vec![Arc::new(FakeAdapter::new("poller"))]).await;
        push(&mut engine, "poller", "s1", "from pushed fallback").await;

        let conv = engine
            .conversation_service()
            .get_conversation("poller", "s1")
            .await
            .unwrap();
        assert_eq!(conv.messages[0].content, "from pushed fallback");
    }

    #[tokio::test]
    async fn push_only_provider_is_not_asked_for_transcripts() {
        let adapter = Arc::new(
            FakeAdapter::new("push-only")
                .push_only()
                .with_conversation(conversation("push-only", "s1", "should be ignored")),
        );
        let mut engine = engine_with(vec![adapter]).await;
        push(&mut engine, "push-only", "s1", "from push-only").await;

        let conv = engine
            .conversation_service()
            .get_conversation("push-only", "s1")
            .await
            .unwrap();
        assert_eq!(conv.messages[0].content, "from push-only");
    }

    #[tokio::test]
    async fn unknown_session_has_an_empty_transcript() {
        let engine = engine_with(vec![]).await;
        let conv = engine
            .conversation_service()
            .get_conversation("unknown", "missing")
            .await
            .unwrap();
        assert_eq!(conv.agent_id, "unknown");
        assert_eq!(conv.session_id, "missing");
        assert!(conv.messages.is_empty());
    }

    #[tokio::test]
    async fn provider_transcript_errors_propagate() {
        let adapter = Arc::new(FakeAdapter::new("poller"));
        *lock(&adapter.conversation_error) = Some("boom".into());
        let engine = engine_with(vec![adapter]).await;
        let err = engine
            .conversation_service()
            .get_conversation("poller", "s1")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("boom"));
    }

    #[tokio::test]
    async fn provider_transcripts_are_returned_without_control_codes() {
        let mut hostile = conversation(
            "poller",
            "s1",
            "\x1b[32mok\x1b[0m\r\n\tdone\x1b]52;c;ZXZpbA==\x07",
        );
        hostile.messages[0].label = Some("Read\u{9b}2J\nfile".into());
        let adapter = Arc::new(FakeAdapter::new("poller").with_conversation(hostile));
        let conv = engine_with(vec![adapter])
            .await
            .conversation_service()
            .get_conversation("poller", "s1")
            .await
            .unwrap();
        assert_eq!(conv.messages[0].content, "ok\n\tdone");
        assert_eq!(conv.messages[0].label.as_deref(), Some("Read file"));
    }
}
