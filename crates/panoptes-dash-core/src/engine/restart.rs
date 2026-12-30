//! Restart routing and trust policy.
//!
//! Restarting a session stops a live process (when open) and reopens it with the agent's own
//! resume command (optionally with a new model), so it follows the same trust rules as message
//! delivery and resume (see `send` and `resume`):
//! - only through the registered provider for the session's `agent_id`, and only when that
//!   provider declares `supports_restart_session`;
//! - only for a session that provider's own poll reported, exactly as it reported it: the
//!   caller contributes nothing but the endpoint and optional model, and sessions known only
//!   from push notifications can never be restarted;
//! - optional model names are validated once with [`validate_model_name`] before reaching the
//!   provider.

use super::clustering::SessionMap;
use super::display;
use crate::adapter::{AdapterError, AdapterRegistry, AgentAdapter, LaunchOptions};
use crate::error::{RestartSessionError, error_chain};
use crate::provider_support::process::validate_model_name;
use panoptes_dash_protocol::{RestartSessionResult, SessionEndpoint, SessionStatus};
use std::sync::Arc;

/// Resolves `endpoint` among the provider-verified `targets` and asks its provider to restart
/// it, optionally switching to `model`.
pub(super) async fn restart(
    registry: &AdapterRegistry,
    targets: &SessionMap,
    endpoint: &SessionEndpoint,
    model: Option<&str>,
    options: &LaunchOptions,
) -> Result<RestartSessionResult, RestartSessionError> {
    let model = match model.map(str::trim).filter(|m| !m.is_empty()) {
        Some(raw) => Some(validate_model_name(raw).map_err(RestartSessionError::InvalidModel)?),
        None => None,
    };
    let adapter = restart_capable_adapter(registry, &endpoint.agent_id)?;
    let target = targets.get(endpoint).ok_or(RestartSessionError::NotFound)?;
    if let Some(reason) = adapter.not_running() {
        return Err(RestartSessionError::NotRestartable(reason));
    }
    if target.status == SessionStatus::WaitingForInput {
        return Err(RestartSessionError::WaitingForInput {
            detail: target
                .status_detail
                .clone()
                .unwrap_or_else(|| "interactive confirmation".to_string()),
        });
    }
    let mut result = adapter
        .restart_session(target, model.as_deref(), options)
        .await
        .map_err(into_restart_error)?;
    display::clean_note(&mut result.launch);
    if !result.ok {
        let reason = result
            .launch
            .unwrap_or_else(|| "the provider reported a failed restart".to_string());
        return Err(RestartSessionError::Launch(reason));
    }
    Ok(result)
}

fn into_restart_error(err: AdapterError) -> RestartSessionError {
    match err {
        AdapterError::RestartSession(err) => err,
        other => RestartSessionError::Launch(error_chain(&other)),
    }
}

