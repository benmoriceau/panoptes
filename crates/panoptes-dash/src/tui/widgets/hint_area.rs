//! The key hints at the bottom of the dashboard or of the detail view, with the current notice
//! or error: beside the hints when it fits there, otherwise wrapped over rows of its own above
//! them. An error that lasts always gets one row above them, so that the keys stay visible.

use super::key_hints::KeyHints;
use crate::text::{display_width, truncate_end, wrap_text_lines};
use crate::tui::keymap::HintEntry;
use crate::tui::state::Notice;
use crate::tui::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

/// Most rows of a message; what is longer can be read in the list of errors.
const MAX_MESSAGE_ROWS: usize = 3;
/// Between the key hints and a message beside them.
const SEP: &str = "  │  ";
/// Before a message on rows of its own.
const INDENT: &str = " ";

/// What the app has to say at the moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message<'a> {
    /// Text to display.
    pub text: &'a str,
    /// Colour and emphasis.
    pub style: Style,
    /// The key that lists the errors, for an error that is listed there.
    pub more: &'a [HintEntry],
    /// Whether it stays until its cause is gone, rather than for some seconds.
    pub lasting: bool,
}

impl<'a> Message<'a> {
    /// The notice, if it has not expired at `now_ms`. `more` is only shown after errors.
    pub fn of_notice(
        notice: &'a Notice,
        more: &'a [HintEntry],
        now_ms: u64,
        theme: &Theme,
    ) -> Option<Self> {
        notice.is_active(now_ms).then(|| Self {
            text: &notice.text,
            style: theme.fg(theme.notice_color(notice.is_error())),
            more: if notice.is_error() { more } else { &[] },
            lasting: false,
        })
    }
}

/// Key hints and the current message.
#[derive(Debug, Clone, Copy)]
pub struct HintArea<'a> {
    /// Key hints of the view.
    pub hints: &'a [HintEntry],
    /// What there is to say, if anything.
    pub message: Option<Message<'a>>,
    /// Colours.
    pub theme: &'a Theme,
}

impl HintArea<'_> {
    /// Rows needed at `width`: one for the hints, and those of a message that does not fit
    /// beside them.
    pub fn height(&self, width: u16) -> u16 {
        let lines = self.lines(usize::from(width), MAX_MESSAGE_ROWS + 1);
        u16::try_from(lines.len()).unwrap_or(1)
    }

    /// The rows, at most `max_rows`; the key hints are the last one.
    pub fn lines(&self, width: usize, max_rows: usize) -> Vec<Line<'static>> {
        let hints = KeyHints::inline(self.hints, self.theme).prefix(" ");
        let Some(message) = &self.message else {
            return vec![Line::from(hints.spans(width))];
        };
        let more = KeyHints::inline(message.more, self.theme).prefix("  ");
        let more_width = more.full_width();
        let beside = width.saturating_sub(hints.pinned_width() + display_width(SEP));
        let fits = !message.lasting
            && !message.text.contains('\n')
            && display_width(message.text) + more_width <= beside;
        if fits || max_rows < 2 {
            let text = truncate_end(message.text, beside.saturating_sub(more_width));
            let used = display_width(SEP) + display_width(&text) + more_width;
            let mut spans = hints.spans(width.saturating_sub(used));
            spans.push(Span::raw(SEP));
            spans.push(Span::styled(text, message.style));
            spans.extend(more.spans(more_width));
            return vec![Line::from(spans)];
        }
        let mut lines = self.wrapped(message, &more, width, max_rows - 1);
        lines.push(Line::from(hints.spans(width)));
        lines
    }

    /// `message` on at most `max_rows` rows, `more` after its end.
    fn wrapped(
        &self,
        message: &Message<'_>,
        more: &KeyHints<'_>,
        width: usize,
        max_rows: usize,
    ) -> Vec<Line<'static>> {
        let text_width = width.saturating_sub(display_width(INDENT));
        let more_width = more.full_width();
        let max_rows = max_rows.min(if message.lasting { 1 } else { MAX_MESSAGE_ROWS });
        let room = text_width.saturating_sub(more_width);
        let mut rows = wrap_text_lines(message.text, text_width);
        let cut = rows.len() > max_rows;
        rows.truncate(max_rows);
        let free_row = rows.len() < max_rows;
        if let Some(last) = rows.last_mut() {
            let crowded = display_width(last) > room;
            if crowded && free_row {
                rows.push(String::new());
            } else if cut || crowded {
                *last = truncate_end(&format!("{last}…"), room);
            }
        }
        let mut lines: Vec<Line<'static>> = rows
            .into_iter()
            .map(|row| Line::from(vec![Span::raw(INDENT), Span::styled(row, message.style)]))
            .collect();
        if let Some(last) = lines.last_mut() {
            last.spans.extend(more.spans(more_width));
        }
        lines
    }
}

