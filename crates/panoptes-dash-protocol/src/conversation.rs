//! Conversation transcripts, and how the dashboard asks a plugin for one.

use serde::{Deserialize, Serialize};

/// Role of a single entry in a coding-agent conversation transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum MessageRole {
    /// A message typed by the user.
    User,
    /// A reply from the model.
    Assistant,
    /// A tool call or its result.
    Tool,
    /// A message exchanged with another session.
    Peer,
    /// A system event, e.g. context compaction.
    System,
    /// A role this version of the protocol does not know (serialized as `"unknown"`).
    ///
    /// Any unrecognized role string decodes to this variant, so one unexpected value no
    /// longer fails a whole transcript.
    #[serde(other)]
    Unknown,
}

/// Normalized conversation turn/event rendered in the session detail view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationMessage {
    /// Who produced the entry.
    pub role: MessageRole,
    /// Text of the entry.
    pub content: String,
    /// When the entry was produced, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_ms: Option<u64>,
    /// Short label, e.g. the tool name or the peer the message came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Full conversation transcript for a specific coding-agent session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConversation {
    /// Agent that owns the session.
    pub agent_id: String,
    /// Session the transcript belongs to.
    pub session_id: String,
    /// Entries in chronological order.
    pub messages: Vec<ConversationMessage>,
}

/// Parameters sent with `agent.get_conversation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetConversationParams {
    /// Session whose transcript is requested.
    pub session_id: String,
}

/// Result returned by `agent.get_conversation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetConversationResult {
    /// The transcript.
    pub conversation: SessionConversation,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LinkDirection;
    use crate::test_support::{conversation, message, round_trip};
    use rstest::rstest;
    use serde_json::json;

    #[test]
    fn unknown_link_direction_and_role_decode_instead_of_failing() {
        let direction: LinkDirection = serde_json::from_value(json!("target_to_source")).unwrap();
        let role: MessageRole = serde_json::from_value(json!("narrator")).unwrap();
        assert_eq!(
            (direction, role),
            (LinkDirection::Unknown, MessageRole::Unknown)
        );
    }

    #[rstest]
    #[case(MessageRole::User, "user")]
    #[case(MessageRole::Assistant, "assistant")]
    #[case(MessageRole::Tool, "tool")]
    #[case(MessageRole::Peer, "peer")]
    #[case(MessageRole::System, "system")]
    #[case(MessageRole::Unknown, "unknown")]
    fn message_role_serializes_lowercase(#[case] role: MessageRole, #[case] wire: &str) {
        assert_eq!(serde_json::to_value(role).unwrap(), json!(wire));
    }

    #[test]
    fn conversation_round_trips() {
        let conv = conversation(
            "sess-42",
            vec![
                message(MessageRole::User, "Build snake"),
                ConversationMessage {
                    label: Some("Write".into()),
                    ..message(MessageRole::Tool, "snake.py")
                },
                message(MessageRole::Assistant, "Done."),
            ],
        );
        assert_eq!(round_trip(&conv), conv);
    }
}
