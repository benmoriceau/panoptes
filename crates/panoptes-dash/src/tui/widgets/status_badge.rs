//! Coloured status pill: `◆ waiting for input`, `⠋ working`, `◷ waiting on command`, `● idle`, `○ close`.

use crate::tui::theme::Theme;
use panoptes_dash_protocol::SessionSnapshot;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

/// A session status rendered as an icon plus label in the status colour.
#[derive(Debug, Clone, Copy)]
pub struct StatusBadge<'a> {
    session: &'a SessionSnapshot,
    spinner_frame: usize,
    theme: &'a Theme,
}

impl<'a> StatusBadge<'a> {
    /// Badge for `session`; `spinner_frame` animates plain `working` sessions.
    pub fn new(session: &'a SessionSnapshot, spinner_frame: usize, theme: &'a Theme) -> Self {
        Self {
            session,
            spinner_frame,
            theme,
        }
    }

    /// The badge as a styled span, for embedding in a longer line.
    pub fn span(&self) -> Span<'static> {
        Span::styled(
            self.theme
                .session_status_badge_text(self.session, self.spinner_frame),
            self.theme
                .bold(self.theme.session_status_color(self.session)),
        )
    }
}

impl Widget for StatusBadge<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        Line::from(self.span()).render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{SessionBuilder, buffer_text, render_widget};
    use panoptes_dash_protocol::{SessionStatus, WaitingKind};
    use rstest::rstest;

    #[rstest]
    #[case::waiting(SessionStatus::WaitingForInput)]
    #[case::working(SessionStatus::Working)]
    #[case::idle(SessionStatus::Idle)]
    #[case::close(SessionStatus::Close)]
    fn renders_icon_and_label(#[case] status: SessionStatus) {
        let theme = Theme::default();
        let session = SessionBuilder::new("s").status(status).build();
        let buf = render_widget(StatusBadge::new(&session, 2, &theme), 22, 1);
        insta::assert_snapshot!(format!("status_badge_{status:?}"), buffer_text(&buf));
    }

    #[test]
    fn renders_waiting_on_command_without_spinner_and_in_cyan() {
        let theme = Theme::default();
        let session = SessionBuilder::new("s")
            .status(SessionStatus::Working)
            .waiting_kind(WaitingKind::Command)
            .build();
        let badge = StatusBadge::new(&session, 2, &theme);
        assert_eq!(
            badge.span().style.fg,
            Some(theme.session_status_color(&session))
        );
        let buf = render_widget(badge, 24, 1);
        insta::assert_snapshot!("status_badge_WaitingOnCommand", buffer_text(&buf));
    }

    #[test]
    fn badge_uses_status_colour() {
        let theme = Theme::default();
        let session = SessionBuilder::new("s").status(SessionStatus::Idle).build();
        let span = StatusBadge::new(&session, 0, &theme).span();
        assert_eq!(span.style.fg, Some(theme.session_status_color(&session)));
    }
}