impl Widget for HintArea<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let lines = self.lines(usize::from(area.width), usize::from(area.height));
        Paragraph::new(lines)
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
    use rstest::rstest;

    /// A real error of 160 columns: too long for the row of the key hints.
    const LONG: &str = "Switch failed: could not focus the terminal of snake-c9: tmux: can't \
                        find pane %31 (tried tmux, iTerm2, Terminal); is the session still \
                        attached to a client?";

    /// The rows of the hint area, sized as the layout does.
    fn rows(message: Option<Notice>, listed: bool, width: u16) -> Vec<String> {
        let theme = Theme::default();
        let entries = hints(DASHBOARD, Placement::Footer, |_| false);
        let more = if listed {
            hints(DASHBOARD, Placement::Message, |_| false)
        } else {
            Vec::new()
        };
        let area = HintArea {
            hints: &entries,
            message: message
                .as_ref()
                .and_then(|notice| Message::of_notice(notice, &more, FIXED_NOW_MS, &theme)),
            theme: &theme,
        };
        let shown = buffer_text(&render_widget(area, width, area.height(width)));
        shown.lines().map(str::to_string).collect()
    }

    fn error(text: &str) -> Option<Notice> {
        Some(Notice::error(text, FIXED_NOW_MS, NOTICE_MS))
    }

    #[test]
    fn a_short_message_shares_the_row_with_the_keys() {
        let notice = Notice::info("Resumed snake-c9 (new tab)", FIXED_NOW_MS, NOTICE_MS);
        let shown = rows(Some(notice), true, 80);
        assert_eq!(
            shown,
            [" Enter: Open • m: Msg • q: Quit • ?: Help  │  Resumed snake-c9 (new tab)"]
        );
    }

    #[rstest]
    #[case::narrow(60, 3)]
    #[case::standard(80, 3)]
    #[case::wide(120, 2)]
    fn a_long_error_is_readable_in_full_above_the_keys(#[case] width: u16, #[case] message: usize) {
        let shown = rows(error(LONG), true, width);
        assert_eq!(shown.len(), message + 1, "{shown:#?}");
        let read: Vec<&str> = shown[..message]
            .iter()
            .flat_map(|row| row.split_whitespace())
            .collect();
        assert_eq!(read.join(" "), format!("{LONG} e: Errors"));
        assert!(shown[message].ends_with("?: Help"), "{shown:#?}");
    }

    #[test]
    fn an_error_beyond_the_rows_ends_with_the_key_that_shows_all_of_it() {
        let shown = rows(error(&LONG.repeat(3)), true, 80);
        assert_eq!(shown.len(), MAX_MESSAGE_ROWS + 1);
        assert!(shown[2].ends_with("…  e: Errors"), "{shown:#?}");
        // Errors that are not listed do not mention the key.
        let shown = rows(error(&LONG.repeat(3)), false, 80);
        assert!(shown[2].ends_with('…'), "{shown:#?}");
    }

    #[test]
    fn without_a_second_row_the_message_is_cut_beside_the_keys() {
        let theme = Theme::default();
        let entries = hints(DASHBOARD, Placement::Footer, |_| false);
        let notice = Notice::error(LONG, FIXED_NOW_MS, NOTICE_MS);
        let area = HintArea {
            hints: &entries,
            message: Message::of_notice(&notice, &[], FIXED_NOW_MS, &theme),
            theme: &theme,
        };
        let shown = buffer_text(&render_widget(area, 80, 1));
        assert!(
            shown.starts_with(" q: Quit • ?: Help  │  Switch failed: could not focus"),
            "{shown}"
        );
        assert!(shown.trim_end().ends_with('…'), "{shown}");
    }

    #[test]
    fn a_lasting_error_takes_one_row_and_leaves_the_keys_alone() {
        let theme = Theme::default();
        let entries = hints(DASHBOARD, Placement::Footer, |_| false);
        let more = hints(DASHBOARD, Placement::Message, |_| false);
        for (text, end) in [
            ("Beta: offline", "offline  e: Errors"),
            (LONG, "…  e: Errors"),
        ] {
            let area = HintArea {
                hints: &entries,
                message: Some(Message {
                    text,
                    style: theme.fg(theme.error),
                    more: &more,
                    lasting: true,
                }),
                theme: &theme,
            };
            assert_eq!(area.height(80), 2);
            let shown = buffer_text(&render_widget(area, 80, 2));
            let rows: Vec<&str> = shown.lines().map(str::trim_end).collect();
            assert!(rows[0].ends_with(end), "{shown}");
            assert!(
                rows[1].contains("n: New") && rows[1].ends_with("?: Help"),
                "{shown}"
            );
        }
    }

    #[test]
    fn an_expired_notice_says_nothing() {
        assert_eq!(rows(Some(Notice::error("Old", 0, 1)), true, 80).len(), 1);
    }
}
