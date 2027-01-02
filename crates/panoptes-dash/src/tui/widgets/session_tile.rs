//! One session tile: bordered card with status, title, id, usage and location.

use super::model_label::ModelLabel;
use super::status_badge::StatusBadge;
use super::usage_line::UsageLine;
use crate::factories::FactoryStore;
use crate::format::{format_relative_age, shorten_home_path};
use crate::tab_groups::TabGroupStore;
use crate::text::{display_width, fit_session_id, truncate_end, wrap_two_lines};
use crate::tui::layout::graph::GRAPH_TILE_HEIGHT;
use crate::tui::theme::Theme;
use panoptes_dash_protocol::{SessionSnapshot, SessionStatus};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Widget};

/// Smallest inner size that still shows the tile's content lines.
const MIN_INNER: (u16, u16) = (8, 4);

/// The tab group a tile belongs to, shown as `[name]` (or `[★ name]` for a control plane).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabGroupBadge<'a> {
    /// Tab group name.
    pub name: &'a str,
    /// Badge colour.
    pub color: Color,
    /// Whether this session is the group's control plane.
    pub is_control_plane: bool,
}

impl TabGroupBadge<'_> {
    /// Display text inside brackets (`★ name` for a control plane, `name` otherwise).
    pub fn label(self) -> String {
        if self.is_control_plane {
            format!("★ {}", self.name)
        } else {
            self.name.to_string()
        }
    }
}

/// The tab group badge of `session`, if it is assigned to a tab group.
pub fn tab_group_badge<'a>(
    groups: &'a TabGroupStore,
    factories: &FactoryStore,
    theme: &Theme,
    session: &SessionSnapshot,
) -> Option<TabGroupBadge<'a>> {
    groups
        .group_for(&session.agent_id, &session.session_id)
        .map(|name| TabGroupBadge {
            name,
            color: groups
                .group_index(name)
                .map_or(theme.badge_fallback, |idx| theme.tab_group_color(idx)),
            is_control_plane: factories.manager_of(groups, name).is_some_and(|manager| {
                manager.agent_id == session.agent_id && manager.session_id == session.session_id
            }),
        })
}

/// A session card in the tile grid.
#[derive(Debug, Clone, Copy)]
pub struct SessionTile<'a> {
    /// Session shown.
    pub session: &'a SessionSnapshot,
    /// Colours.
    pub theme: &'a Theme,
    /// Whether the tile is selected.
    pub selected: bool,
    /// Node number inside a linked cluster.
    pub node_num: Option<usize>,
    /// Peer link labels (shown only on tall tiles).
    pub peers: &'a [String],
    /// Tab group badge.
    pub tab_group_badge: Option<TabGroupBadge<'a>>,
    /// Spinner animation frame.
    pub spinner_frame: usize,
    /// Current time, for the relative age.
    pub now_ms: u64,
}

