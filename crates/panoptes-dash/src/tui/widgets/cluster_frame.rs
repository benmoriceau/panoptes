//! Border, title and connector wires of a linked-session cluster.

use crate::tui::layout::graph::ClusterLayout;
use crate::tui::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::Span;
use ratatui::widgets::{Block, BorderType, Borders, Widget};

/// Frame around the tiles of one linked-session cluster, with the wires between them.
/// The tiles themselves are drawn on top by the tile grid.
#[derive(Debug, Clone, Copy)]
pub struct ClusterFrame<'a> {
    /// Index of the cluster (selects its colour and number).
    pub cluster_index: usize,
    /// Graph layout of the cluster, relative to the frame's inside.
    pub layout: &'a ClusterLayout,
    /// Messages exchanged inside the cluster.
    pub message_count: usize,
    /// Rows of the frame scrolled out above the area it is drawn on. An area too short for the
    /// other rows shows the first of them: the frame is only closed where its real ends are.
    pub first_row: u16,
    /// Colours.
    pub theme: &'a Theme,
}

impl Widget for ClusterFrame<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let color = self.theme.cluster_color(self.cluster_index);
        let title = format!(
            " 🔗 Linked Group #{} · {} sessions · {} msgs ",
            self.cluster_index + 1,
            self.layout.nodes.len(),
            self.message_count
        );
        let mut block = Block::default().border_type(BorderType::Rounded);
        let mut borders = Borders::LEFT | Borders::RIGHT;
        if self.first_row == 0 {
            borders |= Borders::TOP;
            block = block.title(Span::styled(title, self.theme.bold(color)));
        }
        if self.first_row.saturating_add(area.height) >= self.layout.framed_height() {
            borders |= Borders::BOTTOM;
        }
        block
            .borders(borders)
            .border_style(self.theme.fg(color))
            .render(area, buf);
        self.layout.render_wires(
            buf,
            area.x.saturating_add(1),
            i32::from(area.y) + 1 - i32::from(self.first_row),
            color,
            self.theme.text_dim,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::layout::graph::compute_cluster_layout;
    use crate::tui::test_support::{
        IDLE_ID, WAITING_ID, WORKING_ID, buffer_text, endpoint, link, render_widget,
        sample_sessions,
    };
    use panoptes_dash_protocol::{LinkDirection, SessionGroup};

    fn layout() -> ClusterLayout {
        let links = vec![
            link(IDLE_ID, WAITING_ID, LinkDirection::SourceToTarget, 1),
            link(WAITING_ID, WORKING_ID, LinkDirection::Bidirectional, 3),
        ];
        let group = SessionGroup {
            group_id: "group-1".into(),
            members: vec![
                endpoint(WAITING_ID),
                endpoint(WORKING_ID),
                endpoint(IDLE_ID),
            ],
            links,
            last_activity_ms: 0,
        };
        compute_cluster_layout(&group, &sample_sessions(), &[0, 1, 2], None, 98)
    }

    fn frame<'a>(layout: &'a ClusterLayout, theme: &'a Theme) -> ClusterFrame<'a> {
        ClusterFrame {
            cluster_index: 0,
            layout,
            message_count: 4,
            first_row: 0,
            theme,
        }
    }

    #[test]
    fn renders_title_and_wires() {
        let (theme, layout) = (Theme::default(), layout());
        let buf = render_widget(frame(&layout, &theme), 100, layout.framed_height());
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[test]
    fn a_cut_frame_shows_the_rows_that_are_left() {
        let (theme, layout) = (Theme::default(), layout());
        let rows = layout.framed_height();
        let whole = render_widget(frame(&layout, &theme), 100, rows);
        for (first_row, height) in [(0, rows - 1), (1, rows - 1), (5, 4), (rows - 1, 1)] {
            let cut = ClusterFrame {
                first_row,
                ..frame(&layout, &theme)
            };
            let buf = render_widget(cut, 100, height);
            for (x, y) in (0..100).flat_map(|x| (0..height).map(move |y| (x, y))) {
                assert_eq!(
                    buf[(x, y)],
                    whole[(x, first_row + y)],
                    "({x}, {y}) of {height} rows from {first_row}"
                );
            }
        }
    }
}
