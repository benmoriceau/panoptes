//! Metadata block at the top of the detail view.

use crate::format::{
    context_percent, format_context_plain, format_tokens_and_cost_plain, shorten_home_path,
};
use crate::text::truncate_end;
use crate::tui::theme::Theme;
use crate::tui::widgets::model_label::ModelLabel;
use crate::tui::widgets::session_tile::TabGroupBadge;
use crate::tui::widgets::status_badge::StatusBadge;
use crate::tui::widgets::usage_line::context_color;
use panoptes_dash_protocol::question::QUESTION_DETAIL_LABEL;
use panoptes_dash_protocol::{SessionSnapshot, SessionStatus};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Widget};

const SEP: &str = "  │  ";
/// Columns reserved on the title line for the path and position.
const TITLE_RESERVED: usize = 42;

/// Position of the transcript viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollPosition {
    /// Following new messages.
    Live,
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
            ScrollPosition::Live => "LIVE".into(),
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
            StatusBadge::new(s, self.spinner_frame, t).span(),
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
        Line::from(vec![
            Span::styled("Title: ", t.muted()),
            Span::styled(
                truncate_end(&s.title, width.saturating_sub(TITLE_RESERVED)),
                t.bold(t.text),
            ),
            Span::raw(SEP),
            Span::styled(cwd, t.muted()),
            Span::raw(SEP),
            Span::styled(
                format!("{} msgs · [{}]", self.message_count, self.position.tag()),
                t.fg(t.accent_soft),
            ),
        ])
    }
}

impl Widget for DetailHeader<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let width = usize::from(area.width);
        let mut lines = vec![self.status_line(), self.title_line(width)];
        if let Some(u) = &self.session.usage {
            let pct = context_percent(u.context_tokens, u.context_limit_tokens);
            let ctx_color = if self.session.status == SessionStatus::Close {
                t.text_dim
            } else {
                context_color(t, pct)
            };
            let mut spans = vec![
                Span::styled("Usage: ", t.muted()),
                Span::styled("Ctx: ", t.bold(t.success)),
                Span::styled(format_context_plain(u), t.bold(ctx_color)),
                Span::styled(
                    format!(" · {}", format_tokens_and_cost_plain(u)),
                    t.bold(t.success),
                ),
            ];
            if let Some(label) = ModelLabel::new(self.session, t).text(usize::MAX) {
                spans.push(Span::styled(format!("  ·  {label}"), t.dim()));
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
    use crate::tui::test_support::{buffer_text, render_widget, sample_sessions};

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
            position: ScrollPosition::Live,
            spinner_frame: 0,
            theme: &theme,
        };
        insta::assert_snapshot!(buffer_text(&render_widget(header, 120, 5)));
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

    #[test]
    fn usage_line_includes_effort_and_deduplicates_slug_suffix() {
        let theme = Theme::default();
        let mut session = sample_sessions()[1].clone();
        if let Some(u) = &mut session.usage {
            u.model = Some("gemini-4-neon-high".into());
            u.effort = Some("high".into());
        }
        let header = DetailHeader {
            session: &session,
            group: None,
            peers: &[],
            message_count: 1,
            position: ScrollPosition::Live,
            spinner_frame: 0,
            theme: &theme,
        };
        let out = buffer_text(&render_widget(header, 120, 4));
        assert!(out.contains("  ·  gemini-4-neon · high"), "got:\n{out}");
    }

    #[test]
    fn usage_line_colours_context_by_band_while_keeping_rest_green() {
        let theme = Theme::default();

        // 80% context -> red context value, green for `Ctx:` and `Tok: ...`.
        let mut high = sample_sessions()[1].clone();
        if let Some(u) = &mut high.usage {
            u.context_tokens = Some(800_000);
            u.context_limit_tokens = Some(1_000_000);
        }
        let buf = render_widget(
            DetailHeader {
                session: &high,
                group: None,
                peers: &[],
                message_count: 1,
                position: ScrollPosition::Live,
                spinner_frame: 0,
                theme: &theme,
            },
            120,
            4,
        );
        let row2 = buffer_text(&buf).lines().nth(2).unwrap().to_string();
        let ctx_val_col = u16::try_from(row2.find("800.0k/1M (80%)").unwrap()).unwrap();
        let tok_col = u16::try_from(row2.find("Tok:").unwrap()).unwrap();
        assert_eq!(buf[(ctx_val_col, 2)].fg, theme.danger);
        assert_eq!(buf[(tok_col, 2)].fg, theme.success);

        // Unknown limit -> light blue (`info`) context value, green for `Tok: ...`.
        let mut unknown = sample_sessions()[1].clone();
        if let Some(u) = &mut unknown.usage {
            u.context_tokens = Some(80_000);
            u.context_limit_tokens = None;
        }
        let buf = render_widget(
            DetailHeader {
                session: &unknown,
                group: None,
                peers: &[],
                message_count: 1,
                position: ScrollPosition::Live,
                spinner_frame: 0,
                theme: &theme,
            },
            120,
            4,
        );
        let row2 = buffer_text(&buf).lines().nth(2).unwrap().to_string();
        let ctx_val_col = u16::try_from(row2.find("80.0k").unwrap()).unwrap();
        let tok_col = u16::try_from(row2.find("Tok:").unwrap()).unwrap();
        assert_eq!(buf[(ctx_val_col, 2)].fg, theme.info);
        assert_eq!(buf[(tok_col, 2)].fg, theme.success);
    }
}
