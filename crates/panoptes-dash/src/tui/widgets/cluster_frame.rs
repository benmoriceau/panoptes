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
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.theme.fg(color))
            .title(Span::styled(title, self.theme.bold(color)))
            .render(area, buf);
        self.layout.render_wires(
            buf,
            area.x.saturating_add(1),
            area.y.saturating_add(1),
            color,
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

    #[test]
    fn renders_title_and_wires() {
        let theme = Theme::default();
        let sessions = sample_sessions();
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
        let layout = compute_cluster_layout(&group, &sessions, &[0, 1, 2], None, 98);
        let frame = ClusterFrame {
            cluster_index: 0,
            layout: &layout,
            message_count: 4,
            theme: &theme,
        };
        let buf = render_widget(frame, 100, layout.inner_height + 2);
        insta::assert_snapshot!(buffer_text(&buf));
    }
}
