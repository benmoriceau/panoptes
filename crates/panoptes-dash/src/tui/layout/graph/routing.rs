//! Route shape of each edge, and the vertical corridor of skip-layer edges.

use super::edges::EdgeInfo;
use super::placement::Grid;
use ratatui::layout::Rect;

/// How an edge is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RouteKind {
    /// Neighbours on one layer: a straight horizontal wire between them.
    SameRowAdjacent,
    /// Non-neighbours on one layer: down from both, joined along a track in the gap below.
    SameRowUturn,
    /// Consecutive layers: down from the upper tile, across a track, down into the lower tile.
    AdjacentLayer,
    /// Layers further apart: across the upper gap to a free column `x_corr`, down past the
    /// layers in between, across the lower gap, down into the lower tile.
    SkipLayer { x_corr: u16 },
}

/// Route of every edge, in edge order.
pub(super) fn classify_routes(
    edges: &[EdgeInfo],
    grid: &Grid,
    tiles: &[Rect],
    inner_width: u16,
) -> Vec<RouteKind> {
    edges
        .iter()
        .enumerate()
        .map(|(edge_idx, e)| {
            if grid.layer[e.u] == grid.layer[e.v] {
                return if grid.col[e.u].abs_diff(grid.col[e.v]) == 1 {
                    RouteKind::SameRowAdjacent
                } else {
                    RouteKind::SameRowUturn
                };
            }
            let (upper, lower, _) = grid.upper_lower(e.u, e.v);
            if grid.layer[lower] == grid.layer[upper] + 1 {
                RouteKind::AdjacentLayer
            } else {
                let span = SkipSpan {
                    upper,
                    lower,
                    edge_idx,
                };
                RouteKind::SkipLayer {
                    x_corr: choose_skip_corridor(&span, grid, tiles, inner_width),
                }
            }
        })
        .collect()
}

/// A skip-layer edge: its upper and lower member and its index.
struct SkipSpan {
    upper: usize,
    lower: usize,
    edge_idx: usize,
}

/// Picks the column of the vertical run of a skip-layer edge: the outer margins or two cells
/// beside an intermediate tile, excluding columns crossing an intermediate tile, closest to
/// both endpoint centres. Odd-numbered edges are nudged so parallel skips separate.
fn choose_skip_corridor(span: &SkipSpan, grid: &Grid, tiles: &[Rect], inner_width: u16) -> u16 {
    let (top, bottom) = (grid.layer[span.upper], grid.layer[span.lower]);
    let intermediate = || {
        tiles
            .iter()
            .zip(&grid.layer)
            .filter(move |&(_, &layer)| layer > top && layer < bottom)
            .map(|(rect, _)| rect)
    };

    let mut candidates: Vec<u16> = vec![1];
    if inner_width >= 4 {
        candidates.push(inner_width - 2);
    }
    for r in intermediate() {
        if r.x >= 2 {
            candidates.push(r.x - 2);
        }
        if r.right().saturating_add(2) < inner_width {
            candidates.push(r.right() + 2);
        }
    }

    let valid: Vec<u16> = candidates
        .into_iter()
        .filter(|&x| x < inner_width && !intermediate().any(|r| x >= r.x && x < r.right()))
        .collect();
    if valid.is_empty() {
        return inner_width.saturating_sub(2);
    }

    let center = |r: Rect| r.x + r.width / 2;
    let (cx_u, cx_v) = (center(tiles[span.upper]), center(tiles[span.lower]));
    let nudge = u32::from(span.edge_idx % 2 == 1);
    valid
        .iter()
        .copied()
        .min_by_key(|&x| u32::from(x.abs_diff(cx_u)) + u32::from(x.abs_diff(cx_v)) + nudge)
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::super::edges::edge;
    use super::*;

    fn tile(x: u16, y: u16) -> Rect {
        Rect::new(x, y, 20, 8)
    }

    #[test]
    fn same_row_routes_depend_on_adjacency() {
        let grid = Grid::new(&[vec![0, 1, 2]], 3);
        let tiles = [tile(0, 1), tile(28, 1), tile(56, 1)];
        let routes = classify_routes(&[edge(0, 1, true), edge(0, 2, true)], &grid, &tiles, 100);
        assert_eq!(
            routes,
            [RouteKind::SameRowAdjacent, RouteKind::SameRowUturn]
        );
    }

    #[test]
    fn consecutive_layers_route_through_one_gap() {
        let grid = Grid::new(&[vec![1], vec![0]], 2);
        let tiles = [tile(10, 11), tile(10, 1)];
        let routes = classify_routes(&[edge(0, 1, false)], &grid, &tiles, 60);
        assert_eq!(routes, [RouteKind::AdjacentLayer]);
    }

    #[test]
    fn skip_layer_corridor_avoids_the_tile_in_between() {
        let grid = Grid::new(&[vec![0], vec![1], vec![2]], 3);
        let tiles = [tile(20, 1), tile(20, 11), tile(20, 21)];
        let routes = classify_routes(&[edge(0, 2, false)], &grid, &tiles, 60);
        let [RouteKind::SkipLayer { x_corr }] = routes[..] else {
            panic!("expected a skip-layer route, got {routes:?}");
        };
        assert!(
            !(20..40).contains(&x_corr),
            "corridor {x_corr} crosses the middle tile"
        );
        assert_eq!(x_corr, 18, "closest free column left of the middle tile");
    }

    #[test]
    fn skip_corridor_falls_back_to_the_right_margin_when_nothing_is_free() {
        let grid = Grid::new(&[vec![0], vec![1], vec![2]], 3);
        let tiles = [tile(0, 1), Rect::new(0, 11, 12, 8), tile(0, 21)];
        let span = SkipSpan {
            upper: 0,
            lower: 2,
            edge_idx: 0,
        };
        assert_eq!(choose_skip_corridor(&span, &grid, &tiles, 12), 10);
    }
}