fn restart_capable_adapter(
    registry: &AdapterRegistry,
    agent_id: &str,
) -> Result<Arc<dyn AgentAdapter>, RestartSessionError> {
    registry
        .find(agent_id)
        .filter(|adapter| adapter.manifest().supports_restart_session)
        .ok_or_else(|| RestartSessionError::Unsupported {
            agent_id: agent_id.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use crate::adapter::{AdapterRegistry, PollContext};
    use crate::engine::DashboardEngine;
    use crate::error::RestartSessionError;
    use crate::test_support::{FakeAdapter, ManualClock, endpoint, session};
    use panoptes_dash_protocol::{PluginNotification, SessionSnapshot, SessionStatus};
    use std::sync::Arc;
    use std::time::Duration;

    async fn polled_engine(adapter: &Arc<FakeAdapter>) -> DashboardEngine {
        let mut registry = AdapterRegistry::new();
        registry.register(adapter.clone());
        let mut engine =
            DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(60));
        engine.tick_once().await;
        engine
    }

    fn restarter(sessions: Vec<SessionSnapshot>) -> Arc<FakeAdapter> {
        Arc::new(
            FakeAdapter::new("ag")
                .restart_capable()
                .with_sessions(sessions),
        )
    }

    #[tokio::test]
    async fn restarts_an_open_session_with_optional_model() {
        let adapter = restarter(vec![session("ag", "s1").build()]);
        let engine = polled_engine(&adapter).await;

        let res = engine
            .conversation_service()
            .restart_session(&endpoint("ag", "s1"), Some("opus"), None)
            .await
            .unwrap();

        assert!(res.ok);
        let restarted = adapter.restarted();
        assert_eq!(restarted.len(), 1);
        assert_eq!(restarted[0].0.session_id, "s1");
        assert_eq!(restarted[0].1.as_deref(), Some("opus"));
    }

    #[tokio::test]
    async fn an_evicted_session_is_not_found() {
        let clock = ManualClock::at(1_000_000_000);
        let adapter = restarter(vec![session("ag", "s1").build()]);
        let mut engine = polled_engine(&adapter).await.with_clock(clock.clone());
        adapter.set_sessions(Vec::new());
        engine.tick_once().await;
        clock.advance(Duration::from_secs(24 * 60 * 60));
        engine.tick_once().await;

        let err = engine
            .conversation_service()
            .restart_session(&endpoint("ag", "s1"), None, None)
            .await
            .unwrap_err();
        assert_eq!(err, RestartSessionError::NotFound);
        assert!(adapter.restarted().is_empty());
    }

    #[tokio::test]
    async fn refuses_waiting_for_input_session() {
        let waiting = session("ag", "s1")
            .status(SessionStatus::WaitingForInput)
            .detail("permission prompt")
            .build();
        let adapter = restarter(vec![waiting]);
        let engine = polled_engine(&adapter).await;

        let err = engine
            .conversation_service()
            .restart_session(&endpoint("ag", "s1"), None, None)
            .await
            .unwrap_err();
        assert_eq!(
            err,
            RestartSessionError::WaitingForInput {
                detail: "permission prompt".into()
            }
        );
        assert!(adapter.restarted().is_empty());
    }

    #[tokio::test]
    async fn refuses_every_session_of_a_stopped_provider() {
        let closed = session("ag", "closed").status(SessionStatus::Close).build();
        let adapter = restarter(vec![session("ag", "open").build(), closed]);
        let engine = polled_engine(&adapter).await;
        adapter.stop("plugin stopped");

        for id in ["open", "closed"] {
            let err = engine
                .conversation_service()
                .restart_session(&endpoint("ag", id), None, None)
                .await
                .unwrap_err();
            assert_eq!(
                err,
                RestartSessionError::NotRestartable("plugin stopped".into())
            );
        }
        assert!(adapter.restarted().is_empty());
    }

    #[tokio::test]
    async fn refuses_invalid_model_name() {
        let adapter = restarter(vec![session("ag", "s1").build()]);
        let engine = polled_engine(&adapter).await;

        let err = engine
            .conversation_service()
            .restart_session(
                &endpoint("ag", "s1"),
                Some("--dangerously-skip-permissions"),
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, RestartSessionError::InvalidModel(_)));
        assert!(adapter.restarted().is_empty());
    }

    #[tokio::test]
    async fn refuses_pushed_only_and_unsupported_sessions() {
        let adapter = restarter(Vec::new());
        let mut engine = polled_engine(&adapter).await;
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert {
                session: session("ag", "injected").build(),
            })
            .unwrap();
        engine.tick_once().await;

        let err = engine
            .conversation_service()
            .restart_session(&endpoint("ag", "injected"), None, None)
            .await
            .unwrap_err();
        assert_eq!(err, RestartSessionError::NotFound);

        let unsupported = engine
            .conversation_service()
            .restart_session(&endpoint("other", "s1"), None, None)
            .await
            .unwrap_err();
        assert_eq!(
            unsupported,
            RestartSessionError::Unsupported {
                agent_id: "other".into()
            }
        );
    }

    #[tokio::test]
    async fn restart_co_locate_passes_cp_pid_and_excludes_self() {
        use crate::adapter::LaunchOptions;

        let cp = session("ag", "cp").pid(Some(31337)).build();
        let worker = session("ag", "w1").pid(Some(12345)).build();
        let adapter = restarter(vec![cp, worker]);
        let engine = polled_engine(&adapter).await;
        let svc = engine.conversation_service();

        // Worker co-locates with open CP.
        svc.restart_session(&endpoint("ag", "w1"), None, Some(&endpoint("ag", "cp")))
            .await
            .unwrap();
        // Restarting the CP with itself as co_locate_with never anchors on itself.
        svc.restart_session(&endpoint("ag", "cp"), None, Some(&endpoint("ag", "cp")))
            .await
            .unwrap();

        assert_eq!(
            adapter.restarted_options(),
            vec![
                LaunchOptions {
                    anchor_pid: Some(31337)
                },
                LaunchOptions { anchor_pid: None },
            ]
        );
    }
}
