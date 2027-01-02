//! The conversation detail modal: header, transcript, optional composer and key hints.

use super::composer::MessageComposer;
use super::conversation::{ConversationView, Transcript};
use super::header::{DetailHeader, ScrollPosition};
use crate::factories::FactoryStore;
use crate::format::{ClockZone, StatusKind};
use crate::tab_groups::TabGroupStore;
use crate::text::truncate_end;
use crate::tui::keymap::{COMPOSER, DETAIL, DetailCommand, Placement, hints};
use crate::tui::layout::DetailFrame;
use crate::tui::peers::peer_labels;
use crate::tui::state::{DetailState, Notice, resumes_on_switch};
use crate::tui::theme::Theme;
use crate::tui::widgets::key_hints::KeyHints;
use crate::tui::widgets::popup::Popup;
use crate::tui::widgets::session_tile::tab_group_badge;
use panoptes_dash_protocol::DashboardState;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};
use std::collections::HashMap;

/// Columns kept free for hints next to a notice.
const NOTICE_RESERVED: usize = 18;
/// Narrowest notice.
const MIN_NOTICE_WIDTH: usize = 16;

/// The detail modal, drawn over the dashboard.
#[derive(Debug, Clone, Copy)]
pub struct DetailModal<'a> {
    /// Session and geometry from the layout step.
    pub frame: &'a DetailFrame,
    /// Conversation, scroll position and composer.
    pub detail: &'a DetailState,
    /// Dashboard snapshot (for peer links).
    pub state: &'a DashboardState,
    /// Tab groups (for the tab group badge).
    pub groups: &'a TabGroupStore,
    /// Factories (for the mark of their Manager).
    pub factories: &'a FactoryStore,
    /// Whether tool calls are shown (for the toggle's hint).
    pub show_tools: bool,
    /// Current notice.
    pub notice: Option<&'a Notice>,
    /// Current time, for notice expiry.
    pub now_ms: u64,
    /// Spinner animation frame.
    pub spinner_frame: usize,
    /// Time zone of message timestamps.
    pub clock: ClockZone,
    /// Colours.
    pub theme: &'a Theme,
}

impl DetailModal<'_> {
    fn hint_line(&self, width: usize) -> Line<'static> {
        let t = self.theme;
        if self.detail.composer.is_some() {
            let entries = hints(COMPOSER, Placement::Footer, |_| false);
            return Line::from(KeyHints::inline(&entries, t).prefix(" ").spans(width));
        }
        let mut spans = Vec::new();
        let mut used = 0;
        if let Some(notice) = self.notice.filter(|n| n.is_active(self.now_ms)) {
            let text = truncate_end(
                &notice.text,
                width.saturating_sub(NOTICE_RESERVED).max(MIN_NOTICE_WIDTH),
            );
            used = 1 + crate::text::display_width(&text) + 5;
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                text,
                t.bold(t.notice_color(notice.is_error())),
            ));
            spans.push(Span::raw("  │  "));
        }
        let show_tools = self.show_tools;
        let resumes = resumes_on_switch(self.state, &self.frame.session);
        let entries = hints(DETAIL, Placement::Footer, |c| match c {
            DetailCommand::ToggleTools => show_tools,
            DetailCommand::SwitchTo => resumes,
            _ => false,
        });
        spans.extend(
            KeyHints::inline(&entries, t)
                .prefix(" ")
                .spans(width.saturating_sub(used)),
        );
        Line::from(spans)
    }
}

impl Widget for DetailModal<'_> {
    fn render(self, _area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let session = &self.frame.session;
        let layout = &self.frame.layout;
        Popup::new(
            format!(" {} · Conversation ", session.agent_display_name),
            t.bold(t.accent),
            t.fg(t.accent),
        )
        .render(layout.popup, buf);
        let Some(sections) = layout.sections else {
            return;
        };

        let transcript = Transcript::of(self.detail);
        let position = if self.detail.follow_tail {
            ScrollPosition::Live
        } else {
            ScrollPosition::Line {
                current: self.detail.scroll + 1,
                total: transcript.len().max(1),
            }
        };
        let peers = peer_labels(
            session,
            &self.state.sessions,
            &self.state.links,
            &HashMap::new(),
        );
        DetailHeader {
            session,
            group: tab_group_badge(self.groups, self.factories, t, session),
            peers: &peers,
            message_count: self
                .detail
                .conversation
                .as_ref()
                .map_or(0, |c| c.messages.len()),
            position,
            spinner_frame: self.spinner_frame,
            theme: t,
        }
        .render(sections.header, buf);

        ConversationView {
            transcript,
            session,
            scroll: self.detail.scroll,
            spinner_frame: self.spinner_frame,
            clock: self.clock,
            theme: t,
        }
        .render(sections.body, buf);

        if let (Some(area), Some(composer)) = (sections.composer, &self.detail.composer) {
            MessageComposer {
                composer,
                kind: StatusKind::of_session(session),
                theme: t,
            }
            .render(area, buf);
        }

        Paragraph::new(self.hint_line(usize::from(sections.hints.width)))
            .style(t.dim())
            .render(sections.hints, buf);
    }
}
