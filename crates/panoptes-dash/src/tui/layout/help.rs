//! Geometry of the help overlay.

use super::centered::centered_fixed;
use super::detail::inner_of;
use crate::tui::help::HelpLine;
use crate::tui::state::HelpState;
use ratatui::layout::Rect;

/// Widest overlay, borders included.
const MAX_WIDTH: u16 = 84;
/// Smallest inner size that still shows a line of help above the key hints.
const MIN_INNER: (u16, u16) = (24, 2);

/// The help overlay of one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpFrame {
    /// Popup rectangle, borders included.
    pub popup: Rect,
    /// Lines of the page, wrapped to the width of `body`.
    pub lines: Vec<HelpLine>,
    /// Where they are shown (empty when the terminal is too small).
    pub body: Rect,
    /// Key hint line.
    pub hints: Rect,
}

/// Lays the overlay out over the terminal `area` and clamps its scroll position. `content`
/// gives the lines of the page for a width.
pub fn update(
    help: &mut HelpState,
    area: Rect,
    content: impl FnOnce(usize) -> Vec<HelpLine>,
) -> HelpFrame {
    let width = MAX_WIDTH.min(area.width);
    let lines = content(usize::from(width.saturating_sub(2)));
    let wanted = u16::try_from(lines.len()).map_or(u16::MAX, |rows| rows.saturating_add(3));
    let popup = centered_fixed(width, wanted, area);
    let inner = inner_of(popup);
    let (body, hints) = if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
        (Rect::default(), Rect::default())
    } else {
        let body_height = inner.height - 1;
        (
            Rect {
                height: body_height,
                ..inner
            },
            Rect {
                y: inner.y + body_height,
                height: 1,
                ..inner
            },
        )
    };
    let viewport = usize::from(body.height);
    help.page_size = (viewport / 2).max(1);
    help.max_scroll = lines.len().saturating_sub(viewport);
    help.scroll = help.scroll.min(help.max_scroll);
    HelpFrame {
        popup,
        lines,
        body,
        hints,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::help::{lines, sections};
    use proptest::prelude::*;

    fn keys(width: usize) -> Vec<HelpLine> {
        lines(&sections(false), width)
    }

    #[test]
    fn a_short_terminal_scrolls_to_the_last_line() {
        let mut help = HelpState {
            scroll: usize::MAX,
            ..HelpState::default()
        };
        let frame = update(&mut help, Rect::new(0, 0, 80, 24), keys);
        assert_eq!(frame.popup, Rect::new(0, 0, 80, 24));
        assert_eq!(frame.body.height, 21);
        assert_eq!(help.scroll + 21, frame.lines.len());
        assert_eq!(help.page_size, 10);
    }

    #[test]
    fn a_tall_terminal_shows_everything() {
        let mut help = HelpState::default();
        let frame = update(&mut help, Rect::new(0, 0, 200, 200), keys);
        assert_eq!(usize::from(frame.body.height), frame.lines.len());
        assert_eq!(help.max_scroll, 0);
        assert_eq!(frame.popup.width, MAX_WIDTH);
    }

    proptest! {
        #[test]
        fn the_overlay_stays_on_the_screen(width in 0_u16..200, height in 0_u16..120, scroll: usize) {
            let area = Rect::new(0, 0, width, height);
            let mut help = HelpState { scroll, ..HelpState::default() };
            let frame = update(&mut help, area, keys);
            prop_assert_eq!(area.union(frame.popup), area);
            if frame.body.height > 0 {
                prop_assert_eq!(frame.popup.union(frame.body), frame.popup);
                prop_assert_eq!(frame.popup.union(frame.hints), frame.popup);
                prop_assert!(help.scroll < frame.lines.len());
            }
        }
    }
}
