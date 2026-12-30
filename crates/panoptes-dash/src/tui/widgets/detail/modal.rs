//! The conversation detail modal: header, transcript, optional composer and key hints.

use super::composer::MessageComposer;
use super::conversation::{ConversationView, Transcript};
use super::header::{DetailHeader, ScrollPosition};
use crate::format::ClockZone;
use crate::tab_groups::TabGroupStore;
use crate::tui::keymap::{COMPOSER, DETAIL, DetailCommand, HintEntry, Placement, hints};
use crate::tui::layout::DetailFrame;
use crate::tui::peers::peer_labels;
use crate::tui::state::{DetailState, Notice, resumes_on_switch};
use crate::tui::theme::Theme;
use crate::tui::widgets::hint_area::{HintArea, Message};
use crate::tui::widgets::popup::Popup;
use crate::tui::widgets::session_tile::tab_group_badge;
use panoptes_dash_protocol::DashboardState;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;
use std::collections::HashMap;

/// Key hints of the detail view, or of its composer when it is open. `toggle_on` reports the
/// state of the toggles.
pub fn detail_hints(composing: bool, toggle_on: impl Fn(DetailCommand) -> bool) -> Vec<HintEntry> {
    if composing {
        hints(COMPOSER, Placement::Footer, |_| false)
    } else {
        hints(DETAIL, Placement::Footer, toggle_on)
    }
}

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
    /// Whether tool calls are shown (for the toggle's hint).
    pub show_tools: bool,
    /// Current notice.
    pub notice: Option<&'a Notice>,
    /// The key that lists the errors, to show after an error.
    pub error_hints: &'a [HintEntry],
    /// Current time, for notice expiry.
    pub now_ms: u64,
    /// Spinner animation frame.
    pub spinner_frame: usize,
    /// Time zone of message timestamps.
    pub clock: ClockZone,
    /// Colours.
    pub theme: &'a Theme,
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
            group: tab_group_badge(self.groups, t, session),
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
                status: session.status,
                theme: t,
            }
            .render(area, buf);
        }

        let resumes = resumes_on_switch(self.state, session);
        let entries = detail_hints(self.detail.composer.is_some(), |c| match c {
            DetailCommand::ToggleTools => self.show_tools,
            DetailCommand::SwitchTo => resumes,
            _ => false,
        });
        HintArea {
            hints: &entries,
            message: self
                .notice
                .and_then(|n| Message::of_notice(n, self.error_hints, self.now_ms, t)),
            theme: t,
        }
        .render(sections.hints, buf);
    }
}
