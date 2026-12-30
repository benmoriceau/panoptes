//! Message routing and trust policy.
//!
//! A message is delivered only:
//! - through the registered provider for the session's `agent_id`, and only when that
//!   provider declares `supports_send_message` (there is no raw-terminal fallback);
//! - to the session exactly as that provider's own poll last reported it. The caller's
//!   snapshot contributes nothing but its endpoint, and push notifications cannot add or
//!   alter delivery targets, so nothing a plugin pushes can point delivery at an arbitrary
//!   process.
//!
//! The message is validated once here, before routing, with
//! [`terminal::sanitize_message`] and [`terminal::ensure_sendable`]; adapters receive a
//! [`SanitizedMessage`](crate::terminal::SanitizedMessage) and do not validate it again.
//!
//! In a session, text starting with `!` or `/` is a command that runs at once, without the
//! permission prompt a tool call would get. Such a message is refused unless the caller says that
//! it may be one ([`CommandPolicy`]), so that an agent able to send messages cannot run commands
//! in another session by accident or on the advice of a web page. The check looks at the text to
//! be typed: a message from a known sender starts with its envelope, and is only text.

use super::clustering::SessionMap;
use super::display;
use crate::adapter::{AdapterError, AdapterRegistry, AgentAdapter};
use crate::error::{SendError, error_chain};
use crate::terminal;
use panoptes_dash_protocol::peer::format_peer_message;
use panoptes_dash_protocol::{SendMessageResult, SessionEndpoint};
use std::sync::Arc;

/// Sessions that can be message (or resume) targets: the provider-verified copies published by
/// the engine.
pub(super) type SendTargets = SessionMap;

/// Whether a message may be one that the session runs as a command: see
/// [`SanitizedMessage::command_marker`](crate::terminal::SanitizedMessage::command_marker).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CommandPolicy {
    /// It is refused with [`SendError::Command`].
    #[default]
    Refuse,
    /// It is typed like any other. For a message that a person wrote, or explicitly asked for.
    Allow,
}

/// Validates `raw`, resolves `endpoint`, wraps the message in the canonical panoptes peer
/// envelope when `from` is set, checks the result against `commands`, and delivers it.
pub(super) async fn deliver(
    registry: &AdapterRegistry,
    targets: &SendTargets,
    endpoint: &SessionEndpoint,
    raw: &str,
    from: Option<&SessionEndpoint>,
    commands: CommandPolicy,
) -> Result<SendMessageResult, SendError> {
    let message = terminal::sanitize_message(raw)?;
    if from == Some(endpoint) {
        return Err(SendError::SelfSend);
    }
    let delivered = match from {
        Some(sender) => terminal::sanitize_message(&format_peer_message(sender, message.as_str()))?,
        None => message,
    };
    if commands == CommandPolicy::Refuse
        && let Some(marker) = delivered.command_marker()
    {
        return Err(SendError::Command { marker });
    }
    let adapter = send_capable_adapter(registry, &endpoint.agent_id)?;
    let target = targets.get(endpoint).ok_or(SendError::NotFound)?;
    if target.status.is_open()
        && let Some(reason) = adapter.not_running()
    {
        return Err(SendError::Delivery(reason));
    }
    terminal::ensure_sendable(target)?;
    let mut result = adapter
        .send_message(target, &delivered, from)
        .await
        .map_err(into_send_error)?;
    display::clean_note(&mut result.delivery);
    if !result.ok {
        let reason = result
            .delivery
            .unwrap_or_else(|| "the provider reported a failed delivery".to_string());
        return Err(SendError::Delivery(reason));
    }
    Ok(result)
}

/// The [`SendError`] an adapter failed with; any other failure is a [`SendError::Delivery`].
fn into_send_error(err: AdapterError) -> SendError {
    match err {
        AdapterError::Send(err) => err,
        other => SendError::Delivery(error_chain(&other)),
    }
}