impl SessionTile<'_> {
    fn title(&self) -> String {
        let s = self.session;
        let node = self.node_num.map(|n| format!("#{n} ")).unwrap_or_default();
        let peer = s
            .peer_name
            .as_deref()
            .map(|p| format!(" ({p})"))
            .unwrap_or_default();
        let marker = if self.selected { "▶ " } else { "" };
        format!(" {marker}{node}{}{peer} ", s.agent_display_name)
    }

    /// The frame, plus the group badge if it did not fit into the top border.
    fn block(&self, width: u16) -> (Block<'static>, Option<TabGroupBadge<'_>>) {
        let t = self.theme;
        let title = self.title();
        let border_style = if self.selected {
            t.bold(t.accent)
        } else {
            t.fg(t.session_status_color(self.session))
        };
        let title_style = t.bold(if self.selected { t.accent } else { t.text_dim });
        let avail_top = usize::from(width).saturating_sub(2 + display_width(&title) + 1);
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(if self.selected {
                BorderType::Thick
            } else {
                BorderType::Rounded
            })
            .border_style(border_style)
            .title(Span::styled(title, title_style));
        let mut fallback = None;
        if let Some(badge) = self.tab_group_badge {
            if avail_top >= 5 {
                let text = badge.label();
                let label = format!(" [{}] ", truncate_end(&text, avail_top - 4));
                block = block.title_top(
                    Line::from(Span::styled(label, t.bold(badge.color))).right_aligned(),
                );
            } else {
                fallback = Some(badge);
            }
        }
        if let Some(label) = ModelLabel::new(self.session, t).border_span(width) {
            block = block.title_bottom(Line::from(label).right_aligned());
        }
        (block, fallback)
    }

    fn status_line(&self, fallback: Option<TabGroupBadge<'_>>, width: usize) -> Line<'static> {
        let t = self.theme;
        let badge = StatusBadge::new(self.session, self.spinner_frame, t).span();
        let mut used = display_width(badge.content.as_ref());
        let mut spans = vec![badge];
        if let Some(badge) = fallback {
            let text = format!(" · [{}]", badge.label());
            used += display_width(&text);
            spans.push(Span::styled(text, t.bold(badge.color)));
        }
        if let Some(detail) = &self.session.status_detail {
            spans.push(Span::styled(format!(" · {detail}"), t.dim()));
        } else if let Some(question) = &self.session.pending_question {
            let prefix = " · ? ";
            let avail = width.saturating_sub(used + display_width(prefix));
            if avail > 0 {
                let shown = truncate_end(question, avail);
                spans.push(Span::styled(format!("{prefix}{shown}"), t.fg(t.warning)));
            }
        }
        Line::from(spans)
    }

    fn meta_line(&self, width: usize) -> Line<'static> {
        let s = self.session;
        let age = format_relative_age(self.now_ms, s.updated_at_ms);
        let dir = s
            .cwd
            .as_deref()
            .map_or_else(|| "-".to_string(), shorten_home_path);
        let pid = match (s.status, s.pid) {
            (SessionStatus::Close, _) => "closed".to_string(),
            (_, Some(pid)) => format!("pid:{pid}"),
            (_, None) => "pid:-".to_string(),
        };
        let meta = truncate_end(&format!("{dir} • {pid} • {age}"), width);
        Line::from(Span::styled(meta, self.theme.muted()))
    }

    fn id_line(&self, width: usize) -> Line<'static> {
        let prefix = "ID: ";
        let id = fit_session_id(&self.session.session_id, width.saturating_sub(prefix.len()));
        Line::from(vec![
            Span::styled(prefix, self.theme.muted()),
            Span::styled(id, self.theme.fg(self.theme.accent)),
        ])
    }

    fn title_lines(&self, width: usize) -> (Line<'static>, Line<'static>) {
        let style: Style = if self.session.status == SessionStatus::Close {
            self.theme.dim()
        } else {
            self.theme.bold(self.theme.text)
        };
        let (first, second) = wrap_two_lines(&self.session.title, width);
        (
            Line::from(Span::styled(first, style)),
            Line::from(Span::styled(second, style)),
        )
    }
}

