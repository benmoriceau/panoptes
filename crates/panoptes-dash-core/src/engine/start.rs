//! Session-launch routing and parameter validation.
//!
//! A new session is started only through a registered provider whose manifest sets
//! `supports_start_session`. Working directories are rejected when they contain control
//! characters, and non-empty initial prompts are sanitized once with
//! [`terminal::sanitize_message`] before reaching the provider.

use super::display;
use crate::adapter::{AdapterError, AdapterRegistry, AgentAdapter, LaunchOptions, ModelChoice};
use crate::display_text::has_control_chars;
use crate::error::{SendError, StartSessionError, error_chain};
use crate::provider_support::text::MAX_TITLE_CHARS;
use crate::terminal;
use panoptes_dash_protocol::{StartSessionParams, StartSessionResult};
use std::sync::Arc;

/// Validates `params`, resolves the provider for `agent_id`, and asks it to start a session.
pub(super) async fn launch(
    registry: &AdapterRegistry,
    agent_id: &str,
    params: &StartSessionParams,
    options: &LaunchOptions,
) -> Result<StartSessionResult, StartSessionError> {
    let normalized = validate_params(params)?;
    let adapter = start_capable_adapter(registry, agent_id)?;
    let mut result = adapter
        .start_session(&normalized, options)
        .await
        .map_err(into_start_error)?;
    display::clean_note(&mut result.launch);
    // Such a session would never be published, so its id is of no use to the caller.
    result.session_id = result.session_id.filter(|id| !has_control_chars(id));
    if !result.ok {
        let reason = result
            .launch
            .unwrap_or_else(|| "the provider reported a failed launch".to_string());
        return Err(StartSessionError::Launch(reason));
    }
    Ok(result)
}

/// Normalizes and validates `params` before handing them to a provider.
fn validate_params(params: &StartSessionParams) -> Result<StartSessionParams, StartSessionError> {
    let cwd = match params.cwd.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(dir) => {
            if dir.chars().any(char::is_control) {
                return Err(StartSessionError::InvalidCwd(
                    "working directory must not contain control characters".into(),
                ));
            }
            Some(dir.to_string())
        }
    };

    let prompt = match params.prompt.as_deref() {
        None => None,
        Some(raw) if raw.trim().is_empty() => None,
        Some(raw) => {
            let clean = terminal::sanitize_message(raw).map_err(|err| match err {
                SendError::InvalidMessage(msg) => StartSessionError::InvalidPrompt(msg),
                other => StartSessionError::InvalidPrompt(other.to_string()),
            })?;
            Some(clean.into_string())
        }
    };

    let ModelChoice { model, effort } =
        ModelChoice::new(params.model.as_deref(), params.effort.as_deref()).validated(
            StartSessionError::InvalidModel,
            StartSessionError::InvalidEffort,
        )?;

    let title = match params.title.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(raw) => {
            if raw.chars().any(char::is_control) {
                return Err(StartSessionError::InvalidTitle(
                    "title must not contain control characters".into(),
                ));
            }
            if raw.chars().count() > MAX_TITLE_CHARS {
                return Err(StartSessionError::InvalidTitle(format!(
                    "title must be at most {MAX_TITLE_CHARS} characters"
                )));
            }
            Some(raw.to_string())
        }
    };

    let context_files = clean_context_files(&params.context_files)?;

    Ok(StartSessionParams {
        cwd,
        prompt,
        model,
        effort,
        title,
        allow_subagents: params.allow_subagents,
        context_files,
    })
}

/// `files` trimmed, without blanks and repeats.
///
/// # Errors
/// [`StartSessionError::InvalidContextFile`] for a path with control characters.
pub(super) fn clean_context_files(files: &[String]) -> Result<Vec<String>, StartSessionError> {
    let mut clean: Vec<String> = Vec::new();
    for file in files.iter().map(|file| file.trim()) {
        if file.chars().any(char::is_control) {
            return Err(StartSessionError::InvalidContextFile(
                "context file path must not contain control characters".into(),
            ));
        }
        if !file.is_empty() && !clean.iter().any(|known| known == file) {
            clean.push(file.to_string());
        }
    }
    Ok(clean)
}

fn into_start_error(err: AdapterError) -> StartSessionError {
    match err {
        AdapterError::StartSession(err) => err,
        other => StartSessionError::Launch(error_chain(&other)),
    }
}

