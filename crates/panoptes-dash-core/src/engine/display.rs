//! Cleans the text the engine publishes or returns.
//!
//! Providers and plugins report text that agents read from anywhere, so every displayed string
//! goes through [`display_text`](crate::display_text) once, where it enters the engine.
//! Identifiers are looked up and passed on verbatim, so one with control characters, or invisible
//! ones that make it look like another, is refused ([`is_displayable`]) instead of altered:
//! altering it could make it name something else.

use crate::conversation::Conversation;
use crate::display_text::{
    clean_line, clean_line_in_place, clean_text, clean_text_in_place, has_unsafe_chars,
};
use panoptes_dash_protocol::question::normalize_snapshot_question;
use panoptes_dash_protocol::title::normalize_snapshot_title;
use panoptes_dash_protocol::{
    ConversationMessage, ModelOption, ProviderQuota, SessionEndpoint, SessionLink, SessionSnapshot,
};
use std::borrow::Cow;
use std::sync::Arc;

/// Whether `endpoint` can be shown as it is, which every published session's must be.
pub(super) fn is_displayable(endpoint: &SessionEndpoint) -> bool {
    !has_unsafe_chars(&endpoint.agent_id) && !has_unsafe_chars(&endpoint.session_id)
}

/// Normalizes the title and pending question of `session` and cleans its displayed strings,
/// except `cwd`: see [`clean_cwd`]. A detail left empty stays `Some`, because its presence is
/// what blocks messages to a session waiting on a prompt.
pub(super) fn clean_session(session: &mut SessionSnapshot) {
    session.title = normalize_snapshot_title(&session.title, session.cwd.as_deref());
    clean_line_in_place(&mut session.title);
    // Before normalizing, which drops the ESC that marks where a sequence starts.
    if let Some(question) = &mut session.pending_question {
        clean_text_in_place(question);
    }
    normalize_snapshot_question(session);
    clean_line_in_place(&mut session.agent_display_name);
    clean_note(&mut session.status_detail);
    clean_note(&mut session.peer_name);
    if let Some(usage) = &mut session.usage {
        clean_note(&mut usage.model);
    }
}

/// Cleans the `cwd` of a session that is published. The provider-verified copy keeps it exact,
/// because sessions are resumed and restarted in that directory.
pub(super) fn clean_cwd(session: &mut SessionSnapshot) {
    clean_note(&mut session.cwd);
}

/// Cleans the message summary of every link.
pub(super) fn clean_links(links: &mut [SessionLink]) {
    for link in links {
        clean_note(&mut link.last_message_summary);
    }
}

/// Cleans every message of a transcript. Those already clean, which is nearly all of them, stay
/// shared with the provider; each of the others is replaced by a clean copy.
pub(super) fn clean_conversation(conversation: &mut Conversation) {
    for message in &mut conversation.messages {
        let content = clean_text(&message.content);
        let label = message.label.as_deref().map(clean_line);
        if matches!(content, Cow::Borrowed(_)) && !matches!(label, Some(Cow::Owned(_))) {
            continue;
        }
        *message = Arc::new(ConversationMessage {
            role: message.role,
            content: content.into_owned(),
            timestamp_ms: message.timestamp_ms,
            label: label.map(Cow::into_owned),
        });
    }
}

/// Cleans quota labels, leaving out quotas whose `agent_id` cannot be shown.
pub(super) fn clean_quotas(mut quotas: Vec<ProviderQuota>) -> Vec<ProviderQuota> {
    quotas.retain(|quota| !has_unsafe_chars(&quota.agent_id));
    for quota in &mut quotas {
        clean_line_in_place(&mut quota.label);
    }
    quotas
}

/// Cleans model names, leaving out models whose `id` cannot be shown: selecting one is refused
/// anyway.
pub(super) fn clean_models(mut models: Vec<ModelOption>) -> Vec<ModelOption> {
    models.retain(|model| !has_unsafe_chars(&model.id));
    for model in &mut models {
        clean_note(&mut model.display_name);
    }
    models
}

/// Cleans an optional one-line string, such as the receipt or failure reason of an action.
pub(super) fn clean_note(note: &mut Option<String>) {
    if let Some(note) = note {
        clean_line_in_place(note);
    }
}

#[cfg(test)]
mod tests {
    use crate::adapter::{AdapterRegistry, PollContext};
    use crate::engine::DashboardEngine;
    use crate::error::{ResumeSessionError, SendError, StartSessionError};
    use crate::peer_links::PeerLinkStore;
    use crate::test_support::{
        FakeAdapter, ResumeFailure, SendFailure, StartFailure, endpoint, lock, session,
    };
    use panoptes_dash_protocol::{
        ModelOption, ProviderQuota, SessionSnapshot, SessionStatus, StartSessionParams,
    };
    use std::sync::Arc;
    use std::time::Duration;

    /// A note that would write the clipboard, set colors and reverse its text, and what is left
    /// of it.
    const HOSTILE: &str = "typed\x1b]52;c;ZXZpbA==\x07 \x1b[1min\u{200B}to\u{9b}0m \u{202E}pane\n1";
    const CLEAN: &str = "typed into pane 1";

