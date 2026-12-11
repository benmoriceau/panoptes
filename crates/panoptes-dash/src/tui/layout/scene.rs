//! Arranges visible sessions into horizontal bands: one band per linked-session cluster
//! (laid out as a graph), then rows of standalone tiles. Coordinates are relative to the
//! top-left of the (scrollable) grid canvas.

use crate::tui::layout::graph::{ClusterLayout, compute_cluster_layout};
use panoptes_dash_protocol::{DashboardState, SessionGroup, SessionSnapshot};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use std::collections::{HashMap, HashSet};

/// Height of a standalone tile row.
pub const STANDALONE_TILE_HEIGHT: u16 = 9;

/// Minimum inner width for clusters to be drawn as graphs.
const MIN_CLUSTER_INNER_WIDTH: u16 = 12;

/// One cell inside a standalone tile row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneCell {
    /// A visible session tile at this index in `visible`.
    Session(usize),
    /// The trailing `+` "New Session" tile (its rect index is `visible.len()`).
    NewSession,
}

/// One horizontal band of the grid.
#[derive(Debug, Clone)]
pub enum SceneBand {
    /// A linked-session cluster framed by a border, with wires between its tiles.
    Cluster {
        /// Index of the cluster in `DashboardState::groups` (selects its colour).
        cluster_index: usize,
        /// The cluster.
        group: SessionGroup,
        /// Frame rectangle, borders included.
        rect: Rect,
        /// Graph layout of the cluster's tiles and wires (relative to the frame's inside).
        layout: ClusterLayout,
    },
    /// A row of standalone tiles: `(cell, tile rect)`.
    Row {
        /// Tiles in the row.
        cells: Vec<(SceneCell, Rect)>,
    },
}

/// The laid-out grid.
#[derive(Debug, Clone, Default)]
pub struct DashboardScene {
    /// Bands from top to bottom.
    pub bands: Vec<SceneBand>,
    /// Tile rectangle of each visible session, by visible index.
    pub tile_rects: Vec<Rect>,
    /// Node number (`#n`) of each clustered session, by `(agent_id, session_id)`.
    pub node_numbers: HashMap<(String, String), usize>,
    /// Total height of all bands.
    pub total_height: u16,
}

impl DashboardScene {
    /// Node numbers keyed by borrowed endpoints, for peer labels.
    pub fn node_number_refs(&self) -> HashMap<(&str, &str), usize> {
        self.node_numbers
            .iter()
            .map(|((agent, session), &n)| ((agent.as_str(), session.as_str()), n))
            .collect()
    }
}

/// Number of standalone tile columns for a grid `width`.
pub fn grid_columns(width: u16) -> usize {
    if width >= 156 {
        3
    } else if width >= 96 {
        2
    } else {
        1
    }
}

/// Lays out `visible` sessions (and optionally a trailing `+` "New Session" tile) in a grid
/// `width` columns wide.
pub fn build_scene(
    state: &DashboardState,
    visible: &[SessionSnapshot],
    cols: usize,
    width: u16,
    selected_idx: usize,
    include_new_session: bool,
) -> DashboardScene {
    let total_tiles = visible.len() + usize::from(include_new_session);
    let mut scene = DashboardScene {
        tile_rects: vec![Rect::default(); total_tiles],
        ..DashboardScene::default()
    };
    let clustered = add_cluster_bands(&mut scene, state, visible, width, selected_idx);
    let mut remaining: Vec<SceneCell> = (0..visible.len())
        .filter(|idx| !clustered.contains(idx))
        .map(SceneCell::Session)
        .collect();
    if include_new_session {
        remaining.push(SceneCell::NewSession);
    }
    add_standalone_rows(&mut scene, &remaining, visible.len(), cols.max(1), width);
    scene
}

/// Adds one band per cluster with at least two visible members; returns the clustered
/// visible indices.
fn add_cluster_bands(
    scene: &mut DashboardScene,
    state: &DashboardState,
    visible: &[SessionSnapshot],
    width: u16,
    selected_idx: usize,
) -> HashSet<usize> {
    let mut clustered = HashSet::new();
    let inner_w = width.saturating_sub(2);
    if state.groups.is_empty() || visible.is_empty() || inner_w < MIN_CLUSTER_INNER_WIDTH {
        return clustered;
    }

    let index_by_ep: HashMap<(&str, &str), usize> = visible
        .iter()
        .enumerate()
        .map(|(idx, s)| ((s.agent_id.as_str(), s.session_id.as_str()), idx))
        .collect();
    let selected = (selected_idx < visible.len()).then_some(selected_idx);

    for (cluster_index, group) in state.groups.iter().enumerate() {
        let members: Vec<usize> = group
            .members
            .iter()
            .filter_map(|m| {
                index_by_ep
                    .get(&(m.agent_id.as_str(), m.session_id.as_str()))
                    .copied()
            })
            .collect();
        if members.len() < 2 {
            continue;
        }
        for (pos, &idx) in members.iter().enumerate() {
            clustered.insert(idx);
            let s = &visible[idx];
            scene
                .node_numbers
                .insert((s.agent_id.clone(), s.session_id.clone()), pos + 1);
        }

        let layout = compute_cluster_layout(group, visible, &members, selected, inner_w);
        let rect = Rect::new(0, scene.total_height, width, layout.inner_height + 2);
        for node in &layout.nodes {
            scene.tile_rects[node.visible_idx] = Rect::new(
                rect.x + 1 + node.rect.x,
                rect.y + 1 + node.rect.y,
                node.rect.width,
                node.rect.height,
            );
        }
        scene.total_height += rect.height;
        scene.bands.push(SceneBand::Cluster {
            cluster_index,
            group: group.clone(),
            rect,
            layout,
        });
    }
    clustered
}

