//! Builders shared by the unit tests of this crate.

use crate::{
    ConversationMessage, LinkDirection, MessageRole, PluginNotification, SessionConversation,
    SessionEndpoint, SessionLink, SessionSnapshot, SessionStatus, SessionUsage, methods,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;

/// A minimal session of `cfg-agent` with the given id and status.
pub(crate) fn session(id: &str, status: SessionStatus) -> SessionSnapshot {
    SessionSnapshot {
        session_id: id.into(),
        agent_id: "cfg-agent".into(),
        agent_display_name: "Configurable Agent".into(),
        title: format!("Title {id}"),
        status,
        status_detail: None,
        pending_question: None,
        cwd: None,
        pid: None,
        started_at_ms: None,
        updated_at_ms: 100,
        peer_name: None,
        group_id: None,
        usage: None,
        metadata: BTreeMap::new(),
    }
}

/// A session with every optional field set.
pub(crate) fn full_session() -> SessionSnapshot {
    SessionSnapshot {
        status_detail: Some("running tests".into()),
        cwd: Some("/tmp/repo".into()),
        pid: Some(1234),
        started_at_ms: Some(100),
        updated_at_ms: 200,
        peer_name: Some("opencode-1".into()),
        group_id: Some("g-1".into()),
        usage: Some(SessionUsage {
            context_tokens: Some(42_500),
            context_limit_tokens: Some(200_000),
            total_tokens: 185_000,
            input_tokens: 1_200,
            output_tokens: 8_800,
            cache_read_tokens: 150_000,
            cache_creation_tokens: 25_000,
            cost_usd: Some(0.42),
            model: Some("demo-model-fast".into()),
        }),
        metadata: BTreeMap::from([("branch".into(), serde_json::json!("main"))]),
        ..session("s-full", SessionStatus::Working)
    }
}

/// An endpoint of `cfg-agent`.
pub(crate) fn endpoint(session_id: &str) -> SessionEndpoint {
    SessionEndpoint {
        agent_id: "cfg-agent".into(),
        session_id: session_id.into(),
    }
}

/// A link from `source` to `target`.
pub(crate) fn link(source: &str, target: &str, direction: LinkDirection) -> SessionLink {
    SessionLink {
        source: endpoint(source),
        target: endpoint(target),
        direction,
        message_count: 2,
        last_message_summary: Some("sync".into()),
        last_activity_ms: 30,
    }
}

/// A message with the given role and content.
pub(crate) fn message(role: MessageRole, content: &str) -> ConversationMessage {
    ConversationMessage {
        role,
        content: content.into(),
        timestamp_ms: Some(1_700_000_000_000),
        label: None,
    }
}

/// A conversation of `cfg-agent` session `session_id`.
pub(crate) fn conversation(
    session_id: &str,
    messages: Vec<ConversationMessage>,
) -> SessionConversation {
    SessionConversation {
        agent_id: "cfg-agent".into(),
        session_id: session_id.into(),
        messages,
    }
}

/// One notification of each kind, paired with its method-name constant.
pub(crate) fn one_notification_of_each_kind() -> Vec<(PluginNotification, &'static str)> {
    vec![
        (
            PluginNotification::SessionUpsert {
                session: full_session(),
            },
            methods::SESSION_UPSERT,
        ),
        (
            PluginNotification::SessionRemove {
                agent_id: "cfg-agent".into(),
                session_id: "s1".into(),
            },
            methods::SESSION_REMOVE,
        ),
        (
            PluginNotification::SessionsSnapshot {
                agent_id: "cfg-agent".into(),
                sessions: vec![session("s1", SessionStatus::Idle)],
            },
            methods::SESSIONS_SNAPSHOT,
        ),
        (
            PluginNotification::LinksSnapshot {
                agent_id: "cfg-agent".into(),
                links: vec![
                    link("s1", "s2", LinkDirection::Bidirectional),
                    link("s2", "s3", LinkDirection::SourceToTarget),
                ],
            },
            methods::LINKS_SNAPSHOT,
        ),
        (
            PluginNotification::ConversationSnapshot {
                conversation: conversation(
                    "s1",
                    vec![
                        message(MessageRole::Peer, "Hello peer"),
                        message(MessageRole::System, "Compacted"),
                    ],
                ),
            },
            methods::CONVERSATION_SNAPSHOT,
        ),
    ]
}

/// `value`, after a trip through its wire format.
pub(crate) fn round_trip<T>(value: &T) -> T
where
    T: Serialize + DeserializeOwned,
{
    serde_json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
}
