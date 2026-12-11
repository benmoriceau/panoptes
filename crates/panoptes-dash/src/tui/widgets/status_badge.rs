//! Coloured status pill: `◆ waiting for input`, `⠋ working`, `● idle`, `○ close`.

use crate::tui::theme::Theme;
use panoptes_dash_protocol::SessionStatus;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

/// A session status rendered as an icon plus label in the status colour.
#[derive(Debug, Clone, Copy)]
pub struct StatusBadge<'a> {
    status: SessionStatus,
    spinner_frame: usize,
    theme: &'a Theme,
}

impl<'a> StatusBadge<'a> {
    /// Badge for `status`; `spinner_frame` animates the `working` icon.
    pub fn new(status: SessionStatus, spinner_frame: usize, theme: &'a Theme) -> Self {
        Self {
            status,
            spinner_frame,
            theme,
        }
    }

    /// The badge as a styled span, for embedding in a longer line.
    pub fn span(&self) -> Span<'static> {
        Span::styled(
            self.theme
                .status_badge_text(self.status, self.spinner_frame),
            self.theme.bold(self.theme.status_color(self.status)),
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
    use crate::tui::test_support::{buffer_text, render_widget};
    use rstest::rstest;

    #[rstest]
    #[case::waiting(SessionStatus::WaitingForInput)]
    #[case::working(SessionStatus::Working)]
    #[case::idle(SessionStatus::Idle)]
    #[case::close(SessionStatus::Close)]
    fn renders_icon_and_label(#[case] status: SessionStatus) {
        let theme = Theme::default();
        let buf = render_widget(StatusBadge::new(status, 2, &theme), 22, 1);
        insta::assert_snapshot!(format!("status_badge_{status:?}"), buffer_text(&buf));
    }

    #[test]
    fn badge_uses_status_colour() {
        let theme = Theme::default();
        let span = StatusBadge::new(SessionStatus::Idle, 0, &theme).span();
        assert_eq!(span.style.fg, Some(theme.status_color(SessionStatus::Idle)));
    }
}
