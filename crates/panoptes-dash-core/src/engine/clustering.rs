//! Detection of communication clusters (connected sessions) and the published session order.

use panoptes_dash_protocol::{SessionEndpoint, SessionGroup, SessionLink, SessionSnapshot};
use std::cmp::{Ordering, Reverse};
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

/// The links of each of `components`, in the order of `links`.
fn links_by_component(
    links: &[SessionLink],
    components: &[BTreeSet<&SessionEndpoint>],
) -> Vec<Vec<SessionLink>> {
    let component_of: HashMap<&SessionEndpoint, usize> = components
        .iter()
        .enumerate()
        .flat_map(|(index, members)| members.iter().map(move |&member| (member, index)))
        .collect();
    let mut out = vec![Vec::new(); components.len()];
    for link in links {
        // Both ends of a link are in the same component.
        if let Some(&index) = component_of.get(&link.source) {
            out[index].push(link.clone());
        }
    }
    out
}

/// Member order inside a cluster: earliest arrival first (oldest/parent first),
/// tie-breaking by endpoint ascending.
fn member_order(
    arrival_seq: &HashMap<SessionEndpoint, u64>,
) -> impl Fn(&&SessionEndpoint, &&SessionEndpoint) -> Ordering + '_ {
    move |a, b| {
        let seq = |ep: &SessionEndpoint| arrival_seq.get(ep).copied().unwrap_or(u64::MAX);
        seq(a).cmp(&seq(b)).then_with(|| a.cmp(b))
    }
}

