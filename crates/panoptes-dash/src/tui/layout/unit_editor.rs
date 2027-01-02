//! Geometry of the factory unit editor dialog, shared by [`super::update`] and the modal widget.

use crate::factory_choice::subagent_note;
use crate::text::wrap_text_lines;
use crate::tui::layout::centered::centered_fixed;
use crate::tui::layout::detail::inner_of;
use crate::tui::state::UnitEditorState;
use crate::tui::widgets::detail::composer::composer_text_width;
use panoptes_dash_protocol::ProviderManifest;
use ratatui::layout::Rect;

/// Popup width of the unit editor dialog.
const WIDTH: u16 = 78;
/// Minimum popup height (at 80x24) and maximum popup height on taller terminals.
const MIN_HEIGHT: u16 = 24;
const MAX_HEIGHT: u16 = 36;
/// Minimum terminal size that can show the dialog.
const MIN_AREA: (u16, u16) = (20, 9);
/// Minimum height of the bordered role box (3 text rows + top/bottom borders).
const MIN_ROLE_BOX_HEIGHT: usize = 5;
/// Smallest drawable height of the bordered role box (1 text row + top/bottom borders).
const MIN_DRAWABLE_ROLE_BOX_HEIGHT: usize = 3;
/// Most lines taken by the sub-agent warning.
pub const MAX_WARNING_LINES: usize = 4;
/// Most lines taken by a wrapped error in the unit editor.
pub const MAX_ERROR_LINES: usize = 3;
/// Most attached document lines shown at once (4 paths + optional `… (+N more)`).
const MAX_DOC_LINES: usize = 5;

/// Which blank spacer rows fit inside the unit editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitEditorBlanks {
    /// Blank row between `Runs on` and `Attach doc`.
    pub before_attach: bool,
    /// Blank row between documents and `Work in sub-unit`.
    pub before_sub_unit: bool,
    /// Blank row before `[ Save Unit ]`.
    pub before_save: bool,
    /// Blank row between `[ Save Unit ]` and error/help.
    pub before_footer: bool,
}

impl UnitEditorBlanks {
    fn count(self) -> usize {
        usize::from(self.before_attach)
            + usize::from(self.before_sub_unit)
            + usize::from(self.before_save)
            + usize::from(self.before_footer)
    }
}

/// Regions and row budgets of the unit editor dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitEditorLayout {
    /// Outer popup rectangle (including border).
    pub popup: Rect,
    /// Area inside the popup border.
    pub inner: Rect,
    /// Single row for the `Title:` field.
    pub title: Rect,
    /// Bordered multi-line box for the `Role:` field.
    pub role: Rect,
    /// Everything below `Role` (Runs on, Attach doc, docs, sub-unit, warning, Save, error, hints).
    pub below_role: Rect,
    /// Display-column wrap width inside `role`, stored back into [`UnitEditorState`].
    pub role_wrap_width: usize,
    /// Rows allocated to the attached-documents list (including any `… (+N more)` line).
    pub doc_lines: usize,
    /// Which blank spacer rows are kept.
    pub blanks: UnitEditorBlanks,
    /// Rows used by the sub-agent warning (0 when absent).
    pub warning_rows: usize,
    /// Rows used by the wrapped error (0 when no error; help line takes 1 row instead).
    pub error_rows: usize,
}

/// Wrapped sub-agent warning lines for `unit` at inner width `width`.
pub fn unit_warning_lines(
    unit: &UnitEditorState,
    providers: &[ProviderManifest],
    width: usize,
) -> Vec<String> {
    if unit.work_in_sub_unit {
        return Vec::new();
    }
    let Some(agent_id) = &unit.agent_id else {
        return Vec::new();
    };
    let Some(note) = subagent_note(agent_id, providers) else {
        return Vec::new();
    };
    wrap_text_lines(&note, width.saturating_sub(6))
        .into_iter()
        .take(MAX_WARNING_LINES)
        .collect()
}

