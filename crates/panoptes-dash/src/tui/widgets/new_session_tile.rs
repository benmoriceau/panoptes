//! Trailing `+` tile in the grid that opens the "Start New Session" dialog.

use crate::text::truncate_end;
use crate::tui::keymap::{DASHBOARD, DashboardCommand, primary_key};
use crate::tui::theme::Theme;
use panoptes_dash_protocol::ProviderManifest;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Rect};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Widget};

/// Smallest inner area that still renders the tile's content lines.
const MIN_INNER: (u16, u16) = (8, 3);

/// A bordered `+` card rendered at the end of the tile grid.
#[derive(Debug, Clone, Copy)]
pub struct NewSessionTile<'a> {
    /// Providers offering `supports_start_session`.
    pub providers: &'a [ProviderManifest],
    /// Whether this tile is currently selected.
    pub selected: bool,
    /// Colours.
    pub theme: &'a Theme,
}

impl NewSessionTile<'_> {
    fn title(&self) -> String {
        let marker = if self.selected { "▶ " } else { "" };
        format!(" {marker}New Session ")
    }

    fn provider_summary(&self, width: usize) -> String {
        let names: Vec<&str> = self
            .providers
            .iter()
            .filter(|p| p.supports_start_session)
            .map(|p| p.display_name.as_str())
            .collect();
        truncate_end(&names.join(" · "), width)
    }

    fn hint_text(&self, width: usize) -> String {
        let open_key = primary_key(DASHBOARD, DashboardCommand::OpenDetail);
        let start_key = primary_key(DASHBOARD, DashboardCommand::NewSession);
        truncate_end(&format!("Press {open_key} or {start_key}"), width)
    }

    fn block(&self) -> Block<'static> {
        let t = self.theme;
        let border_style = if self.selected {
            t.bold(t.accent)
        } else {
            t.muted()
        };
        let title_style = if self.selected {
            t.bold(t.accent)
        } else {
            t.dim()
        };
        Block::default()
            .borders(Borders::ALL)
            .border_type(if self.selected {
                BorderType::Thick
            } else {
                BorderType::Rounded
            })
            .border_style(border_style)
            .title(Span::styled(self.title(), title_style))
    }
}

impl Widget for NewSessionTile<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let block = self.block();
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
            return;
        }

        let t = self.theme;
        let width = usize::from(inner.width);
        let plus_style = if self.selected {
            t.bold(t.success)
        } else {
            t.bold(t.accent_soft)
        };
        let label_style = if self.selected {
            t.bold(t.text)
        } else {
            t.dim()
        };
        let providers = self.provider_summary(width);
        let hint = self.hint_text(width);

        let lines = if inner.height >= 7 {
            vec![
                Line::from(Span::styled("│", plus_style)),
                Line::from(Span::styled("──┼──", plus_style)),
                Line::from(Span::styled("│", plus_style)),
                Line::from(Span::styled(
                    truncate_end("+ Start new session", width),
                    label_style,
                )),
                Line::from(Span::styled(providers, t.muted())),
                Line::from(Span::styled(hint, t.dim())),
            ]
        } else if inner.height >= 5 {
            vec![
                Line::from(Span::styled("+", plus_style)),
                Line::from(Span::styled(
                    truncate_end("Start new session", width),
                    label_style,
                )),
                Line::from(Span::styled(providers, t.muted())),
                Line::from(Span::styled(hint, t.dim())),
            ]
        } else {
            vec![
                Line::from(Span::styled(
                    truncate_end("+ New Session", width),
                    plus_style,
                )),
                Line::from(Span::styled(providers, t.muted())),
            ]
        };

        Paragraph::new(Text::from(lines))
            .alignment(Alignment::Center)
            .render(inner, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{buffer_text, render_widget};
    use panoptes_dash_protocol::PROTOCOL_VERSION;

    fn providers() -> Vec<ProviderManifest> {
        vec![
            ProviderManifest {
                agent_id: "agent-alpha".into(),
                display_name: "Agent Alpha".into(),
                protocol_version: PROTOCOL_VERSION.into(),
                supports_poll: true,
                supports_push: false,
                supports_send_message: true,
                supports_start_session: true,
                supports_resume_session: false,
                supports_restart_session: false,
                supports_model_selection: false,
                supports_set_title: false,
                supports_subagent_block: false,
            },
            ProviderManifest {
                agent_id: "agent-beta".into(),
                display_name: "Agent Beta".into(),
                protocol_version: PROTOCOL_VERSION.into(),
                supports_poll: true,
                supports_push: false,
                supports_send_message: true,
                supports_start_session: true,
                supports_resume_session: false,
                supports_restart_session: false,
                supports_model_selection: false,
                supports_set_title: false,
                supports_subagent_block: false,
            },
        ]
    }

    #[test]
    fn renders_unselected_plus_tile() {
        let theme = Theme::default();
        let p = providers();
        let buf = render_widget(
            NewSessionTile {
                providers: &p,
                selected: false,
                theme: &theme,
            },
            48,
            9,
        );
        let text = buffer_text(&buf);
        assert!(text.contains("New Session"));
        assert!(text.contains("+ Start new session"));
        assert!(text.contains("Agent Alpha · Agent Beta"));
        insta::assert_snapshot!(text);
    }

    #[test]
    fn renders_selected_plus_tile_with_marker_and_thick_border() {
        let theme = Theme::default();
        let p = providers();
        let buf = render_widget(
            NewSessionTile {
                providers: &p,
                selected: true,
                theme: &theme,
            },
            48,
            9,
        );
        let text = buffer_text(&buf);
        assert!(text.contains("▶ New Session"));
        insta::assert_snapshot!(text);
    }

    #[test]
    fn tiny_tile_draws_only_the_frame() {
        let theme = Theme::default();
        let p = providers();
        let buf = render_widget(
            NewSessionTile {
                providers: &p,
                selected: false,
                theme: &theme,
            },
            9,
            4,
        );
        assert!(!buffer_text(&buf).contains("Start new session"));
    }
}