/// Groups linked sessions into clusters and tags each member's `group_id`.
///
/// Clusters are ordered by their highest member arrival sequence descending (tie-breaking by
/// `group_id` ascending), and members within each cluster by arrival sequence ascending.
/// Every session's previous `group_id` is cleared first.
pub(super) fn build_clusters(
    sessions: &mut SessionMap,
    links: &[SessionLink],
    arrival_seq: &HashMap<SessionEndpoint, u64>,
) -> Vec<SessionGroup> {
    for session in sessions.values_mut() {
        session.group_id = None;
    }
    let adj = adjacency(links);
    let components = components(&adj);
    let links_by_component = links_by_component(links, &components);
    let mut clusters: Vec<(u64, SessionGroup)> = components
        .into_iter()
        .zip(links_by_component)
        .filter_map(|(component, cluster_links)| {
            let smallest = (*component.first()?).clone();
            let mut members: Vec<&SessionEndpoint> = component.iter().copied().collect();
            members.sort_by(member_order(arrival_seq));
            let max_seq = members
                .iter()
                .filter_map(|ep| arrival_seq.get(*ep).copied())
                .max()
                .unwrap_or(0);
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
            Some((max_seq, group))
        })
        .collect();

    clusters.sort_by(|(seq_a, a), (seq_b, b)| {
        seq_b.cmp(seq_a).then_with(|| a.group_id.cmp(&b.group_id))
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
/// order), then unclustered sessions by arrival sequence descending (newest first,
/// tie-breaking by endpoint ascending).
pub(super) fn order_sessions(
    sessions: SessionMap,
    clusters: &[SessionGroup],
    arrival_seq: &HashMap<SessionEndpoint, u64>,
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
    let mut keyed: Vec<_> = sessions
        .into_iter()
        .map(|(endpoint, session)| {
            let place = match rank.get(&endpoint) {
                Some(&(cluster, member)) => Place::Clustered { cluster, member },
                None => {
                    let seq = arrival_seq.get(&endpoint).copied().unwrap_or(0);
                    Place::Unclustered(Reverse(seq), endpoint)
                }
            };
            (place, session)
        })
        .collect();
    keyed.sort_by(|(a, _), (b, _)| a.cmp(b));
    keyed.into_iter().map(|(_, session)| session).collect()
}

/// Where a session goes in the published order; smaller places come first.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Clustered { cluster: usize, member: usize },
    Unclustered(Reverse<u64>, SessionEndpoint),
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

    fn seqs(entries: &[(&str, u64)]) -> HashMap<SessionEndpoint, u64> {
        entries
            .iter()
            .map(|&(id, seq)| (endpoint("ag", id), seq))
            .collect()
    }

    fn ids(sessions: &[SessionSnapshot]) -> Vec<&str> {
        sessions.iter().map(|s| s.session_id.as_str()).collect()
    }

    #[test]
    fn no_links_means_no_clusters() {
        let mut sessions = map(vec![session("ag", "a").build()]);
        assert!(build_clusters(&mut sessions, &[], &seqs(&[("a", 0)])).is_empty());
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
        let arrival = seqs(&[("b", 0), ("a", 1), ("c", 2)]);
        let clusters = build_clusters(&mut sessions, &links, &arrival);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].group_id, "cluster:ag/a");
        assert!(
            sessions
                .values()
                .all(|s| s.group_id.as_deref() == Some("cluster:ag/a"))
        );
    }

    #[test]
    fn cluster_order_follows_max_arrival_seq_not_activity_or_status() {
        let sessions = map(vec![
            session("ag", "a1").status(SessionStatus::Close).build(),
            session("ag", "a2").status(SessionStatus::Close).build(),
            session("ag", "b1").status(SessionStatus::Working).build(),
            session("ag", "b2").status(SessionStatus::Working).build(),
        ]);
        // Cluster a has higher max arrival seq (3) than cluster b (1), even though
        // cluster a is all-closed and less recently active.
        let arrival = seqs(&[("b1", 0), ("b2", 1), ("a1", 2), ("a2", 3)]);
        let ids_with = |a_at: u64, b_at: u64| {
            let mut sessions = sessions.clone();
            let links = [
                link("ag", "a1", "a2", Bidirectional).at(a_at).build(),
                link("ag", "b1", "b2", Bidirectional).at(b_at).build(),
            ];
            build_clusters(&mut sessions, &links, &arrival)
                .into_iter()
                .map(|g| g.group_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids_with(100, 900), vec!["cluster:ag/a1", "cluster:ag/b1"]);
        assert_eq!(ids_with(900, 100), vec!["cluster:ag/a1", "cluster:ag/b1"]);
    }

    #[test]
    fn cluster_members_order_by_arrival_seq_ascending_regardless_of_degree_or_status() {
        let mut sessions = map(vec![
            session("ag", "a").status(SessionStatus::Close).build(),
            session("ag", "b").status(SessionStatus::Working).build(),
            session("ag", "c").status(SessionStatus::Idle).build(),
        ]);
        // `b` has degree 2 and is open, while `a` has degree 1 and is closed,
        // yet `a` arrived first so it stays first.
        let links = [
            link("ag", "b", "a", Bidirectional).build(),
            link("ag", "b", "c", SourceToTarget).build(),
        ];
        let arrival = seqs(&[("a", 0), ("b", 1), ("c", 2)]);
        let clusters = build_clusters(&mut sessions, &links, &arrival);
        let members: Vec<&str> = clusters[0]
            .members
            .iter()
            .map(|m| m.session_id.as_str())
            .collect();
        assert_eq!(members, vec!["a", "b", "c"]);
        assert_eq!(clusters[0].links.len(), 2);
    }

    #[test]
    fn each_cluster_gets_its_own_links_in_their_order() {
        let mut sessions = map(["a", "b", "c", "x", "y"]
            .map(|id| session("ag", id).build())
            .to_vec());
        let links = [
            link("ag", "b", "c", SourceToTarget).build(),
            link("ag", "x", "y", Bidirectional).build(),
            link("ag", "a", "b", SourceToTarget).build(),
            link("ag", "c", "a", SourceToTarget).build(),
        ];
        let arrival = seqs(&[("a", 0), ("b", 1), ("c", 2), ("x", 3), ("y", 4)]);
        let clusters = build_clusters(&mut sessions, &links, &arrival);
        assert_eq!(clusters.len(), 2);
        assert_eq!(clusters[0].links, links[1..2]);
        assert_eq!(
            clusters[1].links,
            [links[0].clone(), links[2].clone(), links[3].clone()]
        );
    }

    #[test]
    fn rebuilding_clears_stale_group_ids() {
        let mut sessions = map(vec![session("ag", "a").build(), session("ag", "b").build()]);
        let arrival = seqs(&[("a", 0), ("b", 1)]);
        build_clusters(
            &mut sessions,
            &[link("ag", "a", "b", Bidirectional).build()],
            &arrival,
        );
        build_clusters(&mut sessions, &[], &arrival);
        assert!(sessions.values().all(|s| s.group_id.is_none()));
    }

    #[test]
    fn ordering_puts_clusters_first_then_unclustered_by_arrival_seq_descending() {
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
            session("ag", "u-old")
                .status(SessionStatus::Working)
                .started(Some(999))
                .updated(999)
                .build(),
            session("ag", "u-mid")
                .status(SessionStatus::Close)
                .started(Some(1))
                .updated(1)
                .build(),
            session("ag", "u-new")
                .status(SessionStatus::Close)
                .started(Some(2))
                .updated(2)
                .build(),
        ]);
        let arrival = seqs(&[
            ("c1", 0),
            ("c2", 1),
            ("o1", 2),
            ("o2", 3),
            ("u-old", 4),
            ("u-mid", 5),
            ("u-new", 6),
        ]);
        let links = [
            link("ag", "c1", "c2", Bidirectional).at(900).build(),
            link("ag", "o1", "o2", SourceToTarget).at(500).build(),
        ];
        let clusters = build_clusters(&mut sessions, &links, &arrival);
        let ordered = order_sessions(sessions, &clusters, &arrival);
        assert_eq!(
            ids(&ordered),
            vec!["o1", "o2", "c1", "c2", "u-new", "u-mid", "u-old"]
        );
    }
}
