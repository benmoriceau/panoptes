//! The help overlay: the keyboard shortcuts, or the errors of this run.

use super::Modal;

/// What the help overlay lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HelpPage {
    /// Every keyboard shortcut.
    #[default]
    Keys,
    /// The errors of this run, in full.
    Errors,
}

/// The open help overlay and its scroll position.
#[derive(Debug, Clone, Default)]
pub struct HelpState {
    /// What it lists.
    pub page: HelpPage,
    /// What the overlay covers, shown again when it closes: the grid or the detail view.
    pub behind: Modal,
    /// First line shown.
    pub scroll: usize,
    /// Largest valid `scroll` for the current viewport (computed by the layout step).
    pub max_scroll: usize,
    /// Lines moved by page up/down (computed by the layout step).
    pub page_size: usize,
}

impl HelpState {
    /// `page`, opened over `behind`.
    pub fn over(behind: Modal, page: HelpPage) -> Self {
        Self {
            page,
            behind,
            ..Self::default()
        }
    }

    /// Scrolls `lines` up.
    pub fn scroll_up(&mut self, lines: usize) {
        self.scroll = self.scroll.saturating_sub(lines);
    }

    /// Scrolls `lines` down, at most to the last page.
    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll = self.scroll.saturating_add(lines).min(self.max_scroll);
    }
}
