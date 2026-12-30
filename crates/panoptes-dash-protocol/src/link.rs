//! Communication between sessions: the links observed between two of them, and the clusters that
//! links form.

use crate::SessionEndpoint;
use serde::{Deserialize, Serialize};

/// Directionality of observed communication between two sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LinkDirection {
    /// Both sessions sent messages to each other.
    Bidirectional,
    /// Only the source sent messages to the target.
    SourceToTarget,
    /// A direction this version of the protocol does not know (serialized as `"unknown"`).
    ///
    /// Any unrecognized direction string decodes to this variant, so one unexpected value no
    /// longer fails a whole link list. The dashboard shows such a link as undirected.
    #[serde(other)]
    Unknown,
}

/// Communication relationship between two coding-agent sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLink {
    /// Session that sent (or first sent) messages.
    pub source: SessionEndpoint,
    /// Session that received them.
    pub target: SessionEndpoint,
    /// Whether messages flowed one way or both ways.
    pub direction: LinkDirection,
    /// Number of messages observed in either direction.
    pub message_count: usize,
    /// Short summary of the most recent message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_summary: Option<String>,
    /// When the most recent message was sent, in milliseconds since the Unix epoch.
    pub last_activity_ms: u64,
}

/// Connected cluster of two or more communicating sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionGroup {
    /// Identifier of the cluster.
    pub group_id: String,
    /// Sessions in the cluster, ordered by arrival sequence ascending (oldest first).
    pub members: Vec<SessionEndpoint>,
    /// Links between members.
    pub links: Vec<SessionLink>,
    /// Most recent activity across the cluster, in milliseconds since the Unix epoch.
    pub last_activity_ms: u64,
}

/// Result returned by `agent.list_links`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListLinksResult {
    /// Observed links between the plugin's sessions.
    pub links: Vec<SessionLink>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    #[rstest]
    #[case(LinkDirection::Bidirectional, "bidirectional")]
    #[case(LinkDirection::SourceToTarget, "source_to_target")]
    #[case(LinkDirection::Unknown, "unknown")]
    fn link_direction_serializes_snake_case(#[case] direction: LinkDirection, #[case] wire: &str) {
        assert_eq!(serde_json::to_value(direction).unwrap(), json!(wire));
    }
}
