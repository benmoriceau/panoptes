//! Resume routing and trust policy.
//!
//! Resuming a session launches the agent's own CLI in a new terminal, so it follows the same
//! trust rules as message delivery (see `send`):
//! - only through the registered provider for the session's `agent_id`, and only when that
//!   provider declares `supports_resume_session`;
//! - only for a session that provider's own poll reported, exactly as it reported it: the
//!   caller contributes nothing but the endpoint, and sessions known only from push
//!   notifications can never be resumed;
//! - only for a session that is closed. An open session is switched to, not resumed;
//! - only while the provider is running. When a plugin has stopped, the dashboard shows its
//!   sessions as closed, but its poll did not report that, so they cannot be resumed.
//!
//! The provider re-checks the session on disk before launching anything.

use super::clustering::SessionMap;
use super::display;
use crate::adapter::{AdapterError, AdapterRegistry, AgentAdapter, LaunchOptions};
use crate::error::{ResumeSessionError, error_chain};
use crate::provider_support::process::validate_model_name;
use panoptes_dash_protocol::{ResumeSessionResult, SessionEndpoint};
use std::sync::Arc;

/// Resolves `endpoint` among the provider-verified `targets` and asks its provider to resume it.
pub(super) async fn resume(
    registry: &AdapterRegistry,
    targets: &SessionMap,
    endpoint: &SessionEndpoint,
    model: Option<&str>,
    options: &LaunchOptions,
) -> Result<ResumeSessionResult, ResumeSessionError> {
    let model = match model.map(str::trim).filter(|m| !m.is_empty()) {
        Some(raw) => Some(validate_model_name(raw).map_err(ResumeSessionError::InvalidModel)?),
        None => None,
    };
    let adapter = resume_capable_adapter(registry, &endpoint.agent_id)?;
    let target = targets.get(endpoint).ok_or(ResumeSessionError::NotFound)?;
    if let Some(reason) = adapter.not_running() {
        return Err(ResumeSessionError::NotResumable(reason));
    }
    if target.status.is_open() {
        return Err(ResumeSessionError::StillOpen);
    }
    let mut result = adapter
        .resume_session(target, model.as_deref(), options)
        .await
        .map_err(into_resume_error)?;
    display::clean_note(&mut result.launch);
    if !result.ok {
        let reason = result
            .launch
            .unwrap_or_else(|| "the provider reported a failed resume".to_string());
        return Err(ResumeSessionError::Launch(reason));
    }
    Ok(result)
}

/// The [`ResumeSessionError`] an adapter failed with; any other failure is a
/// [`ResumeSessionError::Launch`].
fn into_resume_error(err: AdapterError) -> ResumeSessionError {
    match err {
        AdapterError::ResumeSession(err) => err,
        other => ResumeSessionError::Launch(error_chain(&other)),
    }
}

