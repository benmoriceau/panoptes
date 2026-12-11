//! Whole-pipeline tests of [`compute_cluster_layout`]: scenarios plus property tests.

use super::*;
use crate::test_support::{endpoint, link, session};
use panoptes_dash_protocol::{LinkDirection, SessionLink, SessionStatus};
use proptest::prelude::*;

const DIRECTED: LinkDirection = LinkDirection::SourceToTarget;
const BOTH: LinkDirection = LinkDirection::Bidirectional;

/// Idle sessions named by `ids`, started in that order.
fn sessions(ids: &[&str]) -> Vec<SessionSnapshot> {
    (1u64..)
        .zip(ids)
        .map(|(i, id)| session(id).peer(id).started_at(i * 100).build())
        .collect()
}

fn group_of(ids: &[&str], links: Vec<SessionLink>) -> SessionGroup {
    SessionGroup {
        group_id: "group-1".into(),
        members: ids.iter().map(|id| endpoint(id)).collect(),
        links,
        last_activity_ms: 0,
    }
}

/// Lays out `ids` (all visible, in order) linked by `links`.
fn layout(
    ids: &[&str],
    links: Vec<SessionLink>,
    selected: Option<usize>,
    width: u16,
) -> ClusterLayout {
    let members: Vec<usize> = (0..ids.len()).collect();
    compute_cluster_layout(
        &group_of(ids, links),
        &sessions(ids),
        &members,
        selected,
        width,
    )
}

fn layers_of(layout: &ClusterLayout) -> Vec<usize> {
    layout.nodes.iter().map(|n| n.layer).collect()
}

fn arrows(layout: &ClusterLayout) -> Vec<char> {
    let mut arrows: Vec<char> = layout.wire_cells.values().filter_map(|c| c.arrow).collect();
    arrows.sort_unstable();
    arrows
}

fn contains(rect: Rect, x: u16, y: u16) -> bool {
    x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom()
}

fn assert_no_wires_on_tiles(layout: &ClusterLayout) {
    for &(x, y) in layout.wire_cells.keys() {
        for node in &layout.nodes {
            assert!(
                !contains(node.rect, x, y),
                "wire cell ({x},{y}) overlaps member {} at {:?}",
                node.member_idx,
                node.rect
            );
        }
    }
}

// --- degenerate input ---

#[test]
fn no_members_gives_an_empty_layout() {
    let group = group_of(&["a"], vec![]);
    let empty = compute_cluster_layout(&group, &sessions(&["a"]), &[], None, 120);
    assert_eq!(empty, ClusterLayout::default());
}

#[test]
fn too_narrow_box_gives_an_empty_layout() {
    let narrow = layout(&["a", "b"], vec![link("a", "b", BOTH, 1)], None, 11);
    assert_eq!(narrow, ClusterLayout::default());
}

#[test]
fn self_loops_and_outside_links_draw_nothing() {
    let links = vec![link("a", "a", BOTH, 1), link("a", "outside", DIRECTED, 1)];
    let result = layout(&["a", "b", "c"], links, None, 160);
    assert_eq!(result.nodes.len(), 3);
    assert!(result.wire_cells.is_empty());
}

// --- shapes ---

#[test]
fn coordinator_sits_above_two_communicating_workers() {
    let links = vec![
        link("coord", "mine", DIRECTED, 1),
        link("coord", "snake", DIRECTED, 1),
        link("mine", "snake", BOTH, 3),
    ];
    let result = layout(&["mine", "snake", "coord"], links, Some(2), 160);
    assert_no_wires_on_tiles(&result);
    assert_eq!(layers_of(&result), [1, 1, 0]);
    assert_eq!(arrows(&result), ['►', '▼', '▼', '◄']);
}

