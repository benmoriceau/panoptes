//! Bottom line: key hints plus the current notice (or the first error / startup warning).

use super::key_hints::KeyHints;
use crate::text::{display_width, truncate_end};
use crate::tui::keymap::HintEntry;
use crate::tui::state::Notice;
use crate::tui::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

/// Maximum width of a notice in the footer.
const NOTICE_WIDTH: usize = 48;
/// Maximum width of an error or warning in the footer.
const ERROR_WIDTH: usize = 45;
const SEP: &str = "  │  ";

/// The dashboard footer.
#[derive(Debug, Clone, Copy)]
pub struct Footer<'a> {
    /// Key hints of the dashboard.
    pub hints: &'a [HintEntry],
    /// Current notice (an expired notice hides errors until it is cleared).
    pub notice: Option<&'a Notice>,
    /// Provider errors of the latest poll.
    pub errors: &'a [String],
    /// Warnings collected at startup.
    pub startup_warnings: &'a [String],
    /// Current time, for notice expiry.
    pub now_ms: u64,
    /// Colours.
    pub theme: &'a Theme,
}

impl Footer<'_> {
    fn message(&self) -> Option<Span<'static>> {
        let t = self.theme;
        match self.notice {
            Some(notice) => notice.is_active(self.now_ms).then(|| {
                Span::styled(
                    truncate_end(&notice.text, NOTICE_WIDTH),
                    t.fg(t.notice_color(notice.is_error())),
                )
            }),
            None => self
                .errors
                .first()
                .or_else(|| self.startup_warnings.first())
                .map(|err| Span::styled(truncate_end(err, ERROR_WIDTH), t.fg(t.error))),
        }
    }
}

impl Widget for Footer<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let message = self.message();
        let reserved = message
            .as_ref()
            .map_or(0, |m| display_width(SEP) + display_width(&m.content));
        let mut spans = KeyHints::inline(self.hints, self.theme)
            .prefix(" ")
            .spans(usize::from(area.width).saturating_sub(reserved));
        if let Some(message) = message {
            spans.push(Span::raw(SEP));
            spans.push(message);
        }
        Paragraph::new(Line::from(spans))
            .style(self.theme.dim())
            .render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::keymap::{DASHBOARD, Placement, hints};
    use crate::tui::state::NOTICE_MS;
    use crate::tui::test_support::{FIXED_NOW_MS, buffer_text, render_widget};

    fn render(
        notice: Option<&Notice>,
        errors: &[String],
        warnings: &[String],
        width: u16,
    ) -> String {
        let theme = Theme::default();
        let entries = hints(DASHBOARD, Placement::Footer, |_| false);
        let footer = Footer {
            hints: &entries,
            notice,
            errors,
            startup_warnings: warnings,
            now_ms: FIXED_NOW_MS,
            theme: &theme,
        };
        buffer_text(&render_widget(footer, width, 1))
    }

    #[test]
    fn hints_only() {
        insta::assert_snapshot!(render(None, &[], &[], 120));
    }

    #[test]
    fn active_notice_keeps_its_room() {
        let notice = Notice::info(
            "Switched to snake-c9 (tmux pane %3)",
            FIXED_NOW_MS,
            NOTICE_MS,
        );
        insta::assert_snapshot!(render(Some(&notice), &[], &[], 120));
    }

    #[test]
    fn expired_notice_hides_errors_until_cleared() {
        let notice = Notice::info("Old notice", 0, 1);
        let out = render(Some(&notice), &["provider failed".into()], &[], 160);
        assert!(!out.contains("Old notice") && !out.contains("provider failed"));
    }

    #[test]
    fn falls_back_to_provider_error_then_startup_warning() {
        let errors = vec!["provider failed".to_string()];
        let warnings = vec!["warn-init".to_string()];
        assert!(render(None, &errors, &warnings, 160).contains("provider failed"));
        assert!(render(None, &[], &warnings, 160).contains("warn-init"));
    }
}
