//! Cleans the text the engine publishes or returns, and limits its size.
//!
//! Providers and plugins report text that agents read from anywhere, so every displayed string
//! goes through [`display_text`](crate::display_text) once, where it enters the engine. That
//! also cuts one-line text to 4 KiB, and [`clean_session`] limits the rest of a session: the
//! engine keeps thousands of them.
//!
//! Identifiers are looked up and passed on verbatim, so one that is too long, or has control
//! characters or invisible ones that make it look like another, is refused ([`is_displayable`])
//! instead of altered: altering it could make it name something else.

use crate::conversation::Conversation;
use crate::display_text::{
    clean_line, clean_line_in_place, clean_text, clean_text_in_place, is_usable_id, start_of,
};
use panoptes_dash_protocol::question::normalize_snapshot_question;
use panoptes_dash_protocol::title::normalize_snapshot_title;
use panoptes_dash_protocol::{
    ConversationMessage, ModelOption, ProviderQuota, SessionEndpoint, SessionLink, SessionSnapshot,
};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

/// How much of a session's `metadata` is kept, in bytes of JSON.
const MAX_METADATA: usize = 16 * 1024;

/// How much of a session's `cwd` is kept, in bytes. No system opens a path this long (Linux
/// stops at 4 KiB, macOS at 1 KiB), so a `cwd` that is cut still names no directory, and
/// resuming a session in it is still refused.
const MAX_CWD: usize = 8 * 1024;

/// Whether `endpoint` can be shown as it is, which every published session's must be.
pub(super) fn is_displayable(endpoint: &SessionEndpoint) -> bool {
    is_usable_id(&endpoint.agent_id) && is_usable_id(&endpoint.session_id)
}

/// Normalizes the title and pending question of `session`, cleans its displayed strings and
/// limits the size of its metadata. `cwd` is only cut when no directory can have it: see
/// [`clean_cwd`]. A detail left empty stays `Some`, because its presence is what blocks messages
/// to a session waiting on a prompt.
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
    if let Some(cwd) = &mut session.cwd
        && cwd.len() > MAX_CWD
    {
        *cwd = start_of(cwd, MAX_CWD).to_string();
    }
    limit_metadata(&mut session.metadata);
}

/// Drops the entries of `metadata` that do not fit in [`MAX_METADATA`] together with those
/// before them. The others are kept as reported: a value cut short could mean something else.
fn limit_metadata(metadata: &mut BTreeMap<String, Value>) {
    let mut room = Room(MAX_METADATA);
    metadata.retain(|key, value| {
        let before = room.0;
        let fits = serde_json::to_writer(&mut room, &(key, &*value)).is_ok();
        if !fits {
            room.0 = before;
        }
        fits
    });
}

/// Takes what is written to it as long as it fits in this many bytes, and keeps none of it.
struct Room(usize);

impl io::Write for Room {
    fn write(&mut self, written: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(written.len())
            .ok_or(io::ErrorKind::FileTooLarge)?;
        Ok(written.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Cleans the `cwd` of a session that is published. The provider-verified copy keeps it as is,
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
    quotas.retain(|quota| is_usable_id(&quota.agent_id));
    for quota in &mut quotas {
        clean_line_in_place(&mut quota.label);
    }
    quotas
}

/// Cleans model names, leaving out models whose `id` cannot be shown: selecting one is refused
/// anyway.
pub(super) fn clean_models(mut models: Vec<ModelOption>) -> Vec<ModelOption> {
    models.retain(|model| is_usable_id(&model.id));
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
    use super::{MAX_CWD, MAX_METADATA, clean_cwd, clean_session, limit_metadata};
    use crate::adapter::{AdapterRegistry, PollContext};
    use crate::engine::DashboardEngine;
    use crate::error::{ResumeSessionError, SendError, StartSessionError};
    use crate::peer_links::PeerLinkStore;
    use crate::test_support::{
        FakeAdapter, ResumeFailure, SendFailure, StartFailure, endpoint, lock, session,
    };
    use panoptes_dash_protocol::question::MAX_QUESTION_CHARS;
    use panoptes_dash_protocol::{
        ModelOption, ProviderQuota, SessionSnapshot, SessionStatus, SessionUsage,
        StartSessionParams,
    };
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    /// Length of a line that was cut, in bytes.
    const LINE: usize = 4 * 1024;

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
    async fn long_poll_errors_are_cut() {
        let adapter = capable_adapter();
        *lock(&adapter.poll_error) = Some("x".repeat(1_000_000));
        let state = engine_with(&adapter).tick_once().await;
        let [error] = &state.errors[..] else {
            panic!("{} errors", state.errors.len());
        };
        assert!(error.starts_with("ag: xxx") && error.ends_with('…'));
        assert_eq!(error.len(), LINE);
    }

    #[test]
    fn long_texts_of_a_session_are_cut() {
        let long = || Some("x".repeat(1_000_000));
        let mut session = session("ag", "s1").build();
        session.title = "x".repeat(1_000_000);
        session.agent_display_name = "x".repeat(1_000_000);
        session.status_detail = long();
        session.pending_question = long();
        session.peer_name = long();
        session.cwd = long();
        session.usage = Some(SessionUsage {
            model: long(),
            ..SessionUsage::default()
        });
        clean_session(&mut session);
        let model = session
            .usage
            .as_ref()
            .and_then(|usage| usage.model.as_ref());
        for text in [
            Some(&session.title),
            Some(&session.agent_display_name),
            session.status_detail.as_ref(),
            session.peer_name.as_ref(),
            model,
        ] {
            assert_eq!(text.map(String::len), Some(LINE));
        }
        let question = session.pending_question.as_deref().unwrap();
        assert!(question.chars().count() <= MAX_QUESTION_CHARS);
        assert_eq!(session.cwd.as_deref().map(str::len), Some(MAX_CWD));

        clean_cwd(&mut session);
        assert_eq!(session.cwd.as_deref().map(str::len), Some(LINE));
    }

    /// The copy that sessions are resumed with keeps what no other directory can have.
    #[test]
    fn a_cwd_that_was_cut_names_no_directory() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut session = session("ag", "s1").build();
        // `/./././…` leads to `dir`, for as long as the system accepts it.
        session.cwd = Some(format!("{}{}", dir.path().display(), "/.".repeat(MAX_CWD)));
        clean_session(&mut session);
        let cwd = session.cwd.unwrap();
        assert_eq!(cwd.len(), MAX_CWD);
        assert!(std::fs::metadata(cwd).is_err());

        let short = format!("{}{}", dir.path().display(), "/.".repeat(100));
        assert!(std::fs::metadata(short).is_ok());
    }

    #[test]
    fn metadata_keeps_the_entries_that_fit() {
        let text = |len: usize| Value::String("x".repeat(len));
        let mut metadata = BTreeMap::from([
            ("a-small".to_string(), json!({ "nested": [1, 2.5, null] })),
            ("b-large".to_string(), text(MAX_METADATA)),
            ("c-half".to_string(), text(MAX_METADATA / 2)),
            ("d-other-half".to_string(), text(MAX_METADATA / 2)),
            ("e-last".to_string(), json!(true)),
            ("k".repeat(MAX_METADATA), json!(1)),
        ]);
        let all = metadata.clone();
        limit_metadata(&mut metadata);
        let kept: Vec<_> = metadata.keys().map(String::as_str).collect();
        assert_eq!(kept, ["a-small", "c-half", "e-last"]);
        assert!(metadata.iter().all(|(key, value)| all[key] == *value));
        assert!(serde_json::to_vec(&metadata).unwrap().len() <= MAX_METADATA);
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
