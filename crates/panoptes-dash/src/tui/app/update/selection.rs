//! Moving the selection in the tile grid.

use crate::tui::app::App;
use crate::tui::layout::grid_rect::GridRect;
use crate::tui::layout::navigation::{SpatialDir, move_spatial};
use crate::tui::layout::scene::{build_scene, grid_columns};

/// Grid width assumed for spatial navigation before the first frame is laid out.
const DEFAULT_GRID_WIDTH: u16 = 120;

impl App {
    /// Moves the selection to the nearest tile in `dir`; left/right fall back to the
    /// previous/next tile when no tile lies in that direction.
    pub(super) fn move_selection(&mut self, dir: SpatialDir) {
        self.select_tile(|rects, current, last| {
            let fallback = match dir {
                SpatialDir::Left => current.saturating_sub(1),
                SpatialDir::Right => (current + 1).min(last),
                SpatialDir::Up | SpatialDir::Down => current,
            };
            move_spatial(rects, current, dir).unwrap_or(fallback)
        });
    }

    /// Selects the tile that `choose` returns for the tile rectangles, the index of the selected
    /// tile and the last index.
    pub(super) fn select_tile(&mut self, choose: impl FnOnce(&[GridRect], usize, usize) -> usize) {
        let visible = self.visible_sessions();
        let has_new = self.has_new_session_tile();
        let total = visible.len() + usize::from(has_new);
        let Some(last) = total.checked_sub(1) else {
            return;
        };
        self.selection.sync(&visible, has_new);
        let current = self.selection.index();
        let rects = match self.grid.rects_for(&visible, has_new) {
            Some(rects) => rects.to_vec(),
            None => {
                let width = self.grid.width.unwrap_or(DEFAULT_GRID_WIDTH);
                build_scene(
                    &self.state,
                    &visible,
                    grid_columns(width),
                    width,
                    current,
                    has_new,
                )
                .tile_rects
            }
        };
        let next = choose(&rects, current, last);
        // A key that moves nowhere chooses nothing, not even a `+` tile that is alone in the grid.
        if next != current {
            self.selection.select_index(&visible, has_new, next);
        }
    }
}
