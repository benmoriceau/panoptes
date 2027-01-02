//! Model and effort-level label shown on tile bottom borders and in the detail header.

use crate::text::{display_width, truncate_end};
use crate::tui::theme::Theme;
use panoptes_dash_protocol::{SessionSnapshot, SessionStatus};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

const SEP: &str = " · ";
/// Minimum columns kept for a truncated model name before falling back to effort alone.
const MIN_MODEL_WIDTH: usize = 4;

/// Formatted model and effort label of a session.
#[derive(Debug, Clone, Copy)]
pub struct ModelLabel<'a> {
    session: &'a SessionSnapshot,
    theme: &'a Theme,
}

impl<'a> ModelLabel<'a> {
    /// Label for `session`.
    pub fn new(session: &'a SessionSnapshot, theme: &'a Theme) -> Self {
        Self { session, theme }
    }

    /// Formats the model and effort to fit within `max_width` display columns.
    ///
    /// Strips a trailing `-<effort>` from the model name so slugs like `gemini-4-neon-high`
    /// paired with `high` render as `gemini-4-neon · high`. When space is tight, shortens the
    /// model while keeping the effort; if fewer than [`MIN_MODEL_WIDTH`] columns remain for
    /// the model, shows the effort alone, or `None` if that does not fit either.
    pub fn text(&self, max_width: usize) -> Option<String> {
        if max_width == 0 {
            return None;
        }
        let usage = self.session.usage.as_ref()?;
        let raw_model = usage
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let effort = usage
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let model = match (raw_model, effort) {
            (Some(m), Some(e)) => m
                .strip_suffix(e)
                .and_then(|rest| rest.strip_suffix('-'))
                .filter(|base| !base.is_empty())
                .or(Some(m)),
            (m, _) => m,
        };

        match (model, effort) {
            (Some(model), Some(effort)) => {
                let sep_w = display_width(SEP);
                let effort_w = display_width(effort);
                let model_w = display_width(model);
                if model_w.saturating_add(sep_w).saturating_add(effort_w) <= max_width {
                    return Some(format!("{model}{SEP}{effort}"));
                }
                let avail_model = max_width.saturating_sub(sep_w.saturating_add(effort_w));
                if avail_model >= MIN_MODEL_WIDTH {
                    Some(format!("{}{SEP}{effort}", truncate_end(model, avail_model)))
                } else if effort_w <= max_width {
                    Some(effort.to_string())
                } else {
                    None
                }
            }
            (Some(model), None) => {
                if display_width(model) <= max_width {
                    Some(model.to_string())
                } else if max_width >= MIN_MODEL_WIDTH {
                    Some(truncate_end(model, max_width))
                } else {
                    None
                }
            }
            (None, Some(effort)) => {
                (display_width(effort) <= max_width).then(|| effort.to_string())
            }
            (None, None) => None,
        }
    }

    fn style(&self) -> Style {
        if self.session.status == SessionStatus::Close {
            self.theme.muted()
        } else {
            self.theme.dim()
        }
    }

    /// Styled span fitting within `max_width` display columns.
    pub fn span(&self, max_width: usize) -> Option<Span<'static>> {
        self.text(max_width)
            .map(|text| Span::styled(text, self.style()))
    }

    /// Padded span (`" {label} "`) sized for a tile border `tile_width` columns wide.
    pub fn border_span(&self, tile_width: u16) -> Option<Span<'static>> {
        let avail = usize::from(tile_width).saturating_sub(4);
        self.text(avail)
            .map(|text| Span::styled(format!(" {text} "), self.style()))
    }
}

