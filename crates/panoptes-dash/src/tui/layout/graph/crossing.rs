//! Phase 3: reorder each layer to reduce edge crossings (barycenter heuristic).

use super::edges::EdgeInfo;
use std::cmp::Ordering;
use std::collections::HashMap;

/// Number of alternating sweeps (down, up, down, up).
const SWEEPS: usize = 4;

/// Sorts every layer by the mean position of its members' neighbours in the adjacent layer,
/// sweeping downwards then upwards. Members without neighbours there keep their position.
pub(super) fn reduce_crossings(layers: &mut [Vec<usize>], edges: &[EdgeInfo]) {
    if layers.len() <= 1 {
        return;
    }
    let mut adjacency: HashMap<usize, Vec<usize>> = HashMap::new();
    for e in edges {
        adjacency.entry(e.u).or_default().push(e.v);
        adjacency.entry(e.v).or_default().push(e.u);
    }

    for sweep in 0..SWEEPS {
        if sweep % 2 == 0 {
            for l in 1..layers.len() {
                let above = positions(&layers[l - 1]);
                sort_layer_by_barycenter(&mut layers[l], &adjacency, &above);
            }
        } else {
            for l in (0..layers.len() - 1).rev() {
                let below = positions(&layers[l + 1]);
                sort_layer_by_barycenter(&mut layers[l], &adjacency, &below);
            }
        }
    }
}

fn positions(layer: &[usize]) -> HashMap<usize, usize> {
    layer
        .iter()
        .enumerate()
        .map(|(i, &node)| (node, i))
        .collect()
}

fn sort_layer_by_barycenter(
    layer: &mut [usize],
    adjacency: &HashMap<usize, Vec<usize>>,
    neighbor_pos: &HashMap<usize, usize>,
) {
    let orig_pos = positions(layer);
    let key =
        |node: usize| barycenter(node, adjacency, neighbor_pos).unwrap_or(orig_pos[&node] as f64);
    layer.sort_by(|&a, &b| {
        key(a)
            .partial_cmp(&key(b))
            .unwrap_or(Ordering::Equal)
            .then_with(|| orig_pos[&a].cmp(&orig_pos[&b]))
    });
}

/// Mean position of `node`'s neighbours that appear in `neighbor_pos`; `None` if none do.
fn barycenter(
    node: usize,
    adjacency: &HashMap<usize, Vec<usize>>,
    neighbor_pos: &HashMap<usize, usize>,
) -> Option<f64> {
    let positions: Vec<usize> = adjacency
        .get(&node)?
        .iter()
        .filter_map(|nbr| neighbor_pos.get(nbr).copied())
        .collect();
    if positions.is_empty() {
        return None;
    }
    Some(positions.iter().sum::<usize>() as f64 / positions.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::super::edges::edge;
    use super::*;

    #[test]
    fn untangles_two_crossing_edges() {
        let mut layers = vec![vec![0, 1], vec![2, 3]];
        reduce_crossings(&mut layers, &[edge(0, 3, false), edge(1, 2, false)]);
        let pos0 = layers[0].iter().position(|&n| n == 0).unwrap();
        let pos3 = layers[1].iter().position(|&n| n == 3).unwrap();
        assert_eq!(pos0, pos3);
    }

    #[test]
    fn single_layer_is_left_alone() {
        let mut layers = vec![vec![2, 0, 1]];
        reduce_crossings(&mut layers, &[edge(0, 1, true)]);
        assert_eq!(layers, [vec![2, 0, 1]]);
    }

    #[test]
    fn members_without_neighbours_keep_their_order() {
        let mut layers = vec![vec![0], vec![3, 2, 1]];
        reduce_crossings(&mut layers, &[]);
        assert_eq!(layers, [vec![0], vec![3, 2, 1]]);
    }

    #[test]
    fn barycenter_is_the_mean_neighbour_position() {
        let adjacency = HashMap::from([(0, vec![1, 2, 9])]);
        let neighbor_pos = HashMap::from([(1, 0), (2, 3)]);
        assert_eq!(barycenter(0, &adjacency, &neighbor_pos), Some(1.5));
        assert_eq!(barycenter(5, &adjacency, &neighbor_pos), None);
    }
}