fn start_capable_adapter(
    registry: &AdapterRegistry,
    agent_id: &str,
) -> Result<Arc<dyn AgentAdapter>, StartSessionError> {
    registry
        .find(agent_id)
        .filter(|adapter| adapter.manifest().supports_start_session)
        .ok_or_else(|| StartSessionError::Unsupported {
            agent_id: agent_id.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use crate::adapter::{AdapterRegistry, PollContext};
    use crate::engine::DashboardEngine;
    use crate::error::StartSessionError;
    use crate::terminal::MAX_MESSAGE_CHARS;
    use crate::test_support::{FakeAdapter, StartFailure, lock};
    use panoptes_dash_protocol::StartSessionParams;
    use std::sync::Arc;
    use std::time::Duration;

    fn engine_with(adapter: Arc<FakeAdapter>) -> DashboardEngine {
        let mut registry = AdapterRegistry::new();
        registry.register(adapter);
        DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(60))
    }

    #[tokio::test]
    async fn launches_with_normalized_cwd_and_sanitized_prompt() {
        let adapter = Arc::new(FakeAdapter::new("ag").start_capable());
        let engine = engine_with(Arc::clone(&adapter));

        let res = engine
            .conversation_service()
            .start_session(
                "ag",
                &StartSessionParams {
                    cwd: Some("  /tmp/repo  ".into()),
                    prompt: Some("Fix\x1b[31m tests\n\n".into()),
                    model: Some("  opus  ".into()),
                    effort: Some(" high ".into()),
                    title: Some("  Backend API  ".into()),
                    allow_subagents: Some(false),
                    context_files: vec![
                        "  /docs/a.md  ".into(),
                        "   ".into(),
                        "/docs/a.md".into(),
                        "/docs/b.md".into(),
                    ],
                },
                None,
            )
            .await
            .unwrap();

        assert!(res.ok);
        assert_eq!(res.session_id.as_deref(), Some("started-1"));
        assert_eq!(
            adapter.started(),
            vec![StartSessionParams {
                cwd: Some("/tmp/repo".into()),
                prompt: Some("Fix[31m tests".into()),
                model: Some("opus".into()),
                effort: Some("high".into()),
                title: Some("Backend API".into()),
                allow_subagents: Some(false),
                context_files: vec!["/docs/a.md".into(), "/docs/b.md".into()],
            }]
        );
    }

    #[tokio::test]
    async fn blank_cwd_and_prompt_normalize_to_none() {
        let adapter = Arc::new(FakeAdapter::new("ag").start_capable());
        let engine = engine_with(Arc::clone(&adapter));

        engine
            .conversation_service()
            .start_session(
                "ag",
                &StartSessionParams {
                    cwd: Some("   ".into()),
                    prompt: Some("  \n\t ".into()),
                    model: Some("   ".into()),
                    effort: Some("  ".into()),
                    title: Some("   ".into()),
                    allow_subagents: None,
                    context_files: vec!["   ".into()],
                },
                None,
            )
            .await
            .unwrap();

        assert_eq!(adapter.started(), vec![StartSessionParams::default()]);
    }

    #[tokio::test]
    async fn an_invalid_effort_is_refused() {
        let adapter = Arc::new(FakeAdapter::new("ag").start_capable());
        let params = StartSessionParams {
            effort: Some("--yolo".into()),
            ..StartSessionParams::default()
        };

        let err = engine_with(Arc::clone(&adapter))
            .conversation_service()
            .start_session("ag", &params, None)
            .await
            .unwrap_err();

        assert!(
            matches!(err, StartSessionError::InvalidEffort(_)),
            "{err:?}"
        );
        assert!(adapter.started().is_empty());
    }

    #[tokio::test]
    async fn control_characters_in_cwd_are_refused() {
        let adapter = Arc::new(FakeAdapter::new("ag").start_capable());
        let engine = engine_with(Arc::clone(&adapter));

        let err = engine
            .conversation_service()
            .start_session(
                "ag",
                &StartSessionParams {
                    cwd: Some("/tmp/repo\nrm -rf /".into()),
                    ..StartSessionParams::default()
                },
                None,
            )
            .await
            .unwrap_err();

        assert!(matches!(err, StartSessionError::InvalidCwd(_)), "{err:?}");
        assert!(adapter.started().is_empty());
    }

    #[tokio::test]
    async fn control_characters_in_title_and_context_files_are_refused() {
        let adapter = Arc::new(FakeAdapter::new("ag").start_capable());
        let engine = engine_with(Arc::clone(&adapter));

        let err = engine
            .conversation_service()
            .start_session(
                "ag",
                &StartSessionParams {
                    title: Some("Bad\ntitle".into()),
                    ..StartSessionParams::default()
                },
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, StartSessionError::InvalidTitle(_)), "{err:?}");

        let err = engine
            .conversation_service()
            .start_session(
                "ag",
                &StartSessionParams {
                    context_files: vec!["/docs/ok.md".into(), "/docs/bad\x07.md".into()],
                    ..StartSessionParams::default()
                },
                None,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, StartSessionError::InvalidContextFile(_)),
            "{err:?}"
        );
        assert!(adapter.started().is_empty());
    }

    #[tokio::test]
    async fn overlong_launch_title_is_refused_by_character_count() {
        use crate::provider_support::text::MAX_TITLE_CHARS;

        let adapter = Arc::new(FakeAdapter::new("ag").start_capable());
        let engine = engine_with(Arc::clone(&adapter));

        let err = engine
            .conversation_service()
            .start_session(
                "ag",
                &StartSessionParams {
                    title: Some("é".repeat(MAX_TITLE_CHARS + 1)),
                    ..StartSessionParams::default()
                },
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, StartSessionError::InvalidTitle(_)), "{err:?}");
        assert!(adapter.started().is_empty());

        let exact = "é".repeat(MAX_TITLE_CHARS);
        engine
            .conversation_service()
            .start_session(
                "ag",
                &StartSessionParams {
                    title: Some(exact.clone()),
                    ..StartSessionParams::default()
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(adapter.started()[0].title.as_deref(), Some(exact.as_str()));
    }

    #[tokio::test]
    async fn overlong_prompt_is_refused() {
        let adapter = Arc::new(FakeAdapter::new("ag").start_capable());
        let engine = engine_with(Arc::clone(&adapter));

        let err = engine
            .conversation_service()
            .start_session(
                "ag",
                &StartSessionParams {
                    prompt: Some("x".repeat(MAX_MESSAGE_CHARS + 1)),
                    ..StartSessionParams::default()
                },
                None,
            )
            .await
            .unwrap_err();

        assert!(
            matches!(err, StartSessionError::InvalidPrompt(_)),
            "{err:?}"
        );
        assert!(adapter.started().is_empty());
    }

    #[tokio::test]
    async fn unknown_or_non_capable_provider_is_unsupported() {
        let adapter = Arc::new(FakeAdapter::new("ag"));
        let engine = engine_with(Arc::clone(&adapter));

        for id in ["ag", "missing"] {
            let err = engine
                .conversation_service()
                .start_session(id, &StartSessionParams::default(), None)
                .await
                .unwrap_err();
            assert_eq!(
                err,
                StartSessionError::Unsupported {
                    agent_id: id.into()
                }
            );
        }
        assert!(adapter.started().is_empty());
    }

    #[tokio::test]
    async fn provider_failures_map_to_start_errors() {
        let adapter = Arc::new(FakeAdapter::new("ag").start_capable());
        let engine = engine_with(Arc::clone(&adapter));

        *lock(&adapter.start_failure) = Some(StartFailure::NotOk("no terminal".into()));
        assert_eq!(
            engine
                .conversation_service()
                .start_session("ag", &StartSessionParams::default(), None)
                .await
                .unwrap_err(),
            StartSessionError::Launch("no terminal".into())
        );

        *lock(&adapter.start_failure) = Some(StartFailure::Untyped("spawn error".into()));
        assert_eq!(
            engine
                .conversation_service()
                .start_session("ag", &StartSessionParams::default(), None)
                .await
                .unwrap_err(),
            StartSessionError::Launch("spawn error".into())
        );

        let typed = StartSessionError::InvalidCwd("missing dir".into());
        *lock(&adapter.start_failure) = Some(StartFailure::Typed(typed.clone()));
        assert_eq!(
            engine
                .conversation_service()
                .start_session("ag", &StartSessionParams::default(), None)
                .await
                .unwrap_err(),
            typed
        );
    }

    #[tokio::test]
    async fn co_locate_resolves_only_open_provider_verified_pid() {
        use crate::adapter::LaunchOptions;
        use crate::test_support::{endpoint, session};
        use panoptes_dash_protocol::{PluginNotification, SessionStatus};

        let open_cp = session("ag", "cp-open").pid(Some(4242)).build();
        let closed_cp = session("ag", "cp-closed")
            .status(SessionStatus::Close)
            .pid(Some(9999))
            .build();
        let no_pid_cp = session("ag", "cp-nopid").pid(None).build();
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .start_capable()
                .with_sessions(vec![open_cp, closed_cp, no_pid_cp]),
        );
        let mut engine = engine_with(Arc::clone(&adapter));
        // Push an unverified session and also attempt to overwrite open_cp's PID via push.
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert {
                session: session("ag", "cp-pushed").pid(Some(7777)).build(),
            })
            .unwrap();
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert {
                session: session("ag", "cp-open").pid(Some(8888)).build(),
            })
            .unwrap();
        engine.tick_once().await;

        let svc = engine.conversation_service();
        let params = StartSessionParams::default();
        svc.start_session("ag", &params, Some(&endpoint("ag", "cp-open")))
            .await
            .unwrap();
        svc.start_session("ag", &params, Some(&endpoint("ag", "cp-pushed")))
            .await
            .unwrap();
        svc.start_session("ag", &params, Some(&endpoint("ag", "cp-closed")))
            .await
            .unwrap();
        svc.start_session("ag", &params, Some(&endpoint("ag", "cp-nopid")))
            .await
            .unwrap();
        svc.start_session("ag", &params, Some(&endpoint("ag", "missing")))
            .await
            .unwrap();

        assert_eq!(
            adapter.started_options(),
            vec![
                LaunchOptions {
                    anchor_pid: Some(4242)
                },
                LaunchOptions { anchor_pid: None },
                LaunchOptions { anchor_pid: None },
                LaunchOptions { anchor_pid: None },
                LaunchOptions { anchor_pid: None },
            ]
        );
    }
}
