//! "Start New Session" dialog.

use crate::text::{fit_session_id, truncate_end};
use crate::tui::keymap::{NEW_SESSION, Placement, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::{NewSessionField, NewSessionState};
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use crate::tui::widgets::text_input::TextInput;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const SIZE: (u16, u16) = (68, 13);
const MIN_AREA: (u16, u16) = (24, 10);
const MIN_INNER: (u16, u16) = (16, 7);

/// Lets the user pick a provider (built-in or launchable plugin),
/// working directory, and optional initial prompt.
#[derive(Debug, Clone, Copy)]
pub struct NewSessionModal<'a> {
    /// Dialog state.
    pub state: &'a NewSessionState,
    /// Colours.
    pub theme: &'a Theme,
}

impl NewSessionModal<'_> {
    fn agent_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        let focused = self.state.focus == NewSessionField::Agent;
        let prefix = if focused { "▶ " } else { "  " };
        let label_style = if focused { t.bold(t.accent) } else { t.dim() };
        let mut spans = vec![Span::styled(format!("{prefix}Agent:  "), label_style)];

        for (idx, provider) in self.state.providers.iter().enumerate() {
            if idx > 0 {
                spans.push(Span::styled("  ", t.muted()));
            }
            let selected = idx == self.state.selected_provider;
            let num = if idx < 9 {
                format!("{}:", idx + 1)
            } else {
                String::new()
            };
            let chip = if selected {
                format!(" [{num}● {}] ", provider.display_name)
            } else {
                format!(" [{num}○ {}] ", provider.display_name)
            };
            let style = if selected && focused {
                t.selected()
            } else if selected {
                t.bold(t.success)
            } else {
                t.dim()
            };
            spans.push(Span::styled(chip, style));
        }

        if self.state.providers.is_empty() {
            spans.push(Span::styled(
                truncate_end(
                    "No launchable providers registered",
                    width.saturating_sub(10),
                ),
                t.bold(t.danger),
            ));
        }
        Line::from(spans)
    }

    fn text_field_line(
        &self,
        field: NewSessionField,
        label: &str,
        placeholder: &str,
        width: usize,
    ) -> Line<'static> {
        let t = self.theme;
        let focused = self.state.focus == field;
        let editor = match field {
            NewSessionField::Directory => &self.state.cwd,
            NewSessionField::Prompt => &self.state.prompt,
            NewSessionField::Agent => unreachable!("text_field_line only renders text fields"),
        };
        if focused {
            let full_label = format!("▶ {label}");
            return TextInput {
                editor,
                label: &full_label,
                theme: t,
            }
            .line(width);
        }
        let full_label = format!("  {label}");
        let value_width = width.saturating_sub(full_label.len());
        let text = editor.text();
        let (shown, style) = if text.is_empty() {
            (truncate_end(placeholder, value_width), t.muted())
        } else {
            (truncate_end(text, value_width), t.fg(t.text))
        };
        Line::from(vec![
            Span::styled(full_label, t.dim()),
            Span::styled(shown, style),
        ])
    }

    fn status_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        if let Some(err) = &self.state.error {
            return Line::from(Span::styled(truncate_end(err, width), t.bold(t.danger)));
        }
        let help = match self.state.focus {
            NewSessionField::Agent => "←/→ or 1-9: choose agent · launches in a new terminal",
            NewSessionField::Directory => "Working directory (leave empty for current directory)",
            NewSessionField::Prompt if self.state.control_plane.is_some() => {
                "Optional task prompt (control-plane registration appended)"
            }
            NewSessionField::Prompt => {
                "Optional initial prompt (leave empty for interactive shell)"
            }
        };
        Line::from(Span::styled(truncate_end(help, width), t.muted()))
    }

    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let entries = hints(NEW_SESSION, Placement::Footer, |_| false);
        let mut lines = vec![Line::from(Span::styled(
            truncate_end("Launch a new coding-agent session:", width),
            t.dim(),
        ))];
        if let Some(group) = &self.state.target_group {
            lines.push(Line::from(vec![
                Span::styled("  Group:  ", t.dim()),
                Span::styled(
                    truncate_end(group, width.saturating_sub(10)),
                    t.bold(t.accent),
                ),
            ]));
        }
        if let Some(cp) = &self.state.control_plane {
            let short_id = fit_session_id(&cp.session_id, 14);
            lines.push(Line::from(vec![
                Span::styled("  Control:", t.dim()),
                Span::styled(
                    truncate_end(
                        &format!(" ★ {short_id} (auto-registers)"),
                        width.saturating_sub(10),
                    ),
                    t.bold(t.success),
                ),
            ]));
        }
        lines.extend([
            Line::from(""),
            self.agent_line(width),
            Line::from(""),
            self.text_field_line(
                NewSessionField::Directory,
                "Folder: ",
                "(current directory)",
                width,
            ),
            Line::from(""),
            self.text_field_line(
                NewSessionField::Prompt,
                "Prompt: ",
                "(optional initial prompt)",
                width,
            ),
            Line::from(""),
            self.status_line(width),
            Line::from(KeyHints::bracketed(&entries, t).spans(width)),
        ]);
        lines
    }
}

