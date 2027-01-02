//! The scrollable grid of session tiles and cluster frames.

use super::cluster_frame::ClusterFrame;
use super::new_session_tile::NewSessionTile;
use super::session_tile::{SessionTile, tab_group_badge};
use crate::factories::FactoryStore;
use crate::tab_groups::TabGroupStore;
use crate::tui::layout::scene::{DashboardScene, SceneBand, SceneCell};
use crate::tui::peers::peer_labels;
use crate::tui::theme::Theme;
use panoptes_dash_protocol::{ProviderManifest, SessionLink, SessionSnapshot};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;

/// Renders a laid-out [`DashboardScene`] onto an off-screen canvas and shows the window
/// starting at `scroll_y`.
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
    /// Communication links, for peer labels.
    pub links: &'a [SessionLink],
    /// Tab groups, for tile badges.
    pub groups: &'a TabGroupStore,
    /// Factories (for the mark of their Manager).
    pub factories: &'a FactoryStore,
    /// Selected visible index.
    pub selected: usize,
    /// First canvas row shown.
    pub scroll_y: u16,
    /// Spinner animation frame.
    pub spinner_frame: usize,
    /// Current time, for relative ages.
    pub now_ms: u64,
    /// Colours.
    pub theme: &'a Theme,
}

impl TileGrid<'_> {
    fn draw_canvas(&self, canvas: &mut Buffer) {
        let node_numbers = self.scene.node_number_refs();

        for band in &self.scene.bands {
            match band {
                SceneBand::Cluster {
                    cluster_index,
                    group,
                    rect,
                    layout,
                } => {
                    ClusterFrame {
                        cluster_index: *cluster_index,
                        layout,
                        message_count: group.links.iter().map(|l| l.message_count).sum(),
                        theme: self.theme,
                    }
                    .render(*rect, canvas);
                    for node in &layout.nodes {
                        let session = &self.sessions[node.visible_idx];
                        let peers =
                            peer_labels(session, self.all_sessions, self.links, &node_numbers);
                        self.tile(session, node.visible_idx, Some(node.member_idx + 1), &peers)
                            .render(self.scene.tile_rects[node.visible_idx], canvas);
                    }
                }
                SceneBand::Row { cells } => {
                    for &(cell, rect) in cells {
                        match cell {
                            SceneCell::Session(visible_idx) => {
                                let session = &self.sessions[visible_idx];
                                let peers = peer_labels(
                                    session,
                                    self.all_sessions,
                                    self.links,
                                    &node_numbers,
                                );
                                self.tile(session, visible_idx, None, &peers)
                                    .render(rect, canvas);
                            }
                            SceneCell::NewSession => {
                                NewSessionTile {
                                    providers: self.providers,
                                    selected: self.selected == self.sessions.len(),
                                    theme: self.theme,
                                }
                                .render(rect, canvas);
                            }
                        }
                    }
                }
            }
        }
    }

    fn tile<'b>(
        &'b self,
        session: &'b SessionSnapshot,
        visible_idx: usize,
        node_num: Option<usize>,
        peers: &'b [String],
    ) -> SessionTile<'b> {
        SessionTile {
            session,
            theme: self.theme,
            selected: visible_idx == self.selected,
            node_num,
            peers,
            tab_group_badge: tab_group_badge(self.groups, self.factories, self.theme, session),
            spinner_frame: self.spinner_frame,
            now_ms: self.now_ms,
        }
    }
}

