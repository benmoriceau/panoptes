//! Draws the edges of a cluster onto the wire canvas, highlighted edges last so they stay on top.

use super::edges::EdgeInfo;
use super::placement::Grid;
use super::ports::Ports;
use super::routing::RouteKind;
use super::tracks::{TrackId, TrackPlan};
use super::wire_canvas::WireCanvas;
use super::{WireCell, to_u16};
use ratatui::layout::Rect;
use std::collections::HashMap;
use std::ops::Range;

const ARROW_LEFT: char = '◄';
const ARROW_RIGHT: char = '►';
const ARROW_UP: char = '▲';
const ARROW_DOWN: char = '▼';

/// Everything needed to draw the edges of one cluster.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Wiring {
    /// Size of the inside of the cluster box.
    pub width: u16,
    pub height: u16,
    pub edges: Vec<EdgeInfo>,
    pub routes: Vec<RouteKind>,
    pub grid: Grid,
    pub tiles: Vec<Rect>,
    pub tracks: TrackPlan,
    pub track_rows: HashMap<TrackId, u16>,
    pub ports: Ports,
}

/// A vertical route between an upper and a lower tile, by port column and border row.
struct VerticalEnds {
    upper_x: u16,
    /// Row just below the upper tile.
    upper_y: u16,
    lower_x: u16,
    /// Row just above the lower tile.
    lower_y: u16,
    upper_is_source: bool,
}

impl Wiring {
    /// The cells of `rows`, keyed by `(x, y)`: plain edges first, highlighted ones over them.
    ///
    /// What a cell holds depends on nothing outside its row, so the rows of a window come out the
    /// same as when everything is drawn.
    pub(super) fn cells(&self, rows: Range<u16>) -> HashMap<(u16, u16), WireCell> {
        let rows = rows.start..rows.end.min(self.height);
        let mut canvas = WireCanvas::new(self.width, rows, &self.tiles);
        for highlighted in [false, true] {
            for (edge_idx, edge) in self.edges.iter().enumerate() {
                if edge.highlighted == highlighted {
                    self.draw(&mut canvas, edge_idx);
                }
            }
        }
        canvas.into_cells()
    }

    fn draw(&self, canvas: &mut WireCanvas, edge_idx: usize) {
        match self.routes[edge_idx] {
            RouteKind::SameRowAdjacent => self.draw_side_by_side(canvas, edge_idx),
            RouteKind::SameRowUturn => self.draw_u_turn(canvas, edge_idx),
            RouteKind::AdjacentLayer => self.draw_adjacent_layers(canvas, edge_idx),
            RouteKind::SkipLayer { x_corr } => self.draw_skip_layers(canvas, edge_idx, x_corr),
        }
    }

    /// `[a] ◄────► [b]` with a `<n>msg` label underneath.
    fn draw_side_by_side(&self, canvas: &mut WireCanvas, edge_idx: usize) {
        let e = &self.edges[edge_idx];
        let hl = e.highlighted;
        let (left, right) = if self.grid.col[e.u] < self.grid.col[e.v] {
            (e.u, e.v)
        } else {
            (e.v, e.u)
        };
        let (r_left, r_right) = (self.tiles[left], self.tiles[right]);
        let x1 = r_left.right();
        let x2 = r_right.x.saturating_sub(1);
        if x2 <= x1 {
            return;
        }
        let y = r_left.y + r_left.height / 2;
        canvas.draw_h_segment(x1, x2, y, hl);
        if e.bidirectional || e.u == right {
            canvas.set_arrow(x1, y, ARROW_LEFT, hl);
        }
        if e.bidirectional || e.u == left {
            canvas.set_arrow(x2, y, ARROW_RIGHT, hl);
        }
        let label = format!("{}msg", e.message_count);
        let free = (x2 + 1 - x1).saturating_sub(to_u16(label.len()));
        canvas.draw_label(x1 + free / 2, y.saturating_add(1), &label, hl);
    }

    /// Down from both tiles, joined along a track in the gap below; arrow into the target.
    fn draw_u_turn(&self, canvas: &mut WireCanvas, edge_idx: usize) {
        let e = &self.edges[edge_idx];
        let hl = e.highlighted;
        let Some(y_track) = self.track_row(self.tracks.edge(edge_idx).first.as_ref()) else {
            return;
        };
        let x_u = self.ports.bottom(e.u, edge_idx);
        let x_v = self.ports.bottom(e.v, edge_idx);
        let y_u = self.tiles[e.u].bottom();
        let y_v = self.tiles[e.v].bottom();

        canvas.draw_v_segment(x_u, y_u, y_track, hl);
        canvas.draw_h_segment(x_u.min(x_v), x_u.max(x_v), y_track, hl);
        canvas.draw_v_segment(x_v, y_v, y_track, hl);

        canvas.set_arrow(x_v, y_v, ARROW_UP, hl);
        if e.bidirectional {
            canvas.set_arrow(x_u, y_u, ARROW_UP, hl);
        }
        let mid_x = (x_u.min(x_v) + x_u.max(x_v)) / 2;
        canvas.draw_label(mid_x, y_track, &short_label(e), hl);
    }