/// Adds rows of `cols` equally wide standalone tiles.
fn add_standalone_rows(
    scene: &mut DashboardScene,
    remaining: &[SceneCell],
    new_session_rect_idx: usize,
    cols: usize,
    width: u16,
) {
    let ratio_den = u32::try_from(cols).unwrap_or(u32::MAX);
    for chunk in remaining.chunks(cols) {
        let row_rect = Rect::new(0, scene.total_height, width, STANDALONE_TILE_HEIGHT);
        let col_areas = Layout::default()
            .direction(Direction::Horizontal)
            .constraints((0..cols).map(|_| Constraint::Ratio(1, ratio_den)))
            .split(row_rect);
        let cells: Vec<(SceneCell, Rect)> = chunk
            .iter()
            .enumerate()
            .map(|(col, &cell)| (cell, col_areas[col]))
            .collect();
        for &(cell, rect) in &cells {
            let rect_idx = match cell {
                SceneCell::Session(vis_idx) => vis_idx,
                SceneCell::NewSession => new_session_rect_idx,
            };
            scene.tile_rects[rect_idx] = rect;
        }
        scene.total_height += STANDALONE_TILE_HEIGHT;
        scene.bands.push(SceneBand::Row { cells });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{
        IDLE_ID, WAITING_ID, WORKING_ID, endpoint, link, sample_dashboard, sample_sessions,
    };
    use panoptes_dash_protocol::LinkDirection;
    use rstest::rstest;

    #[rstest]
    #[case(95, 1)]
    #[case(96, 2)]
    #[case(155, 2)]
    #[case(156, 3)]
    fn grid_columns_breakpoints(#[case] width: u16, #[case] expected: usize) {
        assert_eq!(grid_columns(width), expected);
    }

    #[test]
    fn standalone_sessions_fill_rows_left_to_right() {
        let state = sample_dashboard();
        let scene = build_scene(&state, &state.sessions, 2, 120, 0, false);
        assert_eq!(scene.bands.len(), 2);
        assert_eq!(scene.total_height, 2 * STANDALONE_TILE_HEIGHT);
        assert_eq!(scene.tile_rects[0], Rect::new(0, 0, 60, 9));
        assert_eq!(scene.tile_rects[1], Rect::new(60, 0, 60, 9));
        assert_eq!(scene.tile_rects[2], Rect::new(0, 9, 60, 9));
    }

    #[test]
    fn new_session_tile_appends_after_sessions_and_works_when_empty() {
        let state = sample_dashboard();
        let scene = build_scene(&state, &state.sessions, 2, 120, 4, true);
        assert_eq!(scene.tile_rects.len(), 5);
        assert_eq!(scene.tile_rects[4], Rect::new(0, 18, 60, 9));

        let empty_scene = build_scene(&state, &[], 2, 120, 0, true);
        assert_eq!(empty_scene.tile_rects, [Rect::new(0, 0, 60, 9)]);
        assert_eq!(empty_scene.bands.len(), 1);
    }

    #[test]
    fn clusters_come_first_and_number_their_members() {
        let mut state = sample_dashboard();
        let links = vec![link(
            WAITING_ID,
            WORKING_ID,
            LinkDirection::Bidirectional,
            3,
        )];
        state.links = links.clone();
        state.groups = vec![SessionGroup {
            group_id: "group-1".into(),
            members: vec![endpoint(WAITING_ID), endpoint(WORKING_ID)],
            links,
            last_activity_ms: 0,
        }];
        let scene = build_scene(&state, &state.sessions, 2, 120, 0, false);
        assert!(matches!(scene.bands[0], SceneBand::Cluster { .. }));
        assert_eq!(
            scene.node_numbers[&("agent-alpha".into(), WORKING_ID.into())],
            2
        );
        let refs = scene.node_number_refs();
        assert_eq!(refs[&("agent-alpha", WAITING_ID)], 1);
        // the remaining two sessions share one standalone row below the cluster
        assert!(matches!(&scene.bands[1], SceneBand::Row { cells } if cells.len() == 2));
        assert!(scene.tile_rects[2].y >= scene.tile_rects[0].bottom());
    }

    #[test]
    fn single_visible_member_does_not_form_a_cluster() {
        let mut state = sample_dashboard();
        state.groups = vec![SessionGroup {
            group_id: "group-1".into(),
            members: vec![endpoint(IDLE_ID), endpoint("not-visible")],
            links: Vec::new(),
            last_activity_ms: 0,
        }];
        let scene = build_scene(&state, &sample_sessions(), 1, 80, 0, false);
        assert!(scene.node_numbers.is_empty());
        assert_eq!(scene.bands.len(), 4);
    }
}
