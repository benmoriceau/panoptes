//! Inline Factory Manager input bar rendered directly below [`SummaryBar`](super::summary_bar::SummaryBar)
//! on active Factory tabs.
//!
//! Lets the user send instructions solely to the Factory Manager.

use crate::text::truncate_end;
use crate::tui::keymap::{COMPOSER, ComposerCommand, DASHBOARD, DashboardCommand, primary_key};
use crate::tui::state::FactoryInputState;
use crate::tui::theme::Theme;
use crate::tui::widgets::detail::composer::{ComposerRow, composer_text_width};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Widget};

/// Compact input box allowing the user to ask the Factory Manager to dispatch work.
#[derive(Debug, Clone, Copy)]
pub struct FactoryManagerInput<'a> {
    /// Active factory name.
    pub factory_name: &'a str,
    /// Input state (text, focus, error, wrap cache).
    pub input: &'a FactoryInputState,
    /// Whether the Factory Manager session is currently running and open.
    pub manager_online: bool,
    /// Colours.
    pub theme: &'a Theme,
}

impl FactoryManagerInput<'_> {
    fn row_line(&self, row: &ComposerRow) -> Line<'static> {
        let t = self.theme;
        let mut spans = Vec::with_capacity(3);
        if !row.before.is_empty() {
            spans.push(Span::styled(row.before.clone(), t.fg(t.text)));
        }
        if self.input.focused
            && let Some(cursor) = &row.cursor
        {
            spans.push(Span::styled(cursor.clone(), t.cursor()));
        } else if let Some(cursor) = &row.cursor {
            spans.push(Span::styled(cursor.clone(), t.fg(t.text)));
        }
        if !row.after.is_empty() {
            spans.push(Span::styled(row.after.clone(), t.fg(t.text)));
        }
        Line::from(spans)
    }

    fn placeholder(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        let msg_key = primary_key(DASHBOARD, DashboardCommand::ComposeMessage);
        let send_key = primary_key(COMPOSER, ComposerCommand::Submit);
        let esc_key = primary_key(COMPOSER, ComposerCommand::Cancel);
        let text = if !self.manager_online {
            "Factory Manager is not running — press F to start the factory"
        } else if self.input.focused {
            return Line::from(vec![
                Span::styled(" ", t.cursor()),
                Span::styled(
                    truncate_end(
                        &format!("Ask Factory Manager… ({send_key}: send, {esc_key}: unfocus)"),
                        width.saturating_sub(1),
                    ),
                    t.muted(),
                ),
            ]);
        } else {
            return Line::from(Span::styled(
                truncate_end(
                    &format!("Ask Factory Manager to produce something… (press {msg_key} to type)"),
                    width,
                ),
                t.muted(),
            ));
        };
        Line::from(Span::styled(truncate_end(text, width), t.muted()))
    }
}

impl Widget for FactoryManagerInput<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < 4 || area.height < 3 {
            return;
        }
        let t = self.theme;
        let border_color = if self.input.error.is_some() {
            t.danger
        } else if self.input.focused {
            t.success
        } else if self.manager_online {
            t.accent
        } else {
            t.text_muted
        };
        let title_raw = if self.input.focused {
            format!(" Manager Input · ❖ {} (active) ", self.factory_name)
        } else if self.manager_online {
            format!(" Manager Input · ❖ {} ", self.factory_name)
        } else {
            format!(" Manager Input · ❖ {} · offline ", self.factory_name)
        };
        let max_title = usize::from(area.width).saturating_sub(4);
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(if self.input.focused {
                BorderType::Thick
            } else {
                BorderType::Rounded
            })
            .border_style(t.fg(border_color))
            .title(Span::styled(
                truncate_end(&title_raw, max_title),
                t.bold(border_color),
            ));

        if let Some(err) = &self.input.error {
            let max = usize::from(area.width.saturating_sub(6));
            block = block.title_bottom(Span::styled(
                format!(" ⚠ {} ", truncate_end(err, max)),
                t.bold(t.danger),
            ));
        }

        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let width = composer_text_width(area.width);
        let wrapped = self.input.cached_rows(width);
        let view_h = usize::from(inner.height);
        let scroll = (wrapped.cursor_row + 1).saturating_sub(view_h);
        let lines: Vec<Line<'static>> = if wrapped.empty {
            vec![self.placeholder(width)]
        } else {
            wrapped
                .rows
                .iter()
                .skip(scroll)
                .take(view_h)
                .map(|row| self.row_line(row))
                .collect()
        };
        Paragraph::new(Text::from(lines)).render(inner, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{buffer_text, render_widget};

    #[test]
    fn unfocused_placeholder_and_focused_cursor_render_cleanly() {
        let theme = Theme::default();
        let mut state = FactoryInputState::default();
        let unfocused = buffer_text(&render_widget(
            FactoryManagerInput {
                factory_name: "Acme",
                input: &state,
                manager_online: true,
                theme: &theme,
            },
            90,
            3,
        ));
        assert!(unfocused.contains("Manager Input · ❖ Acme"));
        assert!(unfocused.contains("Ask Factory Manager"));

        state.focused = true;
        state.editor.insert_str("Build the auth endpoint");
        let focused = buffer_text(&render_widget(
            FactoryManagerInput {
                factory_name: "Acme",
                input: &state,
                manager_online: true,
                theme: &theme,
            },
            90,
            3,
        ));
        assert!(focused.contains("(active)"));
        assert!(focused.contains("Build the auth endpoint"));
    }

    #[test]
    fn offline_and_error_states_are_clearly_shown() {
        let theme = Theme::default();
        let mut state = FactoryInputState::default();
        let offline = buffer_text(&render_widget(
            FactoryManagerInput {
                factory_name: "Acme",
                input: &state,
                manager_online: false,
                theme: &theme,
            },
            90,
            3,
        ));
        assert!(offline.contains("offline"));
        assert!(offline.contains("not running"));

        state.error = Some("session is closed".into());
        let errored = buffer_text(&render_widget(
            FactoryManagerInput {
                factory_name: "Acme",
                input: &state,
                manager_online: true,
                theme: &theme,
            },
            90,
            3,
        ));
        assert!(errored.contains("session is closed"));
    }
}
