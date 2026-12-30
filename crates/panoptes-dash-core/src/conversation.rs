//! A transcript as it is passed around inside the process: its messages are shared, not copied.
//!
//! A transcript can take tens of megabytes, and the one on screen is loaded again at every
//! dashboard update. The provider that parsed it, the engine and the dashboard therefore all hold
//! the same messages. The wire type [`SessionConversation`] owns them instead: it is what a plugin
//! sends.

use panoptes_dash_protocol::{ConversationMessage, SessionConversation};
use serde::Serialize;
use std::sync::Arc;

/// The transcript of a session. It serializes like a [`SessionConversation`].
///
/// A message that has not changed since the last load is the same [`Arc`], so comparing two loads
/// is cheap.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Conversation {
    /// Agent that owns the session.
    pub agent_id: String,
    /// Session the transcript belongs to.
    pub session_id: String,
    /// Entries in chronological order.
    pub messages: Vec<Arc<ConversationMessage>>,
}

impl Conversation {
    /// The transcript of a session without messages.
    pub fn empty(agent_id: impl Into<String>, session_id: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            session_id: session_id.into(),
            messages: Vec::new(),
        }
    }
}

impl From<SessionConversation> for Conversation {
    fn from(conversation: SessionConversation) -> Self {
        Self {
            agent_id: conversation.agent_id,
            session_id: conversation.session_id,
            messages: conversation.messages.into_iter().map(Arc::new).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::wire_conversation;

    /// `panoptes show --json` prints a [`Conversation`], and documents a [`SessionConversation`].
    #[test]
    fn serializes_like_the_wire_type() {
        let mut wire = wire_conversation("ag", "s1", "hello");
        wire.messages.push(ConversationMessage {
            label: Some("Bash".into()),
            timestamp_ms: None,
            ..wire.messages[0].clone()
        });
        let shared = Conversation::from(wire.clone());
        assert_eq!(
            serde_json::to_string(&shared).unwrap(),
            serde_json::to_string(&wire).unwrap()
        );
    }

    #[test]
    fn a_copy_shares_its_messages() {
        let conversation = Conversation::from(wire_conversation("ag", "s1", "hello"));
        let copy = conversation.clone();
        assert!(Arc::ptr_eq(&conversation.messages[0], &copy.messages[0]));
    }
}