impl Widget for TileGrid<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if self.scene.bands.is_empty() || area.height == 0 || area.width == 0 {
            return;
        }
        let canvas_height = self.scene.total_height.max(area.height);
        let mut canvas = Buffer::empty(Rect::new(0, 0, area.width, canvas_height));
        self.draw_canvas(&mut canvas);

        for dy in 0..area.height {
            let src_y = self.scroll_y.saturating_add(dy);
            if src_y >= canvas_height {
                break;
            }
            for dx in 0..area.width {
                buf[(area.x + dx, area.y + dy)] = canvas[(dx, src_y)].clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::layout::scene::build_scene;
    use crate::tui::test_support::{FIXED_NOW_MS, buffer_text, render_widget, sample_dashboard};

    fn grid<'a>(
        scene: &'a DashboardScene,
        state: &'a panoptes_dash_protocol::DashboardState,
        (groups, factories): &'a (TabGroupStore, FactoryStore),
        theme: &'a Theme,
        scroll_y: u16,
    ) -> TileGrid<'a> {
        TileGrid {
            scene,
            sessions: &state.sessions,
            all_sessions: &state.sessions,
            providers: &state.providers,
            links: &state.links,
            groups,
            factories,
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
        let (theme, groups) = (
            Theme::default(),
            (
                TabGroupStore::new_in_memory(),
                FactoryStore::new_in_memory(),
            ),
        );
        let scene = build_scene(&state, &state.sessions, 2, 100, 3, false);
        let buf = render_widget(grid(&scene, &state, &groups, &theme, 0), 100, 18);
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[test]
    fn scroll_offset_shows_lower_rows() {
        let state = sample_dashboard();
        let (theme, groups) = (
            Theme::default(),
            (
                TabGroupStore::new_in_memory(),
                FactoryStore::new_in_memory(),
            ),
        );
        let scene = build_scene(&state, &state.sessions, 1, 60, 3, false);
        let buf = render_widget(grid(&scene, &state, &groups, &theme, 27), 60, 9);
        let text = buffer_text(&buf);
        assert!(text.contains("Multiplayer army attacks"), "{text}");
        assert!(!text.contains("Build minesweeper"));
    }

    #[test]
    fn empty_scene_draws_nothing() {
        let state = sample_dashboard();
        let (theme, groups) = (
            Theme::default(),
            (
                TabGroupStore::new_in_memory(),
                FactoryStore::new_in_memory(),
            ),
        );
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
        let (theme, groups) = (
            Theme::default(),
            (
                TabGroupStore::new_in_memory(),
                FactoryStore::new_in_memory(),
            ),
        );
        let scene = build_scene(&state, &visible, 1, 70, 0, false);
        let widget = TileGrid {
            scene: &scene,
            sessions: &visible,
            all_sessions: &state.sessions,
            providers: &state.providers,
            links: &state.links,
            groups: &groups.0,
            factories: &FactoryStore::new_in_memory(),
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
    fn selecting_a_linked_session_highlights_only_the_arrow_not_its_peer_tile() {
        use panoptes_dash_protocol::{LinkDirection, SessionEndpoint, SessionGroup, SessionLink};
        use ratatui::style::Modifier;

        let mut state = sample_dashboard();
        // Keep two linked sessions and one standalone session so we can select either one
        // linked session or neither (selecting the standalone session).
        state.sessions.truncate(3);
        let ep = |i: usize| SessionEndpoint {
            agent_id: state.sessions[i].agent_id.clone(),
            session_id: state.sessions[i].session_id.clone(),
        };
        let link = SessionLink {
            source: ep(0),
            target: ep(1),
            direction: LinkDirection::SourceToTarget,
            message_count: 3,
            last_message_summary: Some("Sync".into()),
            last_activity_ms: FIXED_NOW_MS,
        };
        state.links = vec![link.clone()];
        state.groups = vec![SessionGroup {
            group_id: format!("cluster:{}/{}", ep(0).agent_id, ep(0).session_id),
            members: vec![ep(0), ep(1)],
            links: vec![link],
            last_activity_ms: FIXED_NOW_MS,
        }];

        let theme = Theme::default();
        let groups = TabGroupStore::new_in_memory();
        let factories = FactoryStore::new_in_memory();
        let render = |selected: usize| {
            let scene = build_scene(&state, &state.sessions, 2, 160, selected, false);
            let h = scene.total_height;
            let buf = render_widget(
                TileGrid {
                    scene: &scene,
                    sessions: &state.sessions,
                    all_sessions: &state.sessions,
                    providers: &state.providers,
                    links: &state.links,
                    groups: &groups,
                    factories: &factories,
                    selected,
                    scroll_y: 0,
                    spinner_frame: 0,
                    now_ms: FIXED_NOW_MS,
                    theme: &theme,
                },
                160,
                h,
            );
            (scene, buf)
        };

        let (scene_peer_selected, buf_peer_selected) = render(0);
        let (scene_neither, buf_neither) = render(2);
        let peer_rect = scene_peer_selected.tile_rects[1];
        assert_eq!(peer_rect, scene_neither.tile_rects[1]);

        for y in peer_rect.y..(peer_rect.y + peer_rect.height) {
            for x in peer_rect.x..(peer_rect.x + peer_rect.width) {
                assert_eq!(
                    buf_peer_selected[(x, y)],
                    buf_neither[(x, y)],
                    "peer tile cell ({x},{y}) changed when its link partner was selected"
                );
            }
        }

        let is_highlighted_arrow = |buf: &Buffer, scene: &DashboardScene| {
            let cluster_rect = match &scene.bands[0] {
                SceneBand::Cluster { rect, .. } => *rect,
                SceneBand::Row { .. } => panic!("expected cluster band"),
            };
            let in_tile = |x, y| {
                [scene.tile_rects[0], scene.tile_rects[1]]
                    .iter()
                    .any(|r| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height)
            };
            (cluster_rect.y..(cluster_rect.y + cluster_rect.height)).any(|y| {
                (cluster_rect.x..(cluster_rect.x + cluster_rect.width)).any(|x| {
                    !in_tile(x, y)
                        && buf[(x, y)].fg == theme.peer
                        && buf[(x, y)].modifier.contains(Modifier::BOLD)
                })
            })
        };
        assert!(is_highlighted_arrow(
            &buf_peer_selected,
            &scene_peer_selected
        ));
        assert!(!is_highlighted_arrow(&buf_neither, &scene_neither));
    }
}
