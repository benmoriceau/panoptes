//! The scrollable grid of session tiles and cluster frames.

use super::cluster_frame::ClusterFrame;
use super::new_session_tile::NewSessionTile;
use super::session_tile::{SessionTile, tab_group_badge};
use crate::tab_groups::TabGroupStore;
use crate::tui::layout::graph::GRAPH_TILE_HEIGHT;
use crate::tui::layout::grid_rect::GridRect;
use crate::tui::layout::scene::{DashboardScene, STANDALONE_TILE_HEIGHT, SceneBand, SceneCell};
use crate::tui::peers::{EndpointKey, direct_peers, peer_labels};
use crate::tui::theme::Theme;
use panoptes_dash_protocol::{ProviderManifest, SessionLink, SessionSnapshot};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Rows drawn above and below the window, so that a tile that is only partly visible is still
/// drawn whole. No tile is taller.
const OVERSCAN: u16 = if GRAPH_TILE_HEIGHT > STANDALONE_TILE_HEIGHT {
    GRAPH_TILE_HEIGHT
} else {
    STANDALONE_TILE_HEIGHT
};

/// Renders the window of a laid-out [`DashboardScene`] that starts at `scroll_y`.
///
/// Tiles outside the window are skipped, so drawing costs the same however many there are.
#[derive(Debug, Clone, Copy)]
pub struct TileGrid<'a> {
    /// Layout of the tiles (computed by the layout step for this width).
    pub scene: &'a DashboardScene,
    /// Visible sessions, indexed like the scene's tiles.
    pub sessions: &'a [SessionSnapshot],
    /// All dashboard sessions (including those on other tabs/filters) for peer label lookup.
    pub all_sessions: &'a [SessionSnapshot],
    /// Registered providers, for the trailing `+` "New Session" tile.
    pub providers: &'a [ProviderManifest],
    /// Communication links, for peer highlighting and labels.
    pub links: &'a [SessionLink],
    /// Tab groups, for tile badges.
    pub groups: &'a TabGroupStore,
    /// Selected visible index.
    pub selected: usize,
    /// First grid row shown.
    pub scroll_y: u32,
    /// Spinner animation frame.
    pub spinner_frame: usize,
    /// Current time, for relative ages.
    pub now_ms: u64,
    /// Colours.
    pub theme: &'a Theme,
}

/// An off-screen strip of the grid: the window, plus [`OVERSCAN`] rows on either side.
struct Strip {
    buf: Buffer,
    /// Grid row of the strip's first row.
    top: u32,
    /// Grid rows of the window.
    window: Range<u32>,
}

impl Strip {
    /// The strip for a window of `width` columns and `height` rows starting at grid row `first`.
    fn new(first: u32, width: u16, height: u16) -> Self {
        let top = first.saturating_sub(u32::from(OVERSCAN));
        // Less than `OVERSCAN` when the window is near the top of the grid.
        let above = u16::try_from(first - top).unwrap_or(OVERSCAN);
        let rows = above.saturating_add(height).saturating_add(OVERSCAN);
        Self {
            buf: Buffer::empty(Rect::new(0, 0, width, rows)),
            top,
            window: first..first.saturating_add(u32::from(height)),
        }
    }

    /// Where `rect` lies on the strip and how many of its rows are cut off above it, or `None`
    /// when the window shows nothing of it. Only cluster frames are tall enough to be cut.
    fn place(&self, rect: GridRect) -> Option<(Rect, u16)> {
        if rect.bottom() <= self.window.start || rect.y >= self.window.end {
            return None;
        }
        let cut = u16::try_from(self.top.saturating_sub(rect.y)).ok()?;
        let y = u16::try_from(rect.y.saturating_sub(self.top)).ok()?;
        let on_strip = Rect::new(rect.x, y, rect.width, rect.height.saturating_sub(cut));
        Some((on_strip.intersection(self.buf.area), cut))
    }

    /// Copies the window to `area` of `buf`.
    fn show(self, area: Rect, buf: &mut Buffer) {
        let above = u16::try_from(self.window.start - self.top).unwrap_or(OVERSCAN);
        for dy in 0..area.height {
            for dx in 0..area.width {
                buf[(area.x + dx, area.y + dy)] = self.buf[(dx, above + dy)].clone();
            }
        }
    }
}

