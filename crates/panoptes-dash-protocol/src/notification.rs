//! What a plugin pushes to the dashboard on its own, and the JSON-RPC 2.0 message around it.

use crate::{SessionConversation, SessionLink, SessionSnapshot, methods};
use serde::{Deserialize, Serialize};

/// Push notifications emitted by a 3rd-party stdio plugin.
///
/// On the wire the variant is the JSON-RPC `method` and its fields are the `params`; see
/// [`JsonRpcNotificationEnvelope`] for the full stdio message.
///
/// ```
/// use panoptes_dash_protocol::{PluginNotification, methods};
///
/// let notification: PluginNotification = serde_json::from_value(serde_json::json!({
///     "method": "agent.session_remove",
///     "params": { "agent_id": "my-agent", "session_id": "s-1" },
/// }))
/// .unwrap();
/// assert_eq!(notification.method(), methods::SESSION_REMOVE);
/// ```
// Notifications are short-lived wire values. Boxing the large `SessionUpsert` variant would
// change the public field type that every consumer matches on.
#[expect(
    clippy::large_enum_variant,
    reason = "boxing would change the public field type"
)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
#[non_exhaustive]
pub enum PluginNotification {
    /// Adds a session or replaces the stored copy ([`methods::SESSION_UPSERT`]).
    #[serde(rename = "agent.session_upsert")]
    SessionUpsert {
        /// The new state of the session.
        session: SessionSnapshot,
    },
    /// Forgets a session ([`methods::SESSION_REMOVE`]).
    #[serde(rename = "agent.session_remove")]
    SessionRemove {
        /// Agent that owns the session.
        agent_id: String,
        /// Session to forget.
        session_id: String,
    },
    /// Replaces every pushed session of an agent ([`methods::SESSIONS_SNAPSHOT`]).
    #[serde(rename = "agent.sessions_snapshot")]
    SessionsSnapshot {
        /// Agent whose sessions are replaced.
        agent_id: String,
        /// The agent's complete set of sessions.
        sessions: Vec<SessionSnapshot>,
    },
    /// Replaces every pushed link of an agent ([`methods::LINKS_SNAPSHOT`]).
    #[serde(rename = "agent.links_snapshot")]
    LinksSnapshot {
        /// Agent whose links are replaced.
        agent_id: String,
        /// The agent's complete set of links.
        links: Vec<SessionLink>,
    },
    /// Stores a session's transcript ([`methods::CONVERSATION_SNAPSHOT`]).
    #[serde(rename = "agent.conversation_snapshot")]
    ConversationSnapshot {
        /// The full transcript.
        conversation: SessionConversation,
    },
}

impl PluginNotification {
    /// JSON-RPC method name of this notification; one of the plugin → core [`methods`].
    pub fn method(&self) -> &'static str {
        match self {
            Self::SessionUpsert { .. } => methods::SESSION_UPSERT,
            Self::SessionRemove { .. } => methods::SESSION_REMOVE,
            Self::SessionsSnapshot { .. } => methods::SESSIONS_SNAPSHOT,
            Self::LinksSnapshot { .. } => methods::LINKS_SNAPSHOT,
            Self::ConversationSnapshot { .. } => methods::CONVERSATION_SNAPSHOT,
        }
    }
}

/// Wire wrapper ensuring `"jsonrpc": "2.0"` is included on serialized notifications.
///
/// ```
/// use panoptes_dash_protocol::{JsonRpcNotificationEnvelope, PluginNotification};
///
/// let envelope = JsonRpcNotificationEnvelope::new(PluginNotification::SessionRemove {
///     agent_id: "my-agent".into(),
///     session_id: "s-1".into(),
/// });
/// let line = serde_json::to_string(&envelope).unwrap();
/// assert_eq!(
///     serde_json::from_str::<serde_json::Value>(&line).unwrap(),
///     serde_json::json!({
///         "jsonrpc": "2.0",
///         "method": "agent.session_remove",
///         "params": { "agent_id": "my-agent", "session_id": "s-1" },
///     }),
/// );
/// let decoded: JsonRpcNotificationEnvelope = serde_json::from_str(&line).unwrap();
/// assert_eq!(decoded, envelope);
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcNotificationEnvelope {
    /// Always `"2.0"`.
    pub jsonrpc: String,
    /// The notification's `method` and `params`.
    #[serde(flatten)]
    pub notification: PluginNotification,
}

impl JsonRpcNotificationEnvelope {
    /// Wraps `notification` with `"jsonrpc": "2.0"`.
    pub fn new(notification: PluginNotification) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            notification,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{one_notification_of_each_kind, round_trip};
    use serde_json::json;

    /// Pins the `#[serde(rename)]` literal of every notification variant to its constant in
    /// [`methods`].
    #[test]
    fn notification_serde_names_match_method_constants() {
        for (notification, constant) in one_notification_of_each_kind() {
            let raw = serde_json::to_value(&notification).unwrap();
            assert_eq!(raw["method"], json!(constant));
        }
    }

    #[test]
    fn notification_method_returns_its_constant() {
        for (notification, constant) in one_notification_of_each_kind() {
            assert_eq!(notification.method(), constant);
        }
    }

    #[test]
    fn every_notification_kind_round_trips_in_an_envelope() {
        for (notification, constant) in one_notification_of_each_kind() {
            let envelope = JsonRpcNotificationEnvelope::new(notification);
            assert_eq!(round_trip(&envelope), envelope, "{constant}");
        }
    }

    #[test]
    fn notification_envelope_carries_jsonrpc_version() {
        let envelope = JsonRpcNotificationEnvelope::new(PluginNotification::SessionRemove {
            agent_id: "a".into(),
            session_id: "s".into(),
        });
        assert_eq!(
            serde_json::to_value(&envelope).unwrap()["jsonrpc"],
            json!("2.0")
        );
    }
}
