//! The transcripts that plugins pushed, up to a limit for each agent.

use super::retention::MAX_UNREPORTED_PER_AGENT;
use crate::conversation::Conversation;
use panoptes_dash_protocol::{ConversationMessage, SessionEndpoint};
use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

/// How many transcripts are kept for one agent: one for each session it can have pushed.
const MAX_PER_AGENT: usize = MAX_UNREPORTED_PER_AGENT;

/// How much memory the transcripts of one agent may take. A single one can be larger (the
/// plugin host accepts lines of 64 MiB), and is then the only one kept.
const MAX_BYTES_PER_AGENT: usize = 64 * 1024 * 1024;

/// Conversations pushed through `ConversationSnapshot` notifications, shared between the
/// engine (writer) and every [`ConversationService`](super::ConversationService) (readers).
///
/// When an agent pushes more than it has room for, those it pushed longest ago are dropped.
#[derive(Clone, Default)]
pub(super) struct PushedConversations(Arc<RwLock<HashMap<String, AgentConversations>>>);

/// The transcripts of one agent, by session id.
#[derive(Default)]
struct AgentConversations {
    entries: HashMap<String, Entry>,
    /// The sum of [`Entry::bytes`].
    bytes: usize,
    pushes: u64,
}

struct Entry {
    conversation: Conversation,
    bytes: usize,
    /// Which push of the agent it came with.
    push: u64,
}

impl PushedConversations {
    pub(super) fn get(&self, endpoint: &SessionEndpoint) -> Option<Conversation> {
        // A poisoned lock only means a writer panicked mid-insert; the map is still usable.
        let agents = self.0.read().unwrap_or_else(PoisonError::into_inner);
        let entry = agents
            .get(&endpoint.agent_id)?
            .entries
            .get(&endpoint.session_id)?;
        Some(entry.conversation.clone())
    }

    pub(super) fn insert(&self, endpoint: SessionEndpoint, conversation: Conversation) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(endpoint.agent_id)
            .or_default()
            .insert(endpoint.session_id, conversation);
    }

    pub(super) fn remove(&self, endpoint: &SessionEndpoint) {
        let mut agents = self.0.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(agent) = agents.get_mut(&endpoint.agent_id) {
            agent.remove(&endpoint.session_id);
        }
    }
}

impl AgentConversations {
    fn insert(&mut self, session_id: String, conversation: Conversation) {
        self.remove(&session_id);
        let bytes = size_of_conversation(&conversation);
        self.pushes += 1;
        self.bytes += bytes;
        let entry = Entry {
            conversation,
            bytes,
            push: self.pushes,
        };
        self.entries.insert(session_id, entry);
        while self.entries.len() > MAX_PER_AGENT
            || (self.bytes > MAX_BYTES_PER_AGENT && self.entries.len() > 1)
        {
            let oldest = self.entries.iter().min_by_key(|(_, entry)| entry.push);
            let Some(session_id) = oldest.map(|(session_id, _)| session_id.clone()) else {
                break;
            };
            self.remove(&session_id);
        }
    }

    fn remove(&mut self, session_id: &str) {
        if let Some(entry) = self.entries.remove(session_id) {
            self.bytes -= entry.bytes;
        }
    }
}

/// Roughly the memory `conversation` takes.
fn size_of_conversation(conversation: &Conversation) -> usize {
    let texts: usize = conversation
        .messages
        .iter()
        .map(|message| message.content.len() + message.label.as_ref().map_or(0, String::len))
        .sum();
    let each = size_of::<ConversationMessage>() + size_of::<Arc<ConversationMessage>>();
    texts + conversation.messages.len() * each
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{conversation, endpoint};

    const MIB: usize = 1024 * 1024;

    fn push(store: &PushedConversations, agent_id: &str, session_id: &str, text: &str) {
        store.insert(
            endpoint(agent_id, session_id),
            conversation(agent_id, session_id, text),
        );
    }

    fn is_kept(store: &PushedConversations, agent_id: &str, session_id: &str) -> bool {
        store.get(&endpoint(agent_id, session_id)).is_some()
    }

    /// What the store of `agent_id` counts, and what its transcripts really take.
    fn bytes(store: &PushedConversations, agent_id: &str) -> (usize, usize) {
        let agents = store.0.read().unwrap();
        let agent = &agents[agent_id];
        let real = agent
            .entries
            .values()
            .map(|e| size_of_conversation(&e.conversation));
        (agent.bytes, real.sum())
    }

    #[test]
    fn the_transcripts_pushed_longest_ago_are_dropped_beyond_the_count() {
        let store = PushedConversations::default();
        for i in 0..MAX_PER_AGENT {
            push(&store, "ag", &format!("s{i}"), "hello");
        }
        push(&store, "ag", "s0", "again");
        push(&store, "other", "s1", "hello");
        push(&store, "ag", "new", "hello");
        assert!(is_kept(&store, "ag", "s0"), "it was pushed again");
        assert!(!is_kept(&store, "ag", "s1"), "the oldest one is dropped");
        assert!(is_kept(&store, "ag", "s2"));
        assert!(is_kept(&store, "ag", "new"));
        assert!(is_kept(&store, "other", "s1"), "it has its own limit");
    }

    #[test]
    fn the_transcripts_pushed_longest_ago_are_dropped_beyond_the_size() {
        let store = PushedConversations::default();
        let text = "x".repeat(20 * MIB);
        for id in ["s1", "s2", "s3"] {
            push(&store, "ag", id, &text);
        }
        assert!(is_kept(&store, "ag", "s1"));
        push(&store, "ag", "s4", &text);
        assert!(!is_kept(&store, "ag", "s1"));
        assert!(is_kept(&store, "ag", "s2"));
        assert!(is_kept(&store, "ag", "s4"));
        let (counted, real) = bytes(&store, "ag");
        assert_eq!(counted, real);
        assert!(counted <= MAX_BYTES_PER_AGENT, "{counted}");
    }

    #[test]
    fn a_transcript_beyond_the_size_limit_is_kept_alone() {
        let store = PushedConversations::default();
        push(&store, "ag", "small", "hello");
        push(&store, "ag", "huge", &"x".repeat(MAX_BYTES_PER_AGENT + 1));
        assert!(!is_kept(&store, "ag", "small"));
        assert!(is_kept(&store, "ag", "huge"));
    }

    #[test]
    fn replaced_and_removed_transcripts_free_their_room() {
        let store = PushedConversations::default();
        push(&store, "ag", "s1", &"x".repeat(MIB));
        push(&store, "ag", "s1", "short");
        let (counted, real) = bytes(&store, "ag");
        assert_eq!(counted, real);
        store.remove(&endpoint("ag", "s1"));
        assert_eq!(bytes(&store, "ag"), (0, 0));
    }
}
