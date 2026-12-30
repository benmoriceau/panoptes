//! Sparse character canvas that accumulates box-drawing wires, arrows and labels.
//!
//! Each cell records which of its four sides a wire leaves through (a bitmask), so crossing
//! and joining segments merge into the right junction glyph (`┼`, `├`, ...).

use super::{WireCell, to_u16};
use ratatui::layout::Rect;
use std::collections::HashMap;
use std::ops::Range;

/// Wire leaves the cell upwards.
pub(super) const BIT_N: u8 = 1;
/// Wire leaves the cell to the right.
pub(super) const BIT_E: u8 = 2;
/// Wire leaves the cell downwards.
pub(super) const BIT_S: u8 = 4;
/// Wire leaves the cell to the left.
pub(super) const BIT_W: u8 = 8;

/// Drawing surface of some `rows`, `width` cells wide, on which tile rectangles are off limits.
pub(super) struct WireCanvas {
    width: u16,
    rows: Range<u16>,
    /// The tiles on `rows`.
    tiles: Vec<Rect>,
    cells: HashMap<(u16, u16), WireCell>,
}

impl WireCanvas {
    pub(super) fn new(width: u16, rows: Range<u16>, tiles: &[Rect]) -> Self {
        let on_rows = |tile: &&Rect| tile.y < rows.end && tile.bottom() > rows.start;
        Self {
            width,
            tiles: tiles.iter().filter(on_rows).copied().collect(),
            rows,
            cells: HashMap::new(),
        }
    }

    /// The drawn cells, keyed by `(x, y)`.
    pub(super) fn into_cells(self) -> HashMap<(u16, u16), WireCell> {
        self.cells
    }