/// The registered provider for `agent_id`, if it can resume sessions.
fn resume_capable_adapter(
    registry: &AdapterRegistry,
    agent_id: &str,
) -> Result<Arc<dyn AgentAdapter>, ResumeSessionError> {
    registry
        .find(agent_id)
        .filter(|adapter| adapter.manifest().supports_resume_session)
        .ok_or_else(|| ResumeSessionError::Unsupported {
            agent_id: agent_id.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use crate::adapter::{AdapterRegistry, PollContext};
    use crate::engine::DashboardEngine;
    use crate::error::ResumeSessionError;
    use crate::test_support::{FakeAdapter, ManualClock, ResumeFailure, endpoint, lock, session};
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

    fn closed(session_id: &str) -> SessionSnapshot {
        session("ag", session_id)
            .status(SessionStatus::Close)
            .pid(None)
            .build()
    }

    fn resumer(sessions: Vec<SessionSnapshot>) -> Arc<FakeAdapter> {
        Arc::new(
            FakeAdapter::new("ag")
                .resume_capable()
                .with_sessions(sessions),
        )
    }

    async fn resume_err(
        engine: &DashboardEngine,
        agent_id: &str,
        session_id: &str,
    ) -> ResumeSessionError {
        engine
            .conversation_service()
            .resume_session(&endpoint(agent_id, session_id), None, None)
            .await
            .unwrap_err()
    }

    #[tokio::test]
    async fn resumes_a_closed_session_through_its_provider() {
        let adapter = resumer(vec![closed("s1")]);
        let engine = polled_engine(&adapter).await;

        let res = engine
            .conversation_service()
            .resume_session(&endpoint("ag", "s1"), None, None)
            .await
            .unwrap();

        assert!(res.ok);
        assert_eq!(res.launch.as_deref(), Some("fake:resumed:s1"));
        assert_eq!(adapter.resumed()[0].session_id, "s1");
    }

    #[tokio::test]
    async fn a_session_that_closed_since_it_was_polled_can_be_resumed() {
        let adapter = resumer(vec![session("ag", "s1").build()]);
        let mut engine = polled_engine(&adapter).await;
        adapter.set_sessions(Vec::new());
        engine.tick_once().await;

        engine
            .conversation_service()
            .resume_session(&endpoint("ag", "s1"), None, None)
            .await
            .unwrap();
        let resumed = adapter.resumed();
        assert_eq!(resumed[0].status, SessionStatus::Close);
        assert_eq!(resumed[0].pid, None);
    }

    #[tokio::test]
    async fn an_evicted_session_is_not_found() {
        let clock = ManualClock::at(1_000_000_000);
        let adapter = resumer(vec![session("ag", "s1").build()]);
        let mut registry = AdapterRegistry::new();
        registry.register(adapter.clone());
        let no_history = PollContext { recent_hours: 0 };
        let mut engine = DashboardEngine::new(registry, no_history, Duration::from_secs(60))
            .with_clock(clock.clone());
        engine.tick_once().await;
        adapter.set_sessions(Vec::new());
        engine.tick_once().await;

        // Without a history scan too, a session that just closed can be resumed.
        clock.advance(Duration::from_secs(59 * 60));
        assert_eq!(engine.tick_once().await.sessions.len(), 1);
        engine
            .conversation_service()
            .resume_session(&endpoint("ag", "s1"), None, None)
            .await
            .unwrap();

        clock.advance(Duration::from_secs(60));
        assert!(engine.tick_once().await.sessions.is_empty());
        assert_eq!(
            resume_err(&engine, "ag", "s1").await,
            ResumeSessionError::NotFound
        );
        assert_eq!(adapter.resumed().len(), 1);
    }

    #[tokio::test]
    async fn open_session_is_refused() {
        let adapter = resumer(vec![session("ag", "s1").build()]);
        let engine = polled_engine(&adapter).await;
        assert_eq!(
            resume_err(&engine, "ag", "s1").await,
            ResumeSessionError::StillOpen
        );
        assert!(adapter.resumed().is_empty());
    }

    #[tokio::test]
    async fn no_session_of_a_stopped_provider_is_resumed() {
        let adapter = resumer(vec![session("ag", "open").build(), closed("closed")]);
        let mut engine = polled_engine(&adapter).await;
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert {
                session: closed("pushed"),
            })
            .unwrap();
        engine.tick_once().await;
        adapter.stop("plugin stopped");

        for known in ["open", "closed"] {
            assert_eq!(
                resume_err(&engine, "ag", known).await,
                ResumeSessionError::NotResumable("plugin stopped".into())
            );
        }
        assert_eq!(
            resume_err(&engine, "ag", "pushed").await,
            ResumeSessionError::NotFound
        );
        assert!(adapter.resumed().is_empty());
    }

    #[tokio::test]
    async fn unknown_session_is_not_found() {
        let adapter = resumer(vec![closed("s1")]);
        let engine = polled_engine(&adapter).await;
        assert_eq!(
            resume_err(&engine, "ag", "missing").await,
            ResumeSessionError::NotFound
        );
        assert!(adapter.resumed().is_empty());
    }

    #[tokio::test]
    async fn provider_without_resume_support_is_unsupported() {
        let adapter = Arc::new(FakeAdapter::new("ag").with_sessions(vec![closed("s1")]));
        let engine = polled_engine(&adapter).await;
        assert_eq!(
            resume_err(&engine, "ag", "s1").await,
            ResumeSessionError::Unsupported {
                agent_id: "ag".into()
            }
        );
        assert!(adapter.resumed().is_empty());
    }

    #[tokio::test]
    async fn agent_without_a_provider_is_unsupported() {
        let adapter = resumer(Vec::new());
        let engine = polled_engine(&adapter).await;
        assert_eq!(
            resume_err(&engine, "other", "s1").await,
            ResumeSessionError::Unsupported {
                agent_id: "other".into()
            }
        );
    }

    #[tokio::test]
    async fn pushed_session_claiming_a_resume_capable_provider_is_never_resumed() {
        let adapter = resumer(Vec::new());
        let mut engine = polled_engine(&adapter).await;
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert {
                session: closed("injected"),
            })
            .unwrap();
        engine.tick_once().await;

        assert_eq!(
            resume_err(&engine, "ag", "injected").await,
            ResumeSessionError::NotFound
        );
        assert!(adapter.resumed().is_empty());
    }

    #[tokio::test]
    async fn a_push_cannot_alter_the_session_handed_to_the_provider() {
        let adapter = resumer(vec![closed("s1")]);
        let mut engine = polled_engine(&adapter).await;
        let forged = SessionSnapshot {
            cwd: Some("/elsewhere".into()),
            ..closed("s1")
        };
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert { session: forged })
            .unwrap();
        engine.tick_once().await;

        engine
            .conversation_service()
            .resume_session(&endpoint("ag", "s1"), None, None)
            .await
            .unwrap();
        assert_eq!(adapter.resumed()[0].cwd, None);
    }

    #[tokio::test]
    async fn dismissed_session_is_not_found() {
        let adapter = resumer(vec![closed("s1")]);
        let mut engine = polled_engine(&adapter).await;
        engine.dismiss_sender().send(endpoint("ag", "s1")).unwrap();
        engine.tick_once().await;
        assert_eq!(
            resume_err(&engine, "ag", "s1").await,
            ResumeSessionError::NotFound
        );
    }

    #[tokio::test]
    async fn provider_failures_map_to_resume_errors() {
        let adapter = resumer(vec![closed("s1")]);
        let engine = polled_engine(&adapter).await;

        *lock(&adapter.resume_failure) = Some(ResumeFailure::NotOk("no terminal".into()));
        assert_eq!(
            resume_err(&engine, "ag", "s1").await,
            ResumeSessionError::Launch("no terminal".into())
        );

        *lock(&adapter.resume_failure) = Some(ResumeFailure::Untyped("spawn error".into()));
        assert_eq!(
            resume_err(&engine, "ag", "s1").await,
            ResumeSessionError::Launch("spawn error".into())
        );

        let typed = ResumeSessionError::NotResumable("IDE conversation".into());
        *lock(&adapter.resume_failure) = Some(ResumeFailure::Typed(typed.clone()));
        assert_eq!(resume_err(&engine, "ag", "s1").await, typed);
    }

    #[tokio::test]
    async fn resume_co_locate_uses_verified_open_anchor_pid_only() {
        use crate::adapter::LaunchOptions;

        let open_cp = session("ag", "cp").pid(Some(5150)).build();
        let adapter = resumer(vec![closed("s1"), open_cp]);
        let mut engine = polled_engine(&adapter).await;
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert {
                session: session("ag", "pushed-cp").pid(Some(6666)).build(),
            })
            .unwrap();
        engine.tick_once().await;

        let svc = engine.conversation_service();
        svc.resume_session(&endpoint("ag", "s1"), None, Some(&endpoint("ag", "cp")))
            .await
            .unwrap();
        svc.resume_session(
            &endpoint("ag", "s1"),
            None,
            Some(&endpoint("ag", "pushed-cp")),
        )
        .await
        .unwrap();

        assert_eq!(
            adapter.resumed_options(),
            vec![
                LaunchOptions {
                    anchor_pid: Some(5150)
                },
                LaunchOptions { anchor_pid: None },
            ]
        );
    }
}