    fn engine_with(adapter: &Arc<FakeAdapter>) -> DashboardEngine {
        let mut registry = AdapterRegistry::new();
        registry.register(adapter.clone());
        DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(60))
    }

    /// An adapter able to do everything, with an open session `s1` and a closed session `c1`.
    fn capable_adapter() -> Arc<FakeAdapter> {
        let closed: SessionSnapshot = session("ag", "c1")
            .status(SessionStatus::Close)
            .pid(None)
            .build();
        Arc::new(
            FakeAdapter::new("ag")
                .send_capable()
                .start_capable()
                .resume_capable()
                .restart_capable()
                .model_capable()
                .title_capable()
                .with_sessions(vec![session("ag", "s1").build(), closed]),
        )
    }

    #[tokio::test]
    async fn poll_errors_are_published_without_control_codes() {
        let adapter = capable_adapter();
        *lock(&adapter.poll_error) = Some(HOSTILE.into());
        let state = engine_with(&adapter).tick_once().await;
        assert_eq!(state.errors, vec![format!("ag: {CLEAN}")]);

        *lock(&adapter.poll_error) = None;
        *lock(&adapter.links_error) = Some(HOSTILE.into());
        let state = engine_with(&adapter).tick_once().await;
        assert_eq!(state.errors, vec![format!("ag: link poll failed: {CLEAN}")]);
    }

    #[tokio::test]
    async fn quota_labels_are_published_without_control_codes() {
        let quota = |agent_id: &str, label: &str| ProviderQuota {
            agent_id: agent_id.into(),
            label: label.into(),
            session: None,
            weekly: None,
            updated_at_ms: None,
        };
        let adapter = Arc::new(FakeAdapter::new("ag").with_quotas(vec![
            quota("ag", "\x1b]0;OWNED\x07Claude\x1b[0m"),
            quota("ag\x07", "refused"),
        ]));
        let state = engine_with(&adapter).refresh_quotas_once().await;
        let labels: Vec<_> = state.quotas.iter().map(|quota| &quota.label).collect();
        assert_eq!(labels, ["Claude"]);
    }

    #[tokio::test]
    async fn persisted_link_summaries_are_published_without_control_codes() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("links.json");
        let (s1, c1) = (endpoint("ag", "s1"), endpoint("ag", "c1"));
        PeerLinkStore::record_message_at(&path, &s1, &c1, Some(HOSTILE.into()), 10).unwrap();

        let state = engine_with(&capable_adapter())
            .with_link_store(Some(path))
            .tick_once()
            .await;
        assert_eq!(state.links.len(), 1);
        assert_eq!(state.links[0].last_message_summary.as_deref(), Some(CLEAN));
    }

    #[tokio::test]
    async fn receipts_are_returned_without_control_codes() {
        let adapter = capable_adapter();
        *lock(&adapter.receipt) = Some(HOSTILE.into());
        let mut engine = engine_with(&adapter);
        engine.tick_once().await;
        let service = engine.conversation_service();
        let (open, closed) = (endpoint("ag", "s1"), endpoint("ag", "c1"));

        let sent = service.send_to(&open, "hi").await.unwrap().delivery;
        let started = service
            .start_session("ag", &StartSessionParams::default(), None)
            .await
            .unwrap()
            .launch;
        let resumed = service.resume_session(&closed, None, None).await.unwrap();
        let restarted = service.restart_session(&open, None, None).await.unwrap();
        let model = service.set_model(&open, "opus").await.unwrap().detail;
        let title = service.set_title(&open, "Fix bug").await.unwrap().detail;
        for receipt in [
            sent,
            started,
            resumed.launch,
            restarted.launch,
            model,
            title,
        ] {
            assert_eq!(receipt.as_deref(), Some(CLEAN));
        }
    }

    #[tokio::test]
    async fn failure_reasons_are_returned_without_control_codes() {
        let adapter = capable_adapter();
        let mut engine = engine_with(&adapter);
        engine.tick_once().await;
        let service = engine.conversation_service();
        let params = StartSessionParams::default();

        for failure in [
            SendFailure::NotOk(HOSTILE.into()),
            SendFailure::Untyped(HOSTILE.into()),
        ] {
            *lock(&adapter.send_failure) = Some(failure);
            let err = service.send_to(&endpoint("ag", "s1"), "hi").await;
            assert_eq!(err, Err(SendError::Delivery(CLEAN.into())));
        }
        for failure in [
            StartFailure::NotOk(HOSTILE.into()),
            StartFailure::Untyped(HOSTILE.into()),
        ] {
            *lock(&adapter.start_failure) = Some(failure);
            let err = service.start_session("ag", &params, None).await;
            assert_eq!(err, Err(StartSessionError::Launch(CLEAN.into())));
        }
        for failure in [
            ResumeFailure::NotOk(HOSTILE.into()),
            ResumeFailure::Untyped(HOSTILE.into()),
        ] {
            *lock(&adapter.resume_failure) = Some(failure);
            let err = service
                .resume_session(&endpoint("ag", "c1"), None, None)
                .await;
            assert_eq!(err, Err(ResumeSessionError::Launch(CLEAN.into())));
        }
    }

    #[tokio::test]
    async fn model_names_are_clean_and_unusable_model_ids_are_left_out() {
        let option = |id: &str, name: &str| ModelOption {
            id: id.into(),
            display_name: Some(name.into()),
        };
        let adapter = Arc::new(FakeAdapter::new("ag").model_capable().with_models(vec![
            option("opus", "\x1b[1mOpus\x1b[0m\x07"),
            option("son\x1b[1mnet", "Sonnet"),
        ]));
        let models = engine_with(&adapter)
            .conversation_service()
            .list_models("ag")
            .await
            .unwrap();
        assert_eq!(models, vec![option("opus", "Opus")]);
    }
}
