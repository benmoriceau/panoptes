//! Where each wire leaves or enters a tile's bottom or top border.
//!
//! The wires on one side of a tile are spread evenly over its border, ordered by where they
//! are heading so they do not cross right at the tile.

use super::edges::EdgeInfo;
use super::placement::Grid;
use super::routing::RouteKind;
use ratatui::layout::Rect;
use std::collections::HashMap;

/// Port columns, keyed by `(node, edge index)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Ports {
    bottom: HashMap<(usize, usize), u16>,
    top: HashMap<(usize, usize), u16>,
}

impl Ports {
    /// Column where `edge_idx` leaves the bottom border of `node`.
    pub(super) fn bottom(&self, node: usize, edge_idx: usize) -> u16 {
        self.bottom[&(node, edge_idx)]
    }

    /// Column where `edge_idx` enters the top border of `node`.
    pub(super) fn top(&self, node: usize, edge_idx: usize) -> u16 {
        self.top[&(node, edge_idx)]
    }
}

/// A wire at a tile border and the column it heads towards.
#[derive(Debug, Clone, Copy)]
struct PortRequest {
    edge_idx: usize,
    toward_x: u16,
}

/// Assigns a port to every wire end that touches a top or bottom border. Side-by-side
/// neighbours connect through their left/right borders and get none.
pub(super) fn assign_ports(
    edges: &[EdgeInfo],
    routes: &[RouteKind],
    grid: &Grid,
    tiles: &[Rect],
) -> Ports {
    let n = tiles.len();
    let mut bottom: Vec<Vec<PortRequest>> = vec![Vec::new(); n];
    let mut top: Vec<Vec<PortRequest>> = vec![Vec::new(); n];
    let center = |node: usize| tiles[node].x + tiles[node].width / 2;

    for (edge_idx, (e, route)) in edges.iter().zip(routes).enumerate() {
        let request = |toward_x| PortRequest { edge_idx, toward_x };
        match *route {
            RouteKind::SameRowAdjacent => {}
            RouteKind::SameRowUturn => {
                bottom[e.u].push(request(center(e.v)));
                bottom[e.v].push(request(center(e.u)));
            }
            RouteKind::AdjacentLayer => {
                let (upper, lower, _) = grid.upper_lower(e.u, e.v);
                bottom[upper].push(request(center(lower)));
                top[lower].push(request(center(upper)));
            }
            RouteKind::SkipLayer { x_corr } => {
                let (upper, lower, _) = grid.upper_lower(e.u, e.v);
                bottom[upper].push(request(x_corr));
                top[lower].push(request(x_corr));
            }
        }
    }

    let mut ports = Ports::default();
    for node in 0..n {
        distribute(node, tiles[node], &mut bottom[node], &mut ports.bottom);
        distribute(node, tiles[node], &mut top[node], &mut ports.top);
    }
    ports
}

/// Spreads `requests` evenly across `rect`'s border, inset from the corners, sorted by target
/// column; a single request uses the centre.
fn distribute(
    node: usize,
    rect: Rect,
    requests: &mut [PortRequest],
    out: &mut HashMap<(usize, usize), u16>,
) {
    if requests.is_empty() {
        return;
    }
    requests.sort_by_key(|r| (r.toward_x, r.edge_idx));
    let count = u32::try_from(requests.len()).unwrap_or(u32::MAX);
    let inset = 3.min(rect.width / 4);
    let min_x = rect.x + inset;
    let max_x = rect.right().saturating_sub(inset + 1).max(min_x);
    let span = u32::from(max_x - min_x);

    for (i, request) in (1u32..).zip(requests.iter()) {
        let x = if count == 1 || span == 0 {
            rect.x + rect.width / 2
        } else {
            let offset = u16::try_from(span * i / (count + 1)).unwrap_or(u16::MAX);
            min_x.saturating_add(offset)
        };
        out.insert((node, request.edge_idx), x);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: Rect = Rect {
        x: 10,
        y: 5,
        width: 24,
        height: 8,
    };

    fn requests(pairs: &[(usize, u16)]) -> Vec<PortRequest> {
        pairs
            .iter()
            .map(|&(edge_idx, toward_x)| PortRequest { edge_idx, toward_x })
            .collect()
    }

    #[test]
    fn no_requests_no_ports() {
        let mut out = HashMap::new();
        distribute(0, RECT, &mut [], &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn single_request_uses_the_centre() {
        let mut out = HashMap::new();
        distribute(0, RECT, &mut requests(&[(0, 15)]), &mut out);
        assert_eq!(out[&(0, 0)], 22);
    }

    #[test]
    fn several_requests_are_ordered_by_target_and_stay_inside() {
        let mut out = HashMap::new();
        distribute(1, RECT, &mut requests(&[(1, 30), (0, 12)]), &mut out);
        assert!(out[&(1, 0)] < out[&(1, 1)]);
        assert!(out[&(1, 0)] >= RECT.x && out[&(1, 1)] < RECT.right());
    }

    #[test]
    fn requests_spread_evenly_between_the_insets() {
        let mut out = HashMap::new();
        distribute(0, RECT, &mut requests(&[(0, 0), (1, 1), (2, 2)]), &mut out);
        // inset 3: columns 13..=30, span 17 -> 13 + 17 * i / 4
        assert_eq!([out[&(0, 0)], out[&(0, 1)], out[&(0, 2)]], [17, 21, 25]);
    }
}