    /// Outside the canvas or inside a tile.
    pub(super) fn is_blocked(&self, x: u16, y: u16) -> bool {
        if x >= self.width || !self.rows.contains(&y) {
            return true;
        }
        self.tiles
            .iter()
            .any(|r| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
    }

    fn add_bit(&mut self, x: u16, y: u16, bit: u8, highlighted: bool) {
        if self.is_blocked(x, y) {
            return;
        }
        let cell = self.cells.entry((x, y)).or_default();
        cell.mask |= bit;
        cell.highlighted |= highlighted;
    }

    /// Horizontal wire between `x1` and `x2` (either order) on row `y`; nothing if equal.
    pub(super) fn draw_h_segment(&mut self, x1: u16, x2: u16, y: u16, highlighted: bool) {
        if x1 == x2 {
            return;
        }
        if !self.rows.contains(&y) {
            return;
        }
        let (lo, hi) = (x1.min(x2), x1.max(x2));
        for x in lo..=hi {
            if x > lo {
                self.add_bit(x, y, BIT_W, highlighted);
            }
            if x < hi {
                self.add_bit(x, y, BIT_E, highlighted);
            }
        }
    }

    /// Vertical wire between `y1` and `y2` (either order) in column `x`; a one-cell `│` stub
    /// if equal.
    pub(super) fn draw_v_segment(&mut self, x: u16, y1: u16, y2: u16, highlighted: bool) {
        if y1 == y2 {
            self.add_bit(x, y1, BIT_N | BIT_S, highlighted);
            return;
        }
        let (lo, hi) = (y1.min(y2), y1.max(y2));
        for y in lo.max(self.rows.start)..=hi.min(self.rows.end) {
            if y > lo {
                self.add_bit(x, y, BIT_N, highlighted);
            }
            if y < hi {
                self.add_bit(x, y, BIT_S, highlighted);
            }
        }
    }

    /// Arrow head at `(x, y)`, drawn over any wire there.
    pub(super) fn set_arrow(&mut self, x: u16, y: u16, ch: char, highlighted: bool) {
        if self.is_blocked(x, y) {
            return;
        }
        let cell = self.cells.entry((x, y)).or_default();
        cell.arrow = Some(ch);
        cell.highlighted |= highlighted;
    }

    /// Writes `text` from `start_x`, skipping cells that are blocked or hold a wire or arrow.
    pub(super) fn draw_label(&mut self, start_x: u16, y: u16, text: &str, highlighted: bool) {
        for (i, ch) in text.chars().enumerate() {
            let x = start_x.saturating_add(to_u16(i));
            if self.is_blocked(x, y) {
                continue;
            }
            let cell = self.cells.entry((x, y)).or_default();
            if cell.mask == 0 && cell.arrow.is_none() {
                cell.label_ch = Some(ch);
                cell.highlighted |= highlighted;
            }
        }
    }

    /// Writes `text` from `start_x` only if every cell it needs is free; returns whether it did.
    pub(super) fn draw_label_if_free(
        &mut self,
        start_x: u16,
        y: u16,
        text: &str,
        highlighted: bool,
    ) -> bool {
        let xs = || (0..).map(|i: usize| start_x.saturating_add(to_u16(i)));
        let fits = xs().take(text.chars().count()).all(|x| {
            !self.is_blocked(x, y)
                && self
                    .cells
                    .get(&(x, y))
                    .is_none_or(|c| c.mask == 0 && c.arrow.is_none() && c.label_ch.is_none())
        });
        if !fits {
            return false;
        }
        for (x, ch) in xs().zip(text.chars()) {
            let cell = self.cells.entry((x, y)).or_default();
            cell.label_ch = Some(ch);
            cell.highlighted |= highlighted;
        }
        true
    }
}

/// Box-drawing glyph for a mask of `BIT_*` sides.
pub(super) fn mask_to_unicode(mask: u8) -> char {
    match mask & 0b1111 {
        0b0011 => '└', // N + E
        0b0110 => '┌', // E + S
        0b1001 => '┘', // N + W
        0b1100 => '┐', // S + W
        0b0111 => '├', // N + E + S
        0b1101 => '┤', // N + S + W
        0b1110 => '┬', // E + S + W
        0b1011 => '┴', // N + E + W
        0b1111 => '┼', // N + E + S + W
        m if (m & (BIT_N | BIT_S)) != 0 && (m & (BIT_E | BIT_W)) == 0 => '│',
        _ => '─',
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    const TILE: Rect = Rect {
        x: 2,
        y: 2,
        width: 6,
        height: 4,
    };

    fn canvas(tiles: &[Rect]) -> WireCanvas {
        WireCanvas::new(20, 0..12, tiles)
    }

    #[rstest]
    #[case(0b0000, '─')]
    #[case(0b0001, '│')]
    #[case(0b0010, '─')]
    #[case(0b0011, '└')]
    #[case(0b0100, '│')]
    #[case(0b0101, '│')]
    #[case(0b0110, '┌')]
    #[case(0b0111, '├')]
    #[case(0b1000, '─')]
    #[case(0b1001, '┘')]
    #[case(0b1010, '─')]
    #[case(0b1011, '┴')]
    #[case(0b1100, '┐')]
    #[case(0b1101, '┤')]
    #[case(0b1110, '┬')]
    #[case(0b1111, '┼')]
    fn mask_glyphs(#[case] mask: u8, #[case] glyph: char) {
        assert_eq!(mask_to_unicode(mask), glyph);
    }

    #[rstest]
    #[case::inside_tile(2, 2, true)]
    #[case::tile_last_cell(7, 5, true)]
    #[case::right_of_tile(8, 2, false)]
    #[case::outside_width(20, 0, true)]
    #[case::outside_height(0, 12, true)]
    #[case::free(0, 0, false)]
    fn blocked_cells(#[case] x: u16, #[case] y: u16, #[case] blocked: bool) {
        assert_eq!(canvas(&[TILE]).is_blocked(x, y), blocked);
    }

    #[test]
    fn zero_length_horizontal_segment_draws_nothing() {
        let mut c = canvas(&[]);
        c.draw_h_segment(5, 5, 0, false);
        assert!(c.into_cells().is_empty());
    }

    #[test]
    fn horizontal_segment_joins_neighbouring_cells() {
        let mut c = canvas(&[]);
        c.draw_h_segment(3, 1, 0, false);
        let cells = c.into_cells();
        assert_eq!(cells[&(1, 0)].mask, BIT_E);
        assert_eq!(cells[&(2, 0)].mask, BIT_E | BIT_W);
        assert_eq!(cells[&(3, 0)].mask, BIT_W);
    }

    #[test]
    fn zero_length_vertical_segment_is_a_stub() {
        let mut c = canvas(&[]);
        c.draw_v_segment(1, 0, 0, true);
        let cell = &c.into_cells()[&(1, 0)];
        assert_eq!(cell.mask, BIT_N | BIT_S);
        assert!(cell.highlighted);
    }

    #[test]
    fn crossing_segments_merge_into_a_junction() {
        let mut c = canvas(&[]);
        c.draw_h_segment(0, 4, 3, false);
        c.draw_v_segment(2, 0, 6, false);
        assert_eq!(mask_to_unicode(c.into_cells()[&(2, 3)].mask), '┼');
    }

    #[test]
    fn segments_skip_tile_cells() {
        let mut c = canvas(&[TILE]);
        c.draw_h_segment(0, 10, 3, false);
        let cells = c.into_cells();
        assert!((2..8).all(|x| !cells.contains_key(&(x, 3))));
        assert!(cells.contains_key(&(1, 3)) && cells.contains_key(&(8, 3)));
    }

    #[test]
    fn arrows_are_not_drawn_on_tiles() {
        let mut c = canvas(&[TILE]);
        c.set_arrow(3, 3, '▲', false);
        assert!(c.into_cells().is_empty());
    }

    #[test]
    fn label_skips_cells_holding_wires_or_arrows() {
        let mut c = canvas(&[]);
        c.draw_h_segment(9, 13, 1, false);
        c.set_arrow(9, 1, '◄', false);
        c.draw_label(9, 1, "XY", false);
        let cells = c.into_cells();
        assert_eq!(cells[&(9, 1)].label_ch, None);
        assert_eq!(cells[&(10, 1)].label_ch, None);
    }

    #[test]
    fn label_if_free_refuses_occupied_cells() {
        let mut c = canvas(&[]);
        c.draw_h_segment(9, 13, 1, false);
        assert!(!c.draw_label_if_free(10, 1, "ab", false));
    }

    #[test]
    fn label_if_free_refuses_to_overflow_the_canvas() {
        assert!(!canvas(&[]).draw_label_if_free(19, 1, "ab", false));
    }

    #[test]
    fn label_if_free_writes_every_character() {
        let mut c = canvas(&[]);
        assert!(c.draw_label_if_free(10, 2, "3m", true));
        let cells = c.into_cells();
        assert_eq!(cells[&(10, 2)].label_ch, Some('3'));
        assert_eq!(cells[&(11, 2)].label_ch, Some('m'));
        assert!(cells[&(11, 2)].highlighted);
    }
}
