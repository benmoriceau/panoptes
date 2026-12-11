//! Detection of communication clusters (connected sessions) and the published session order.

use panoptes_dash_protocol::{SessionEndpoint, SessionGroup, SessionLink, SessionSnapshot};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

/// Sessions keyed by endpoint.
pub(super) type SessionMap = HashMap<SessionEndpoint, SessionSnapshot>;

/// Stable identifier of the cluster whose smallest member is `smallest`.
///
/// Derived from membership rather than rank, so it does not change when activity reorders
/// the clusters.
pub(super) fn cluster_id(smallest: &SessionEndpoint) -> String {
    format!("cluster:{}/{}", smallest.agent_id, smallest.session_id)
}

/// Undirected adjacency between linked sessions.
type Adjacency<'a> = HashMap<&'a SessionEndpoint, Vec<&'a SessionEndpoint>>;

fn adjacency(links: &[SessionLink]) -> Adjacency<'_> {
    let mut adj: Adjacency<'_> = HashMap::new();
    for link in links {
        adj.entry(&link.source).or_default().push(&link.target);
        adj.entry(&link.target).or_default().push(&link.source);
    }
    adj
}

/// Connected components of two or more sessions, each sorted by endpoint.
fn components<'a>(adj: &Adjacency<'a>) -> Vec<BTreeSet<&'a SessionEndpoint>> {
    let starts: BTreeSet<&SessionEndpoint> = adj.keys().copied().collect();
    let mut visited: HashSet<&SessionEndpoint> = HashSet::new();
    let mut out = Vec::new();
    for start in starts {
        if !visited.insert(start) {
            continue;
        }
        let mut component = BTreeSet::new();
        let mut queue = VecDeque::from([start]);
        while let Some(current) = queue.pop_front() {
            component.insert(current);
            for &next in adj.get(current).into_iter().flatten() {
                if visited.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        if component.len() >= 2 {
            out.push(component);
        }
    }
    out
}

/// Member order inside a cluster: hubs (most links) first, then open sessions, then oldest.
fn member_order(
    adj: &Adjacency<'_>,
    sessions: &SessionMap,
) -> impl Fn(&&SessionEndpoint, &&SessionEndpoint) -> Ordering {
    move |a, b| {
        let degree = |ep: &SessionEndpoint| adj.get(ep).map_or(0, Vec::len);
        let open = |ep: &SessionEndpoint| sessions.get(ep).is_some_and(|s| s.status.is_open());
        let started = |ep: &SessionEndpoint| {
            sessions
                .get(ep)
                .and_then(|s| s.started_at_ms)
                .unwrap_or(u64::MAX)
        };
        degree(b)
            .cmp(&degree(a))
            .then_with(|| open(b).cmp(&open(a)))
            .then_with(|| started(a).cmp(&started(b)))
            .then_with(|| a.cmp(b))
    }
}

/// Groups linked sessions into clusters and tags each member's `group_id`.
///
/// Clusters with an open member come first, then the most recently active. Every session's
/// previous `group_id` is cleared first.
pub(super) fn build_clusters(
    sessions: &mut SessionMap,
    links: &[SessionLink],
) -> Vec<SessionGroup> {
    for session in sessions.values_mut() {
        session.group_id = None;
    }
    let adj = adjacency(links);
    let mut clusters: Vec<(bool, SessionGroup)> = components(&adj)
        .into_iter()
        .filter_map(|component| {
            let smallest = (*component.first()?).clone();
            let mut members: Vec<&SessionEndpoint> = component.iter().copied().collect();
            members.sort_by(member_order(&adj, sessions));
            let cluster_links: Vec<SessionLink> = links
                .iter()
                .filter(|l| component.contains(&l.source) && component.contains(&l.target))
                .cloned()
                .collect();
            let has_open = members
                .iter()
                .any(|ep| sessions.get(*ep).is_some_and(|s| s.status.is_open()));
            let group = SessionGroup {
                group_id: cluster_id(&smallest),
                members: members.into_iter().cloned().collect(),
                last_activity_ms: cluster_links
                    .iter()
                    .map(|l| l.last_activity_ms)
                    .max()
                    .unwrap_or(0),
                links: cluster_links,
            };
            Some((has_open, group))
        })
        .collect();

    clusters.sort_by(|(open_a, a), (open_b, b)| {
        open_b
            .cmp(open_a)
            .then_with(|| b.last_activity_ms.cmp(&a.last_activity_ms))
            .then_with(|| a.group_id.cmp(&b.group_id))
    });

    clusters
        .into_iter()
        .map(|(_, group)| {
            for member in &group.members {
                if let Some(session) = sessions.get_mut(member) {
                    session.group_id = Some(group.group_id.clone());
                }
            }
            group
        })
        .collect()
}

/// Orders sessions for publishing: clustered sessions first (in cluster order, then member
/// order), then unclustered open sessions (newest first), then unclustered closed sessions
/// (most recently updated first).
pub(super) fn order_sessions(
    sessions: SessionMap,
    clusters: &[SessionGroup],
) -> Vec<SessionSnapshot> {
    let rank: HashMap<&SessionEndpoint, (usize, usize)> = clusters
        .iter()
        .enumerate()
        .flat_map(|(ci, cluster)| {
            cluster
                .members
                .iter()
                .enumerate()
                .map(move |(mi, ep)| (ep, (ci, mi)))
        })
        .collect();
    let rank_of = |s: &SessionSnapshot| {
        rank.get(&SessionEndpoint {
            agent_id: s.agent_id.clone(),
            session_id: s.session_id.clone(),
        })
        .copied()
    };

    let mut keyed: Vec<(Option<(usize, usize)>, SessionSnapshot)> =
        sessions.into_values().map(|s| (rank_of(&s), s)).collect();
    keyed.sort_by(|(ra, a), (rb, b)| match (ra, rb) {
        (Some(ra), Some(rb)) => ra.cmp(rb),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => unclustered_order(a, b),
    });
    keyed.into_iter().map(|(_, s)| s).collect()
}

fn unclustered_order(a: &SessionSnapshot, b: &SessionSnapshot) -> Ordering {
    let open_a = a.status.is_open();
    let open_b = b.status.is_open();
    open_b
        .cmp(&open_a)
        .then_with(|| {
            if open_a {
                b.started_at_ms
                    .unwrap_or(b.updated_at_ms)
                    .cmp(&a.started_at_ms.unwrap_or(a.updated_at_ms))
            } else {
                b.updated_at_ms.cmp(&a.updated_at_ms)
            }
        })
        .then_with(|| a.session_id.cmp(&b.session_id))
        .then_with(|| a.agent_id.cmp(&b.agent_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{endpoint, link, session};
    use panoptes_dash_protocol::LinkDirection::{Bidirectional, SourceToTarget};
    use panoptes_dash_protocol::SessionStatus;

    fn map(sessions: Vec<SessionSnapshot>) -> SessionMap {
        sessions
            .into_iter()
            .map(|s| (endpoint(&s.agent_id, &s.session_id), s))
            .collect()
    }

    fn ids(sessions: &[SessionSnapshot]) -> Vec<&str> {
        sessions.iter().map(|s| s.session_id.as_str()).collect()
    }

    #[test]
    fn no_links_means_no_clusters() {
        let mut sessions = map(vec![session("ag", "a").build()]);
        assert!(build_clusters(&mut sessions, &[]).is_empty());
    }

    #[test]
    fn cluster_id_is_derived_from_the_smallest_member() {
        let mut sessions = map(vec![
            session("ag", "b").build(),
            session("ag", "a").build(),
            session("ag", "c").build(),
        ]);
        let links = [
            link("ag", "c", "b", SourceToTarget).build(),
            link("ag", "b", "a", SourceToTarget).build(),
        ];
        let clusters = build_clusters(&mut sessions, &links);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].group_id, "cluster:ag/a");
        assert!(
            sessions
                .values()
                .all(|s| s.group_id.as_deref() == Some("cluster:ag/a"))
        );
    }

    #[test]
    fn cluster_ids_do_not_change_when_activity_reorders_clusters() {
        let sessions = map(["a1", "a2", "b1", "b2"]
            .into_iter()
            .map(|id| session("ag", id).build())
            .collect());
        let ids_with = |a_at: u64, b_at: u64| {
            let mut sessions = sessions.clone();
            let links = [
                link("ag", "a1", "a2", Bidirectional).at(a_at).build(),
                link("ag", "b1", "b2", Bidirectional).at(b_at).build(),
            ];
            build_clusters(&mut sessions, &links)
                .into_iter()
                .map(|g| g.group_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids_with(900, 100), vec!["cluster:ag/a1", "cluster:ag/b1"]);
        assert_eq!(ids_with(100, 900), vec!["cluster:ag/b1", "cluster:ag/a1"]);
    }

    #[test]
    fn hub_member_comes_first() {
        let mut sessions = map(vec![
            session("ag", "a").started(Some(100)).build(),
            session("ag", "b").started(Some(200)).build(),
            session("ag", "c").started(Some(300)).build(),
        ]);
        let links = [
            link("ag", "b", "a", Bidirectional).build(),
            link("ag", "b", "c", SourceToTarget).build(),
        ];
        let clusters = build_clusters(&mut sessions, &links);
        let members: Vec<&str> = clusters[0]
            .members
            .iter()
            .map(|m| m.session_id.as_str())
            .collect();
        assert_eq!(members, vec!["b", "a", "c"]);
        assert_eq!(clusters[0].links.len(), 2);
    }

    #[test]
    fn clusters_with_an_open_member_rank_before_more_active_closed_ones() {
        let mut sessions = map(vec![
            session("ag", "c1").status(SessionStatus::Close).build(),
            session("ag", "c2").status(SessionStatus::Close).build(),
            session("ag", "o1").build(),
            session("ag", "o2").build(),
        ]);
        let links = [
            link("ag", "c1", "c2", Bidirectional).at(900).build(),
            link("ag", "o1", "o2", SourceToTarget).at(500).build(),
        ];
        let clusters = build_clusters(&mut sessions, &links);
        let order: Vec<&str> = clusters.iter().map(|g| g.group_id.as_str()).collect();
        assert_eq!(order, vec!["cluster:ag/o1", "cluster:ag/c1"]);
        assert_eq!(clusters[1].last_activity_ms, 900);
    }

    #[test]
    fn rebuilding_clears_stale_group_ids() {
        let mut sessions = map(vec![session("ag", "a").build(), session("ag", "b").build()]);
        build_clusters(
            &mut sessions,
            &[link("ag", "a", "b", Bidirectional).build()],
        );
        build_clusters(&mut sessions, &[]);
        assert!(sessions.values().all(|s| s.group_id.is_none()));
    }

    #[test]
    fn ordering_puts_clusters_first_then_open_then_closed() {
        let mut sessions = map(vec![
            session("ag", "c1")
                .status(SessionStatus::Close)
                .started(Some(10))
                .updated(900)
                .build(),
            session("ag", "c2")
                .status(SessionStatus::Close)
                .started(Some(20))
                .updated(900)
                .build(),
            session("ag", "o2")
                .status(SessionStatus::Working)
                .started(Some(200))
                .build(),
            session("ag", "o1").started(Some(100)).build(),
            session("ag", "u-closed-old")
                .status(SessionStatus::Close)
                .started(Some(1))
                .updated(50)
                .build(),
            session("ag", "u-closed-new")
                .status(SessionStatus::Close)
                .started(Some(2))
                .updated(400)
                .build(),
            session("ag", "u-open-old")
                .started(Some(50))
                .updated(999)
                .build(),
            session("ag", "u-open-new")
                .status(SessionStatus::Working)
                .started(Some(300))
                .updated(10)
                .build(),
        ]);
        let links = [
            link("ag", "c1", "c2", Bidirectional).at(900).build(),
            link("ag", "o1", "o2", SourceToTarget).at(500).build(),
        ];
        let clusters = build_clusters(&mut sessions, &links);
        let ordered = order_sessions(sessions, &clusters);
        assert_eq!(
            ids(&ordered),
            vec![
                "o1",
                "o2",
                "c1",
                "c2",
                "u-open-new",
                "u-open-old",
                "u-closed-new",
                "u-closed-old"
            ]
        );
    }
}
