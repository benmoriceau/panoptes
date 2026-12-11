//! Labels describing cross-session communication links.

use panoptes_dash_protocol::{LinkDirection, SessionLink, SessionSnapshot};
use std::collections::{HashMap, HashSet};

/// Endpoint key borrowed from a session or link: `(agent_id, session_id)`.
pub type EndpointKey<'a> = (&'a str, &'a str);

/// Short human label of a session: its peer name, or the first 8 characters of its id.
pub fn short_peer_label(session: &SessionSnapshot) -> String {
    match &session.peer_name {
        Some(name) => name.clone(),
        None => session.session_id.chars().take(8).collect(),
    }
}

/// One label per link touching `session`: `→ #2 snake-c9 (3)`, with the arrow giving the
/// direction as seen from `session` and `#n` the peer's node number inside its cluster.
pub fn peer_labels(
    session: &SessionSnapshot,
    sessions: &[SessionSnapshot],
    links: &[SessionLink],
    node_numbers: &HashMap<EndpointKey<'_>, usize>,
) -> Vec<String> {
    let mut out = Vec::new();
    for link in links {
        let is_source = link.source.agent_id == session.agent_id
            && link.source.session_id == session.session_id;
        let is_target = link.target.agent_id == session.agent_id
            && link.target.session_id == session.session_id;
        let (arrow, other) = match (is_source, is_target, link.direction) {
            (true, _, LinkDirection::Bidirectional) => ("↔", &link.target),
            (true, _, LinkDirection::SourceToTarget) => ("→", &link.target),
            (false, true, LinkDirection::Bidirectional) => ("↔", &link.source),
            (false, true, LinkDirection::SourceToTarget) => ("←", &link.source),
            (true, _, _) => ("↔", &link.target),
            (false, true, _) => ("↔", &link.source),
            (false, false, _) => continue,
        };

        let number = node_numbers
            .get(&(other.agent_id.as_str(), other.session_id.as_str()))
            .map(|n| format!("#{n} "))
            .unwrap_or_default();
        let name = sessions
            .iter()
            .find(|s| s.agent_id == other.agent_id && s.session_id == other.session_id)
            .map(short_peer_label)
            .unwrap_or_else(|| other.session_id.chars().take(8).collect());
        out.push(format!("{arrow} {number}{name} ({})", link.message_count));
    }
    out
}

/// Endpoints directly linked to `session`.
pub fn direct_peers<'a>(
    session: &SessionSnapshot,
    links: &'a [SessionLink],
) -> HashSet<EndpointKey<'a>> {
    links
        .iter()
        .filter_map(|l| {
            if l.source.agent_id == session.agent_id && l.source.session_id == session.session_id {
                Some((l.target.agent_id.as_str(), l.target.session_id.as_str()))
            } else if l.target.agent_id == session.agent_id
                && l.target.session_id == session.session_id
            {
                Some((l.source.agent_id.as_str(), l.source.session_id.as_str()))
            } else {
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{SessionBuilder, link};

    #[test]
    fn short_peer_label_prefers_peer_name() {
        let mut s = SessionBuilder::new("sess-idle-001").build();
        assert_eq!(short_peer_label(&s), "sess-idl");
        s.peer_name = Some("audit".into());
        assert_eq!(short_peer_label(&s), "audit");
    }

    #[test]
    fn peer_labels_show_direction_number_and_message_count() {
        let a = SessionBuilder::new("aaaa").peer("alpha").build();
        let b = SessionBuilder::new("bbbb").peer("beta").build();
        let c = SessionBuilder::new("cccccccccc").build();
        let links = vec![
            link("aaaa", "bbbb", LinkDirection::SourceToTarget, 2),
            link("cccccccccc", "aaaa", LinkDirection::SourceToTarget, 1),
            link("aaaa", "zzzzzzzzzz", LinkDirection::Bidirectional, 4),
            link("bbbb", "cccccccccc", LinkDirection::Bidirectional, 9),
        ];
        let sessions = vec![a.clone(), b, c];
        let numbers = HashMap::from([(("agent-alpha", "bbbb"), 2)]);
        assert_eq!(
            peer_labels(&a, &sessions, &links, &numbers),
            vec!["→ #2 beta (2)", "← cccccccc (1)", "↔ zzzzzzzz (4)"]
        );
    }

    #[test]
    fn direct_peers_collects_both_link_ends() {
        let a = SessionBuilder::new("aaaa").build();
        let links = vec![
            link("aaaa", "bbbb", LinkDirection::SourceToTarget, 1),
            link("cccc", "aaaa", LinkDirection::Bidirectional, 1),
            link("bbbb", "cccc", LinkDirection::Bidirectional, 1),
        ];
        let peers = direct_peers(&a, &links);
        assert_eq!(peers.len(), 2);
        assert!(peers.contains(&("agent-alpha", "bbbb")));
        assert!(peers.contains(&("agent-alpha", "cccc")));
    }
}