/// The registered provider for `agent_id`, if it can send messages.
fn send_capable_adapter(
    registry: &AdapterRegistry,
    agent_id: &str,
) -> Result<Arc<dyn AgentAdapter>, SendError> {
    registry
        .find(agent_id)
        .filter(|adapter| adapter.manifest().supports_send_message)
        .ok_or_else(|| SendError::Unsupported {
            agent_id: agent_id.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use crate::adapter::{AdapterRegistry, PollContext};
    use crate::engine::{CommandPolicy, DashboardEngine};
    use crate::error::SendError;
    use crate::terminal;
    use crate::test_support::{FakeAdapter, SendFailure, endpoint, lock, session};
    use panoptes_dash_protocol::{PluginNotification, SessionSnapshot, SessionStatus};
    use rstest::rstest;
    use std::sync::Arc;
    use std::time::Duration;

    /// An engine that has polled `adapter` once.
    async fn polled_engine(adapter: &Arc<FakeAdapter>) -> DashboardEngine {
        let mut registry = AdapterRegistry::new();
        registry.register(adapter.clone());
        let mut engine =
            DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(60));
        engine.tick_once().await;
        engine
    }

    fn sender(sessions: Vec<SessionSnapshot>) -> Arc<FakeAdapter> {
        Arc::new(
            FakeAdapter::new("ag")
                .send_capable()
                .with_sessions(sessions),
        )
    }

    async fn send_err(engine: &DashboardEngine, agent_id: &str, session_id: &str) -> SendError {
        engine
            .conversation_service()
            .send_to(&endpoint(agent_id, session_id), "hello")
            .await
            .unwrap_err()
    }

    async fn push(engine: &mut DashboardEngine, session: SessionSnapshot) {
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert { session })
            .unwrap();
        engine.tick_once().await;
    }

    #[tokio::test]
    async fn delivers_the_sanitized_message_through_the_provider() {
        let adapter = sender(vec![session("ag", "s1").build()]);
        let engine = polled_engine(&adapter).await;

        let res = engine
            .conversation_service()
            .send_to(&endpoint("ag", "s1"), "Hello\n")
            .await
            .unwrap();

        assert!(res.ok);
        assert_eq!(res.delivery.as_deref(), Some("fake:s1:Hello"));
        assert_eq!(adapter.sent()[0].message, "Hello");
    }

    #[tokio::test]
    async fn blank_message_is_invalid_and_never_delivered() {
        let adapter = sender(vec![session("ag", "s1").build()]);
        let engine = polled_engine(&adapter).await;
        let err = engine
            .conversation_service()
            .send_to(&endpoint("ag", "s1"), "   ")
            .await
            .unwrap_err();
        assert!(matches!(err, SendError::InvalidMessage(_)));
        assert!(adapter.sent().is_empty());
    }

    #[rstest]
    #[case::shell_command("!touch /tmp/owned", '!')]
    #[case::slash_command("/clear", '/')]
    #[case::after_whitespace("  \n!ls", '!')]
    #[case::after_removed_characters("\u{200B}\x1b!ls", '!')]
    #[tokio::test]
    async fn a_message_the_session_would_run_is_refused_unless_allowed(
        #[case] message: &str,
        #[case] marker: char,
    ) {
        let adapter = sender(vec![session("ag", "s1").build()]);
        let engine = polled_engine(&adapter).await;
        let service = engine.conversation_service();
        let target = endpoint("ag", "s1");

        for refused in [
            service.send_to(&target, message).await,
            service
                .send_to_from(&target, message, None, CommandPolicy::Refuse)
                .await,
        ] {
            assert_eq!(refused, Err(SendError::Command { marker }));
        }
        assert!(adapter.sent().is_empty());

        service
            .send_to_from(&target, message, None, CommandPolicy::Allow)
            .await
            .unwrap();
        let typed = terminal::sanitize_message(message).unwrap();
        assert_eq!(adapter.sent()[0].message, typed.as_str());
    }

    #[tokio::test]
    async fn a_command_from_a_known_sender_is_delivered_as_text() {
        let adapter = sender(vec![
            session("ag", "s1").build(),
            session("ag", "s2").build(),
        ]);
        let engine = polled_engine(&adapter).await;
        engine
            .conversation_service()
            .send_to_from(
                &endpoint("ag", "s2"),
                "!ls",
                Some(&endpoint("ag", "s1")),
                CommandPolicy::Refuse,
            )
            .await
            .unwrap();
        assert_eq!(adapter.sent()[0].message, "[Panoptes Peer from ag/s1] !ls");
    }

    #[tokio::test]
    async fn closed_session_is_refused() {
        let adapter = sender(vec![
            session("ag", "s1").status(SessionStatus::Close).build(),
        ]);
        let engine = polled_engine(&adapter).await;
        assert_eq!(send_err(&engine, "ag", "s1").await, SendError::Closed);
    }

    #[tokio::test]
    async fn session_closed_since_the_last_poll_is_refused() {
        let adapter = sender(vec![session("ag", "s1").build()]);
        let mut engine = polled_engine(&adapter).await;
        adapter.set_sessions(Vec::new());
        engine.tick_once().await;
        assert_eq!(send_err(&engine, "ag", "s1").await, SendError::Closed);
    }

    #[tokio::test]
    async fn session_waiting_on_a_prompt_is_refused() {
        let adapter = sender(vec![
            session("ag", "s1")
                .status(SessionStatus::WaitingForInput)
                .detail("permission prompt")
                .build(),
        ]);
        let engine = polled_engine(&adapter).await;
        assert!(matches!(
            send_err(&engine, "ag", "s1").await,
            SendError::WaitingForInput { .. }
        ));
        assert!(adapter.sent().is_empty());
    }

    #[tokio::test]
    async fn nothing_is_sent_through_a_stopped_provider() {
        let adapter = sender(vec![
            session("ag", "open").build(),
            session("ag", "waiting")
                .status(SessionStatus::WaitingForInput)
                .detail("permission prompt")
                .build(),
            session("ag", "closed").status(SessionStatus::Close).build(),
        ]);
        let engine = polled_engine(&adapter).await;
        adapter.stop("plugin stopped");

        for open in ["open", "waiting"] {
            assert_eq!(
                send_err(&engine, "ag", open).await,
                SendError::Delivery("plugin stopped".into())
            );
        }
        assert_eq!(send_err(&engine, "ag", "closed").await, SendError::Closed);
        assert!(adapter.sent().is_empty());
    }

    #[tokio::test]
    async fn agent_without_a_provider_is_unsupported() {
        let adapter = sender(Vec::new());
        let mut engine = polled_engine(&adapter).await;
        push(&mut engine, session("unknown-agent", "s3").build()).await;
        assert_eq!(
            send_err(&engine, "unknown-agent", "s3").await,
            SendError::Unsupported {
                agent_id: "unknown-agent".into()
            }
        );
    }

    #[tokio::test]
    async fn provider_without_send_support_is_unsupported() {
        let adapter =
            Arc::new(FakeAdapter::new("ag").with_sessions(vec![session("ag", "s1").build()]));
        let engine = polled_engine(&adapter).await;
        assert_eq!(
            send_err(&engine, "ag", "s1").await,
            SendError::Unsupported {
                agent_id: "ag".into()
            }
        );
        assert!(adapter.sent().is_empty());
    }

    #[tokio::test]
    async fn pushed_session_claiming_a_send_capable_provider_is_never_a_target() {
        let adapter = Arc::new(FakeAdapter::new("agent-alpha").send_capable());
        let mut engine = polled_engine(&adapter).await;
        push(
            &mut engine,
            session("agent-alpha", "injected").pid(Some(999)).build(),
        )
        .await;

        assert_eq!(
            send_err(&engine, "agent-alpha", "injected").await,
            SendError::NotFound
        );
        assert!(adapter.sent().is_empty());
    }

    #[tokio::test]
    async fn a_push_cannot_redirect_delivery_to_another_pid() {
        let adapter = sender(vec![session("ag", "s1").pid(Some(42)).build()]);
        let mut engine = polled_engine(&adapter).await;
        push(&mut engine, session("ag", "s1").pid(Some(666)).build()).await;

        engine
            .conversation_service()
            .send_to(&endpoint("ag", "s1"), "hi")
            .await
            .unwrap();
        assert_eq!(adapter.sent()[0].session.pid, Some(42));
    }

    #[tokio::test]
    async fn caller_snapshot_contributes_only_its_endpoint() {
        let adapter = sender(vec![session("ag", "s1").pid(Some(42)).build()]);
        let engine = polled_engine(&adapter).await;
        let forged = session("ag", "s1").pid(Some(666)).title("forged").build();

        engine
            .conversation_service()
            .send_message(&forged, "hi")
            .await
            .unwrap();
        let delivered = &adapter.sent()[0].session;
        assert_eq!(delivered.pid, Some(42));
        assert_eq!(delivered.title, "Task s1");
    }

    #[tokio::test]
    async fn dismissed_session_is_not_found() {
        let adapter = sender(vec![session("ag", "s1").build()]);
        let mut engine = polled_engine(&adapter).await;
        engine.dismiss_sender().send(endpoint("ag", "s1")).unwrap();
        engine.tick_once().await;
        assert_eq!(send_err(&engine, "ag", "s1").await, SendError::NotFound);
    }

    #[tokio::test]
    async fn untyped_provider_failure_is_a_delivery_error() {
        let adapter = sender(vec![session("ag", "s1").build()]);
        *lock(&adapter.send_failure) = Some(SendFailure::Untyped(
            "plugin closed stdout before responding".into(),
        ));
        let engine = polled_engine(&adapter).await;
        assert_eq!(
            send_err(&engine, "ag", "s1").await,
            SendError::Delivery("plugin closed stdout before responding".into())
        );
    }

    #[tokio::test]
    async fn provider_reporting_not_ok_is_a_delivery_error() {
        let adapter = sender(vec![session("ag", "s1").build()]);
        *lock(&adapter.send_failure) = Some(SendFailure::NotOk("pane not found".into()));
        let engine = polled_engine(&adapter).await;
        assert_eq!(
            send_err(&engine, "ag", "s1").await,
            SendError::Delivery("pane not found".into())
        );
    }

    #[tokio::test]
    async fn typed_provider_failure_is_kept() {
        let adapter = sender(vec![session("ag", "s1").build()]);
        let typed = SendError::WaitingForInput {
            detail: "re-checked at send time".into(),
        };
        *lock(&adapter.send_failure) = Some(SendFailure::Typed(typed.clone()));
        let engine = polled_engine(&adapter).await;
        assert_eq!(send_err(&engine, "ag", "s1").await, typed);
    }

    #[tokio::test]
    async fn peer_send_wraps_message_passes_from_and_persists_cross_agent_link() {
        let dir = tempfile::TempDir::new().unwrap();
        let links_path = dir.path().join("links.json");
        let claude = Arc::new(
            FakeAdapter::new("claude-code")
                .send_capable()
                .with_sessions(vec![session("claude-code", "c1").build()]),
        );
        let agy = Arc::new(
            FakeAdapter::new("antigravity")
                .send_capable()
                .with_sessions(vec![session("antigravity", "a1").build()]),
        );
        let mut registry = AdapterRegistry::new();
        registry.register(claude.clone());
        registry.register(agy.clone());
        let mut engine =
            DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(60))
                .with_link_store(Some(links_path.clone()));
        engine.tick_once().await;

        let res = engine
            .conversation_service()
            .send_to_from(
                &endpoint("antigravity", "a1"),
                "Check schema",
                Some(&endpoint("claude-code", "c1")),
                CommandPolicy::Refuse,
            )
            .await
            .unwrap();
        assert!(res.ok);
        let sent = agy.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].from, Some(endpoint("claude-code", "c1")));
        assert_eq!(
            sent[0].message,
            "[Panoptes Peer from claude-code/c1] Check schema"
        );

        let state = engine.tick_once().await;
        assert_eq!(state.links.len(), 1);
        assert_eq!(state.links[0].source, endpoint("claude-code", "c1"));
        assert_eq!(state.links[0].target, endpoint("antigravity", "a1"));
        assert_eq!(
            state.links[0].direction,
            panoptes_dash_protocol::LinkDirection::SourceToTarget
        );
        assert_eq!(state.groups.len(), 1);
        assert_eq!(state.groups[0].members.len(), 2);

        // Reply upgrades to Bidirectional.
        engine
            .conversation_service()
            .send_to_from(
                &endpoint("claude-code", "c1"),
                "Schema ok",
                Some(&endpoint("antigravity", "a1")),
                CommandPolicy::Refuse,
            )
            .await
            .unwrap();
        let state = engine.tick_once().await;
        assert_eq!(state.links.len(), 1);
        assert_eq!(
            state.links[0].direction,
            panoptes_dash_protocol::LinkDirection::Bidirectional
        );
        assert_eq!(state.links[0].message_count, 2);

        // Dismissing one endpoint drops the persisted link from published state.
        engine
            .dismiss_sender()
            .send(endpoint("antigravity", "a1"))
            .unwrap();
        let state = engine.tick_once().await;
        assert!(state.links.is_empty());
        assert!(state.groups.is_empty());
    }

    #[tokio::test]
    async fn self_send_and_failed_peer_send_record_no_link() {
        let dir = tempfile::TempDir::new().unwrap();
        let links_path = dir.path().join("links.json");
        let adapter = Arc::new(FakeAdapter::new("ag").send_capable().with_sessions(vec![
            session("ag", "s1").build(),
            session("ag", "s2").build(),
        ]));
        let mut registry = AdapterRegistry::new();
        registry.register(adapter.clone());
        let mut engine =
            DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(60))
                .with_link_store(Some(links_path.clone()));
        engine.tick_once().await;

        let err = engine
            .conversation_service()
            .send_to_from(
                &endpoint("ag", "s1"),
                "hi",
                Some(&endpoint("ag", "s1")),
                CommandPolicy::Refuse,
            )
            .await
            .unwrap_err();
        assert_eq!(err, SendError::SelfSend);
        assert!(adapter.sent().is_empty());

        let blank_err = engine
            .conversation_service()
            .send_to_from(
                &endpoint("ag", "s2"),
                "   ",
                Some(&endpoint("ag", "s1")),
                CommandPolicy::Refuse,
            )
            .await
            .unwrap_err();
        assert!(matches!(blank_err, SendError::InvalidMessage(_)));

        let too_long = "x".repeat(terminal::MAX_MESSAGE_CHARS);
        let long_err = engine
            .conversation_service()
            .send_to_from(
                &endpoint("ag", "s2"),
                &too_long,
                Some(&endpoint("ag", "s1")),
                CommandPolicy::Refuse,
            )
            .await
            .unwrap_err();
        assert!(matches!(long_err, SendError::InvalidMessage(_)));

        *lock(&adapter.send_failure) = Some(SendFailure::NotOk("pane vanished".into()));
        let failed = engine
            .conversation_service()
            .send_to_from(
                &endpoint("ag", "s2"),
                "hello",
                Some(&endpoint("ag", "s1")),
                CommandPolicy::Refuse,
            )
            .await
            .unwrap_err();
        assert_eq!(failed, SendError::Delivery("pane vanished".into()));

        assert!(!links_path.exists());
        assert!(engine.tick_once().await.links.is_empty());
    }
}
