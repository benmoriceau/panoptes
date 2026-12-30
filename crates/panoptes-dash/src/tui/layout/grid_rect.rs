//! Rectangles on the tile grid's canvas, which can be far taller than a terminal: rows are
//! counted in `u32`, because a `u16` (ratatui's `Rect`) runs out after about 7,000 rows of
//! tiles.

use ratatui::layout::Rect;

/// A rectangle in grid coordinates, relative to the top-left of the scrollable canvas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GridRect {
    /// Left edge.
    pub x: u16,
    /// Top edge.
    pub y: u32,
    /// Width in columns.
    pub width: u16,
    /// Height in rows.
    pub height: u16,
}

impl GridRect {
    /// A rectangle `width` columns wide and `height` rows high at (`x`, `y`).
    pub const fn new(x: u16, y: u32, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// `rect` moved down by `rows`.
    pub fn below(rect: Rect, rows: u32) -> Self {
        Self::new(
            rect.x,
            u32::from(rect.y).saturating_add(rows),
            rect.width,
            rect.height,
        )
    }

    /// The row just below the rectangle.
    pub const fn bottom(self) -> u32 {
        self.y.saturating_add(self.height as u32)
    }
}