impl Widget for ModelLabel<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        if let Some(span) = self.span(usize::from(area.width)) {
            Line::from(span).render(area, buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::SessionBuilder;
    use panoptes_dash_protocol::SessionUsage;
    use proptest::prelude::*;
    use rstest::rstest;

    fn session_with(model: Option<&str>, effort: Option<&str>) -> SessionSnapshot {
        let mut builder = SessionBuilder::new("s");
        if model.is_some() || effort.is_some() {
            builder = builder.usage(SessionUsage {
                model: model.map(str::to_string),
                effort: effort.map(str::to_string),
                ..SessionUsage::default()
            });
        }
        builder.build()
    }

    #[rstest]
    #[case::claude_46(
        Some("claude-opus-5-6"),
        Some("high"),
        46,
        Some("claude-opus-5-6 · high")
    )]
    #[case::claude_22(
        Some("claude-opus-5-6"),
        Some("high"),
        22,
        Some("claude-opus-5-6 · high")
    )]
    #[case::claude_14(Some("claude-opus-5-6"), Some("high"), 14, Some("claude… · high"))]
    #[case::claude_8(Some("claude-opus-5-6"), Some("high"), 8, Some("high"))]
    #[case::claude_3(Some("claude-opus-5-6"), Some("high"), 3, None)]
    #[case::antigravity_46(
        Some("gemini-4-neon-high"),
        Some("high"),
        46,
        Some("gemini-4-neon · high")
    )]
    #[case::antigravity_22(
        Some("gemini-4-neon-high"),
        Some("high"),
        22,
        Some("gemini-4-neon · high")
    )]
    #[case::antigravity_14(Some("gemini-4-neon-high"), Some("high"), 14, Some("gemini… · high"))]
    #[case::antigravity_8(Some("gemini-4-neon-high"), Some("high"), 8, Some("high"))]
    #[case::antigravity_3(Some("gemini-4-neon-high"), Some("high"), 3, None)]
    #[case::model_only_46(Some("claude-opus-5-6"), None, 46, Some("claude-opus-5-6"))]
    #[case::model_only_14(Some("claude-opus-5-6"), None, 14, Some("claude-opus-5…"))]
    #[case::model_only_8(Some("claude-opus-5-6"), None, 8, Some("claude-…"))]
    #[case::model_only_3(Some("claude-opus-5-6"), None, 3, None)]
    #[case::short_model_3(Some("o3"), None, 3, Some("o3"))]
    #[case::effort_only_14(None, Some("high"), 14, Some("high"))]
    #[case::effort_only_8(None, Some("high"), 8, Some("high"))]
    #[case::effort_only_3(None, Some("high"), 3, None)]
    #[case::neither_46(None, None, 46, None)]
    #[case::wide_chars_14(Some("日本語モデル名"), Some("high"), 14, Some("日本語… · high"))]
    #[case::wide_chars_11(Some("日本語モデル名"), Some("high"), 11, Some("日… · high"))]
    #[case::wide_chars_10(Some("日本語モデル名"), Some("high"), 10, Some("high"))]
    #[case::dash_effort_not_emptied(Some("-high"), Some("high"), 22, Some("-high · high"))]
    fn formats_model_and_effort_for_width(
        #[case] model: Option<&str>,
        #[case] effort: Option<&str>,
        #[case] width: usize,
        #[case] expected: Option<&str>,
    ) {
        let theme = Theme::default();
        let session = session_with(model, effort);
        let got = ModelLabel::new(&session, &theme).text(width);
        assert_eq!(got.as_deref(), expected);
        if let Some(text) = &got {
            assert!(display_width(text) <= width, "{text:?} wider than {width}");
        }
    }

    #[test]
    fn closed_session_uses_muted_colour_and_open_uses_dim() {
        let theme = Theme::default();
        let open = session_with(Some("claude-opus-5-6"), Some("high"));
        let closed = SessionSnapshot {
            status: SessionStatus::Close,
            ..open.clone()
        };
        assert_eq!(
            ModelLabel::new(&open, &theme).span(40).unwrap().style.fg,
            Some(theme.text_dim)
        );
        assert_eq!(
            ModelLabel::new(&closed, &theme).span(40).unwrap().style.fg,
            Some(theme.text_muted)
        );
    }

    proptest! {
        #[test]
        fn label_never_exceeds_max_width(
            model in prop::option::of("[a-z0-9\\-日本🦀]{0,30}"),
            effort in prop::option::of("[a-z0-9_\\-]{0,12}"),
            width in 0usize..60,
        ) {
            let theme = Theme::default();
            let session = session_with(model.as_deref(), effort.as_deref());
            if let Some(text) = ModelLabel::new(&session, &theme).text(width) {
                prop_assert!(display_width(&text) <= width, "{text:?} > {width}");
            }
        }
    }
}