impl UnitEditorLayout {
    /// Computes the unit editor geometry inside `area`, or `None` when the terminal is too small.
    pub fn compute(
        area: Rect,
        unit: &UnitEditorState,
        providers: &[ProviderManifest],
    ) -> Option<Self> {
        if area.width < MIN_AREA.0 || area.height < MIN_AREA.1 {
            return None;
        }
        let target_h = area
            .height
            .saturating_sub(2)
            .clamp(MIN_HEIGHT, MAX_HEIGHT)
            .min(area.height);
        let popup = centered_fixed(WIDTH, target_h, area);
        let inner = inner_of(popup);
        if inner.width == 0 || inner.height == 0 {
            return None;
        }

        let inner_w = usize::from(inner.width);
        let inner_h = usize::from(inner.height);
        let warning_rows = unit_warning_lines(unit, providers, inner_w).len();
        let error_rows = unit.error.as_deref().map_or(0, |err| {
            wrap_text_lines(err, inner_w).len().min(MAX_ERROR_LINES)
        });
        let status_rows = error_rows.max(1);

        let mut doc_lines = if unit.attached_documents.is_empty() {
            1
        } else {
            let n = unit.attached_documents.len();
            (n.min(4) + usize::from(n > 4)).min(MAX_DOC_LINES)
        };
        let mut blanks = UnitEditorBlanks {
            before_attach: true,
            before_sub_unit: true,
            before_save: true,
            before_footer: true,
        };

        // Fixed rows outside Role, docs, and blanks:
        // Title (1) + RunsOn (1) + AttachDoc (1) + SubUnit (1) + warning + Save (1) + status + Hints (1).
        let fixed = 6 + warning_rows + status_rows;
        let needed = |blanks: UnitEditorBlanks, docs: usize| {
            fixed + docs + blanks.count() + MIN_ROLE_BOX_HEIGHT
        };

        // Drop blank lines first to keep the role at least 3 text rows (5 total).
        let drop_blank = |slot: &mut bool, remaining: &mut usize| {
            if fixed + doc_lines + *remaining + MIN_ROLE_BOX_HEIGHT > inner_h && *slot {
                *slot = false;
                *remaining -= 1;
            }
        };
        let mut remaining_blanks = blanks.count();
        drop_blank(&mut blanks.before_footer, &mut remaining_blanks);
        drop_blank(&mut blanks.before_save, &mut remaining_blanks);
        drop_blank(&mut blanks.before_attach, &mut remaining_blanks);
        drop_blank(&mut blanks.before_sub_unit, &mut remaining_blanks);

        // Next, list fewer documents (keep at least 1 line so attached docs remain visible).
        while needed(blanks, doc_lines) > inner_h && doc_lines > 1 {
            doc_lines -= 1;
        }

        let non_role = fixed + doc_lines + blanks.count();
        let min_role = MIN_DRAWABLE_ROLE_BOX_HEIGHT.min(inner_h.saturating_sub(1));
        let role_h = inner_h.saturating_sub(non_role).max(min_role);
        let role_h_u16 = u16::try_from(role_h).unwrap_or(u16::MAX);

        let title = Rect::new(inner.x, inner.y, inner.width, 1);
        let role = Rect::new(inner.x, inner.y + 1, inner.width, role_h_u16);
        let below_y = role.y + role.height;
        let below_h = (inner.y + inner.height).saturating_sub(below_y);
        let below_role = Rect::new(inner.x, below_y, inner.width, below_h);

        Some(Self {
            popup,
            inner,
            title,
            role,
            below_role,
            role_wrap_width: composer_text_width(role.width),
            doc_lines,
            blanks,
            warning_rows,
            error_rows,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::sample_dashboard;

    fn agent_without_subagent_block() -> ProviderManifest {
        let mut p = sample_dashboard().providers.remove(0);
        p.supports_subagent_block = false;
        p
    }

    #[test]
    fn grows_with_terminal_height_up_to_max() {
        let unit = UnitEditorState::new();
        let small = UnitEditorLayout::compute(Rect::new(0, 0, 80, 24), &unit, &[]).unwrap();
        let tall = UnitEditorLayout::compute(Rect::new(0, 0, 120, 40), &unit, &[]).unwrap();
        let huge = UnitEditorLayout::compute(Rect::new(0, 0, 140, 60), &unit, &[]).unwrap();

        assert_eq!(small.popup.height, 24);
        assert_eq!(tall.popup.height, 36);
        assert_eq!(huge.popup.height, 36);
        assert!(tall.role.height > small.role.height);
        assert!(small.role.height >= 5);
    }

    #[test]
    fn drops_blanks_then_documents_at_80x24_keeping_role_and_footer() {
        let mut agent = agent_without_subagent_block();
        let mut unit = UnitEditorState::new();
        unit.agent_id = Some(agent.agent_id.clone());
        unit.attached_documents = (1..=6).map(|i| format!("/docs/spec-{i}.md")).collect();
        unit.error = Some("x ".repeat(90));

        // With 1-line warning + 3-line error + 5 doc lines at 80x24: drops 2 blanks, keeps all 5 doc lines.
        let layout =
            UnitEditorLayout::compute(Rect::new(0, 0, 80, 24), &unit, std::slice::from_ref(&agent))
                .unwrap();
        assert!(layout.role.height >= 5, "{layout:?}");
        assert_eq!(layout.blanks.count(), 2);
        assert_eq!(layout.doc_lines, 5);
        assert_eq!(layout.error_rows, MAX_ERROR_LINES);

        // With a longer 4-line warning + 3-line error at 80x24: drops all blanks first, then shrinks docs.
        agent.display_name = "Very Long Agent Name ".repeat(12);
        let tight =
            UnitEditorLayout::compute(Rect::new(0, 0, 80, 24), &unit, std::slice::from_ref(&agent))
                .unwrap();
        assert!(tight.role.height >= 5, "{tight:?}");
        assert_eq!(tight.blanks.count(), 0);
        assert!(tight.doc_lines < 5, "expected fewer docs: {tight:?}");
        assert_eq!(
            usize::from(tight.title.height)
                + usize::from(tight.role.height)
                + usize::from(tight.below_role.height),
            usize::from(tight.inner.height)
        );
    }

    #[test]
    fn reserves_drawable_role_box_on_short_terminals() {
        let mut agent = agent_without_subagent_block();
        agent.display_name = "Very Long Agent Name ".repeat(12);

        // 80x12 new unit: role box still gets >= 3 rows so TextBox draws it.
        let fresh = UnitEditorState::new();
        let short = UnitEditorLayout::compute(Rect::new(0, 0, 80, 12), &fresh, &[]).unwrap();
        assert!(short.role.height >= 3, "{short:?}");
        assert_eq!(
            usize::from(short.title.height)
                + usize::from(short.role.height)
                + usize::from(short.below_role.height),
            usize::from(short.inner.height)
        );

        // 80x18 with long warning and 3-line error: role box still stays drawable.
        let mut crowded = UnitEditorState::new();
        crowded.agent_id = Some(agent.agent_id.clone());
        crowded.error = Some("x ".repeat(90));
        let medium = UnitEditorLayout::compute(
            Rect::new(0, 0, 80, 18),
            &crowded,
            std::slice::from_ref(&agent),
        )
        .unwrap();
        assert!(medium.role.height >= 3, "{medium:?}");
        assert_eq!(
            usize::from(medium.title.height)
                + usize::from(medium.role.height)
                + usize::from(medium.below_role.height),
            usize::from(medium.inner.height)
        );
    }
}
