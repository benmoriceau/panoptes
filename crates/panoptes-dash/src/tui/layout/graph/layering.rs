//! Phases 1–2: assign every member to a layer (a row of tiles), top to bottom.
//!
//! - Two members side by side when there is room.
//! - Purely bidirectional clusters: a single row for a short path, otherwise breadth-first
//!   rings around the best-connected "hub".
//! - Clusters with directed links: Eades–Lin–Smyth cycle removal, then longest-path ranking so
//!   senders sit above receivers.
//!
//! Layers wider than the available columns are wrapped onto extra rows.

use super::edges::{EdgeInfo, degree};
use panoptes_dash_protocol::SessionSnapshot;
use std::collections::{BTreeMap, VecDeque};

/// Layers of member indices, top to bottom. `members[i]` is the session of member `i`.
pub(super) fn assign_layers(
    edges: &[EdgeInfo],
    max_cols: usize,
    members: &[&SessionSnapshot],
) -> Vec<Vec<usize>> {
    let n = members.len();
    if n == 2 && max_cols >= 2 {
        return match edges.first() {
            Some(e) => vec![vec![e.u, e.v]],
            None => vec![vec![0, 1]],
        };
    }
    if edges.iter().all(|e| e.bidirectional) {
        layer_undirected(edges, max_cols, members)
    } else {
        layer_directed(n, edges, max_cols)
    }
}

/// A path short enough for one row stays one row; anything else (triangle, star, mesh) is
/// layered by breadth-first distance from the hub.
fn layer_undirected(
    edges: &[EdgeInfo],
    max_cols: usize,
    members: &[&SessionSnapshot],
) -> Vec<Vec<usize>> {
    let n = members.len();
    let max_degree = (0..n).map(|i| degree(edges, i)).max().unwrap_or(0);
    let is_simple_path = edges.len() == n.saturating_sub(1) && max_degree <= 2 && n <= max_cols;
    if is_simple_path {
        return vec![order_path(n, edges)];
    }

    let hub = pick_hub(edges, members);
    let dist = bfs_distances(n, edges, hub);
    // Members unreachable from the hub go on a final row.
    let ranks: Vec<usize> = dist.into_iter().map(|d| d.unwrap_or(n)).collect();
    split_oversized_layers(group_by_rank(&ranks), max_cols, edges)
}

/// Highest degree, then open over closed, then earliest started; remaining ties go to the
/// highest index.
fn pick_hub(edges: &[EdgeInfo], members: &[&SessionSnapshot]) -> usize {
    (0..members.len())
        .max_by(|&a, &b| {
            let (sa, sb) = (members[a], members[b]);
            degree(edges, a)
                .cmp(&degree(edges, b))
                .then_with(|| sa.status.is_open().cmp(&sb.status.is_open()))
                .then_with(|| sb.started_at_ms.cmp(&sa.started_at_ms))
        })
        .unwrap_or(0)
}

/// Hop count from `start` over undirected edges; `None` if unreachable.
fn bfs_distances(n: usize, edges: &[EdgeInfo], start: usize) -> Vec<Option<usize>> {
    let adjacency = undirected_adjacency(n, edges);
    let mut dist = vec![None; n];
    dist[start] = Some(0);
    let mut queue = VecDeque::from([(start, 0)]);
    while let Some((node, d)) = queue.pop_front() {
        for &next in &adjacency[node] {
            if dist[next].is_none() {
                dist[next] = Some(d + 1);
                queue.push_back((next, d + 1));
            }
        }
    }
    dist
}

fn undirected_adjacency(n: usize, edges: &[EdgeInfo]) -> Vec<Vec<usize>> {
    let mut adjacency = vec![Vec::new(); n];
    for e in edges {
        adjacency[e.u].push(e.v);
        adjacency[e.v].push(e.u);
    }
    adjacency
}

/// Walks the path from one end (falling back to member 0), then appends unvisited members.
fn order_path(n: usize, edges: &[EdgeInfo]) -> Vec<usize> {
    let adjacency = undirected_adjacency(n, edges);
    let start = (0..n).find(|&i| adjacency[i].len() <= 1).unwrap_or(0);
    let mut visited = vec![false; n];
    let mut out = Vec::with_capacity(n);
    let mut current = Some(start);
    while let Some(u) = current {
        visited[u] = true;
        out.push(u);
        current = adjacency[u].iter().copied().find(|&v| !visited[v]);
    }
    out.extend((0..n).filter(|&i| !visited[i]));
    out
}

/// Ranks members along the directed links (cycles broken), then pulls bidirectional peers of a
/// ranked member onto its row.
fn layer_directed(n: usize, edges: &[EdgeInfo], max_cols: usize) -> Vec<Vec<usize>> {
    let directed: Vec<(usize, usize)> = edges
        .iter()
        .filter(|e| !e.bidirectional)
        .map(|e| (e.u, e.v))
        .collect();
    let order = eades_lin_smyth_order(n, &directed);
    let mut ranks = longest_path_ranks(n, &order, &directed);
    align_bidirectional_peers(&mut ranks, edges, &directed);
    split_oversized_layers(group_by_rank(&ranks), max_cols, edges)
}

