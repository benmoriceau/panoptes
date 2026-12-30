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
///
/// `grid` is the place of each member in `layers`.
pub(super) fn classify_routes(
    edges: &[EdgeInfo],
    grid: &Grid,
    layers: &[Vec<usize>],
    tiles: &[Rect],
    inner_width: u16,
) -> Vec<RouteKind> {
    edges
        .iter()
        .map(|e| {
            if grid.layer[e.u] == grid.layer[e.v] {
                return if grid.col[e.u].abs_diff(grid.col[e.v]) == 1 {
                    RouteKind::SameRowAdjacent
                } else {
                    RouteKind::SameRowUturn
                };
            }
            let (upper, lower, _) = grid.upper_lower(e.u, e.v);
            let between = grid.layer[upper] + 1..grid.layer[lower];
            if between.is_empty() {
                return RouteKind::AdjacentLayer;
            }
            RouteKind::SkipLayer {
                x_corr: choose_skip_corridor(
                    [tiles[upper], tiles[lower]],
                    &columns_of(&layers[between], tiles),
                    inner_width,
                ),
            }
        })
        .collect()
}

/// One tile for each column that the members of `layers` take, those of the members with the
/// lowest index, in the order of that index.
///
/// Layers with as many members have their tiles in the same columns, so there are only a few
/// among hundreds of layers.
fn columns_of(layers: &[Vec<usize>], tiles: &[Rect]) -> Vec<Rect> {
    let mut first_members: Vec<usize> = Vec::new();
    for &member in layers.iter().flatten() {
        let same_column = |first: &&mut usize| tiles[**first].x == tiles[member].x;
        match first_members.iter_mut().find(same_column) {
            Some(first) => *first = member.min(*first),
            None => first_members.push(member),
        }
    }
    first_members.sort_unstable();
    first_members.into_iter().map(|m| tiles[m]).collect()
}

/// Picks the column of the vertical run of a skip-layer edge between two tiles: the outer
/// margins or two cells beside a tile in one of the `between` columns, excluding those crossing
/// such a tile, closest to the centres of both `ends`.
fn choose_skip_corridor(ends: [Rect; 2], between: &[Rect], inner_width: u16) -> u16 {
    let mut candidates: Vec<u16> = vec![1];
    if inner_width >= 4 {
        candidates.push(inner_width - 2);
    }
    for r in between {
        if r.x >= 2 {
            candidates.push(r.x - 2);
        }
        if r.right().saturating_add(2) < inner_width {
            candidates.push(r.right() + 2);
        }
    }

    let valid: Vec<u16> = candidates
        .into_iter()
        .filter(|&x| x < inner_width && !between.iter().any(|r| x >= r.x && x < r.right()))
        .collect();
    if valid.is_empty() {
        return inner_width.saturating_sub(2);
    }

    let center = |r: Rect| r.x + r.width / 2;
    let [cx_u, cx_v] = ends.map(center);
    valid
        .iter()
        .copied()
        .min_by_key(|&x| u32::from(x.abs_diff(cx_u)) + u32::from(x.abs_diff(cx_v)))
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::super::edges::edge;
    use super::*;

    fn tile(x: u16, y: u16) -> Rect {
        Rect::new(x, y, 20, 8)
    }

    /// The routes of `edges` between members placed on `layers`, in a box 100 cells wide.
    fn routes(edges: &[EdgeInfo], layers: &[Vec<usize>], tiles: &[Rect]) -> Vec<RouteKind> {
        let grid = Grid::new(layers, tiles.len());
        classify_routes(edges, &grid, layers, tiles, 100)
    }

    #[test]
    fn same_row_routes_depend_on_adjacency() {
        let tiles = [tile(0, 1), tile(28, 1), tile(56, 1)];
        let routes = routes(
            &[edge(0, 1, true), edge(0, 2, true)],
            &[vec![0, 1, 2]],
            &tiles,
        );
        assert_eq!(
            routes,
            [RouteKind::SameRowAdjacent, RouteKind::SameRowUturn]
        );
    }

    #[test]
    fn consecutive_layers_route_through_one_gap() {
        let tiles = [tile(10, 11), tile(10, 1)];
        let routes = routes(&[edge(0, 1, false)], &[vec![1], vec![0]], &tiles);
        assert_eq!(routes, [RouteKind::AdjacentLayer]);
    }

    #[test]
    fn skip_layer_corridor_avoids_the_tile_in_between() {
        let tiles = [tile(20, 1), tile(20, 11), tile(20, 21)];
        let layers = [vec![0], vec![1], vec![2]];
        let routes = routes(&[edge(0, 2, false)], &layers, &tiles);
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
        let between = [Rect::new(0, 11, 12, 8)];
        let ends = [tile(0, 1), tile(0, 21)];
        assert_eq!(choose_skip_corridor(ends, &between, 12), 10);
    }

    #[test]
    fn tiles_below_each_other_count_as_one_column() {
        let tiles = [
            tile(30, 21),
            tile(0, 1),
            tile(60, 1),
            tile(0, 11),
            tile(60, 11),
        ];
        let layers = [vec![2, 1], vec![4, 3], vec![0]];
        assert_eq!(columns_of(&layers, &tiles), [tiles[0], tiles[1], tiles[2]]);
        assert_eq!(columns_of(&layers[1..2], &tiles), [tiles[3], tiles[4]]);
        assert!(columns_of(&[], &tiles).is_empty());
    }
}
