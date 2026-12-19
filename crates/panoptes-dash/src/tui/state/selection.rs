//! The selected tile, anchored to a session (or the trailing `+` tile) rather than a position.
//!
//! In arrival-order (`Stable`) sort, existing sessions keep their positions across status and
//! activity updates, while new arrivals and dismissals shift indices; in `Priority` sort,
//! sessions also reorder between frames. A bare index would then point at a different session,
//! and `s`/`m`/`i`/`d` would act on it. The selection therefore remembers *which* tile is
//! selected; its index in the visible list is derived from that anchor whenever the list is
//! laid out.

use super::endpoint_of;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot};

/// What the selection is anchored to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionAnchor {
    /// A specific session tile.
    Session(SessionEndpoint),
    /// The trailing `+` "New Session" tile.
    NewSession,
}

/// The selected tile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    /// The selected tile, if any tile has been selected yet.
    anchor: Option<SelectionAnchor>,
    /// Its position in the tile list (`0..visible.len()` for sessions, `visible.len()` for `+`)
    /// when last synced.
    index: usize,
}

impl Selection {
    /// Position of the selected tile in the grid (as of the last sync).
    pub fn index(&self) -> usize {
        self.index
    }

    /// Whether the trailing `+` "New Session" tile is currently anchored.
    #[cfg(test)]
    pub fn is_new_session(&self) -> bool {
        matches!(self.anchor, Some(SelectionAnchor::NewSession))
    }

    /// The selected session endpoint, if anchored to a session.
    #[cfg(test)]
    pub fn anchor(&self) -> Option<&SessionEndpoint> {
        match &self.anchor {
            Some(SelectionAnchor::Session(ep)) => Some(ep),
            _ => None,
        }
    }

    /// Selects the tile at `index` (`visible.len()` selects the `+` tile when `has_new_tile`),
    /// clamped to the total tile count.
    pub fn select_index(&mut self, visible: &[SessionSnapshot], has_new_tile: bool, index: usize) {
        let total = visible.len() + usize::from(has_new_tile);
        let Some(last) = total.checked_sub(1) else {
            *self = Self::default();
            return;
        };
        self.index = index.min(last);
        self.anchor = if self.index < visible.len() {
            Some(SelectionAnchor::Session(endpoint_of(&visible[self.index])))
        } else {
            Some(SelectionAnchor::NewSession)
        };
    }

    /// Forgets the selection: the first tile is selected at the next sync.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Position of the selected tile without changing the selection: the anchor's position, or
    /// (when the anchored tile is gone) the previous position, clamped.
    pub fn resolve(&self, visible: &[SessionSnapshot], has_new_tile: bool) -> Option<usize> {
        let total = visible.len() + usize::from(has_new_tile);
        let last = total.checked_sub(1)?;
        let anchored = match &self.anchor {
            Some(SelectionAnchor::Session(anchor)) => visible
                .iter()
                .position(|s| s.agent_id == anchor.agent_id && s.session_id == anchor.session_id),
            Some(SelectionAnchor::NewSession) => has_new_tile.then_some(visible.len()),
            None => None,
        };
        Some(anchored.unwrap_or_else(|| self.index.min(last)))
    }

    /// Re-derives the index from the anchor after `visible` changed (sessions added, removed
    /// or reordered). When the anchored session is no longer visible, the selection keeps its
    /// position (clamped) and moves its anchor to the tile now there.
    pub fn sync(&mut self, visible: &[SessionSnapshot], has_new_tile: bool) {
        match self.resolve(visible, has_new_tile) {
            Some(index) => self.select_index(visible, has_new_tile, index),
            None => {
                self.index = 0;
                self.anchor = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{SessionBuilder, endpoint};

    fn sessions(ids: &[&str]) -> Vec<SessionSnapshot> {
        ids.iter()
            .map(|id| SessionBuilder::new(id).build())
            .collect()
    }

    fn selected(ids: &[&str], index: usize) -> Selection {
        let mut selection = Selection::default();
        selection.select_index(&sessions(ids), false, index);
        selection
    }

    #[test]
    fn follows_its_session_when_the_list_reorders() {
        let mut selection = selected(&["a", "b", "c"], 1);
        selection.sync(&sessions(&["c", "a", "b"]), false);
        assert_eq!(selection.index(), 2);
        assert_eq!(selection.anchor(), Some(&endpoint("b")));
    }

    #[test]
    fn follows_its_session_when_one_appears_before_it() {
        let mut selection = selected(&["a", "b"], 1);
        selection.sync(&sessions(&["new", "a", "b"]), false);
        assert_eq!(selection.index(), 2);
        assert_eq!(selection.anchor(), Some(&endpoint("b")));
    }

    #[test]
    fn keeps_its_position_when_its_session_disappears() {
        let mut selection = selected(&["a", "b", "c"], 1);
        selection.sync(&sessions(&["a", "c"]), false);
        assert_eq!(selection.index(), 1);
        assert_eq!(selection.anchor(), Some(&endpoint("c")));
    }

    #[test]
    fn clamps_when_the_last_session_disappears() {
        let mut selection = selected(&["a", "b"], 1);
        selection.sync(&sessions(&["a"]), false);
        assert_eq!(selection.index(), 0);
        assert_eq!(selection.anchor(), Some(&endpoint("a")));
    }

    #[test]
    fn empty_list_selects_nothing_until_a_session_appears() {
        let mut selection = Selection::default();
        selection.sync(&[], false);
        assert_eq!((selection.index(), selection.anchor()), (0, None));
        selection.sync(&sessions(&["a", "b"]), false);
        assert_eq!(selection.anchor(), Some(&endpoint("a")));
    }

    #[test]
    fn resolve_does_not_move_the_anchor() {
        let selection = selected(&["a", "b"], 1);
        assert_eq!(selection.resolve(&sessions(&["b", "a"]), false), Some(0));
        assert_eq!(selection.resolve(&[], false), None);
        assert_eq!(selection.anchor(), Some(&endpoint("b")));
    }

    #[test]
    fn select_index_clamps_and_reset_forgets() {
        let mut selection = selected(&["a", "b"], 9);
        assert_eq!(selection.anchor(), Some(&endpoint("b")));
        selection.reset();
        assert_eq!(selection, Selection::default());
    }

    #[test]
    fn anchors_to_new_session_tile_across_session_changes() {
        let mut selection = Selection::default();
        selection.select_index(&sessions(&["a", "b"]), true, 2);
        assert!(selection.is_new_session());
        assert_eq!(selection.index(), 2);

        // New session appears: `+` tile shifts to index 3 and stays selected.
        selection.sync(&sessions(&["a", "b", "c"]), true);
        assert!(selection.is_new_session());
        assert_eq!(selection.index(), 3);

        // Empty list with `+` tile selects `+` at index 0.
        let mut empty = Selection::default();
        empty.sync(&[], true);
        assert!(empty.is_new_session());
        assert_eq!(empty.index(), 0);
    }
}
