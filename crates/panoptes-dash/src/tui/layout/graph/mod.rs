//! Layered (Sugiyama-style) layout of a communication cluster, with orthogonal Unicode
//! box-drawing wires routed between the tiles.
//!
//! [`compute_cluster_layout`] runs the pipeline:
//! 1. [`edges`]: the group's links as edges between member indices;
//! 2. [`layering`]: members assigned to layers (rows of tiles);
//! 3. [`crossing`]: layers reordered to reduce crossings;
//! 4. [`placement`] and [`tracks`]: tile sizes and columns, wire tracks per gap, gap heights,
//!    tile rectangles;
//! 5. [`routing`], [`ports`] and [`draw`]: a route per edge, its ports on the tile borders,
//!    and the wires drawn onto a [`wire_canvas`].

mod crossing;
mod draw;
mod edges;
mod layering;
mod placement;
mod ports;
mod routing;
mod tracks;
mod wire_canvas;

use panoptes_dash_protocol::{SessionGroup, SessionSnapshot};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use std::collections::HashMap;

/// Height of every tile in the graph view, borders included.
pub const GRAPH_TILE_HEIGHT: u16 = 8;

/// Placement of one cluster member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeLayout {
    /// Index of the member in the slice passed to [`compute_cluster_layout`].
    pub member_idx: usize,
    /// Index of the member's session in the visible sessions.
    pub visible_idx: usize,
    /// Layer (row of tiles), from 0 at the top.
    #[cfg_attr(not(test), allow(dead_code))]
    pub layer: usize,
    /// Tile rectangle, relative to the inside of the cluster box.
    pub rect: Rect,
}

/// One character cell of wiring.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WireCell {
    /// Sides a wire leaves the cell through (see [`wire_canvas`]'s `BIT_*`).
    pub mask: u8,
    /// Arrow head drawn instead of the wire glyph.
    pub arrow: Option<char>,
    /// Message-count label character, shown where there is no wire.
    pub label_ch: Option<char>,
    /// Belongs to an edge touching the selected tile.
    pub highlighted: bool,
}

/// Result of [`compute_cluster_layout`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClusterLayout {
    /// Rows needed inside the cluster box; 0 when there is nothing to lay out.
    pub inner_height: u16,
    /// One entry per member, ordered by `member_idx`.
    pub nodes: Vec<NodeLayout>,
    /// Wiring cells keyed by `(x, y)` relative to the inside of the cluster box.
    pub wire_cells: HashMap<(u16, u16), WireCell>,
}

/// Lays out the members of `group` inside a cluster box `inner_width` cells wide.
///
/// `visible_indices_for_members[i]` is the index in `visible_sessions` of member `i`. Edges
/// touching `selected_visible_idx` are highlighted. Returns an empty layout when there are no
/// members or the box is too narrow.
pub fn compute_cluster_layout(
    group: &SessionGroup,
    visible_sessions: &[SessionSnapshot],
    visible_indices_for_members: &[usize],
    selected_visible_idx: Option<usize>,
    inner_width: u16,
) -> ClusterLayout {
    let members = visible_indices_for_members;
    let n = members.len();
    if n == 0 || inner_width < placement::MIN_INNER_WIDTH {
        return ClusterLayout::default();
    }

    // Phases 1-3: topology.
    let edges = edges::collect_edges(group, visible_sessions, members, selected_visible_idx);
    let max_cols = placement::max_columns(inner_width);
    let mut layers = layering::assign_layers(n, &edges, max_cols);
    crossing::reduce_crossings(&mut layers, &edges);

    // Phase 4: geometry.
    let grid = placement::Grid::new(&layers, n);
    let columns = placement::place_columns(&layers, n, inner_width);
    let track_plan = tracks::TrackPlan::new(&edges, &grid, layers.len());
    let gap_heights = placement::gap_heights(&track_plan.tracks_per_gap());
    let rows = placement::place_rows(&gap_heights);
    let tiles = placement::tile_rects(&grid, &columns, &rows);

    // Phase 5: wiring.
    let routes = routing::classify_routes(&edges, &grid, &tiles, inner_width);
    let ports = ports::assign_ports(&edges, &routes, &grid, &tiles);
    let track_rows = track_plan.rows(&rows, &gap_heights);
    let mut canvas = wire_canvas::WireCanvas::new(inner_width, rows.inner_height, &tiles);
    draw::EdgeRouter {
        edges: &edges,
        routes: &routes,
        grid: &grid,
        tiles: &tiles,
        tracks: &track_plan,
        track_rows: &track_rows,
        ports: &ports,
    }
    .draw_all(&mut canvas);

    let nodes = (0..n)
        .map(|member_idx| NodeLayout {
            member_idx,
            visible_idx: members[member_idx],
            layer: grid.layer[member_idx],
            rect: tiles[member_idx],
        })
        .collect();
    ClusterLayout {
        inner_height: rows.inner_height,
        nodes,
        wire_cells: canvas.into_cells(),
    }
}

impl ClusterLayout {
    /// Rows of the cluster box, borders included.
    pub fn framed_height(&self) -> u16 {
        self.inner_height.saturating_add(2)
    }

    /// Draws the wiring into `buf` with the inside of the cluster box at
    /// `(origin_x, origin_y)`, which can lie above the buffer, clipped to the buffer.
    /// Highlighted cells are bold light magenta, bare labels `label_color`, everything else
    /// `base_color`.
    pub fn render_wires(
        &self,
        buf: &mut Buffer,
        origin_x: u16,
        origin_y: i32,
        base_color: Color,
        label_color: Color,
    ) {
        for (&(x, y), cell) in &self.wire_cells {
            let bx = origin_x.saturating_add(x);
            let Ok(by) = u16::try_from(origin_y.saturating_add(i32::from(y))) else {
                continue;
            };
            if !buf.area.contains(Position::new(bx, by)) {
                continue;
            }
            let Some(ch) = cell_glyph(cell) else {
                continue;
            };
            let mut utf8 = [0u8; 4];
            buf[(bx, by)]
                .set_symbol(ch.encode_utf8(&mut utf8))
                .set_style(cell_style(cell, base_color, label_color));
        }
    }
}

/// Arrow, else wire glyph, else label character.
fn cell_glyph(cell: &WireCell) -> Option<char> {
    if let Some(arrow) = cell.arrow {
        Some(arrow)
    } else if cell.mask != 0 {
        Some(wire_canvas::mask_to_unicode(cell.mask))
    } else {
        cell.label_ch
    }
}

fn cell_style(cell: &WireCell, base_color: Color, label_color: Color) -> Style {
    if cell.highlighted {
        Style::default()
            .fg(Color::LightMagenta)
            .add_modifier(Modifier::BOLD)
    } else if cell.label_ch.is_some() && cell.mask == 0 && cell.arrow.is_none() {
        Style::default().fg(label_color)
    } else {
        Style::default().fg(base_color)
    }
}

/// `usize` to `u16`, saturating. Layout quantities (tiles per row, tracks per gap, label
/// lengths) are tiny; saturation only guards against nonsense input.
fn to_u16(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests;
