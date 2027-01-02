//! "Delete Session?" confirmation dialog.

use crate::text::{fit_session_id, truncate_end};
use crate::tui::keymap::{CONFIRM_DELETE, Placement, hints};
use crate::tui::layout::centered::centered_fixed;
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use panoptes_dash_protocol::SessionSnapshot;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

const SIZE: (u16, u16) = (66, 12);
const MIN_AREA: (u16, u16) = (12, 6);
const MIN_INNER: (u16, u16) = (8, 3);

/// Asks before removing a session from the dashboard.
#[derive(Debug, Clone, Copy)]
pub struct ConfirmDeleteModal<'a> {
    /// Session to remove.
    pub session: &'a SessionSnapshot,
    /// Colours.
    pub theme: &'a Theme,
}

impl ConfirmDeleteModal<'_> {
    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let t = self.theme;
        let s = self.session;
        let peer = s
            .peer_name
            .as_deref()
            .map(|p| format!(" ({p})"))
            .unwrap_or_default();
        let agent = format!(
            "Agent:  {}{peer} · {}",
            s.agent_display_name,
            s.status_label()
        );
        let id_prefix = "ID:     ";
        let id = fit_session_id(&s.session_id, width.saturating_sub(id_prefix.len()));
        let entries = hints(CONFIRM_DELETE, Placement::Footer, |_| false);
        vec![
            Line::from(Span::styled(
                truncate_end("Remove this session from the dashboard?", width),
                t.bold(t.text),
            )),
            Line::from(""),
            Line::from(Span::styled(truncate_end(&agent, width), t.fg(t.accent))),
            Line::from(Span::styled(
                truncate_end(&format!("Title:  {}", s.title), width),
                t.fg(t.text),
            )),
            Line::from(Span::styled(format!("{id_prefix}{id}"), t.muted())),
            Line::from(""),
            Line::from(Span::styled(
                truncate_end(
                    "Non-destructive: files and running processes stay untouched.",
                    width,
                ),
                t.dim(),
            )),
            Line::from(Span::styled(
                truncate_end("Hidden for this dashboard run only.", width),
                t.muted(),
            )),
            Line::from(""),
            Line::from(KeyHints::bracketed(&entries, t).spans(width)),
        ]
    }
}

impl Widget for ConfirmDeleteModal<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < MIN_AREA.0 || area.height < MIN_AREA.1 {
            return;
        }
        let popup = centered_fixed(SIZE.0, SIZE.1, area);
        let t = self.theme;
        Popup::new(" Delete Session? ", t.bold(t.danger), t.fg(t.danger)).render(popup, buf);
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
    use crate::tui::test_support::{buffer_text, render_widget, sample_sessions};
    use rstest::rstest;

    #[rstest]
    #[case::standard(80, 16)]
    #[case::compact(40, 14)]
    fn renders_session_summary_and_choices(#[case] width: u16, #[case] height: u16) {
        let theme = Theme::default();
        let session = &sample_sessions()[0];
        let modal = ConfirmDeleteModal {
            session,
            theme: &theme,
        };
        insta::assert_snapshot!(
            format!("confirm_delete_{width}x{height}"),
            buffer_text(&render_widget(modal, width, height))
        );
    }

    #[test]
    fn too_small_area_draws_nothing() {
        let theme = Theme::default();
        let session = &sample_sessions()[0];
        let modal = ConfirmDeleteModal {
            session,
            theme: &theme,
        };
        assert_eq!(buffer_text(&render_widget(modal, 11, 6)).trim(), "");
    }

    #[test]
    fn renders_waiting_on_command_status_label() {
        use panoptes_dash_protocol::{SessionStatus, WaitingKind};

        let theme = Theme::default();
        let mut session = sample_sessions()[1].clone();
        session.status = SessionStatus::Working;
        session.waiting_kind = Some(WaitingKind::Command);
        let modal = ConfirmDeleteModal {
            session: &session,
            theme: &theme,
        };
        let rendered = buffer_text(&render_widget(modal, 80, 16));
        assert!(rendered.contains("· waiting on command"), "{rendered}");
    }
}
