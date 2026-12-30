//! The help overlay: the keyboard shortcuts, or the errors of this run.

use crate::text::{display_width, truncate_end};
use crate::tui::help::{HelpLine, INDENT, KEY_COLUMN};
use crate::tui::keymap::{HELP, Placement, hints};
use crate::tui::layout::help::HelpFrame;
use crate::tui::state::HelpPage;
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

/// Lists every key binding by view, or the errors.
#[derive(Debug, Clone, Copy)]
pub struct HelpModal<'a> {
    /// Lines and geometry from the layout step.
    pub frame: &'a HelpFrame,
    /// What is listed.
    pub page: HelpPage,
    /// First line shown.
    pub scroll: usize,
    /// Colours.
    pub theme: &'a Theme,
}

impl HelpModal<'_> {
    /// Title of the popup, with the lines shown when there are more of them.
    fn title(&self) -> String {
        let total = self.frame.lines.len();
        let viewport = usize::from(self.frame.body.height);
        let last = (self.scroll + viewport).min(total);
        let name = match self.page {
            HelpPage::Keys => "Keyboard Shortcuts",
            HelpPage::Errors => "Errors",
        };
        if viewport == 0 || viewport >= total {
            format!(" {name} ")
        } else {
            format!(" {name} · lines {}-{last} of {total} ", self.scroll + 1)
        }
    }

    fn line(&self, line: &HelpLine, width: usize) -> Line<'static> {
        let t = self.theme;
        match line {
            HelpLine::Blank => Line::default(),
            HelpLine::Title(title) => {
                Line::from(Span::styled(truncate_end(title, width), t.bold(t.accent)))
            }
            HelpLine::Row { label, text } => {
                let gap = KEY_COLUMN.saturating_sub(INDENT + display_width(label));
                Line::from(vec![
                    Span::raw(" ".repeat(INDENT)),
                    Span::styled(label.clone(), t.bold(t.accent_soft)),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(text.clone(), t.fg(t.text)),
                ])
            }
        }
    }
}

impl Widget for HelpModal<'_> {
    fn render(self, _area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let HelpFrame {
            popup,
            lines,
            body,
            hints: hint_area,
        } = self.frame;
        Popup::new(self.title(), t.bold(t.accent), t.fg(t.accent)).render(*popup, buf);
        if body.height == 0 {
            return;
        }
        let shown: Vec<Line<'static>> = lines
            .iter()
            .skip(self.scroll)
            .take(usize::from(body.height))
            .map(|line| self.line(line, usize::from(body.width)))
            .collect();
        Paragraph::new(shown).render(*body, buf);
        let entries = hints(HELP, Placement::Footer, |_| false);
        KeyHints::inline(&entries, t)
            .prefix(" ")
            .render(*hint_area, buf);
    }
}

#[cfg(test)]
mod tests {
    use crate::tui::action::Action;
    use crate::tui::test_support::{WORKING_ID, act, app, key, open_detail, press, render_screen};
    use crossterm::event::KeyCode;

    #[test]
    fn help_over_the_grid_at_80x24() {
        let mut app = app();
        act(&mut app, Action::OpenHelp);
        insta::assert_snapshot!(render_screen(&mut app, 80, 24));
    }

    #[test]
    fn help_over_the_detail_view_starts_with_its_keys() {
        let mut app = app();
        open_detail(&mut app, WORKING_ID);
        act(&mut app, Action::OpenHelp);
        insta::assert_snapshot!(render_screen(&mut app, 100, 40));
    }

    /// Everything can be read on a small terminal, by scrolling.
    #[test]
    fn a_small_terminal_scrolls_through_the_whole_help() {
        let mut app = app();
        act(&mut app, Action::OpenHelp);
        let mut seen = render_screen(&mut app, 40, 14);
        assert!(seen.contains("Dashboard") && !seen.contains("Everywhere"));
        for _ in 0..200 {
            press(&mut app, key(KeyCode::Down));
            seen.push_str(&render_screen(&mut app, 40, 14));
        }
        for title in [
            "Conversation window",
            "Group picker",
            "Text fields",
            "Everywhere",
        ] {
            assert!(seen.contains(title), "missing {title}");
        }
        assert!(seen.ends_with(&render_screen(&mut app, 40, 14)));
    }

    #[test]
    fn errors_are_listed_in_full_with_their_age() {
        let mut app = app();
        app.state.errors = vec!["ag: session poll failed: permission denied (os error 13)".into()];
        app.info.startup_warnings = vec!["Plugin `lint` failed to start: no such file".into()];
        let failure = "Switch failed: could not focus the terminal of snake-c9: can't find pane \
                       %31 (tried tmux, iTerm2 and Terminal); is the session still attached?";
        app.error_log
            .push("Restart failed (audit-7e): timed out", app.now_ms - 180_000);
        app.error_log.push(failure, app.now_ms - 7_000);
        act(&mut app, Action::OpenErrors);
        insta::assert_snapshot!(render_screen(&mut app, 80, 24));
    }

    #[test]
    fn a_tiny_terminal_draws_only_the_frame() {
        let mut app = app();
        act(&mut app, Action::OpenHelp);
        assert!(!render_screen(&mut app, 20, 6).contains("Quit"));
    }
}
