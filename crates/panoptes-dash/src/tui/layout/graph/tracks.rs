//! Horizontal wire tracks inside the gaps between layers.
//!
//! Edges from one upper tile down to the next layer share a single "fan-out" trunk track; every
//! other edge that needs a horizontal run (same-row U-turns, skip-layer edges) gets its own.

use super::edges::EdgeInfo;
use super::placement::{Grid, Rows};
use super::{GRAPH_TILE_HEIGHT, to_u16};
use std::collections::{HashMap, HashSet};

/// What a track inside one gap is reserved for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum TrackKey {
    /// Shared trunk for all edges from `upper_node` to the layer just below it.
    FanOut { upper_node: usize },
    /// Track used by one edge only.
    Single { edge_idx: usize },
}

/// A track: the gap it runs in and its key there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct TrackId {
    pub gap: usize,
    pub key: TrackKey,
}

/// Tracks an edge runs on: none (side-by-side neighbours), one, or two (skip-layer edges run
/// along the gap below their upper tile and the gap above their lower tile).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct EdgeTracks {
    pub first: Option<TrackId>,
    pub second: Option<TrackId>,
}

/// Every gap's tracks, top to bottom, and the tracks each edge uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct TrackPlan {
    gaps: Vec<Vec<TrackKey>>,
    edges: Vec<EdgeTracks>,
}

impl TrackPlan {
    /// Reserves tracks for every edge given the members' layers and columns.
    pub(super) fn new(edges: &[EdgeInfo], grid: &Grid, num_layers: usize) -> Self {
        let mut plan = Self {
            gaps: vec![Vec::new(); num_layers],
            edges: vec![EdgeTracks::default(); edges.len()],
        };
        // Members whose trunk already has a track.
        let mut trunks = HashSet::new();
        for (edge_idx, e) in edges.iter().enumerate() {
            let (la, lb) = (grid.layer[e.u], grid.layer[e.v]);
            if la == lb {
                if grid.col[e.u].abs_diff(grid.col[e.v]) >= 2 {
                    plan.edges[edge_idx].first = Some(plan.push(la, TrackKey::Single { edge_idx }));
                }
                continue;
            }
            let (upper, lower, _) = grid.upper_lower(e.u, e.v);
            let (lu, lv) = (grid.layer[upper], grid.layer[lower]);
            if lv == lu + 1 {
                let key = TrackKey::FanOut { upper_node: upper };
                if trunks.insert(upper) {
                    plan.gaps[lu].push(key.clone());
                }
                plan.edges[edge_idx].first = Some(TrackId { gap: lu, key });
            } else {
                plan.edges[edge_idx] = EdgeTracks {
                    first: Some(plan.push(lu, TrackKey::Single { edge_idx })),
                    second: Some(plan.push(lv - 1, TrackKey::Single { edge_idx })),
                };
            }
        }
        plan
    }

    fn push(&mut self, gap: usize, key: TrackKey) -> TrackId {
        self.gaps[gap].push(key.clone());
        TrackId { gap, key }
    }

    /// Number of tracks in each gap.
    pub(super) fn tracks_per_gap(&self) -> Vec<usize> {
        self.gaps.iter().map(Vec::len).collect()
    }

    /// Tracks used by edge `edge_idx`.
    pub(super) fn edge(&self, edge_idx: usize) -> &EdgeTracks {
        &self.edges[edge_idx]
    }

    /// Row of every track: one below the top of its gap, one row per track, clamped so tracks
    /// stay inside short gaps (excess tracks share the last row).
    pub(super) fn rows(&self, rows: &Rows, gap_heights: &[u16]) -> HashMap<TrackId, u16> {
        let mut out = HashMap::new();
        for (gap, keys) in self.gaps.iter().enumerate() {
            let gap_top = rows.layer_y[gap].saturating_add(GRAPH_TILE_HEIGHT);
            let max_offset = gap_heights[gap].saturating_sub(2).max(1);
            for (idx, key) in keys.iter().enumerate() {
                let y_off = 1 + to_u16(idx).min(max_offset - 1);
                let id = TrackId {
                    gap,
                    key: key.clone(),
                };
                out.insert(id, gap_top.saturating_add(y_off));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::edges::edge;
    use super::super::placement::place_rows;
    use super::*;

    fn id(gap: usize, key: TrackKey) -> Option<TrackId> {
        Some(TrackId { gap, key })
    }

    #[test]
    fn neighbours_on_one_row_need_no_track() {
        let grid = Grid::new(&[vec![0, 1]], 2);
        let plan = TrackPlan::new(&[edge(0, 1, true)], &grid, 1);
        assert_eq!(plan.tracks_per_gap(), [0]);
        assert_eq!(plan.edge(0), &EdgeTracks::default());
    }

    #[test]
    fn distant_members_on_one_row_get_a_u_turn_track_below() {
        let grid = Grid::new(&[vec![0, 1, 2]], 3);
        let plan = TrackPlan::new(&[edge(0, 2, true)], &grid, 1);
        assert_eq!(plan.tracks_per_gap(), [1]);
        assert_eq!(plan.edge(0).first, id(0, TrackKey::Single { edge_idx: 0 }));
    }

    #[test]
    fn edges_from_one_tile_to_the_next_layer_share_a_trunk() {
        let grid = Grid::new(&[vec![0], vec![1, 2]], 3);
        let plan = TrackPlan::new(&[edge(0, 1, false), edge(2, 0, false)], &grid, 2);
        assert_eq!(plan.tracks_per_gap(), [1, 0]);
        let trunk = id(0, TrackKey::FanOut { upper_node: 0 });
        assert_eq!(plan.edge(0).first, trunk);
        assert_eq!(plan.edge(1).first, trunk);
    }

    #[test]
    fn skip_layer_edges_use_a_track_in_two_gaps() {
        let grid = Grid::new(&[vec![0], vec![1], vec![2]], 3);
        let plan = TrackPlan::new(&[edge(0, 2, false)], &grid, 3);
        assert_eq!(plan.tracks_per_gap(), [1, 1, 0]);
        assert_eq!(
            plan.edge(0),
            &EdgeTracks {
                first: id(0, TrackKey::Single { edge_idx: 0 }),
                second: id(1, TrackKey::Single { edge_idx: 0 }),
            }
        );
    }

    #[test]
    fn track_rows_start_below_the_tiles_and_clamp_in_short_gaps() {
        let grid = Grid::new(&[vec![0, 1, 2, 3]], 4);
        let plan = TrackPlan::new(
            &[edge(0, 2, true), edge(0, 3, true), edge(1, 3, true)],
            &grid,
            1,
        );
        // Bottom gap with 3 tracks has height 5: rows 1, 2, 3 below the tiles.
        let heights = [5];
        let rows = place_rows(&heights);
        let track_rows = plan.rows(&rows, &heights);
        let gap_top = 1 + GRAPH_TILE_HEIGHT;
        let row_of = |e: usize| track_rows[plan.edge(e).first.as_ref().unwrap()];
        assert_eq!(
            [row_of(0), row_of(1), row_of(2)],
            [gap_top + 1, gap_top + 2, gap_top + 3]
        );

        let squeezed = plan.rows(&rows, &[3]);
        let squeezed_row = |e: usize| squeezed[plan.edge(e).first.as_ref().unwrap()];
        assert_eq!(squeezed_row(2), gap_top + 1);
    }
}