/// Eades–Lin–Smyth greedy ordering: sinks go to the end, sources to the front, otherwise the
/// member with the largest out-minus-in degree goes to the front. Orienting every directed
/// link along this order yields a DAG that reverses few links.
fn eades_lin_smyth_order(n: usize, directed: &[(usize, usize)]) -> Vec<usize> {
    let mut remaining = vec![true; n];
    let mut front: Vec<usize> = Vec::new();
    let mut back: Vec<usize> = Vec::new();

    let out_degree = |node: usize, remaining: &[bool]| {
        directed
            .iter()
            .filter(|&&(a, b)| a == node && remaining[b])
            .count()
    };
    let in_degree = |node: usize, remaining: &[bool]| {
        directed
            .iter()
            .filter(|&&(a, b)| b == node && remaining[a])
            .count()
    };

    while remaining.contains(&true) {
        let mut progressed = true;
        while progressed {
            progressed = false;
            let sinks: Vec<usize> = (0..n)
                .filter(|&v| remaining[v] && out_degree(v, &remaining) == 0)
                .collect();
            for s in sinks {
                remaining[s] = false;
                back.push(s);
                progressed = true;
            }
            let sources: Vec<usize> = (0..n)
                .filter(|&v| remaining[v] && in_degree(v, &remaining) == 0)
                .collect();
            for s in sources {
                remaining[s] = false;
                front.push(s);
                progressed = true;
            }
        }

        // `out_a - in_a` compared without signed arithmetic: `out_a + in_b` vs `out_b + in_a`.
        let pick = (0..n).filter(|&v| remaining[v]).max_by(|&a, &b| {
            let (out_a, in_a) = (out_degree(a, &remaining), in_degree(a, &remaining));
            let (out_b, in_b) = (out_degree(b, &remaining), in_degree(b, &remaining));
            (out_a + in_b)
                .cmp(&(out_b + in_a))
                .then_with(|| (out_a + in_a).cmp(&(out_b + in_b)))
                .then_with(|| b.cmp(&a))
        });
        if let Some(pick) = pick {
            remaining[pick] = false;
            front.push(pick);
        }
    }

    back.reverse();
    front.extend(back);
    front
}

/// Rank = length of the longest directed path reaching the member, with every link oriented
/// along `order` (a topological order of the resulting DAG).
fn longest_path_ranks(n: usize, order: &[usize], directed: &[(usize, usize)]) -> Vec<usize> {
    let mut position = vec![0usize; n];
    for (idx, &node) in order.iter().enumerate() {
        position[node] = idx;
    }
    let mut successors = vec![Vec::new(); n];
    for &(u, v) in directed {
        if position[u] < position[v] {
            successors[u].push(v);
        } else {
            successors[v].push(u);
        }
    }

    let mut rank = vec![0usize; n];
    for &u in order {
        for &v in &successors[u] {
            rank[v] = rank[v].max(rank[u] + 1);
        }
    }
    rank
}

/// For `a <-> b` where one side is ranked below the top and the other sits on the top row
/// without directed outgoing links, moves the latter onto the former's row.
fn align_bidirectional_peers(ranks: &mut [usize], edges: &[EdgeInfo], directed: &[(usize, usize)]) {
    let out_degree = |node: usize| directed.iter().filter(|&&(x, _)| x == node).count();
    for e in edges.iter().filter(|e| e.bidirectional) {
        if ranks[e.u] > 0 && ranks[e.v] == 0 && out_degree(e.v) == 0 {
            ranks[e.v] = ranks[e.u];
        } else if ranks[e.v] > 0 && ranks[e.u] == 0 && out_degree(e.u) == 0 {
            ranks[e.u] = ranks[e.v];
        }
    }
}

/// Members grouped by rank, ascending; members keep index order within a rank.
fn group_by_rank(ranks: &[usize]) -> Vec<Vec<usize>> {
    let mut by_rank: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (node, &rank) in ranks.iter().enumerate() {
        by_rank.entry(rank).or_default().push(node);
    }
    by_rank.into_values().collect()
}

