//! Phase 4: tile sizes, gaps between layers, and tile rectangles.
//!
//! Coordinates are relative to the inside of the cluster box. Each layer is centred
//! horizontally; below layer `i` lies gap `i`, tall enough for the wire tracks routed through
//! it. The gap below the last layer only exists for same-row U-turns there.

use super::{GRAPH_TILE_HEIGHT, to_u16};
use ratatui::layout::Rect;

/// Horizontal space between two tiles of a layer.
pub(super) const GUTTER_W: u16 = 8;

/// Narrower clusters get no layout at all.
pub(super) const MIN_INNER_WIDTH: u16 = 12;

/// Rows of the empty margin above the first layer.
const TOP_MARGIN: u16 = 1;

/// Most tiles per layer that fit `inner_width`.
pub(super) fn max_columns(inner_width: u16) -> usize {
    if inner_width >= 146 {
        3
    } else if inner_width >= 88 {
        2
    } else {
        1
    }
}

/// Layer and column of every member.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Grid {
    pub layer: Vec<usize>,
    pub col: Vec<usize>,
}

impl Grid {
    /// `layers` must mention each of the `n` members exactly once.
    pub(super) fn new(layers: &[Vec<usize>], n: usize) -> Self {
        let mut grid = Self {
            layer: vec![0; n],
            col: vec![0; n],
        };
        for (l, layer) in layers.iter().enumerate() {
            for (c, &node) in layer.iter().enumerate() {
                grid.layer[node] = l;
                grid.col[node] = c;
            }
        }
        grid
    }

    /// The endpoint on the higher layer, the one on the lower layer, and whether the higher
    /// one is the edge's source `u`. Only meaningful when the layers differ.
    pub(super) fn upper_lower(&self, u: usize, v: usize) -> (usize, usize, bool) {
        if self.layer[u] < self.layer[v] {
            (u, v, true)
        } else {
            (v, u, false)
        }
    }
}

/// Tile width and left edge of every tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Columns {
    pub tile_width: u16,
    pub node_x: Vec<u16>,
}

/// Sizes tiles to share the usable width (one-column layouts get a wider tile), then centres
/// each layer, never closer to the edge than the margin.
pub(super) fn place_columns(layers: &[Vec<usize>], n: usize, inner_width: u16) -> Columns {
    let margin_x: u16 = if inner_width >= 76 { 3 } else { 2 };
    let usable_w = inner_width.saturating_sub(margin_x * 2);
    let widest = layers.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let layout_cols = to_u16(widest.min(max_columns(inner_width)).max(1));

    let tile_width = if layout_cols == 1 {
        usable_w.clamp(16, 72)
    } else {
        let gutters = (layout_cols - 1).saturating_mul(GUTTER_W);
        usable_w.saturating_sub(gutters) / layout_cols
    }
    .clamp(18, 60);

    let mut node_x = vec![0u16; n];
    for layer in layers {
        let k = to_u16(layer.len());
        let row_w = k
            .saturating_mul(tile_width)
            .saturating_add(k.saturating_sub(1).saturating_mul(GUTTER_W));
        let start_x = margin_x.max(inner_width.saturating_sub(row_w) / 2);
        for (c, &node) in layer.iter().enumerate() {
            let offset = to_u16(c).saturating_mul(tile_width + GUTTER_W);
            node_x[node] = start_x.saturating_add(offset);
        }
    }
    Columns { tile_width, node_x }
}

/// Height of the gap below each layer, given how many wire tracks run through it.
pub(super) fn gap_heights(tracks_per_gap: &[usize]) -> Vec<u16> {
    let last = tracks_per_gap.len().saturating_sub(1);
    tracks_per_gap
        .iter()
        .enumerate()
        .map(|(gap, &tracks)| {
            let tracks = to_u16(tracks);
            match (gap < last, tracks) {
                (true, 0) => 2,
                (true, _) => tracks.saturating_add(2).clamp(3, 7),
                (false, 0) => 0,
                (false, _) => tracks.saturating_add(2),
            }
        })
        .collect()
}