impl Widget for NewSessionModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < MIN_AREA.0 || area.height < MIN_AREA.1 {
            return;
        }
        let height = SIZE.1 + u16::from(self.state.control_plane.is_some());
        let popup = centered_fixed(SIZE.0, height, area);
        let t = self.theme;
        Popup::new(" + Start New Session ", t.bold(t.success), t.fg(t.accent)).render(popup, buf);
        let inner = Popup::inner(popup);
        if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
            return;
        }
        Paragraph::new(Text::from(self.lines(usize::from(inner.width)))).render(inner, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{buffer_text, render_widget};
    use panoptes_dash_protocol::{PROTOCOL_VERSION, ProviderManifest};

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

    fn render(state: &NewSessionState) -> String {
        let theme = Theme::default();
        buffer_text(&render_widget(
            NewSessionModal {
                state,
                theme: &theme,
            },
            76,
            16,
        ))
    }

    #[test]
    fn renders_provider_picker_and_prefilled_cwd() {
        let state = NewSessionState::new(providers(), Some("/tmp/repo"), None, None);
        let out = render(&state);
        assert!(out.contains("+ Start New Session"));
        assert!(out.contains("Agent Alpha"));
        assert!(out.contains("Agent Beta"));
        assert!(out.contains("/tmp/repo"));
        insta::assert_snapshot!(out);
    }

    #[test]
    fn renders_target_group_when_opened_from_group_tab() {
        let state = NewSessionState::new(
            providers(),
            Some("/tmp/repo"),
            Some("Frontend".into()),
            None,
        );
        let out = render(&state);
        assert!(out.contains("Group:  Frontend"));
        insta::assert_snapshot!(out);
    }

    #[test]
    fn renders_control_plane_notice_when_group_has_control_plane() {
        let state = NewSessionState::new(
            providers(),
            Some("/tmp/repo"),
            Some("Ops".into()),
            Some(panoptes_dash_protocol::SessionEndpoint {
                agent_id: "agent-alpha".into(),
                session_id: "cp-12345678".into(),
            }),
        );
        let out = render(&state);
        assert!(out.contains("Group:  Ops"));
        assert!(out.contains("Control: ★ cp-12345678 (auto-registers)"));
    }

    #[test]
    fn renders_focused_prompt_and_validation_error() {
        let mut state = NewSessionState::new(providers(), Some("/tmp/repo"), None, None);
        state.selected_provider = 1;
        state.focus = NewSessionField::Prompt;
        state.prompt.insert_str("Fix tests");
        state.error = Some("invalid working directory: missing".into());
        let out = render(&state);
        assert!(out.contains("Fix tests"));
        assert!(out.contains("invalid working directory: missing"));
        insta::assert_snapshot!(out);
    }
}
