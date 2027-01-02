//! Cleans the text the engine publishes or returns.
//!
//! Providers and plugins report text that agents read from anywhere, so every displayed string
//! goes through [`display_text`](crate::display_text) once, where it enters the engine.
//! Identifiers are looked up and passed on verbatim, so one with control characters is refused
//! ([`is_displayable`]) instead of altered: altering it could make it name something else.

use crate::display_text::{clean_line_in_place, clean_text_in_place, has_control_chars};
use crate::provider_support::process::validate_effort_level;
use crate::provider_support::text::{MAX_TITLE_CHARS, truncate_chars};
use panoptes_dash_protocol::question::normalize_snapshot_question;
use panoptes_dash_protocol::title::normalize_snapshot_title;
use panoptes_dash_protocol::{
    ModelOption, ProviderQuota, SessionConversation, SessionEndpoint, SessionLink, SessionSnapshot,
    SessionStatus, WaitingKind,
};

/// Whether `endpoint` can be shown as it is, which every published session's must be.
pub(super) fn is_displayable(endpoint: &SessionEndpoint) -> bool {
    !has_control_chars(&endpoint.agent_id) && !has_control_chars(&endpoint.session_id)
}

/// Normalizes the title and pending question of `session`, cleans its displayed strings
/// (except `cwd`: see [`clean_cwd`]), and caps names and titles at [`MAX_TITLE_CHARS`]. A
/// detail left empty stays `Some`, because its presence is what blocks messages to a session
/// waiting on a prompt.
pub(super) fn clean_session(session: &mut SessionSnapshot) {
    session.title = normalize_snapshot_title(&session.title, session.cwd.as_deref());
    clean_line_in_place(&mut session.title);
    truncate_in_place(&mut session.title, MAX_TITLE_CHARS);
    // Before normalizing, which drops the ESC that marks where a sequence starts.
    if let Some(question) = &mut session.pending_question {
        clean_text_in_place(question);
    }
    normalize_snapshot_question(session);
    normalize_waiting_kind(session);
    clean_line_in_place(&mut session.agent_display_name);
    truncate_in_place(&mut session.agent_display_name, MAX_TITLE_CHARS);
    clean_note(&mut session.status_detail);
    clean_note(&mut session.peer_name);
    if let Some(peer_name) = &mut session.peer_name {
        truncate_in_place(peer_name, MAX_TITLE_CHARS);
    }
    if let Some(usage) = &mut session.usage {
        clean_note(&mut usage.model);
        usage.effort = usage
            .effort
            .as_deref()
            .and_then(|level| validate_effort_level(level).ok());
    }
}

