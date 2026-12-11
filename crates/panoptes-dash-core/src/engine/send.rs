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

use super::clustering::SessionMap;
use crate::adapter::{AdapterError, AdapterRegistry, AgentAdapter};
use crate::error::{SendError, error_chain};
use crate::terminal;
use panoptes_dash_protocol::{SendMessageResult, SessionEndpoint};
use std::sync::Arc;

/// Sessions that can be message (or resume) targets: the provider-verified copies published by
/// the engine.
pub(super) type SendTargets = SessionMap;

/// Validates `raw`, resolves `endpoint` and delivers the message.
pub(super) async fn deliver(
    registry: &AdapterRegistry,
    targets: &SendTargets,
    endpoint: &SessionEndpoint,
    raw: &str,
) -> Result<SendMessageResult, SendError> {
    let message = terminal::sanitize_message(raw)?;
    let adapter = send_capable_adapter(registry, &endpoint.agent_id)?;
    let target = targets.get(endpoint).ok_or(SendError::NotFound)?;
    terminal::ensure_sendable(target)?;
    let result = adapter
        .send_message(target, &message)
        .await
        .map_err(into_send_error)?;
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
    use crate::engine::DashboardEngine;
    use crate::error::SendError;
    use crate::test_support::{FakeAdapter, SendFailure, endpoint, lock, session};
    use panoptes_dash_protocol::{PluginNotification, SessionSnapshot, SessionStatus};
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
}
