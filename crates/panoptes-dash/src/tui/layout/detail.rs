//! Geometry of the conversation detail modal.

use super::centered::centered_percent;
use crate::tui::peers::peer_labels;
use crate::tui::state::ComposerState;
use crate::tui::widgets::detail::composer::composer_text_width;
use panoptes_dash_protocol::{DashboardState, SessionSnapshot};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use std::collections::HashMap;

/// Smallest inner size that still shows the modal's content.
const MIN_INNER: (u16, u16) = (12, 6);

/// Smallest inner height that still has room for a long notice above the key hints.
const MIN_HEIGHT_FOR_MESSAGE: u16 = 14;

/// Areas inside the detail modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetailSections {
    /// Session metadata.
    pub header: Rect,
    /// Transcript viewport.
    pub body: Rect,
    /// Message composer box, when open.
    pub composer: Option<Rect>,
    /// Key hints / notice line.
    pub hints: Rect,
}

/// Geometry of the detail modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetailLayout {
    /// Popup rectangle, borders included.
    pub popup: Rect,
    /// Content sections; `None` when the terminal is too small to show them.
    pub sections: Option<DetailSections>,
}

impl DetailLayout {
    /// Lays the modal out over the full terminal `area`. `hint_rows` gives the rows that the key
    /// hints and the notice need at a width.
    pub fn compute(
        area: Rect,
        session: &SessionSnapshot,
        state: &DashboardState,
        composer: Option<&mut ComposerState>,
        hint_rows: impl FnOnce(u16) -> u16,
    ) -> Self {
        let popup = centered_percent(92, 90, area);
        let inner = inner_of(popup);
        if inner.width < MIN_INNER.0 || inner.height < MIN_INNER.1 {
            return Self {
                popup,
                sections: None,
            };
        }

        let has_peers =
            !peer_labels(session, &state.sessions, &state.links, &HashMap::new()).is_empty();
        let header_h = 3 + u16::from(session.usage.is_some()) + u16::from(has_peers);
        let hints_h = if inner.height < MIN_HEIGHT_FOR_MESSAGE {
            1
        } else {
            hint_rows(inner.width)
        };
        let composer_h = composer.map(|c| composer_height(c, inner, header_h + hints_h));

        let sections = match composer_h {
            Some(box_h) => {
                let chunks = split(
                    inner,
                    &[
                        Constraint::Length(header_h),
                        Constraint::Min(1),
                        Constraint::Length(box_h),
                        Constraint::Length(hints_h),
                    ],
                );
                DetailSections {
                    header: chunks[0],
                    body: chunks[1],
                    composer: Some(chunks[2]),
                    hints: chunks[3],
                }
            }
            None => {
                let chunks = split(
                    inner,
                    &[
                        Constraint::Length(header_h),
                        Constraint::Min(1),
                        Constraint::Length(hints_h),
                    ],
                );
                DetailSections {
                    header: chunks[0],
                    body: chunks[1],
                    composer: None,
                    hints: chunks[2],
                }
            }
        };
        Self {
            popup,
            sections: Some(sections),
        }
    }

    /// The transcript viewport, if shown.
    pub fn body(&self) -> Option<Rect> {
        self.sections.map(|s| s.body)
    }
}

/// Inside of a bordered popup.
pub fn inner_of(popup: Rect) -> Rect {
    Rect::new(
        popup.x.saturating_add(1),
        popup.y.saturating_add(1),
        popup.width.saturating_sub(2),
        popup.height.saturating_sub(2),
    )
}

fn split(area: Rect, constraints: &[Constraint]) -> Vec<Rect> {
    Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints.to_vec())
        .split(area)
        .to_vec()
}

/// Composer box height: 2–5 text rows plus borders, leaving room for the transcript. Wraps
/// the composer text for the box (the wrap is cached for the widget).
fn composer_height(composer: &mut ComposerState, inner: Rect, other_h: u16) -> u16 {
    let width = composer_text_width(inner.width);
    let rows = composer.wrap(width).rows.len();
    let desired = u16::try_from(rows.clamp(2, 5)).unwrap_or(5) + 2;
    let max_h = inner.height.saturating_sub(other_h + 3).max(3);
    desired.min(max_h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::sample_dashboard;

    #[test]
    fn sections_stack_header_body_hints() {
        let state = sample_dashboard();
        let layout = DetailLayout::compute(
            Rect::new(0, 0, 120, 36),
            &state.sessions[0],
            &state,
            None,
            |_| 1,
        );
        let s = layout.sections.unwrap();
        assert_eq!(s.header.height, 4);
        assert_eq!(s.hints.height, 1);
        assert_eq!(s.body.y, s.header.bottom());
        assert!(s.composer.is_none());
    }

    #[test]
    fn composer_takes_at_least_four_rows() {
        let state = sample_dashboard();
        let mut composer = ComposerState::default();
        let layout = DetailLayout::compute(
            Rect::new(0, 0, 120, 36),
            &state.sessions[1],
            &state,
            Some(&mut composer),
            |_| 1,
        );
        let composer_box = layout.sections.unwrap().composer.unwrap();
        assert_eq!(composer_box.height, 4);
        // The widget finds the wrap the layout step cached for its box.
        assert!(
            composer
                .cached_rows(composer_text_width(composer_box.width))
                .is_some()
        );
    }

    #[test]
    fn tiny_terminal_has_no_sections() {
        let state = sample_dashboard();
        let layout = DetailLayout::compute(
            Rect::new(0, 0, 12, 6),
            &state.sessions[0],
            &state,
            None,
            |_| 1,
        );
        assert!(layout.sections.is_none());
    }
}
