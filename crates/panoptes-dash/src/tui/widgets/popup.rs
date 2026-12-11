//! Frame shared by every dialog: clears the area and draws a titled double border.

use crate::tui::layout::detail::inner_of;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::{Block, BorderType, Borders, Clear, Widget};

/// A cleared, double-bordered dialog frame.
#[derive(Debug, Clone)]
pub struct Popup<'a> {
    title: Span<'a>,
    border_style: Style,
}

impl<'a> Popup<'a> {
    /// A popup titled `title` (in `title_style`), with borders in `border_style`.
    pub fn new(
        title: impl Into<std::borrow::Cow<'a, str>>,
        title_style: Style,
        border_style: Style,
    ) -> Self {
        Self {
            title: Span::styled(title, title_style),
            border_style,
        }
    }

    /// The area inside the popup's border.
    pub fn inner(area: Rect) -> Rect {
        inner_of(area)
    }
}

impl Widget for Popup<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        Clear.render(area, buf);
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Double)
            .border_style(self.border_style)
            .title(self.title)
            .render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{buffer_text, render_widget};
    use ratatui::layout::Rect;

    #[test]
    fn draws_double_border_with_title() {
        let popup = Popup::new(" Title ", Style::default(), Style::default());
        insta::assert_snapshot!(buffer_text(&render_widget(popup, 20, 4)));
    }

    #[test]
    fn inner_excludes_the_border() {
        assert_eq!(Popup::inner(Rect::new(2, 3, 10, 5)), Rect::new(3, 4, 8, 3));
    }
}