#[test]
fn bidirectional_triangle_spans_two_layers_with_arrows_both_ways() {
    let links = vec![
        link("a", "b", BOTH, 2),
        link("b", "c", BOTH, 1),
        link("a", "c", BOTH, 4),
    ];
    let result = layout(&["a", "b", "c"], links, Some(0), 160);
    assert_no_wires_on_tiles(&result);
    assert_eq!(layers_of(&result).into_iter().max(), Some(1));
    let arrows = arrows(&result);
    for arrow in ['▲', '▼', '◄', '►'] {
        assert!(arrows.contains(&arrow), "missing {arrow} in {arrows:?}");
    }
}

#[test]
fn diamond_with_skip_link_uses_three_layers() {
    let links = vec![
        link("a", "b", DIRECTED, 1),
        link("a", "c", DIRECTED, 1),
        link("b", "d", DIRECTED, 1),
        link("c", "d", DIRECTED, 1),
        link("a", "d", DIRECTED, 2),
    ];
    let result = layout(&["a", "b", "c", "d"], links, None, 150);
    assert_no_wires_on_tiles(&result);
    assert_eq!(layers_of(&result), [0, 1, 1, 2]);
}

#[test]
fn short_bidirectional_path_is_one_row_in_order() {
    let links = vec![link("a", "b", BOTH, 1), link("b", "c", BOTH, 2)];
    let result = layout(&["a", "b", "c"], links, Some(0), 160);
    assert_no_wires_on_tiles(&result);
    assert_eq!(layers_of(&result), [0, 0, 0]);
    let xs: Vec<u16> = result.nodes.iter().map(|n| n.rect.x).collect();
    assert!(xs.is_sorted(), "{xs:?}");
}

#[test]
fn edges_touching_the_selection_are_highlighted() {
    let links = vec![link("a", "b", BOTH, 1), link("b", "c", BOTH, 2)];
    let selected = layout(&["a", "b", "c"], links.clone(), Some(0), 160);
    assert!(selected.wire_cells.values().any(|c| c.highlighted));
    let unselected = layout(&["a", "b", "c"], links, None, 160);
    assert!(unselected.wire_cells.values().all(|c| !c.highlighted));
}

#[test]
fn path_wraps_to_two_columns_at_medium_width() {
    let links = vec![link("a", "b", BOTH, 1), link("b", "c", BOTH, 2)];
    let result = layout(&["a", "b", "c"], links, None, 100);
    assert_no_wires_on_tiles(&result);
    assert!(layers_of(&result).into_iter().max() >= Some(1));
}

#[test]
fn path_stacks_in_one_column_at_narrow_width() {
    let links = vec![link("a", "b", BOTH, 1), link("b", "c", BOTH, 2)];
    let result = layout(&["a", "b", "c"], links, None, 60);
    assert_no_wires_on_tiles(&result);
    assert_eq!(layers_of(&result).into_iter().max(), Some(2));
}

#[test]
fn two_members_sit_side_by_side_when_wide() {
    let result = layout(&["a", "b"], vec![link("a", "b", DIRECTED, 5)], None, 120);
    assert_no_wires_on_tiles(&result);
    assert_eq!(layers_of(&result), [0, 0]);
}

#[test]
fn two_members_stack_when_narrow() {
    let result = layout(&["a", "b"], vec![link("a", "b", DIRECTED, 5)], None, 60);
    assert_no_wires_on_tiles(&result);
    assert_ne!(result.nodes[0].layer, result.nodes[1].layer);
}

#[test]
fn directed_cycle_lays_out_cleanly() {
    let links = vec![
        link("a", "b", DIRECTED, 1),
        link("b", "c", DIRECTED, 1),
        link("c", "a", DIRECTED, 1),
    ];
    let result = layout(&["a", "b", "c"], links, None, 150);
    assert_no_wires_on_tiles(&result);
    assert_eq!(result.nodes.len(), 3);
}

#[test]
fn bidirectional_peer_shares_the_row_of_its_directed_partner() {
    let links = vec![link("a", "b", DIRECTED, 1), link("b", "c", BOTH, 2)];
    let result = layout(&["a", "b", "c"], links, None, 150);
    assert_no_wires_on_tiles(&result);
    assert_eq!(layers_of(&result), [0, 1, 1]);
}

