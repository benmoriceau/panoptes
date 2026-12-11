//! Cross-session and parent-subagent link reconstruction for Antigravity sessions.

use super::AGENT_ID;
use panoptes_dash_protocol::{LinkDirection, SessionEndpoint, SessionLink, SessionSnapshot};
use std::collections::{HashMap, HashSet};

/// One outgoing `send_message` tool call observed in a session transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OutgoingPeerEvent {
    pub target_session_id: String,
    pub summary: String,
    pub timestamp_ms: u64,
}

/// Link-relevant metadata collected for a session during polling.
#[derive(Debug, Clone, Default)]
pub(super) struct LinkActivity {
    pub parent_session_id: Option<String>,
    pub has_child_output: bool,
    pub peer_events: Vec<OutgoingPeerEvent>,
}

/// Builds parent-subagent and transcript `send_message` links across the currently listed
/// Antigravity `sessions`.
pub(super) fn build_links(
    activities: &HashMap<String, LinkActivity>,
    sessions: &[SessionSnapshot],
) -> Vec<SessionLink> {
    let by_id: HashMap<&str, &SessionSnapshot> = sessions
        .iter()
        .map(|s| (s.session_id.as_str(), s))
        .collect();
    let known: HashSet<&str> = by_id.keys().copied().collect();

    let mut directed: HashMap<(String, String), SessionLink> = HashMap::new();

    for session in sessions {
        let Some(activity) = activities.get(&session.session_id) else {
            continue;
        };
        if let Some(parent_id) = activity.parent_session_id.as_deref()
            && parent_id != session.session_id
            && known.contains(parent_id)
        {
            let direction = if activity.has_child_output {
                LinkDirection::Bidirectional
            } else {
                LinkDirection::SourceToTarget
            };
            upsert_link(
                &mut directed,
                parent_id,
                &session.session_id,
                direction,
                1,
                Some(session.title.clone()),
                session.updated_at_ms,
            );
        }

        for event in &activity.peer_events {
            if event.target_session_id != session.session_id
                && known.contains(event.target_session_id.as_str())
            {
                let summary = (!event.summary.is_empty()).then(|| event.summary.clone());
                let ts = if event.timestamp_ms > 0 {
                    event.timestamp_ms
                } else {
                    session.updated_at_ms
                };
                upsert_link(
                    &mut directed,
                    &session.session_id,
                    &event.target_session_id,
                    LinkDirection::SourceToTarget,
                    1,
                    summary,
                    ts,
                );
            }
        }
    }

    directed.into_values().collect()
}

fn upsert_link(
    directed: &mut HashMap<(String, String), SessionLink>,
    source_id: &str,
    target_id: &str,
    direction: LinkDirection,
    add_count: usize,
    summary: Option<String>,
    activity_ms: u64,
) {
    let key = (source_id.to_string(), target_id.to_string());
    match directed.get_mut(&key) {
        Some(existing) => {
            if direction == LinkDirection::Bidirectional {
                existing.direction = LinkDirection::Bidirectional;
            }
            existing.message_count = existing.message_count.saturating_add(add_count);
            if activity_ms >= existing.last_activity_ms {
                existing.last_activity_ms = activity_ms;
                if summary.is_some() {
                    existing.last_message_summary = summary;
                }
            } else if existing.last_message_summary.is_none() {
                existing.last_message_summary = summary;
            }
        }
        None => {
            directed.insert(
                key,
                SessionLink {
                    source: SessionEndpoint {
                        agent_id: AGENT_ID.to_string(),
                        session_id: source_id.to_string(),
                    },
                    target: SessionEndpoint {
                        agent_id: AGENT_ID.to_string(),
                        session_id: target_id.to_string(),
                    },
                    direction,
                    message_count: add_count,
                    last_message_summary: summary,
                    last_activity_ms: activity_ms,
                },
            );
        }
    }
}
