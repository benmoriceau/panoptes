//! Scroll-offset arithmetic for the tile grid and the detail transcript.

use super::grid_rect::GridRect;

/// Rows kept visible above and below the selected tile (room for cluster borders and wires).
const SELECTION_MARGIN: u32 = 2;

/// Grid scroll offset that keeps `selected` (plus a small margin) inside a viewport of
/// `viewport_height` rows over content `content_height` rows tall.
pub fn follow_selection(
    scroll: u32,
    selected: GridRect,
    content_height: u32,
    viewport_height: u16,
) -> u32 {
    let viewport_height = u32::from(viewport_height);
    let max_scroll = content_height.saturating_sub(viewport_height);
    let top = selected.y.saturating_sub(SELECTION_MARGIN);
    let bottom = selected
        .bottom()
        .saturating_add(SELECTION_MARGIN)
        .min(content_height);
    let scroll = if top < scroll {
        top
    } else if bottom > scroll.saturating_add(viewport_height) {
        bottom.saturating_sub(viewport_height)
    } else {
        scroll
    };
    scroll.min(max_scroll)
}

/// Detail transcript scroll: pinned to the end while following, otherwise clamped.
pub fn clamp_detail_scroll(scroll: usize, max_scroll: usize, follow_tail: bool) -> usize {
    if follow_tail {
        max_scroll
    } else {
        scroll.min(max_scroll)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::already_visible(0, GridRect::new(0, 9, 10, 9), 36, 20, 0)]
    #[case::scrolls_down_to_show_bottom(0, GridRect::new(0, 27, 10, 9), 36, 20, 16)]
    #[case::scrolls_up_with_margin(20, GridRect::new(0, 9, 10, 9), 36, 20, 7)]
    #[case::clamped_to_content(30, GridRect::new(0, 27, 10, 9), 36, 20, 16)]
    #[case::beyond_65535_rows(0, GridRect::new(0, 90_000, 10, 9), 90_009, 20, 89_989)]
    #[case::content_shorter_than_viewport(5, GridRect::new(0, 0, 10, 9), 9, 20, 0)]
    fn follow_selection_cases(
        #[case] scroll: u32,
        #[case] selected: GridRect,
        #[case] content: u32,
        #[case] viewport: u16,
        #[case] expected: u32,
    ) {
        assert_eq!(
            follow_selection(scroll, selected, content, viewport),
            expected
        );
    }

    #[rstest]
    #[case::follow_pins_to_end(3, 20, true, 20)]
    #[case::manual_keeps_position(3, 20, false, 3)]
    #[case::manual_clamps(30, 20, false, 20)]
    fn clamp_detail_scroll_cases(
        #[case] scroll: usize,
        #[case] max: usize,
        #[case] follow: bool,
        #[case] expected: usize,
    ) {
        assert_eq!(clamp_detail_scroll(scroll, max, follow), expected);
    }
}
