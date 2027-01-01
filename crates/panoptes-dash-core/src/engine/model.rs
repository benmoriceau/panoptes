//! Model discovery and live model-selection routing and trust policy.
//!
//! Changing a live session's model types a command into its terminal (for built-in providers)
//! or calls `agent.set_model` (for plugins), so it enforces the same trust rules as `send`:
//! - only through the registered provider for the session's `agent_id`, and only when that
//!   provider declares `supports_model_selection`;
//! - only for an open session that provider's own poll reported, exactly as it reported it;
//! - refuses closed sessions and sessions waiting on an interactive prompt;
//! - validates the model and effort once with [`ModelChoice::validated`].

use super::clustering::SessionMap;
use super::display;
use crate::adapter::{AdapterError, AdapterRegistry, AgentAdapter, ModelChoice};
use crate::error::{SetModelError, error_chain};
use crate::provider_support::process::validate_model_name;
use panoptes_dash_protocol::{ModelOption, SessionEndpoint, SessionStatus, SetModelResult};
use std::sync::Arc;

/// Lists models advertised by the registered provider for `agent_id`.
///
/// Returns an empty list when `agent_id` is unknown.
pub(super) async fn list_models(
    registry: &AdapterRegistry,
    agent_id: &str,
) -> Result<Vec<ModelOption>, AdapterError> {
    let Some(adapter) = registry.find(agent_id) else {
        return Ok(Vec::new());
    };
    adapter.list_models().await.map(display::clean_models)
}

/// Resolves `endpoint` among the provider-verified `targets` and asks its provider to switch
/// its model to `model`, at `effort` if given.
pub(super) async fn set_model(
    registry: &AdapterRegistry,
    targets: &SessionMap,
    endpoint: &SessionEndpoint,
    model: &str,
    effort: Option<&str>,
) -> Result<SetModelResult, SetModelError> {
    let model = validate_model_name(model).map_err(SetModelError::InvalidModel)?;
    let effort = ModelChoice::new(None, effort)
        .validated(SetModelError::InvalidModel, SetModelError::InvalidEffort)?
        .effort;
    let adapter = model_capable_adapter(registry, &endpoint.agent_id)?;
    let target = targets.get(endpoint).ok_or(SetModelError::NotFound)?;
    if !target.status.is_open() {
        return Err(SetModelError::Closed);
    }
    if target.status == SessionStatus::WaitingForInput {
        return Err(SetModelError::WaitingForInput {
            detail: target
                .status_detail
                .clone()
                .unwrap_or_else(|| "interactive confirmation".to_string()),
        });
    }
    let mut result = adapter
        .set_model(target, &model, effort.as_deref())
        .await
        .map_err(into_set_model_error)?;
    display::clean_note(&mut result.detail);
    if !result.ok {
        let reason = result
            .detail
            .unwrap_or_else(|| "the provider reported a failed model change".to_string());
        return Err(SetModelError::Failed(reason));
    }
    Ok(result)
}

fn into_set_model_error(err: AdapterError) -> SetModelError {
    match err {
        AdapterError::SetModel(err) => err,
        other => SetModelError::Failed(error_chain(&other)),
    }
}

fn model_capable_adapter(
    registry: &AdapterRegistry,
    agent_id: &str,
) -> Result<Arc<dyn AgentAdapter>, SetModelError> {
    registry
        .find(agent_id)
        .filter(|adapter| adapter.manifest().supports_model_selection)
        .ok_or_else(|| SetModelError::Unsupported {
            agent_id: agent_id.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use crate::adapter::{AdapterRegistry, ModelChoice, PollContext};
    use crate::engine::DashboardEngine;
    use crate::error::SetModelError;
    use crate::test_support::{FakeAdapter, endpoint, session};
    use panoptes_dash_protocol::{ModelOption, PluginNotification, SessionSnapshot, SessionStatus};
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

    fn model_adapter(sessions: Vec<SessionSnapshot>) -> Arc<FakeAdapter> {
        Arc::new(
            FakeAdapter::new("ag")
                .model_capable()
                .with_models(vec![ModelOption {
                    id: "opus".into(),
                    display_name: Some("Opus".into()),
                    effort_levels: vec!["low".into(), "high".into()],
                }])
                .with_sessions(sessions),
        )
    }

    #[tokio::test]
    async fn lists_models_and_sets_model_on_open_session() {
        let adapter = model_adapter(vec![session("ag", "s1").build()]);
        let engine = polled_engine(&adapter).await;

        let models = engine
            .conversation_service()
            .list_models("ag")
            .await
            .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "opus");

        let res = engine
            .conversation_service()
            .set_model(&endpoint("ag", "s1"), "opus", Some(" high "))
            .await
            .unwrap();
        assert!(res.ok);
        assert_eq!(
            adapter.set_models()[0].1,
            ModelChoice::new(Some("opus"), Some("high"))
        );
    }

    #[tokio::test]
    async fn refuses_closed_waiting_invalid_and_pushed_sessions() {
        let closed = session("ag", "c1")
            .status(SessionStatus::Close)
            .pid(None)
            .build();
        let waiting = session("ag", "w1")
            .status(SessionStatus::WaitingForInput)
            .detail("dialog")
            .build();
        let open = session("ag", "s1").build();
        let adapter = model_adapter(vec![closed, waiting, open]);
        let mut engine = polled_engine(&adapter).await;

        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert {
                session: session("ag", "pushed").build(),
            })
            .unwrap();
        engine.tick_once().await;

        let svc = engine.conversation_service();
        assert_eq!(
            svc.set_model(&endpoint("ag", "c1"), "opus", None).await,
            Err(SetModelError::Closed)
        );
        assert_eq!(
            svc.set_model(&endpoint("ag", "w1"), "opus", None).await,
            Err(SetModelError::WaitingForInput {
                detail: "dialog".into()
            })
        );
        assert!(matches!(
            svc.set_model(&endpoint("ag", "c1"), "bad model", None)
                .await,
            Err(SetModelError::InvalidModel(_))
        ));
        assert!(matches!(
            svc.set_model(&endpoint("ag", "s1"), "opus", Some("-x"))
                .await,
            Err(SetModelError::InvalidEffort(_))
        ));
        assert_eq!(
            svc.set_model(&endpoint("ag", "pushed"), "opus", None).await,
            Err(SetModelError::NotFound)
        );
        assert!(adapter.set_models().is_empty());
    }
}