fn coordinator_with_meshed_workers() -> Vec<SessionLink> {
    vec![
        link("coord", "a", DIRECTED, 1),
        link("coord", "b", DIRECTED, 1),
        link("coord", "c", DIRECTED, 1),
        link("a", "b", BOTH, 2),
        link("b", "c", BOTH, 2),
        link("a", "c", BOTH, 3),
    ]
}

#[test]
fn same_row_u_turn_adds_a_gap_below_the_last_layer() {
    let ids = ["coord", "a", "b", "c"];
    let result = layout(&ids, coordinator_with_meshed_workers(), Some(1), 160);
    assert_no_wires_on_tiles(&result);
    let last_row_bottom = result.nodes[1].rect.bottom();
    assert!(result.inner_height > last_row_bottom + 1);
    assert!(
        result
            .wire_cells
            .iter()
            .any(|(&(_, y), c)| y > last_row_bottom && c.mask != 0)
    );
}

#[test]
fn oversized_layer_wraps_onto_extra_rows() {
    let ids = ["coord", "a", "b", "c"];
    let result = layout(&ids, coordinator_with_meshed_workers(), None, 100);
    assert_no_wires_on_tiles(&result);
    assert!(layers_of(&result).into_iter().max() >= Some(2));
}

// --- rendering ---

fn cell(mask: u8, arrow: Option<char>, label_ch: Option<char>, highlighted: bool) -> WireCell {
    WireCell {
        mask,
        arrow,
        label_ch,
        highlighted,
    }
}

fn render(cells: Vec<((u16, u16), WireCell)>) -> Buffer {
    let layout = ClusterLayout {
        inner_height: 12,
        nodes: Vec::new(),
        wire_cells: cells.into_iter().collect(),
    };
    let mut buf = Buffer::empty(Rect::new(0, 0, 12, 10));
    layout.render_wires(&mut buf, 0, 0, Color::Magenta);
    buf
}

#[test]
fn highlighted_wires_render_bold_light_magenta() {
    let buf = render(vec![(
        (1, 0),
        cell(wire_canvas::BIT_N | wire_canvas::BIT_S, None, None, true),
    )]);
    assert_eq!(buf[(1, 0)].symbol(), "│");
    assert_eq!(buf[(1, 0)].fg, Color::LightMagenta);
    assert!(buf[(1, 0)].modifier.contains(Modifier::BOLD));
}

#[test]
fn arrows_render_over_wires_in_the_base_colour() {
    let buf = render(vec![(
        (9, 1),
        cell(wire_canvas::BIT_E, Some('◄'), None, false),
    )]);
    assert_eq!(buf[(9, 1)].symbol(), "◄");
    assert_eq!(buf[(9, 1)].fg, Color::Magenta);
}

#[test]
fn bare_labels_render_gray() {
    let buf = render(vec![((10, 2), cell(0, None, Some('3'), false))]);
    assert_eq!(buf[(10, 2)].symbol(), "3");
    assert_eq!(buf[(10, 2)].fg, Color::Gray);
}

#[test]
fn cells_outside_the_buffer_are_clipped() {
    let buf = render(vec![
        ((40, 0), cell(wire_canvas::BIT_E, None, None, false)),
        ((0, 40), cell(wire_canvas::BIT_E, None, None, false)),
    ]);
    assert!(buf.content.iter().all(|c| c.symbol() == " "));
}

#[test]
fn wires_are_drawn_relative_to_the_origin() {
    let layout = ClusterLayout {
        inner_height: 1,
        nodes: Vec::new(),
        wire_cells: HashMap::from([((0, 0), cell(0, Some('▲'), None, false))]),
    };
    let mut buf = Buffer::empty(Rect::new(0, 0, 12, 10));
    layout.render_wires(&mut buf, 5, 3, Color::Magenta);
    assert_eq!(buf[(5, 3)].symbol(), "▲");
}

