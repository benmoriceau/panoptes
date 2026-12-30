//! Metadata block at the top of the detail view.

use crate::format::{format_usage_plain, shorten_home_path};
use crate::text::{display_width, truncate_end};
use crate::tui::theme::Theme;
use crate::tui::widgets::session_tile::TabGroupBadge;
use crate::tui::widgets::status_badge::StatusBadge;
use panoptes_dash_protocol::SessionSnapshot;
use panoptes_dash_protocol::question::QUESTION_DETAIL_LABEL;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Widget};

const SEP: &str = "  │  ";
const TITLE: &str = "Title: ";
/// Columns reserved on the title line for the path and position.
const TITLE_RESERVED: usize = 42;
/// Narrowest part of a longer path that is still worth showing.
const MIN_CWD_WIDTH: usize = 8;

/// Position of the transcript viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollPosition {
    /// At the end, following new messages.
    End,
    /// Scrolled to a fixed line.
    Line {
        /// First visible line, 1-based.
        current: usize,
        /// Total number of lines.
        total: usize,
    },
}

impl ScrollPosition {
    fn tag(self) -> String {
        match self {
            // Where the reader is, in words that do not describe the session: a closed one has a
            // last line too.
            ScrollPosition::End => "Last line".into(),
            ScrollPosition::Line { current, total } => format!("Line {current}/{total}"),
        }
    }
}

/// Status, group, id, pid, title, path, message count, usage and peers of a session.
#[derive(Debug, Clone, Copy)]
pub struct DetailHeader<'a> {
    /// Session shown.
    pub session: &'a SessionSnapshot,
    /// Tab group badge.
    pub group: Option<TabGroupBadge<'a>>,
    /// Peer link labels.
    pub peers: &'a [String],
    /// Messages in the loaded conversation.
    pub message_count: usize,
    /// Transcript position.
    pub position: ScrollPosition,
    /// Spinner animation frame.
    pub spinner_frame: usize,
    /// Colours.
    pub theme: &'a Theme,
}

impl DetailHeader<'_> {
    fn status_line(&self) -> Line<'static> {
        let t = self.theme;
        let s = self.session;
        let detail = s
            .status_detail
            .as_deref()
            .or_else(|| s.pending_question.as_ref().map(|_| QUESTION_DETAIL_LABEL))
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        let group = match self.group {
            Some(badge) => Span::styled(format!("Group: [{}]", badge.label()), t.bold(badge.color)),
            None => Span::styled("Group: none", t.muted()),
        };
        let pid = s.pid.map_or_else(|| "-".to_string(), |p| p.to_string());
        Line::from(vec![
            StatusBadge::new(s.status, self.spinner_frame, t).span(),
            Span::styled(detail, t.dim()),
            Span::raw(SEP),
            group,
            Span::raw(SEP),
            Span::styled("ID: ", t.muted()),
            Span::styled(s.session_id.clone(), t.fg(t.accent)),
            Span::raw(SEP),
            Span::styled(format!("PID: {pid}"), t.dim()),
        ])
    }

    fn title_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        let s = self.session;
        let cwd = s
            .cwd
            .as_deref()
            .map_or_else(|| "-".to_string(), shorten_home_path);
        let position = format!("{} msgs · [{}]", self.message_count, self.position.tag());
        // The title and the folder make room for the position, which changes while reading.
        let sep = display_width(SEP);
        let room = width.saturating_sub(display_width(TITLE) + sep + display_width(&position));
        let title = truncate_end(&s.title, width.saturating_sub(TITLE_RESERVED).min(room));
        let cwd_room = room.saturating_sub(display_width(&title) + sep);
        let mut spans = vec![
            Span::styled(TITLE, t.muted()),
            Span::styled(title, t.bold(t.text)),
        ];
        if cwd_room >= MIN_CWD_WIDTH.min(display_width(&cwd)) {
            spans.push(Span::raw(SEP));
            spans.push(Span::styled(truncate_end(&cwd, cwd_room), t.muted()));
        }
        spans.push(Span::raw(SEP));
        spans.push(Span::styled(position, t.fg(t.accent_soft)));
        Line::from(spans)
    }
}

