//! Centered rectangles for popups.

use ratatui::layout::{Constraint, Direction, Layout, Rect};

/// A rectangle covering `percent_x` x `percent_y` of `area`, centered.
pub fn centered_percent(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(rows[1])[1]
}

/// A `width` x `height` rectangle centered in `area` (shrunk to fit).
pub fn centered_fixed(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centered_percent_is_inside_and_centered() {
        let r = centered_percent(50, 50, Rect::new(0, 0, 100, 40));
        assert_eq!(r, Rect::new(25, 10, 50, 20));
    }

    #[test]
    fn centered_fixed_centers_and_shrinks() {
        assert_eq!(
            centered_fixed(10, 4, Rect::new(0, 0, 20, 10)),
            Rect::new(5, 3, 10, 4)
        );
        assert_eq!(
            centered_fixed(66, 12, Rect::new(2, 1, 40, 14)),
            Rect::new(2, 2, 40, 12)
        );
    }
}
