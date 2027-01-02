//! "New Group" dialog, with an optional control-plane session launch.

use crate::tab_groups::MAX_TAB_GROUP_NAME_CHARS;
use crate::text::truncate_end;
use crate::tui::keymap::{NEW_TAB_GROUP, Placement, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::state::{NewTabGroupField, NewTabGroupState};
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use crate::tui::widgets::text_input::TextInput;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const COMPACT_SIZE: (u16, u16) = (62, 12);
const EXPANDED_SIZE: (u16, u16) = (68, 16);
const MIN_AREA: (u16, u16) = (16, 7);
const MIN_INNER: (u16, u16) = (10, 5);

/// Asks for a group name, optionally assigning a tile and/or launching a control-plane session.
#[derive(Debug, Clone, Copy)]
pub struct NewTabGroupModal<'a> {
    /// Dialog state.
    pub state: &'a NewTabGroupState,
    /// Colours.
    pub theme: &'a Theme,
}

impl NewTabGroupModal<'_> {
    fn text_field_line(
        &self,
        field: NewTabGroupField,
        label: &str,
        placeholder: &str,
        width: usize,
    ) -> Line<'static> {
        let t = self.theme;
        let focused = self.state.focus == field;
        let editor = match field {
            NewTabGroupField::Name => &self.state.editor,
            NewTabGroupField::Directory => &self.state.cwd,
            NewTabGroupField::ControlPlane | NewTabGroupField::Agent => {
                unreachable!("text_field_line only renders text fields")
            }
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

    fn control_plane_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        let focused = self.state.focus == NewTabGroupField::ControlPlane;
        let prefix = if focused { "▶ " } else { "  " };
        let checkbox = if self.state.start_control_plane {
            "[x]"
        } else {
            "[ ]"
        };
        let label_style = if focused {
            t.bold(t.accent)
        } else if self.state.start_control_plane {
            t.bold(t.success)
        } else {
            t.dim()
        };
        let mut spans = vec![
            Span::styled(prefix, label_style),
            Span::styled(
                format!("{checkbox} Start control plane session"),
                label_style,
            ),
        ];
        if self.state.providers.is_empty() {
            let suffix = " (no launchable providers)";
            let used = 2 + 3 + " Start control plane session".len();
            if width > used + 4 {
                spans.push(Span::styled(
                    truncate_end(suffix, width.saturating_sub(used)),
                    t.muted(),
                ));
            }
        }
        Line::from(spans)
    }

    fn agent_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        let focused = self.state.focus == NewTabGroupField::Agent;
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

    fn status_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        if let Some(err) = &self.state.error {
            return Line::from(Span::styled(truncate_end(err, width), t.bold(t.danger)));
        }
        let help = match self.state.focus {
            NewTabGroupField::Name => format!(
                "{}/{MAX_TAB_GROUP_NAME_CHARS} chars (All/Ungrouped reserved)",
                self.state.editor.char_count()
            ),
            NewTabGroupField::ControlPlane => {
                "Space: toggle · launches a coordinator session for this group".to_string()
            }
            NewTabGroupField::Agent => {
                "←/→ or 1-9: choose agent · launches in a new terminal".to_string()
            }
            NewTabGroupField::Directory => {
                "Working directory for control plane (empty = current dir)".to_string()
            }
        };
        Line::from(Span::styled(truncate_end(&help, width), t.muted()))
    }

    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let subtitle = match &self.state.assign_on_create {
            Some(target) => format!("Create a group tab and assign {}:", target.peer_label),
            None => "Create a new group tab:".to_string(),
        };
        let entries = hints(NEW_TAB_GROUP, Placement::Footer, |_| false);
        let mut lines = vec![
            Line::from(Span::styled(truncate_end(&subtitle, width), t.dim())),
            Line::from(""),
            self.text_field_line(NewTabGroupField::Name, "Name:   ", "(group name)", width),
            Line::from(""),
            self.control_plane_line(width),
        ];
        if self.state.start_control_plane {
            lines.extend([
                Line::from(""),
                self.agent_line(width),
                Line::from(""),
                self.text_field_line(
                    NewTabGroupField::Directory,
                    "Folder: ",
                    "(current directory)",
                    width,
                ),
            ]);
        }
        lines.extend([
            Line::from(""),
            self.status_line(width),
            Line::from(""),
            Line::from(KeyHints::bracketed(&entries, t).spans(width)),
        ]);
        lines
    }
}

impl Widget for NewTabGroupModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < MIN_AREA.0 || area.height < MIN_AREA.1 {
            return;
        }
        let size = if self.state.start_control_plane {
            EXPANDED_SIZE
        } else {
            COMPACT_SIZE
        };
        let popup = centered_fixed(size.0, size.1, area);
        let t = self.theme;
        let title = if self.state.assign_on_create.is_some() {
            " New Group & Assign "
        } else {
            " New Group "
        };
        Popup::new(title, t.bold(t.accent_soft), t.fg(t.accent_soft)).render(popup, buf);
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
    use crate::tui::state::AssignTarget;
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

    fn render(state: &NewTabGroupState) -> String {
        let theme = Theme::default();
        let (w, h) = if state.start_control_plane {
            (76, 18)
        } else {
            (68, 14)
        };
        buffer_text(&render_widget(
            NewTabGroupModal {
                state,
                theme: &theme,
            },
            w,
            h,
        ))
    }

    #[test]
    fn empty_dialog_shows_character_budget() {
        insta::assert_snapshot!(render(&NewTabGroupState::new(
            None,
            providers(),
            Some("/tmp/repo")
        )));
    }

    #[test]
    fn validation_error_replaces_the_budget() {
        let mut state = NewTabGroupState::new(None, providers(), Some("/tmp/repo"));
        state.editor.insert_str("All");
        state.error = Some("'All' and 'Ungrouped' are reserved tab names".into());
        insta::assert_snapshot!(render(&state));
    }

    #[test]
    fn assign_on_create_names_the_tile() {
        let state = NewTabGroupState::new(
            Some(AssignTarget {
                agent_id: "agent-alpha".into(),
                session_id: "s".into(),
                peer_label: "minesweeper-b0".into(),
            }),
            providers(),
            Some("/tmp/repo"),
        );
        insta::assert_snapshot!(render(&state));
    }

    #[test]
    fn control_plane_enabled_shows_agent_and_folder_fields() {
        let mut state = NewTabGroupState::new(None, providers(), Some("/tmp/repo"));
        state.editor.insert_str("Ops");
        state.start_control_plane = true;
        state.focus = NewTabGroupField::Agent;
        let out = render(&state);
        assert!(out.contains("[x] Start control plane session"));
        assert!(out.contains("Agent Alpha"));
        assert!(out.contains("/tmp/repo"));
        insta::assert_snapshot!(out);
    }
}