impl Widget for DetailHeader<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let width = usize::from(area.width);
        let mut lines = vec![self.status_line(), self.title_line(width)];
        if let Some(u) = &self.session.usage {
            let mut spans = vec![
                Span::styled("Usage: ", t.muted()),
                Span::styled(format_usage_plain(Some(u)), t.bold(t.success)),
            ];
            if let Some(model) = &u.model {
                spans.push(Span::styled(format!("  ·  {model}"), t.dim()));
            }
            lines.push(Line::from(spans));
        }
        if !self.peers.is_empty() {
            lines.push(Line::from(vec![
                Span::styled("Peers: ", t.muted()),
                Span::styled(
                    truncate_end(&self.peers.join("  •  "), width.saturating_sub(8)),
                    t.bold(t.peer),
                ),
            ]));
        }
        let block = Block::default()
            .borders(Borders::BOTTOM)
            .border_style(t.muted());
        Paragraph::new(lines).block(block).render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{SessionBuilder, buffer_text, render_widget, sample_sessions};
    use panoptes_dash_protocol::SessionStatus;
    use rstest::rstest;

    #[test]
    fn renders_metadata_usage_and_peers() {
        let theme = Theme::default();
        let session = &sample_sessions()[1];
        let peers = vec!["⇄ minesweeper-b0".to_string()];
        let header = DetailHeader {
            session,
            group: Some(TabGroupBadge {
                name: "Core",
                color: theme.tab_group_color(0),
                is_control_plane: false,
            }),
            peers: &peers,
            message_count: 12,
            position: ScrollPosition::End,
            spinner_frame: 0,
            theme: &theme,
        };
        insta::assert_snapshot!(buffer_text(&render_widget(header, 120, 5)));
    }

    #[test]
    fn the_end_of_a_closed_session_does_not_look_like_a_running_one() {
        let theme = Theme::default();
        let session = SessionBuilder::new("done")
            .status(SessionStatus::Close)
            .build();
        let header = DetailHeader {
            session: &session,
            group: None,
            peers: &[],
            message_count: 3,
            position: ScrollPosition::End,
            spinner_frame: 0,
            theme: &theme,
        };
        let out = buffer_text(&render_widget(header, 120, 4));
        assert!(out.contains("○ close") && !out.to_lowercase().contains("live"));
        assert!(out.contains("3 msgs · [Last line]"));
    }

    #[rstest]
    #[case::everything_fits(100, "  │  /tmp/projects/games/minesweeper  │  ")]
    #[case::the_folder_is_cut(72, "  │  /tmp/pro…  │  ")]
    #[case::the_folder_is_left_out(62, "Minesweeper CLI game  │  ")]
    fn the_position_stays_visible_on_a_narrow_terminal(#[case] width: u16, #[case] before: &str) {
        let theme = Theme::default();
        let mut session = SessionBuilder::new("s")
            .title("Minesweeper CLI game")
            .build();
        session.cwd = Some("/tmp/projects/games/minesweeper".into());
        let header = DetailHeader {
            session: &session,
            group: None,
            peers: &[],
            message_count: 1_234,
            position: ScrollPosition::Line {
                current: 40,
                total: 9_999,
            },
            spinner_frame: 0,
            theme: &theme,
        };
        let out = buffer_text(&render_widget(header, width, 4));
        let expected = format!("{before}1234 msgs · [Line 40/9999]");
        assert!(out.lines().nth(1).unwrap().ends_with(&expected), "{out}");
    }

    #[test]
    fn scrolled_position_and_no_group() {
        let theme = Theme::default();
        let session = &sample_sessions()[2];
        let header = DetailHeader {
            session,
            group: None,
            peers: &[],
            message_count: 3,
            position: ScrollPosition::Line {
                current: 4,
                total: 20,
            },
            spinner_frame: 0,
            theme: &theme,
        };
        let out = buffer_text(&render_widget(header, 120, 4));
        assert!(out.contains("Group: none"));
        assert!(out.contains("3 msgs · [Line 4/20]"));
    }
}