impl Widget for SessionTile<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let (block, fallback_badge) = self.block(area.width);
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
            return;
        }

        let width = usize::from(inner.width);
        let status = self.status_line(fallback_badge, width);
        let (title1, title2) = self.title_lines(width);
        let id = self.id_line(width);
        let usage = UsageLine::new(self.session, self.theme).line(width);
        let mut lines = match inner.height {
            h if h >= 6 => vec![status, title1, title2, id, usage, self.meta_line(width)],
            5 => vec![status, title1, id, usage, self.meta_line(width)],
            _ => vec![status, title1, id, usage],
        };

        if inner.height >= 7 && !self.peers.is_empty() && inner.height < GRAPH_TILE_HEIGHT {
            let peers = truncate_end(&format!("⇄ Peers: {}", self.peers.join(", ")), width);
            lines.push(Line::from(Span::styled(
                peers,
                self.theme.bold(self.theme.peer),
            )));
        }

        Paragraph::new(Text::from(lines)).render(inner, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{FIXED_NOW_MS, buffer_text, render_widget, sample_sessions};
    use panoptes_dash_protocol::SessionStatus;
    use rstest::rstest;

    fn tile<'a>(session: &'a SessionSnapshot, theme: &'a Theme) -> SessionTile<'a> {
        SessionTile {
            session,
            theme,
            selected: false,
            node_num: None,
            peers: &[],
            tab_group_badge: None,
            spinner_frame: 0,
            now_ms: FIXED_NOW_MS,
        }
    }

    #[rstest]
    #[case::waiting(0)]
    #[case::working(1)]
    #[case::idle(2)]
    #[case::closed(3)]
    fn renders_each_status(#[case] index: usize) {
        let theme = Theme::default();
        let session = &sample_sessions()[index];
        let buf = render_widget(tile(session, &theme), 60, 9);
        insta::assert_snapshot!(
            format!("session_tile_{:?}", session.status),
            buffer_text(&buf)
        );
    }

    #[test]
    fn selected_tile_has_marker_and_thick_border() {
        let theme = Theme::default();
        let session = &sample_sessions()[2];
        let buf = render_widget(
            SessionTile {
                selected: true,
                ..tile(session, &theme)
            },
            48,
            9,
        );
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[test]
    fn tile_with_node_number_and_group_badge() {
        let theme = Theme::default();
        let session = &sample_sessions()[1];
        let buf = render_widget(
            SessionTile {
                node_num: Some(2),
                tab_group_badge: Some(TabGroupBadge {
                    name: "Backend",
                    color: theme.tab_group_color(1),
                    is_control_plane: false,
                }),
                ..tile(session, &theme)
            },
            60,
            8,
        );
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[rstest]
    #[case::waiting(SessionStatus::WaitingForInput, None)]
    #[case::working(SessionStatus::Working, None)]
    #[case::waiting_on_command(
        SessionStatus::Working,
        Some(panoptes_dash_protocol::WaitingKind::Command)
    )]
    #[case::idle(SessionStatus::Idle, None)]
    #[case::closed(SessionStatus::Close, None)]
    #[case::unknown(SessionStatus::Unknown, None)]
    fn border_uses_accent_when_selected_and_status_colour_otherwise(
        #[case] status: SessionStatus,
        #[case] waiting_kind: Option<panoptes_dash_protocol::WaitingKind>,
    ) {
        use ratatui::style::Modifier;

        let theme = Theme::default();
        let session = SessionSnapshot {
            status,
            waiting_kind,
            ..sample_sessions()[0].clone()
        };
        let (w, h) = (60u16, 9u16);

        for selected in [false, true] {
            let expected_fg = if selected {
                theme.accent
            } else {
                theme.session_status_color(&session)
            };
            let widget = SessionTile {
                selected,
                ..tile(&session, &theme)
            };
            let title_end = 1 + u16::try_from(display_width(&widget.title())).unwrap();
            let label_w = ModelLabel::new(&session, &theme)
                .border_span(w)
                .map_or(0, |s| {
                    u16::try_from(display_width(s.content.as_ref())).unwrap()
                });
            let label_start = (w - 1).saturating_sub(label_w);
            let buf = render_widget(widget, w, h);

            let check_border = |x: u16, y: u16| {
                let cell = &buf[(x, y)];
                assert_eq!(
                    cell.fg, expected_fg,
                    "border ({x},{y}) for {status:?} selected={selected}"
                );
                assert_eq!(
                    cell.modifier.contains(Modifier::BOLD),
                    selected,
                    "border bold ({x},{y}) for {status:?} selected={selected}"
                );
            };
            check_border(0, 0);
            for x in title_end..w {
                check_border(x, 0);
            }
            for y in 1..(h - 1) {
                check_border(0, y);
                check_border(w - 1, y);
            }
            for x in 0..label_start {
                check_border(x, h - 1);
            }
            check_border(w - 1, h - 1);

            let expected_label_fg = if status == SessionStatus::Close {
                theme.text_muted
            } else {
                theme.text_dim
            };
            for x in label_start..(w - 1) {
                assert_eq!(
                    buf[(x, h - 1)].fg,
                    expected_label_fg,
                    "bottom label ({x},{}) for {status:?} selected={selected}",
                    h - 1
                );
            }

            let expected_title_fg = if selected {
                theme.accent
            } else {
                theme.text_dim
            };
            for x in 1..title_end {
                assert_eq!(
                    buf[(x, 0)].fg,
                    expected_title_fg,
                    "title ({x},0) for {status:?} selected={selected}"
                );
            }
        }
    }

    #[test]
    fn group_badge_falls_back_to_status_line_on_narrow_tiles() {
        let theme = Theme::default();
        let session = &sample_sessions()[0];
        let buf = render_widget(
            SessionTile {
                tab_group_badge: Some(TabGroupBadge {
                    name: "Frontend",
                    color: theme.tab_group_color(0),
                    is_control_plane: false,
                }),
                ..tile(session, &theme)
            },
            36,
            9,
        );
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[test]
    fn wide_characters_stay_inside_the_border() {
        let theme = Theme::default();
        let mut session = sample_sessions()[2].clone();
        session.title = "日本語のタイトル🦀がとても長いのでボーダーを越えないこと".into();
        let buf = render_widget(tile(&session, &theme), 30, 9);
        insta::assert_snapshot!(buffer_text(&buf));
        for y in 1..8 {
            assert_eq!(
                buf[(29, y)].symbol(),
                "│",
                "row {y} overflowed the right border"
            );
        }
    }

    #[test]
    fn tiny_tile_draws_only_the_frame() {
        let theme = Theme::default();
        let session = &sample_sessions()[2];
        let buf = render_widget(tile(session, &theme), 9, 5);
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[test]
    fn group_badge_lookup_uses_group_palette() {
        let theme = Theme::default();
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("A").unwrap();
        groups.create_group("B").unwrap();
        let session = &sample_sessions()[0];
        groups
            .assign_session(&session.agent_id, &session.session_id, Some("B"))
            .unwrap();
        let badge =
            tab_group_badge(&groups, &FactoryStore::new_in_memory(), &theme, session).unwrap();
        assert_eq!(
            badge,
            TabGroupBadge {
                name: "B",
                color: theme.tab_group_color(1),
                is_control_plane: false,
            }
        );
        assert!(
            tab_group_badge(
                &groups,
                &FactoryStore::new_in_memory(),
                &theme,
                &sample_sessions()[1]
            )
            .is_none()
        );
    }

    #[test]
    fn closed_status_shows_closed_instead_of_pid() {
        let theme = Theme::default();
        let session = SessionSnapshot {
            status: SessionStatus::Close,
            pid: Some(1),
            ..sample_sessions()[3].clone()
        };
        let text = buffer_text(&render_widget(tile(&session, &theme), 60, 9));
        assert!(text.contains("closed • 1h ago"));
    }

    #[test]
    fn pending_question_without_detail_renders_question_preview_on_status_line() {
        let theme = Theme::default();
        let session = SessionSnapshot {
            status: SessionStatus::WaitingForInput,
            status_detail: None,
            pending_question: Some("Which database should I use?".into()),
            ..sample_sessions()[0].clone()
        };
        let text = buffer_text(&render_widget(tile(&session, &theme), 60, 9));
        assert!(text.contains("◆ waiting for input · ? Which database should I use?"));
    }

    #[test]
    fn renders_waiting_on_command_tile() {
        let theme = Theme::default();
        let session = SessionSnapshot {
            status: SessionStatus::Working,
            status_detail: Some("shell command".into()),
            waiting_kind: Some(panoptes_dash_protocol::WaitingKind::Command),
            ..sample_sessions()[1].clone()
        };
        let buf = render_widget(tile(&session, &theme), 60, 9);
        insta::assert_snapshot!("session_tile_WaitingOnCommand", buffer_text(&buf));
    }

    #[rstest]
    #[case::claude_style("claude-opus-5-6", Some("high"), false, SessionStatus::Idle, 50, 8)]
    #[case::antigravity_style(
        "gemini-4-neon-high",
        Some("high"),
        false,
        SessionStatus::Working,
        50,
        8
    )]
    #[case::selected("claude-opus-5-6", Some("xhigh"), true, SessionStatus::Idle, 50, 8)]
    #[case::closed("claude-opus-5-6", Some("medium"), false, SessionStatus::Close, 50, 8)]
    #[case::narrow_18("claude-opus-5-6", Some("high"), false, SessionStatus::Idle, 18, 8)]
    #[case::smallest_height("claude-opus-5-6", Some("high"), false, SessionStatus::Idle, 50, 6)]
    fn renders_model_and_effort_on_bottom_border(
        #[case] model: &str,
        #[case] effort: Option<&str>,
        #[case] selected: bool,
        #[case] status: SessionStatus,
        #[case] width: u16,
        #[case] height: u16,
    ) {
        let theme = Theme::default();
        let mut session = sample_sessions()[2].clone();
        session.status = status;
        if let Some(usage) = &mut session.usage {
            usage.model = Some(model.into());
            usage.effort = effort.map(str::to_string);
        }
        let buf = render_widget(
            SessionTile {
                selected,
                ..tile(&session, &theme)
            },
            width,
            height,
        );
        let name = format!(
            "model_label_{model}_{}_{width}x{height}{}",
            effort.unwrap_or("none"),
            if selected { "_selected" } else { "" }
        );
        insta::assert_snapshot!(name, buffer_text(&buf));
    }
}