/// Wraps layers wider than `max_cols` onto consecutive rows. Before wrapping a layer of three
/// or more, its members are sorted by descending degree so the best connected come first.
fn split_oversized_layers(
    raw_layers: Vec<Vec<usize>>,
    max_cols: usize,
    edges: &[EdgeInfo],
) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    for mut layer in raw_layers {
        if layer.len() >= 3 && layer.len() > max_cols {
            layer.sort_by(|&a, &b| {
                degree(edges, b)
                    .cmp(&degree(edges, a))
                    .then_with(|| a.cmp(&b))
            });
        }
        out.extend(layer.chunks(max_cols.max(1)).map(<[usize]>::to_vec));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::edges::edge;
    use super::*;
    use crate::test_support::session;
    use panoptes_dash_protocol::SessionStatus;

    fn members(n: usize) -> Vec<SessionSnapshot> {
        (0..n)
            .map(|i| {
                session(&format!("s{i}"))
                    .started_at(100 * (u64::try_from(i).unwrap() + 1))
                    .build()
            })
            .collect()
    }

    fn layers(
        edges: &[EdgeInfo],
        max_cols: usize,
        sessions: &[SessionSnapshot],
    ) -> Vec<Vec<usize>> {
        let refs: Vec<&SessionSnapshot> = sessions.iter().collect();
        assign_layers(edges, max_cols, &refs)
    }

    #[test]
    fn two_members_share_a_row_in_link_order_when_there_is_room() {
        assert_eq!(layers(&[edge(1, 0, false)], 2, &members(2)), [vec![1, 0]]);
    }

    #[test]
    fn two_unlinked_members_share_a_row() {
        assert_eq!(layers(&[], 3, &members(2)), [vec![0, 1]]);
    }

    #[test]
    fn two_members_stack_in_a_single_column() {
        assert_eq!(
            layers(&[edge(0, 1, false)], 1, &members(2)),
            [vec![0], vec![1]]
        );
    }

    #[test]
    fn short_bidirectional_path_is_one_row_in_path_order() {
        let edges = [edge(0, 2, true), edge(2, 1, true)];
        assert_eq!(layers(&edges, 3, &members(3)), [vec![0, 2, 1]]);
    }

    #[test]
    fn bidirectional_triangle_puts_the_hub_on_top() {
        let edges = [edge(0, 1, true), edge(1, 2, true), edge(0, 2, true)];
        // Equal degrees and statuses: the earliest started member (0) is the hub.
        assert_eq!(layers(&edges, 3, &members(3)), [vec![0], vec![1, 2]]);
    }

    #[test]
    fn hub_prefers_open_sessions() {
        let mut sessions = members(3);
        sessions[0].status = SessionStatus::Close;
        let edges = [edge(0, 1, true), edge(1, 2, true), edge(0, 2, true)];
        assert_eq!(layers(&edges, 3, &sessions), [vec![1], vec![0, 2]]);
    }

    #[test]
    fn unreachable_members_go_on_the_last_row() {
        let edges = [edge(0, 1, true), edge(1, 2, true), edge(0, 2, true)];
        assert_eq!(
            layers(&edges, 3, &members(4)),
            [vec![0], vec![1, 2], vec![3]]
        );
    }

    #[test]
    fn directed_links_rank_senders_above_receivers() {
        // Diamond a -> {b, c} -> d plus a skip link a -> d.
        let edges = [
            edge(0, 1, false),
            edge(0, 2, false),
            edge(1, 3, false),
            edge(2, 3, false),
            edge(0, 3, false),
        ];
        assert_eq!(
            layers(&edges, 3, &members(4)),
            [vec![0], vec![1, 2], vec![3]]
        );
    }

    #[test]
    fn directed_cycle_is_broken_into_a_chain() {
        let edges = [edge(0, 1, false), edge(1, 2, false), edge(2, 0, false)];
        let result = layers(&edges, 3, &members(3));
        assert_eq!(result.len(), 3);
        assert!(result.iter().all(|layer| layer.len() == 1));
    }

    #[test]
    fn bidirectional_peer_joins_its_ranked_partner() {
        // a -> b, b <-> c: c has no directed links, so it moves next to b.
        let edges = [edge(0, 1, false), edge(1, 2, true)];
        assert_eq!(layers(&edges, 3, &members(3)), [vec![0], vec![1, 2]]);
    }

    #[test]
    fn oversized_layer_wraps_best_connected_first() {
        let edges = [
            edge(0, 1, false),
            edge(0, 2, false),
            edge(0, 3, false),
            edge(2, 3, true),
        ];
        assert_eq!(
            layers(&edges, 2, &members(4)),
            [vec![0], vec![2, 3], vec![1]]
        );
    }

    #[test]
    fn order_path_starts_at_the_lowest_end_and_appends_strays() {
        // Path 1 - 2 - 0 plus isolated 3: both 0 and 1 are ends; 0 comes first.
        let edges = [edge(1, 2, true), edge(2, 0, true)];
        assert_eq!(order_path(4, &edges), [0, 2, 1, 3]);
    }

    #[test]
    fn eades_lin_smyth_order_is_topological_for_a_dag() {
        let directed = [(2, 0), (0, 1), (2, 1)];
        let order = eades_lin_smyth_order(3, &directed);
        let pos = |n: usize| order.iter().position(|&x| x == n).unwrap();
        assert!(directed.iter().all(|&(u, v)| pos(u) < pos(v)), "{order:?}");
    }
}
