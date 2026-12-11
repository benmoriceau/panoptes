//! A row of key hints derived from the keymap (`q/Esc: Quit • hjkl: Move • …`).

use crate::text::display_width;
use crate::tui::keymap::HintEntry;
use crate::tui::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

/// How hints are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintStyle {
    /// `key: Label • key: Label` (footers).
    Inline,
    /// `[key] Label    [key] Label` (dialogs).
    Bracketed,
}

/// Key hints, dropping trailing entries that do not fit the width.
#[derive(Debug, Clone, Copy)]
pub struct KeyHints<'a> {
    entries: &'a [HintEntry],
    style: HintStyle,
    separator: &'a str,
    prefix: &'a str,
    dimmed: bool,
    theme: &'a Theme,
}

impl<'a> KeyHints<'a> {
    /// Inline hints (`key: Label • …`).
    pub fn inline(entries: &'a [HintEntry], theme: &'a Theme) -> Self {
        Self {
            entries,
            style: HintStyle::Inline,
            separator: " • ",
            prefix: "",
            dimmed: false,
            theme,
        }
    }

    /// Bracketed hints (`[key] Label    …`).
    pub fn bracketed(entries: &'a [HintEntry], theme: &'a Theme) -> Self {
        Self {
            entries,
            style: HintStyle::Bracketed,
            separator: "    ",
            prefix: "",
            dimmed: false,
            theme,
        }
    }

    /// Replaces the text between hints.
    pub fn separator(mut self, separator: &'a str) -> Self {
        self.separator = separator;
        self
    }

    /// Text written before the first hint.
    pub fn prefix(mut self, prefix: &'a str) -> Self {
        self.prefix = prefix;
        self
    }

    /// Draws keys and labels in the muted colour (for secondary hint areas).
    pub fn dimmed(mut self) -> Self {
        self.dimmed = true;
        self
    }

    fn parts(&self, entry: &HintEntry) -> (String, String) {
        match self.style {
            HintStyle::Inline => (entry.keys.clone(), format!(": {}", entry.label)),
            HintStyle::Bracketed => (format!("[{}]", entry.keys), format!(" {}", entry.label)),
        }
    }

    /// The hints that fit into `max_width` columns, as spans (empty when none fits).
    pub fn spans(&self, max_width: usize) -> Vec<Span<'static>> {
        let mut spans = vec![Span::raw(self.prefix.to_string())];
        let mut used = display_width(self.prefix);
        let mut shown = 0;
        for entry in self.entries {
            let (keys, label) = self.parts(entry);
            let sep = if shown == 0 { "" } else { self.separator };
            let needed = display_width(sep) + display_width(&keys) + display_width(&label);
            if used + needed > max_width {
                break;
            }
            if shown > 0 {
                spans.push(Span::raw(sep.to_string()));
            }
            if self.dimmed {
                spans.push(Span::styled(keys, self.theme.muted()));
                spans.push(Span::styled(label, self.theme.muted()));
            } else {
                spans.push(Span::styled(keys, self.theme.hint_key_style(entry.tone)));
                spans.push(Span::raw(label));
            }
            used += needed;
            shown += 1;
        }
        if shown == 0 {
            Vec::new()
        } else {
            if self.dimmed {
                spans[0] = Span::styled(self.prefix.to_string(), self.theme.muted());
            }
            spans
        }
    }
}

impl Widget for KeyHints<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        Line::from(self.spans(usize::from(area.width))).render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::keymap::{CONFIRM_DELETE, DASHBOARD, Placement, hints};
    use crate::tui::test_support::{buffer_text, render_widget};

    #[test]
    fn inline_hints_fit_the_dashboard_footer_at_120_columns() {
        let theme = Theme::default();
        let entries = hints(DASHBOARD, Placement::Footer, |_| false);
        let buf = render_widget(KeyHints::inline(&entries, &theme).prefix(" "), 120, 1);
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[test]
    fn entries_that_do_not_fit_are_dropped_whole() {
        let theme = Theme::default();
        let entries = hints(DASHBOARD, Placement::Footer, |_| false);
        let buf = render_widget(KeyHints::inline(&entries, &theme).prefix(" "), 40, 1);
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[test]
    fn bracketed_hints() {
        let theme = Theme::default();
        let entries = hints(CONFIRM_DELETE, Placement::Footer, |_| false);
        let buf = render_widget(KeyHints::bracketed(&entries, &theme), 40, 1);
        insta::assert_snapshot!(buffer_text(&buf));
    }

    #[test]
    fn nothing_fits_yields_no_spans() {
        let theme = Theme::default();
        let entries = hints(CONFIRM_DELETE, Placement::Footer, |_| false);
        assert!(
            KeyHints::inline(&entries, &theme)
                .prefix("  │  ")
                .spans(8)
                .is_empty()
        );
    }

    #[test]
    fn key_part_uses_tone_colour() {
        let theme = Theme::default();
        let entries = hints(CONFIRM_DELETE, Placement::Footer, |_| false);
        let spans = KeyHints::inline(&entries, &theme).spans(80);
        assert_eq!(spans[1].style.fg, Some(theme.danger));
        assert_eq!(spans[4].style.fg, Some(theme.accent));
    }
}