impl TileGrid<'_> {
    fn draw(&self, strip: &mut Strip) {
        let selected = self.sessions.get(self.selected);
        let highlighted = selected
            .map(|s| direct_peers(s, self.links))
            .unwrap_or_default();
        let node_numbers = self.scene.node_number_refs();

        for band in &self.scene.bands {
            match band {
                SceneBand::Cluster {
                    cluster_index,
                    group,
                    rect,
                    layout,
                } => {
                    let Some((frame, first_row)) = strip.place(*rect) else {
                        continue;
                    };
                    ClusterFrame {
                        cluster_index: *cluster_index,
                        layout,
                        message_count: group.links.iter().map(|l| l.message_count).sum(),
                        first_row,
                        theme: self.theme,
                    }
                    .render(frame, &mut strip.buf);
                    for node in &layout.nodes {
                        self.draw_session(
                            strip,
                            node.visible_idx,
                            Some(node.member_idx + 1),
                            self.scene.tile_rects[node.visible_idx],
                            &node_numbers,
                            &highlighted,
                        );
                    }
                }
                SceneBand::Row { cells } => {
                    for &(cell, rect) in cells {
                        match cell {
                            SceneCell::Session(visible_idx) => self.draw_session(
                                strip,
                                visible_idx,
                                None,
                                rect,
                                &node_numbers,
                                &highlighted,
                            ),
                            SceneCell::NewSession => {
                                let Some((tile, _)) = strip.place(rect) else {
                                    continue;
                                };
                                NewSessionTile {
                                    providers: self.providers,
                                    selected: self.selected == self.sessions.len(),
                                    theme: self.theme,
                                }
                                .render(tile, &mut strip.buf);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Draws the tile of the session at `visible_idx`, if the window shows any of it.
    fn draw_session(
        &self,
        strip: &mut Strip,
        visible_idx: usize,
        node_num: Option<usize>,
        rect: GridRect,
        node_numbers: &HashMap<EndpointKey<'_>, usize>,
        highlighted: &HashSet<EndpointKey<'_>>,
    ) {
        let Some((tile, _)) = strip.place(rect) else {
            return;
        };
        let session = &self.sessions[visible_idx];
        SessionTile {
            session,
            theme: self.theme,
            selected: visible_idx == self.selected,
            peer_highlight: highlighted
                .contains(&(session.agent_id.as_str(), session.session_id.as_str())),
            node_num,
            peers: &peer_labels(session, self.all_sessions, self.links, node_numbers),
            tab_group_badge: tab_group_badge(self.groups, self.theme, session),
            spinner_frame: self.spinner_frame,
            now_ms: self.now_ms,
        }
        .render(tile, &mut strip.buf);
    }
}

impl Widget for TileGrid<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if self.scene.bands.is_empty() || area.height == 0 || area.width == 0 {
            return;
        }
        let mut strip = Strip::new(self.scroll_y, area.width, area.height);
        self.draw(&mut strip);
        strip.show(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::layout::scene::{build_scene, grid_columns};
    use crate::tui::test_support::{
        FIXED_NOW_MS, SessionBuilder, buffer_text, dashboard, render_widget, sample_dashboard,
    };

    fn grid<'a>(
        scene: &'a DashboardScene,
        state: &'a panoptes_dash_protocol::DashboardState,
        groups: &'a TabGroupStore,
        theme: &'a Theme,
        scroll_y: u32,
    ) -> TileGrid<'a> {
        TileGrid {
            scene,
            sessions: &state.sessions,
            all_sessions: &state.sessions,
            providers: &state.providers,
            links: &state.links,
            groups,
            selected: 3,
            scroll_y,
            spinner_frame: 0,
            now_ms: FIXED_NOW_MS,
            theme,
        }
    }

    #[test]
    fn renders_two_columns_of_tiles() {
        let state = sample_dashboard();
        let (theme, groups) = (Theme::default(), TabGroupStore::new_in_memory());
        let scene = build_scene(&state, &state.sessions, 2, 100, 3, false);
        let buf = render_widget(grid(&scene, &state, &groups, &theme, 0), 100, 18);
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[test]
    fn scroll_offset_shows_lower_rows() {
        let state = sample_dashboard();
        let (theme, groups) = (Theme::default(), TabGroupStore::new_in_memory());
        let scene = build_scene(&state, &state.sessions, 1, 60, 3, false);
        let buf = render_widget(grid(&scene, &state, &groups, &theme, 27), 60, 9);
        let text = buffer_text(&buf);
        assert!(text.contains("Multiplayer army attacks"), "{text}");
        assert!(!text.contains("Build minesweeper"));
    }

    #[test]
    fn empty_scene_draws_nothing() {
        let state = sample_dashboard();
        let (theme, groups) = (Theme::default(), TabGroupStore::new_in_memory());
        let scene = DashboardScene::default();
        let buf = render_widget(grid(&scene, &state, &groups, &theme, 0), 20, 3);
        assert_eq!(buffer_text(&buf), "\n\n\n");
    }

    #[test]
    fn standalone_tile_shows_peer_label_when_peer_is_hidden_from_current_view() {
        let mut state = sample_dashboard();
        let source = &state.sessions[0];
        let target = &state.sessions[1];
        state.links.push(panoptes_dash_protocol::SessionLink {
            source: panoptes_dash_protocol::SessionEndpoint {
                agent_id: source.agent_id.clone(),
                session_id: source.session_id.clone(),
            },
            target: panoptes_dash_protocol::SessionEndpoint {
                agent_id: target.agent_id.clone(),
                session_id: target.session_id.clone(),
            },
            direction: panoptes_dash_protocol::LinkDirection::SourceToTarget,
            message_count: 2,
            last_message_summary: Some("Sync".into()),
            last_activity_ms: FIXED_NOW_MS,
        });
        let visible = vec![source.clone()];
        let (theme, groups) = (Theme::default(), TabGroupStore::new_in_memory());
        let scene = build_scene(&state, &visible, 1, 70, 0, false);
        let widget = TileGrid {
            scene: &scene,
            sessions: &visible,
            all_sessions: &state.sessions,
            providers: &state.providers,
            links: &state.links,
            groups: &groups,
            selected: 0,
            scroll_y: 0,
            spinner_frame: 0,
            now_ms: FIXED_NOW_MS,
            theme: &theme,
        };
        let text = buffer_text(&render_widget(widget, 70, 9));
        assert!(
            text.contains("⇄ Peers: → snake-c9 (2)"),
            "expected peer label on standalone tile:\n{text}"
        );
    }

    #[test]
    fn hidden_tiles_are_not_drawn() {
        let sessions: Vec<SessionSnapshot> = (0..500)
            .map(|i| SessionBuilder::new(&format!("s-{i}")).build())
            .collect();
        let state = dashboard(sessions);
        let (theme, groups) = (Theme::default(), TabGroupStore::new_in_memory());
        let scene = build_scene(&state, &state.sessions, 1, 60, 0, true);
        // The window shows three tiles: drawing any other one would index past the sessions.
        let widget = TileGrid {
            sessions: &state.sessions[..3],
            selected: 0,
            ..grid(&scene, &state, &groups, &theme, 0)
        };
        let text = buffer_text(&render_widget(widget, 60, 24));
        assert!(text.contains("ID: s-2"), "{text}");
    }

    mod prop_window {
        use super::*;
        use crate::tui::test_support::{endpoint, link};
        use panoptes_dash_protocol::{DashboardState, LinkDirection, SessionGroup};
        use proptest::prelude::*;

        /// Clusters of the given sizes, each with a link from every member to the next and from
        /// the first to the last, followed by `standalone` sessions.
        fn state(cluster_sizes: &[usize], standalone: usize) -> DashboardState {
            let total = cluster_sizes.iter().sum::<usize>() + standalone;
            let id = |i: usize| format!("sess-{i}");
            let mut state = dashboard(
                (0..total)
                    .map(|i| {
                        SessionBuilder::new(&id(i))
                            .title("日本語のタイトル🦀 that takes more than one line to show")
                            .peer(&format!("peer-{i}"))
                            .build()
                    })
                    .collect(),
            );
            let mut first = 0;
            for (n, &size) in cluster_sizes.iter().enumerate() {
                let last = first + size - 1;
                let links: Vec<_> = (first..last)
                    .map(|i| (i, i + 1))
                    .chain((size > 2).then_some((last, first)))
                    .map(|(a, b)| link(&id(a), &id(b), LinkDirection::SourceToTarget, a + 1))
                    .collect();
                state.links.extend(links.clone());
                state.groups.push(SessionGroup {
                    group_id: format!("cluster-{n}"),
                    members: (first..=last).map(|i| endpoint(&id(i))).collect(),
                    links,
                    last_activity_ms: 0,
                });
                first += size;
            }
            state
        }

        proptest! {
            /// The window shows exactly what drawing the whole grid and cutting the window out
            /// of it would show, wherever its edges cut tiles, frames and wires.
            #[test]
            fn the_window_is_a_cutout_of_the_whole_grid(
                cluster_sizes in prop::collection::vec(2usize..=7, 0..=3),
                standalone in 0usize..=6,
                include_new in any::<bool>(),
                width in 4u16..=170,
                height in 1u16..=40,
                scroll in any::<prop::sample::Index>(),
                selected in any::<prop::sample::Index>(),
            ) {
                let state = state(&cluster_sizes, standalone);
                let tiles = state.sessions.len() + usize::from(include_new);
                prop_assume!(tiles > 0);
                let selected = selected.index(tiles);
                let cols = grid_columns(width);
                let scene =
                    build_scene(&state, &state.sessions, cols, width, selected, include_new);
                let (theme, groups) = (Theme::default(), TabGroupStore::new_in_memory());
                let total_height = u16::try_from(scene.total_height).unwrap();
                let scroll_y = u16::try_from(scroll.index(usize::from(total_height))).unwrap();
                let widget = TileGrid {
                    selected,
                    ..grid(&scene, &state, &groups, &theme, u32::from(scroll_y))
                };

                let mut whole = Strip::new(0, width, total_height);
                widget.draw(&mut whole);
                let window = render_widget(widget, width, height);
                for y in 0..height {
                    for x in 0..width {
                        // `whole` ends with blank rows; past those there is nothing either.
                        let expected = whole.buf.cell((x, scroll_y + y)).cloned();
                        prop_assert_eq!(
                            &window[(x, y)],
                            &expected.unwrap_or_default(),
                            "row {} column {} of the window at {}", y, x, scroll_y
                        );
                    }
                }
            }
        }
    }
}
