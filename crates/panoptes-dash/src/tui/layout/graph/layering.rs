//! Phases 1–2: assign every member to a layer (a row of tiles), top to bottom.
//!
//! Layering is a pure function of `(member count, undirected edge set, max_cols)` so tile
//! positions never jump when link directions, link activity, session statuses, or timestamps
//! change:
//! - Two members sit side by side `[0, 1]` when there is room.
//! - A short simple path (`edges.len() == n - 1`, max degree ≤ 2, `n <= max_cols`) stays on a
//!   single row in canonical path order (starting from the lowest-index endpoint).
//! - Everything else (triangle, star, mesh, longer path) is layered by breadth-first distance
//!   from the hub (highest degree, tie-breaking on lowest member index, which is the
//!   oldest/parent member in arrival order).
//!
//! Layers wider than the available columns are wrapped onto extra rows.

use super::edges::{EdgeInfo, degree};
use std::collections::{BTreeMap, VecDeque};

/// Layers of member indices, top to bottom.
pub(super) fn assign_layers(n: usize, edges: &[EdgeInfo], max_cols: usize) -> Vec<Vec<usize>> {
    if n == 2 && max_cols >= 2 {
        return vec![vec![0, 1]];
    }
    let max_degree = (0..n).map(|i| degree(edges, i)).max().unwrap_or(0);
    let is_simple_path = edges.len() == n.saturating_sub(1) && max_degree <= 2 && n <= max_cols;
    if is_simple_path {
        return vec![order_path(n, edges)];
    }

    let hub = pick_hub(n, edges);
    let dist = bfs_distances(n, edges, hub);
    // Members unreachable from the hub go on a final row.
    let ranks: Vec<usize> = dist.into_iter().map(|d| d.unwrap_or(n)).collect();
    split_oversized_layers(group_by_rank(&ranks), max_cols, edges)
}

/// Highest degree, tie-breaking on lowest member index (oldest/parent first).
fn pick_hub(n: usize, edges: &[EdgeInfo]) -> usize {
    (0..n)
        .max_by(|&a, &b| {
            degree(edges, a)
                .cmp(&degree(edges, b))
                .then_with(|| b.cmp(&a))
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
    for nbrs in &mut adjacency {
        nbrs.sort_unstable();
    }
    adjacency
}

/// Walks the path from its lowest-index endpoint (falling back to member 0), then appends
/// unvisited members.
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

    #[test]
    fn two_members_share_a_row_in_member_order_regardless_of_link_direction() {
        assert_eq!(assign_layers(2, &[edge(1, 0, false)], 2), [vec![0, 1]]);
        assert_eq!(assign_layers(2, &[edge(0, 1, false)], 2), [vec![0, 1]]);
        assert_eq!(assign_layers(2, &[edge(1, 0, true)], 2), [vec![0, 1]]);
    }

    #[test]
    fn two_unlinked_members_share_a_row() {
        assert_eq!(assign_layers(2, &[], 3), [vec![0, 1]]);
    }

    #[test]
    fn two_members_stack_in_a_single_column() {
        assert_eq!(
            assign_layers(2, &[edge(0, 1, false)], 1),
            [vec![0], vec![1]]
        );
    }

    #[test]
    fn short_simple_path_is_one_row_regardless_of_direction() {
        let directed = [edge(0, 2, false), edge(2, 1, false)];
        let reversed = [edge(1, 2, false), edge(2, 0, false)];
        let bidirectional = [edge(0, 2, true), edge(2, 1, true)];
        assert_eq!(assign_layers(3, &directed, 3), [vec![0, 2, 1]]);
        assert_eq!(assign_layers(3, &reversed, 3), [vec![0, 2, 1]]);
        assert_eq!(assign_layers(3, &bidirectional, 3), [vec![0, 2, 1]]);
    }

    #[test]
    fn triangle_puts_lowest_index_hub_on_top_regardless_of_direction() {
        let bidirectional = [edge(0, 1, true), edge(1, 2, true), edge(0, 2, true)];
        let directed_cycle = [edge(1, 2, false), edge(2, 0, false), edge(0, 1, false)];
        assert_eq!(assign_layers(3, &bidirectional, 3), [vec![0], vec![1, 2]]);
        assert_eq!(assign_layers(3, &directed_cycle, 3), [vec![0], vec![1, 2]]);
    }

    #[test]
    fn hub_picks_highest_degree_then_lowest_index() {
        // Star centred on member 2 (degree 3) vs leaves (degree 1).
        let star = [edge(0, 2, false), edge(1, 2, true), edge(3, 2, false)];
        assert_eq!(assign_layers(4, &star, 3), [vec![2], vec![0, 1, 3]]);
    }

    #[test]
    fn unreachable_members_go_on_the_last_row() {
        let edges = [edge(0, 1, true), edge(1, 2, true), edge(0, 2, true)];
        assert_eq!(assign_layers(4, &edges, 3), [vec![0], vec![1, 2], vec![3]]);
    }

    #[test]
    fn diamond_uses_three_bfs_layers() {
        let edges = [
            edge(0, 1, false),
            edge(0, 2, false),
            edge(1, 3, false),
            edge(2, 3, false),
        ];
        assert_eq!(assign_layers(4, &edges, 3), [vec![0], vec![1, 2], vec![3]]);
    }

    #[test]
    fn oversized_layer_wraps_best_connected_first() {
        let edges = [
            edge(0, 1, false),
            edge(0, 2, false),
            edge(0, 3, false),
            edge(2, 3, true),
        ];
        assert_eq!(assign_layers(4, &edges, 2), [vec![0], vec![2, 3], vec![1]]);
    }

    #[test]
    fn order_path_starts_at_the_lowest_end_and_appends_strays() {
        // Path 1 - 2 - 0 plus isolated 3: both 0 and 1 are ends; 0 comes first.
        let edges = [edge(1, 2, true), edge(2, 0, true)];
        assert_eq!(order_path(4, &edges), [0, 2, 1, 3]);
    }
}