/// Clears `waiting_kind` unless it matches `status`: `Approval` and `Choice` require
/// `WaitingForInput`, and `Command` requires `Working`.
fn normalize_waiting_kind(session: &mut SessionSnapshot) {
    let valid = matches!(
        (session.status, session.waiting_kind),
        (
            SessionStatus::WaitingForInput,
            Some(WaitingKind::Approval | WaitingKind::Choice)
        ) | (SessionStatus::Working, Some(WaitingKind::Command))
    );
    if !valid {
        session.waiting_kind = None;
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

/// Cleans every message of a transcript and caps message labels at [`MAX_TITLE_CHARS`].
pub(super) fn clean_conversation(conversation: &mut SessionConversation) {
    for message in &mut conversation.messages {
        clean_text_in_place(&mut message.content);
        clean_note(&mut message.label);
        if let Some(label) = &mut message.label {
            truncate_in_place(label, MAX_TITLE_CHARS);
        }
    }
}

/// Cleans quota labels, leaving out quotas whose `agent_id` cannot be shown.
pub(super) fn clean_quotas(mut quotas: Vec<ProviderQuota>) -> Vec<ProviderQuota> {
    quotas.retain(|quota| !has_control_chars(&quota.agent_id));
    for quota in &mut quotas {
        clean_line_in_place(&mut quota.label);
        truncate_in_place(&mut quota.label, MAX_TITLE_CHARS);
    }
    quotas
}

/// Cleans model names, leaving out models whose `id` has control characters: selecting one is
/// refused anyway.
pub(super) fn clean_models(mut models: Vec<ModelOption>) -> Vec<ModelOption> {
    models.retain(|model| !has_control_chars(&model.id));
    for model in &mut models {
        clean_note(&mut model.display_name);
        if let Some(display_name) = &mut model.display_name {
            truncate_in_place(display_name, MAX_TITLE_CHARS);
        }
        model
            .effort_levels
            .retain(|level| validate_effort_level(level).as_ref() == Ok(level));
    }
    models
}

fn truncate_in_place(text: &mut String, max_chars: usize) {
    if text.chars().nth(max_chars).is_some() {
        *text = truncate_chars(text, max_chars);
    }
}

/// Cleans an optional one-line string, such as the receipt or failure reason of an action.
pub(super) fn clean_note(note: &mut Option<String>) {
    if let Some(note) = note {
        clean_line_in_place(note);
    }
}

#[cfg(test)]
mod tests {
    use crate::adapter::{AdapterRegistry, PollContext, ReopenOptions};
    use crate::engine::DashboardEngine;
    use crate::error::{ResumeSessionError, SendError, StartSessionError};
    use crate::peer_links::PeerLinkStore;
    use crate::test_support::{
        FakeAdapter, ResumeFailure, SendFailure, StartFailure, endpoint, lock, session,
    };
    use panoptes_dash_protocol::{
        ModelOption, PluginNotification, ProviderQuota, SessionSnapshot, SessionStatus,
        StartSessionParams, WaitingKind,
    };
    use rstest::rstest;
    use std::sync::Arc;
    use std::time::Duration;

    /// A note that would write the clipboard and set colors, and what is left of it.
    const HOSTILE: &str = "typed\x1b]52;c;ZXZpbA==\x07 \x1b[1minto\u{9b}0m pane\n1";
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
        let resumed = service
            .resume_session(&closed, &ReopenOptions::default(), None)
            .await
            .unwrap();
        let restarted = service
            .restart_session(&open, &ReopenOptions::default(), None)
            .await
            .unwrap();
        let model = service.set_model(&open, "opus", None).await.unwrap().detail;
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
                .resume_session(&endpoint("ag", "c1"), &ReopenOptions::default(), None)
                .await;
            assert_eq!(err, Err(ResumeSessionError::Launch(CLEAN.into())));
        }
    }

    #[tokio::test]
    async fn model_names_are_clean_and_unusable_model_ids_are_left_out() {
        let option = |id: &str, name: &str| ModelOption {
            id: id.into(),
            display_name: Some(name.into()),
            effort_levels: vec!["low".into()],
        };
        let mut opus = option("opus", "\x1b[1mOpus\x1b[0m\x07");
        opus.effort_levels
            .extend(["hi\x1bgh".into(), "--yolo".into(), " max ".into()]);
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .model_capable()
                .with_models(vec![opus, option("son\x1b[1mnet", "Sonnet")]),
        );
        let models = engine_with(&adapter)
            .conversation_service()
            .list_models("ag")
            .await
            .unwrap();
        assert_eq!(models, vec![option("opus", "Opus")]);
    }

    #[tokio::test]
    async fn long_session_names_and_titles_are_truncated_after_cleaning_while_ids_stay_intact() {
        use crate::provider_support::text::MAX_TITLE_CHARS;

        let long_id = "s".repeat(200);
        let long_title = format!("\x1b[31m{}\x1b[0m", "t".repeat(300));
        let long_agent = "a".repeat(300);
        let long_peer = "p".repeat(300);
        let mut snap = session("ag", &long_id).title(&long_title).build();
        snap.agent_display_name = long_agent;
        snap.peer_name = Some(long_peer);

        let utf8_exact = "é".repeat(MAX_TITLE_CHARS);
        let utf8_over = "🦀".repeat(MAX_TITLE_CHARS + 5);
        let mut utf8_snap = session("ag", "utf8").title(&utf8_exact).build();
        utf8_snap.agent_display_name = utf8_over;
        utf8_snap.peer_name = Some(utf8_exact.clone());

        let adapter = Arc::new(FakeAdapter::new("ag").with_sessions(vec![snap, utf8_snap]));
        let state = engine_with(&adapter).tick_once().await;

        let published = state
            .sessions
            .iter()
            .find(|s| s.session_id == long_id)
            .expect("long_id preserved");
        assert_eq!(published.title.chars().count(), MAX_TITLE_CHARS);
        assert!(published.title.ends_with('…'));
        assert!(published.title.starts_with("ttt"));
        assert_eq!(
            published.agent_display_name.chars().count(),
            MAX_TITLE_CHARS
        );
        assert!(published.agent_display_name.ends_with('…'));
        let peer = published.peer_name.as_deref().unwrap();
        assert_eq!(peer.chars().count(), MAX_TITLE_CHARS);
        assert!(peer.ends_with('…'));

        let utf8_pub = state
            .sessions
            .iter()
            .find(|s| s.session_id == "utf8")
            .unwrap();
        assert_eq!(utf8_pub.title, utf8_exact);
        assert_eq!(utf8_pub.peer_name.as_deref(), Some(utf8_exact.as_str()));
        assert_eq!(utf8_pub.agent_display_name.chars().count(), MAX_TITLE_CHARS);
        assert!(utf8_pub.agent_display_name.ends_with('…'));
    }

    #[tokio::test]
    async fn long_quota_labels_and_model_display_names_are_truncated_while_model_ids_stay_intact() {
        use crate::provider_support::text::MAX_TITLE_CHARS;

        let long_model_id = "m".repeat(200);
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .model_capable()
                .with_quotas(vec![ProviderQuota {
                    agent_id: "ag".into(),
                    label: format!("\x1b[1m{}\x1b[0m", "q".repeat(200)),
                    session: None,
                    weekly: None,
                    updated_at_ms: None,
                }])
                .with_models(vec![ModelOption {
                    id: long_model_id.clone(),
                    display_name: Some("d".repeat(200)),
                    effort_levels: vec![],
                }]),
        );
        let mut engine = engine_with(&adapter);
        let state = engine.refresh_quotas_once().await;
        assert_eq!(state.quotas[0].label.chars().count(), MAX_TITLE_CHARS);
        assert!(state.quotas[0].label.ends_with('…'));

        let models = engine
            .conversation_service()
            .list_models("ag")
            .await
            .unwrap();
        assert_eq!(models[0].id, long_model_id);
        let name = models[0].display_name.as_deref().unwrap();
        assert_eq!(name.chars().count(), MAX_TITLE_CHARS);
        assert!(name.ends_with('…'));
    }

    #[tokio::test]
    async fn long_conversation_message_labels_are_truncated_while_content_stays_intact() {
        use crate::provider_support::text::MAX_TITLE_CHARS;
        use panoptes_dash_protocol::{ConversationMessage, MessageRole, SessionConversation};

        let long_content = "c".repeat(300);
        let exact_utf8_label = "é".repeat(MAX_TITLE_CHARS);
        let conversation = SessionConversation {
            agent_id: "ag".into(),
            session_id: "s1".into(),
            messages: vec![
                ConversationMessage {
                    role: MessageRole::Tool,
                    label: Some(format!("\x1b[1m{}\x1b[0m", "l".repeat(300))),
                    content: long_content.clone(),
                    timestamp_ms: Some(10),
                },
                ConversationMessage {
                    role: MessageRole::Peer,
                    label: Some(exact_utf8_label.clone()),
                    content: "hi".into(),
                    timestamp_ms: Some(20),
                },
            ],
        };
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .with_sessions(vec![session("ag", "s1").build()])
                .with_conversation(conversation),
        );
        let loaded = engine_with(&adapter)
            .conversation_service()
            .get_conversation("ag", "s1")
            .await
            .unwrap();
        let label0 = loaded.messages[0].label.as_deref().unwrap();
        assert_eq!(label0.chars().count(), MAX_TITLE_CHARS);
        assert!(label0.ends_with('…'));
        assert!(label0.starts_with("lll"));
        assert_eq!(loaded.messages[0].content, long_content);
        assert_eq!(
            loaded.messages[1].label.as_deref(),
            Some(exact_utf8_label.as_str())
        );
    }

    #[rstest]
    #[case::waiting_approval(
        SessionStatus::WaitingForInput,
        WaitingKind::Approval,
        Some(WaitingKind::Approval)
    )]
    #[case::waiting_choice(
        SessionStatus::WaitingForInput,
        WaitingKind::Choice,
        Some(WaitingKind::Choice)
    )]
    #[case::working_command(
        SessionStatus::Working,
        WaitingKind::Command,
        Some(WaitingKind::Command)
    )]
    #[case::waiting_command_invalid(SessionStatus::WaitingForInput, WaitingKind::Command, None)]
    #[case::waiting_unknown_invalid(SessionStatus::WaitingForInput, WaitingKind::Unknown, None)]
    #[case::working_approval_invalid(SessionStatus::Working, WaitingKind::Approval, None)]
    #[case::working_choice_invalid(SessionStatus::Working, WaitingKind::Choice, None)]
    #[case::working_unknown_invalid(SessionStatus::Working, WaitingKind::Unknown, None)]
    #[case::idle_approval_invalid(SessionStatus::Idle, WaitingKind::Approval, None)]
    #[case::idle_choice_invalid(SessionStatus::Idle, WaitingKind::Choice, None)]
    #[case::idle_command_invalid(SessionStatus::Idle, WaitingKind::Command, None)]
    #[case::idle_unknown_invalid(SessionStatus::Idle, WaitingKind::Unknown, None)]
    #[case::close_approval_invalid(SessionStatus::Close, WaitingKind::Approval, None)]
    #[case::close_choice_invalid(SessionStatus::Close, WaitingKind::Choice, None)]
    #[case::close_command_invalid(SessionStatus::Close, WaitingKind::Command, None)]
    #[case::close_unknown_invalid(SessionStatus::Close, WaitingKind::Unknown, None)]
    #[case::unknown_command_invalid(SessionStatus::Unknown, WaitingKind::Command, None)]
    #[tokio::test]
    async fn waiting_kind_combinations_are_validated_for_polled_and_pushed_sessions(
        #[case] status: SessionStatus,
        #[case] kind: WaitingKind,
        #[case] expected: Option<WaitingKind>,
    ) {
        let polled = session("ag", "polled")
            .status(status)
            .waiting_kind(kind)
            .build();
        let pushed = session("ag", "pushed")
            .status(status)
            .waiting_kind(kind)
            .build();
        let adapter = Arc::new(FakeAdapter::new("ag").with_sessions(vec![polled]));
        let mut engine = engine_with(&adapter);
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert { session: pushed })
            .unwrap();
        let state = engine.tick_once().await;

        for id in ["polled", "pushed"] {
            let published = state.sessions.iter().find(|s| s.session_id == id).unwrap();
            assert_eq!(published.waiting_kind, expected, "session {id}");
        }
    }

    #[rstest]
    #[case::plain("high", Some("high"))]
    #[case::trimmed("  xhigh ", Some("xhigh"))]
    #[case::escape_code("\x1b[31mhigh\x1b[0m", None)]
    #[case::flag("--yolo", None)]
    #[case::spaces("very high", None)]
    #[case::blank("   ", None)]
    #[case::too_long("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", None)]
    #[tokio::test]
    async fn usage_effort_is_validated_and_hostile_values_are_dropped(
        #[case] raw: &str,
        #[case] expected: Option<&str>,
    ) {
        use panoptes_dash_protocol::SessionUsage;

        let make = |id: &str| {
            let mut snap = session("ag", id).build();
            snap.usage = Some(SessionUsage {
                model: Some("demo-model".into()),
                effort: Some(raw.into()),
                ..SessionUsage::default()
            });
            snap
        };
        let adapter = Arc::new(FakeAdapter::new("ag").with_sessions(vec![make("polled")]));
        let mut engine = engine_with(&adapter);
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert {
                session: make("pushed"),
            })
            .unwrap();
        let state = engine.tick_once().await;

        for id in ["polled", "pushed"] {
            let published = state.sessions.iter().find(|s| s.session_id == id).unwrap();
            assert_eq!(
                published.usage.as_ref().and_then(|u| u.effort.as_deref()),
                expected,
                "session {id}"
            );
        }
    }
}