    /// Down, across one track, down into the lower tile.
    fn draw_adjacent_layers(&self, canvas: &mut WireCanvas, edge_idx: usize) {
        let e = &self.edges[edge_idx];
        let hl = e.highlighted;
        let Some(y_track) = self.track_row(self.tracks.edge(edge_idx).first.as_ref()) else {
            return;
        };
        let ends = self.vertical_ends(edge_idx);

        canvas.draw_v_segment(ends.upper_x, ends.upper_y, y_track, hl);
        canvas.draw_h_segment(
            ends.upper_x.min(ends.lower_x),
            ends.upper_x.max(ends.lower_x),
            y_track,
            hl,
        );
        canvas.draw_v_segment(ends.lower_x, y_track, ends.lower_y, hl);

        draw_vertical_arrows(canvas, e, &ends);
        label_beside(canvas, ends.lower_x, ends.lower_y, &short_label(e), hl);
    }

    /// Down, across the upper gap to the corridor, down the corridor, across the lower gap,
    /// down into the lower tile.
    fn draw_skip_layers(&self, canvas: &mut WireCanvas, edge_idx: usize, x_corr: u16) {
        let e = &self.edges[edge_idx];
        let hl = e.highlighted;
        let tracks = self.tracks.edge(edge_idx);
        let (Some(y_top), Some(y_bot)) = (
            self.track_row(tracks.first.as_ref()),
            self.track_row(tracks.second.as_ref()),
        ) else {
            return;
        };
        let ends = self.vertical_ends(edge_idx);

        canvas.draw_v_segment(ends.upper_x, ends.upper_y, y_top, hl);
        canvas.draw_h_segment(
            ends.upper_x.min(x_corr),
            ends.upper_x.max(x_corr),
            y_top,
            hl,
        );
        canvas.draw_v_segment(x_corr, y_top, y_bot, hl);
        canvas.draw_h_segment(
            ends.lower_x.min(x_corr),
            ends.lower_x.max(x_corr),
            y_bot,
            hl,
        );
        canvas.draw_v_segment(ends.lower_x, y_bot, ends.lower_y, hl);

        draw_vertical_arrows(canvas, e, &ends);
        label_beside(canvas, x_corr, (y_top + y_bot) / 2, &short_label(e), hl);
    }

    fn track_row(&self, track: Option<&TrackId>) -> Option<u16> {
        self.track_rows.get(track?).copied()
    }

    fn vertical_ends(&self, edge_idx: usize) -> VerticalEnds {
        let e = &self.edges[edge_idx];
        let (upper, lower, upper_is_source) = self.grid.upper_lower(e.u, e.v);
        VerticalEnds {
            upper_x: self.ports.bottom(upper, edge_idx),
            upper_y: self.tiles[upper].bottom(),
            lower_x: self.ports.top(lower, edge_idx),
            lower_y: self.tiles[lower].y.saturating_sub(1),
            upper_is_source,
        }
    }
}

/// `▼` into the lower tile if the message flows down, `▲` into the upper tile if it flows up;
/// both for bidirectional edges.
fn draw_vertical_arrows(canvas: &mut WireCanvas, e: &EdgeInfo, ends: &VerticalEnds) {
    if e.bidirectional || ends.upper_is_source {
        canvas.set_arrow(ends.lower_x, ends.lower_y, ARROW_DOWN, e.highlighted);
    }
    if e.bidirectional || !ends.upper_is_source {
        canvas.set_arrow(ends.upper_x, ends.upper_y, ARROW_UP, e.highlighted);
    }
}

/// The label just right of column `x`, else just left of it, else nowhere.
fn label_beside(canvas: &mut WireCanvas, x: u16, y: u16, label: &str, highlighted: bool) {
    if !canvas.draw_label_if_free(x.saturating_add(1), y, label, highlighted) {
        let left = x.saturating_sub(to_u16(label.len()));
        canvas.draw_label_if_free(left, y, label, highlighted);
    }
}

/// `<n>m` message-count badge for vertical routes.
fn short_label(e: &EdgeInfo) -> String {
    format!("{}m", e.message_count)
}