/// Top row of every layer and the total inner height of the cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Rows {
    pub layer_y: Vec<u16>,
    pub inner_height: u16,
}

/// Stacks layers with their gaps; without a bottom gap one blank row closes the box.
pub(super) fn place_rows(gap_heights: &[u16]) -> Rows {
    let mut layer_y = Vec::with_capacity(gap_heights.len());
    let mut y = TOP_MARGIN;
    for &gap in gap_heights {
        layer_y.push(y);
        y = y.saturating_add(GRAPH_TILE_HEIGHT).saturating_add(gap);
    }
    let inner_height = if gap_heights.last().copied().unwrap_or(0) == 0 {
        y.saturating_add(1)
    } else {
        y
    };
    Rows {
        layer_y,
        inner_height,
    }
}

/// Tile rectangle of every member.
pub(super) fn tile_rects(grid: &Grid, columns: &Columns, rows: &Rows) -> Vec<Rect> {
    (0..grid.layer.len())
        .map(|node| {
            Rect::new(
                columns.node_x[node],
                rows.layer_y[grid.layer[node]],
                columns.tile_width,
                GRAPH_TILE_HEIGHT,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case(60, 1)]
    #[case(87, 1)]
    #[case(88, 2)]
    #[case(145, 2)]
    #[case(146, 3)]
    fn columns_by_width(#[case] width: u16, #[case] cols: usize) {
        assert_eq!(max_columns(width), cols);
    }

    #[test]
    fn grid_records_layer_and_column() {
        let grid = Grid::new(&[vec![2], vec![0, 1]], 3);
        assert_eq!(grid.layer, [1, 1, 0]);
        assert_eq!(grid.col, [0, 1, 0]);
    }

    #[test]
    fn upper_lower_orders_by_layer() {
        let grid = Grid::new(&[vec![1], vec![0]], 2);
        assert_eq!(grid.upper_lower(0, 1), (1, 0, false));
        assert_eq!(grid.upper_lower(1, 0), (1, 0, true));
    }

    #[test]
    fn single_column_tiles_are_centred_and_capped() {
        let columns = place_columns(&[vec![0], vec![1]], 2, 200);
        assert_eq!(columns.tile_width, 60);
        assert_eq!(columns.node_x, [70, 70]);
    }

    #[test]
    fn multi_column_tiles_share_the_width_with_gutters() {
        let columns = place_columns(&[vec![0, 1]], 2, 100);
        // usable 94, one gutter of 8 -> (94 - 8) / 2 = 43
        assert_eq!(columns.tile_width, 43);
        assert_eq!(columns.node_x, [3, 3 + 43 + GUTTER_W]);
    }

    #[test]
    fn overflowing_layer_starts_at_the_margin() {
        // Width 40 allows one column, so the tile takes the usable width (40 - 2 * 2).
        let columns = place_columns(&[vec![0, 1, 2]], 3, 40);
        assert_eq!(columns.tile_width, 36);
        assert_eq!(columns.node_x[0], 2);
    }

    #[test]
    fn gap_heights_follow_track_counts() {
        assert_eq!(gap_heights(&[0, 1, 9, 0]), [2, 3, 7, 0]);
        assert_eq!(gap_heights(&[2, 3]), [4, 5]);
    }

    #[test]
    fn rows_stack_tiles_and_gaps() {
        let rows = place_rows(&[2, 3, 0]);
        assert_eq!(rows.layer_y, [1, 11, 22]);
        assert_eq!(rows.inner_height, 31);
    }

    #[test]
    fn bottom_gap_replaces_the_closing_blank_row() {
        assert_eq!(place_rows(&[4]).inner_height, 1 + GRAPH_TILE_HEIGHT + 4);
    }
}
