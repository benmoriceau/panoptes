//! Session title-setting routing and validation.
//!
//! Setting a session's title through a provider (`agent.set_title`) validates the title once
//! with [`validate_session_title`] (non-empty, no control characters, at most 5 words) and
//! forwards it to the registered provider when its manifest declares `supports_set_title`.

use super::clustering::SessionMap;
use super::display;
use crate::adapter::{AdapterError, AdapterRegistry, AgentAdapter};
use crate::error::{SetTitleError, error_chain};
use panoptes_dash_protocol::title::validate_session_title;
use panoptes_dash_protocol::{SessionEndpoint, SetTitleResult};
use std::sync::Arc;

/// Validates `title`, resolves `endpoint` among the provider-verified `targets`, and asks its
/// provider to update the session's title.
pub(super) async fn set_title(
    registry: &AdapterRegistry,
    targets: &SessionMap,
    endpoint: &SessionEndpoint,
    title: &str,
) -> Result<SetTitleResult, SetTitleError> {
    let clean = validate_session_title(title).map_err(SetTitleError::InvalidTitle)?;
    let adapter = title_capable_adapter(registry, &endpoint.agent_id)?;
    let target = targets.get(endpoint).ok_or(SetTitleError::NotFound)?;
    let mut result = adapter
        .set_title(target, &clean)
        .await
        .map_err(into_set_title_error)?;
    display::clean_note(&mut result.detail);
    if !result.ok {
        let reason = result
            .detail
            .unwrap_or_else(|| "the provider reported a failed title update".to_string());
        return Err(SetTitleError::Failed(reason));
    }
    Ok(result)
}

fn into_set_title_error(err: AdapterError) -> SetTitleError {
    match err {
        AdapterError::SetTitle(err) => err,
        other => SetTitleError::Failed(error_chain(&other)),
    }
}

fn title_capable_adapter(
    registry: &AdapterRegistry,
    agent_id: &str,
) -> Result<Arc<dyn AgentAdapter>, SetTitleError> {
    registry
        .find(agent_id)
        .filter(|adapter| adapter.manifest().supports_set_title)
        .ok_or_else(|| SetTitleError::Unsupported {
            agent_id: agent_id.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use crate::adapter::{AdapterRegistry, PollContext};
    use crate::engine::DashboardEngine;
    use crate::error::SetTitleError;
    use crate::test_support::{FakeAdapter, endpoint, session};
    use panoptes_dash_protocol::PluginNotification;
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

    #[tokio::test]
    async fn sets_validated_title_on_verified_session() {
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .title_capable()
                .with_sessions(vec![session("ag", "s1").build()]),
        );
        let engine = polled_engine(&adapter).await;

        let res = engine
            .conversation_service()
            .set_title(&endpoint("ag", "s1"), "  Audit   JWT token refresh ")
            .await
            .unwrap();
        assert!(res.ok);
        assert_eq!(adapter.set_titles()[0].1, "Audit JWT token refresh");
    }

    #[tokio::test]
    async fn refuses_overlong_unsupported_and_pushed_sessions() {
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .title_capable()
                .with_sessions(vec![session("ag", "s1").build()]),
        );
        let mut engine = polled_engine(&adapter).await;

        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert {
                session: session("ag", "pushed").build(),
            })
            .unwrap();
        engine.tick_once().await;

        let svc = engine.conversation_service();
        assert!(matches!(
            svc.set_title(&endpoint("ag", "s1"), "one two three four five six")
                .await,
            Err(SetTitleError::InvalidTitle(_))
        ));
        assert_eq!(
            svc.set_title(&endpoint("ag", "pushed"), "Valid title")
                .await,
            Err(SetTitleError::NotFound)
        );
        assert_eq!(
            svc.set_title(&endpoint("missing", "s1"), "Valid title")
                .await,
            Err(SetTitleError::Unsupported {
                agent_id: "missing".into()
            })
        );
        assert!(adapter.set_titles().is_empty());
    }
}
