//! Cluster links expressed between local member indices.

use panoptes_dash_protocol::{LinkDirection, SessionGroup, SessionSnapshot};
use std::collections::HashMap;

/// A link between two members of the cluster, by local member index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EdgeInfo {
    /// Source member (`u -> v` for directed links).
    pub u: usize,
    /// Target member.
    pub v: usize,
    pub bidirectional: bool,
    pub message_count: usize,
    /// Touches the selected tile; drawn on top in the highlight colour.
    pub highlighted: bool,
}

impl EdgeInfo {
    pub(super) fn touches(&self, node: usize) -> bool {
        self.u == node || self.v == node
    }
}

/// Number of edges touching `node`.
pub(super) fn degree(edges: &[EdgeInfo], node: usize) -> usize {
    edges.iter().filter(|e| e.touches(node)).count()
}

/// Maps `group.links` onto member indices, dropping self-loops and links whose endpoints are
/// not among `members` (indices into `visible_sessions`).
///
/// The returned edges are sorted by canonical undirected endpoint pair `(u.min(v), u.max(v))`
/// so link activity order from `group.links` never leaks into layout.
pub(super) fn collect_edges(
    group: &SessionGroup,
    visible_sessions: &[SessionSnapshot],
    members: &[usize],
    selected_visible_idx: Option<usize>,
) -> Vec<EdgeInfo> {
    let local_by_endpoint: HashMap<(&str, &str), usize> = members
        .iter()
        .enumerate()
        .map(|(local, &visible)| {
            let s = &visible_sessions[visible];
            ((s.agent_id.as_str(), s.session_id.as_str()), local)
        })
        .collect();
    let local =
        |agent_id: &str, session_id: &str| local_by_endpoint.get(&(agent_id, session_id)).copied();

    let mut edges: Vec<EdgeInfo> = group
        .links
        .iter()
        .filter_map(|link| {
            let u = local(&link.source.agent_id, &link.source.session_id)?;
            let v = local(&link.target.agent_id, &link.target.session_id)?;
            if u == v {
                return None;
            }
            let highlighted =
                selected_visible_idx.is_some_and(|sel| members[u] == sel || members[v] == sel);
            Some(EdgeInfo {
                u,
                v,
                bidirectional: link.direction == LinkDirection::Bidirectional,
                message_count: link.message_count,
                highlighted,
            })
        })
        .collect();
    edges.sort_by_key(|e| (e.u.min(e.v), e.u.max(e.v)));
    edges
}

#[cfg(test)]
pub(super) fn edge(u: usize, v: usize, bidirectional: bool) -> EdgeInfo {
    EdgeInfo {
        u,
        v,
        bidirectional,
        message_count: 1,
        highlighted: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{endpoint, link, session};

    fn group(links: Vec<panoptes_dash_protocol::SessionLink>) -> SessionGroup {
        SessionGroup {
            group_id: "g".into(),
            members: vec![endpoint("a"), endpoint("b")],
            links,
            last_activity_ms: 0,
        }
    }

    #[test]
    fn maps_endpoints_to_member_indices() {
        let sessions = vec![
            session("x").build(),
            session("a").build(),
            session("b").build(),
        ];
        let g = group(vec![link("b", "a", LinkDirection::SourceToTarget, 4)]);
        let edges = collect_edges(&g, &sessions, &[1, 2], None);
        assert_eq!(
            edges,
            [EdgeInfo {
                u: 1,
                v: 0,
                bidirectional: false,
                message_count: 4,
                highlighted: false,
            }]
        );
    }

    #[test]
    fn drops_self_loops_and_outside_endpoints() {
        let sessions = vec![session("a").build(), session("b").build()];
        let g = group(vec![
            link("a", "a", LinkDirection::Bidirectional, 1),
            link("a", "outside", LinkDirection::SourceToTarget, 1),
        ]);
        assert!(collect_edges(&g, &sessions, &[0, 1], None).is_empty());
    }

    #[test]
    fn highlights_edges_touching_the_selected_tile() {
        let sessions = vec![
            session("a").build(),
            session("b").build(),
            session("c").build(),
        ];
        let g = group(vec![
            link("a", "b", LinkDirection::Bidirectional, 1),
            link("b", "c", LinkDirection::Bidirectional, 1),
        ]);
        let edges = collect_edges(&g, &sessions, &[0, 1, 2], Some(0));
        let highlighted: Vec<bool> = edges.iter().map(|e| e.highlighted).collect();
        assert_eq!(highlighted, [true, false]);
    }

    #[test]
    fn degree_counts_both_directions() {
        let edges = [edge(0, 1, false), edge(2, 0, true), edge(1, 2, false)];
        assert_eq!(degree(&edges, 0), 2);
    }

    #[test]
    fn canonicalizes_edge_order_by_undirected_pair() {
        let sessions = vec![
            session("a").build(),
            session("b").build(),
            session("c").build(),
        ];
        let g = group(vec![
            link("c", "b", LinkDirection::SourceToTarget, 9),
            link("c", "a", LinkDirection::Bidirectional, 2),
            link("b", "a", LinkDirection::SourceToTarget, 1),
        ]);
        let edges = collect_edges(&g, &sessions, &[0, 1, 2], None);
        let pairs: Vec<(usize, usize)> = edges.iter().map(|e| (e.u, e.v)).collect();
        // Sorted by (min, max): (0,1), (0,2), (1,2), preserving original (u, v) for arrows.
        assert_eq!(pairs, [(1, 0), (2, 0), (2, 1)]);
    }
}