// --- properties ---

/// A random cluster: visible sessions, the members among them, links, selection and width.
#[derive(Debug, Clone)]
struct Scenario {
    sessions: Vec<SessionSnapshot>,
    members: Vec<usize>,
    group: SessionGroup,
    selected: Option<usize>,
    width: u16,
}

impl Scenario {
    fn layout(&self) -> ClusterLayout {
        compute_cluster_layout(
            &self.group,
            &self.sessions,
            &self.members,
            self.selected,
            self.width,
        )
    }
}

fn scenario() -> impl Strategy<Value = Scenario> {
    (1usize..=7, 0usize..3)
        .prop_flat_map(|(n, extra)| {
            let total = n + extra;
            (
                Just(n),
                Just((0..total).collect::<Vec<_>>()).prop_shuffle(),
                prop::collection::vec((any::<bool>(), 0u64..4), total),
                prop::collection::vec((0..total, 0..total, any::<bool>(), 1usize..30), 0..12),
                prop::option::of(0..total),
                12u16..=220,
            )
        })
        .prop_map(|(n, order, session_traits, raw_links, selected, width)| {
            let ids: Vec<String> = (0..order.len()).map(|i| format!("s{i}")).collect();
            let sessions = ids
                .iter()
                .zip(&session_traits)
                .map(|(id, &(open, started))| {
                    let status = if open {
                        SessionStatus::Idle
                    } else {
                        SessionStatus::Close
                    };
                    session(id).status(status).started_at(started).build()
                })
                .collect();
            let members = order[..n].to_vec();
            let links = raw_links
                .into_iter()
                .map(|(a, b, both, count)| {
                    let direction = if both { BOTH } else { DIRECTED };
                    link(&ids[a], &ids[b], direction, count)
                })
                .collect();
            let group = SessionGroup {
                group_id: "g".into(),
                members: members.iter().map(|&i| endpoint(&ids[i])).collect(),
                links,
                last_activity_ms: 0,
            };
            Scenario {
                sessions,
                members,
                group,
                selected,
                width,
            }
        })
}

proptest! {
    #[test]
    fn every_member_gets_exactly_one_tile(s in scenario()) {
        let layout = s.layout();
        prop_assert_eq!(layout.nodes.len(), s.members.len());
        for (i, node) in layout.nodes.iter().enumerate() {
            prop_assert_eq!(node.member_idx, i);
            prop_assert_eq!(node.visible_idx, s.members[i]);
            prop_assert_eq!(node.rect.height, GRAPH_TILE_HEIGHT);
            prop_assert!(node.rect.width > 0);
        }
    }

    #[test]
    fn tiles_never_overlap(s in scenario()) {
        let layout = s.layout();
        for (i, a) in layout.nodes.iter().enumerate() {
            for b in &layout.nodes[i + 1..] {
                prop_assert!(
                    !a.rect.intersects(b.rect),
                    "members {} {:?} and {} {:?} overlap",
                    a.member_idx, a.rect, b.member_idx, b.rect
                );
            }
        }
    }

    #[test]
    fn tiles_fit_the_reported_height(s in scenario()) {
        let layout = s.layout();
        for node in &layout.nodes {
            prop_assert!(node.rect.bottom() <= layout.inner_height);
        }
    }

    #[test]
    fn wires_stay_inside_the_box_and_off_the_tiles(s in scenario()) {
        let layout = s.layout();
        for &(x, y) in layout.wire_cells.keys() {
            prop_assert!(x < s.width && y < layout.inner_height, "({x},{y}) outside");
            for node in &layout.nodes {
                prop_assert!(!contains(node.rect, x, y), "({x},{y}) on {:?}", node.rect);
            }
        }
    }

    #[test]
    fn layout_is_deterministic(s in scenario()) {
        prop_assert_eq!(s.layout(), s.layout());
    }
}
