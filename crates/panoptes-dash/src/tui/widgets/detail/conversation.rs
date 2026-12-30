//! The conversation transcript: the wrapped rows on screen (kept between frames) and the scrollable
//! view.

use crate::format::{ClockZone, StatusKind};
use crate::text::wrap_text_lines;
use crate::tui::state::DetailState;
use crate::tui::theme::{Theme, spinner};
use panoptes_dash_core::conversation::Conversation;
use panoptes_dash_protocol::{ConversationMessage, MessageRole, SessionSnapshot};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};
use std::ops::Range;
use std::sync::Arc;

/// Who wrote a framed transcript block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    /// The human.
    User,
    /// The coding agent.
    Assistant,
    /// Another session.
    Peer,
}

/// One wrapped line of the transcript, before styling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptRow {
    /// `┌─ You (12:00:00)`.
    Heading {
        /// Author.
        speaker: Speaker,
        /// Heading text after `┌─ `.
        title: String,
        /// Message time.
        timestamp_ms: Option<u64>,
    },
    /// `│ text` inside a framed block.
    Body {
        /// Author.
        speaker: Speaker,
        /// Wrapped text.
        text: String,
    },
    /// A tool call line (`⚙ [Write] file.rs`), indented further on continuation lines.
    Tool {
        /// Wrapped text.
        text: String,
        /// Whether this is the first line of the call.
        first: bool,
        /// Whether the tool reported an error.
        is_error: bool,
    },
    /// A system event line (`• [System] Compacted`).
    System {
        /// Wrapped text.
        text: String,
    },
    /// Spacing after a framed block.
    Blank,
    /// Placeholder for an empty conversation.
    NoMessages,
}

fn push_block(
    rows: &mut Vec<TranscriptRow>,
    speaker: Speaker,
    title: String,
    timestamp_ms: Option<u64>,
    content: &str,
    width: usize,
) {
    rows.push(TranscriptRow::Heading {
        speaker,
        title,
        timestamp_ms,
    });
    rows.extend(
        wrap_text_lines(content, width)
            .into_iter()
            .map(|text| TranscriptRow::Body { speaker, text }),
    );
    rows.push(TranscriptRow::Blank);
}

/// Appends the rows of one message for a viewport `width` columns wide. A tool call has none
/// unless `show_tools`.
fn push_message(
    rows: &mut Vec<TranscriptRow>,
    msg: &ConversationMessage,
    agent_name: &str,
    show_tools: bool,
    width: usize,
) {
    let block_width = width.saturating_sub(4).max(16);
    let line_width = width.saturating_sub(2).max(16);
    let mut block = |speaker, title| {
        push_block(
            rows,
            speaker,
            title,
            msg.timestamp_ms,
            &msg.content,
            block_width,
        );
    };
    match msg.role {
        MessageRole::User => block(Speaker::User, "You".into()),
        MessageRole::Assistant => block(Speaker::Assistant, agent_name.to_string()),
        MessageRole::Peer => {
            let label = msg.label.as_deref().unwrap_or("peer");
            block(Speaker::Peer, format!("⇄ Peer ({label})"));
        }
        MessageRole::Tool if show_tools => {
            let label = msg.label.as_deref().unwrap_or("Tool");
            let body = format!("⚙ [{label}] {}", msg.content);
            rows.extend(
                wrap_text_lines(&body, line_width)
                    .into_iter()
                    .enumerate()
                    .map(|(idx, text)| TranscriptRow::Tool {
                        text,
                        first: idx == 0,
                        is_error: label == "error",
                    }),
            );
        }
        MessageRole::Tool => {}
        // `System`, `Unknown`, and any role added to the protocol later.
        _ => {
            let label = msg.label.as_deref().unwrap_or("System");
            let body = format!("• [{label}] {}", msg.content);
            rows.extend(
                wrap_text_lines(&body, line_width)
                    .into_iter()
                    .map(|text| TranscriptRow::System { text }),
            );
        }
    }
}

/// What the wrapped rows depend on besides the messages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct WrapSettings {
    agent_name: String,
    show_tools: bool,
    width: usize,
}

/// The wrapped rows of the messages on screen.
#[derive(Debug, Clone, Default)]
struct Window {
    /// Which messages they are.
    messages: Range<usize>,
    /// Index of the first row in the transcript.
    first_row: usize,
    rows: Vec<TranscriptRow>,
}

/// The rows of the transcript on screen.
///
/// Wrapped rows take more memory than the text they show, so only those of the messages on screen
/// are kept ([`Self::show`]). For the others, [`Self::line_count`] keeps where their rows end, and
/// wraps a message again only when it, the tool toggle or the width changes, not on every frame.
#[derive(Debug, Clone, Default)]
pub struct TranscriptCache {
    settings: WrapSettings,
    /// The messages counted, shared with the conversation.
    messages: Vec<Arc<ConversationMessage>>,
    /// For each of `messages`, the number of rows up to its end.
    ends: Vec<usize>,
    window: Window,
    /// How many messages were wrapped.
    #[cfg(test)]
    wrapped: usize,
}

impl TranscriptCache {
    /// Number of lines the transcript view shows for this state: the rows, then the status line.
    pub fn line_count(
        &mut self,
        session: &SessionSnapshot,
        conversation: Option<&Conversation>,
        error: Option<&str>,
        show_tools: bool,
        width: usize,
    ) -> usize {
        match (error, conversation) {
            (None, Some(conversation)) => {
                self.count(
                    conversation,
                    WrapSettings {
                        agent_name: session.agent_display_name.clone(),
                        show_tools,
                        width,
                    },
                );
                self.row_count() + 1
            }
            _ => 1,
        }
    }

    /// Brings the row counts up to date, wrapping only the messages that are not counted yet.
    fn count(&mut self, conversation: &Conversation, settings: WrapSettings) {
        if self.settings != settings {
            *self = Self {
                settings,
                #[cfg(test)]
                wrapped: self.wrapped,
                ..Self::default()
            };
        }
        let mut unchanged = 0;
        for (counted, message) in self.messages.iter_mut().zip(&conversation.messages) {
            if !Arc::ptr_eq(counted, message) {
                if counted != message {
                    break;
                }
                // The same text, loaded again: let go of the previous copy.
                *counted = Arc::clone(message);
            }
            unchanged += 1;
        }
        self.messages.truncate(unchanged);
        self.ends.truncate(unchanged);
        if self.window.messages.end > unchanged {
            self.window = Window::default();
        }
        for message in &conversation.messages[unchanged..] {
            let rows = self.wrap(message).len();
            self.ends.push(self.ends.last().unwrap_or(&0) + rows);
            self.messages.push(Arc::clone(message));
        }
    }

    fn wrap(&mut self, message: &ConversationMessage) -> Vec<TranscriptRow> {
        let WrapSettings {
            agent_name,
            show_tools,
            width,
        } = &self.settings;
        let mut rows = Vec::new();
        push_message(&mut rows, message, agent_name, *show_tools, *width);
        #[cfg(test)]
        {
            self.wrapped += 1;
        }
        rows
    }

    /// Number of rows of the conversation last counted. An empty one has a placeholder.
    fn row_count(&self) -> usize {
        self.ends.last().copied().unwrap_or(1)
    }

    /// Wraps the messages that have one of the `height` rows from `scroll` on, unless they are
    /// already. Follows [`Self::line_count`], in the layout step.
    pub fn show(&mut self, scroll: usize, height: usize) {
        let first = self.ends.partition_point(|end| *end <= scroll);
        let bottom = scroll.saturating_add(height);
        let last = self.ends.partition_point(|end| *end < bottom);
        let messages = first..(last + 1).min(self.ends.len()).max(first);
        if self.window.messages == messages {
            return;
        }
        let first_row = first.checked_sub(1).map_or(0, |before| self.ends[before]);
        let shown = self.messages[messages.clone()].to_vec();
        self.window = Window {
            messages,
            first_row,
            rows: shown
                .iter()
                .flat_map(|message| self.wrap(message))
                .collect(),
        };
    }

    /// The row at `index`, if [`Self::show`] prepared it.
    fn row(&self, index: usize) -> Option<&TranscriptRow> {
        if self.messages.is_empty() {
            return (index == 0).then_some(&TranscriptRow::NoMessages);
        }
        let index = index.checked_sub(self.window.first_row)?;
        self.window.rows.get(index)
    }
}

/// What the transcript view shows.
#[derive(Debug, Clone, Copy)]
pub enum Transcript<'a> {
    /// The conversation failed to load.
    Failed(&'a str),
    /// No conversation yet.
    Loading,
    /// Wrapped rows, followed by a live status line.
    Rows(&'a TranscriptCache),
}

impl<'a> Transcript<'a> {
    /// The transcript of the detail view (rows must have been refreshed by the layout step).
    pub fn of(detail: &'a DetailState) -> Self {
        match (&detail.error, &detail.conversation) {
            (Some(err), _) => Transcript::Failed(err),
            (None, None) => Transcript::Loading,
            (None, Some(_)) => Transcript::Rows(&detail.transcript),
        }
    }

    /// Number of lines, status line included.
    pub fn len(&self) -> usize {
        match self {
            Transcript::Rows(rows) => rows.row_count() + 1,
            _ => 1,
        }
    }
}

/// Scrollable conversation transcript.
#[derive(Debug, Clone, Copy)]
pub struct ConversationView<'a> {
    /// Content.
    pub transcript: Transcript<'a>,
    /// Session (for the agent name and live status line).
    pub session: &'a SessionSnapshot,
    /// First line shown.
    pub scroll: usize,
    /// Spinner animation frame.
    pub spinner_frame: usize,
    /// Time zone of message timestamps.
    pub clock: ClockZone,
    /// Colours.
    pub theme: &'a Theme,
}

impl ConversationView<'_> {
    fn speaker_color(&self, speaker: Speaker) -> Color {
        match speaker {
            Speaker::User => self.theme.accent,
            Speaker::Assistant => self.theme.assistant,
            Speaker::Peer => self.theme.peer,
        }
    }

    fn row_line(&self, row: &TranscriptRow) -> Line<'static> {
        let t = self.theme;
        match row {
            TranscriptRow::Heading {
                speaker,
                title,
                timestamp_ms,
            } => Line::from(vec![
                Span::styled(format!("┌─ {title}"), t.bold(self.speaker_color(*speaker))),
                Span::styled(
                    timestamp_ms
                        .map(|ms| format!(" ({})", self.clock.format_ms(ms)))
                        .unwrap_or_default(),
                    t.muted(),
                ),
            ]),
            TranscriptRow::Body { speaker, text } => {
                let text_color = match speaker {
                    Speaker::Assistant => t.text_dim,
                    Speaker::User | Speaker::Peer => t.text,
                };
                Line::from(vec![
                    Span::styled("│ ", t.fg(self.speaker_color(*speaker))),
                    Span::styled(text.clone(), t.fg(text_color)),
                ])
            }
            TranscriptRow::Tool {
                text,
                first,
                is_error,
            } => {
                let color = match (is_error, first) {
                    (true, _) => t.danger,
                    (false, true) => t.warning,
                    (false, false) => t.text_muted,
                };
                Line::from(vec![
                    Span::raw(if *first { "  " } else { "    " }),
                    Span::styled(text.clone(), t.fg(color)),
                ])
            }
            TranscriptRow::System { text } => Line::from(vec![
                Span::raw("  "),
                Span::styled(text.clone(), t.fg(t.system)),
            ]),
            TranscriptRow::Blank => Line::from(""),
            TranscriptRow::NoMessages => Line::from(Span::styled(
                "No conversation messages recorded yet for this session.",
                t.dim(),
            )),
        }
    }

    /// The live status line closing the transcript.
    fn status_line(&self) -> Line<'static> {
        let t = self.theme;
        let s = self.session;
        let name = &s.agent_display_name;
        let kind = StatusKind::of(s.status);
        let style = t.status_kind(kind);
        let (text, bold) = match kind {
            StatusKind::Working => (
                format!(
                    "{} {name} is currently working…",
                    spinner(self.spinner_frame)
                ),
                true,
            ),
            StatusKind::WaitingForInput => {
                match (s.status_detail.as_deref(), s.pending_question.as_deref()) {
                    (None, Some(question)) => (
                        format!(
                            "{} {name} asked a question and is waiting for your answer: {question}",
                            style.icon
                        ),
                        true,
                    ),
                    (Some(d), Some(question)) => (
                        format!(
                            "{} {name} is waiting for your input ({d}): {question}",
                            style.icon
                        ),
                        true,
                    ),
                    (detail, None) => {
                        let detail = detail.map(|d| format!(" ({d})")).unwrap_or_default();
                        (
                            format!("{} {name} is waiting for your input{detail}", style.icon),
                            true,
                        )
                    }
                }
            }
            StatusKind::Idle => (
                format!(
                    "{} {name} is idle and ready for your next prompt",
                    style.icon
                ),
                false,
            ),
            StatusKind::Close => (format!("{} Session is closed", style.icon), false),
            StatusKind::Unknown => (
                format!("{} {name} status: {}", style.icon, s.status.as_str()),
                false,
            ),
        };
        let text_style = if bold {
            t.bold(style.color)
        } else {
            t.fg(style.color)
        };
        Line::from(Span::styled(text, text_style))
    }

    fn line_at(&self, index: usize) -> Line<'static> {
        let t = self.theme;
        match self.transcript {
            Transcript::Failed(err) => Line::from(Span::styled(
                format!("Failed to load conversation: {err}"),
                t.fg(t.error),
            )),
            Transcript::Loading => Line::from(Span::styled("Loading conversation…", t.dim())),
            Transcript::Rows(rows) => match rows.row(index) {
                Some(row) => self.row_line(row),
                None => self.status_line(),
            },
        }
    }
}

impl Widget for ConversationView<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let total = self.transcript.len();
        let end = self
            .scroll
            .saturating_add(usize::from(area.height))
            .min(total);
        let lines: Vec<Line<'static>> = (self.scroll..end).map(|i| self.line_at(i)).collect();
        Paragraph::new(Text::from(lines)).render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{
        FIXED_NOW_MS, WAITING_ID, buffer_text, conversation, message, render_widget,
        sample_sessions,
    };
    use proptest::collection::vec;
    use proptest::prelude::*;
    use proptest::sample::Index;
    use rstest::rstest;

    fn every_role() -> Conversation {
        conversation(
            WAITING_ID,
            vec![
                ConversationMessage {
                    timestamp_ms: Some(FIXED_NOW_MS),
                    ..message(MessageRole::User, "Hello")
                },
                message(MessageRole::Assistant, "Hi"),
                ConversationMessage {
                    label: Some("error".into()),
                    ..message(MessageRole::Tool, "failed")
                },
                ConversationMessage {
                    label: Some("Write".into()),
                    ..message(MessageRole::Tool, "minesweeper.py")
                },
                ConversationMessage {
                    label: Some("from worker".into()),
                    ..message(MessageRole::Peer, "Ping")
                },
                message(MessageRole::System, "Compacted"),
            ],
        )
    }

    fn render(
        transcript: Transcript<'_>,
        session: &SessionSnapshot,
        scroll: usize,
        h: u16,
    ) -> String {
        let theme = Theme::default();
        let view = ConversationView {
            transcript,
            session,
            scroll,
            spinner_frame: 0,
            clock: ClockZone::Utc,
            theme: &theme,
        };
        buffer_text(&render_widget(view, 60, h))
    }

    /// The transcript as the layout step prepares it, with `height` rows from `scroll` on.
    fn shown(
        conversation: &Conversation,
        show_tools: bool,
        width: usize,
        (scroll, height): (usize, usize),
    ) -> TranscriptCache {
        let mut cache = TranscriptCache::default();
        let session = &sample_sessions()[0];
        cache.line_count(session, Some(conversation), None, show_tools, width);
        cache.show(scroll, height);
        cache
    }

    #[test]
    fn renders_every_role_and_the_live_status() {
        let session = &sample_sessions()[0];
        let rows = shown(&every_role(), true, 60, (0, 16));
        insta::assert_snapshot!(render(Transcript::Rows(&rows), session, 0, 16));
    }

    #[test]
    fn hiding_tools_drops_tool_rows() {
        let rows = shown(&every_role(), false, 60, (0, 100)).window.rows;
        assert!(!rows.iter().any(|r| matches!(r, TranscriptRow::Tool { .. })));
        assert!(
            rows.iter()
                .any(|r| matches!(r, TranscriptRow::System { .. }))
        );
    }

    #[test]
    fn empty_conversation_shows_placeholder() {
        let session = &sample_sessions()[2];
        let rows = shown(&conversation(WAITING_ID, Vec::new()), true, 60, (0, 3));
        insta::assert_snapshot!(render(Transcript::Rows(&rows), session, 0, 3));
    }

    #[rstest]
    #[case::failed(Transcript::Failed("disk error"))]
    #[case::loading(Transcript::Loading)]
    fn placeholder_states(#[case] transcript: Transcript<'static>) {
        let session = &sample_sessions()[0];
        insta::assert_snapshot!(
            format!(
                "conversation_{}",
                if matches!(transcript, Transcript::Loading) {
                    "loading"
                } else {
                    "failed"
                }
            ),
            render(transcript, session, 0, 2)
        );
    }

    #[rstest]
    #[case::working(1)]
    #[case::waiting(0)]
    #[case::idle(2)]
    #[case::closed(3)]
    fn status_line_per_status(#[case] index: usize) {
        let session = &sample_sessions()[index];
        let hidden = conversation(WAITING_ID, vec![message(MessageRole::Tool, "ls")]);
        let rows = shown(&hidden, false, 60, (0, 1));
        let out = render(Transcript::Rows(&rows), session, 0, 1);
        insta::assert_snapshot!(format!("conversation_status_{:?}", session.status), out);
    }

    #[test]
    fn scroll_skips_leading_rows() {
        let session = &sample_sessions()[0];
        let msgs = (0..25)
            .map(|i| message(MessageRole::User, &format!("Message {i}")))
            .collect();
        let rows = shown(&conversation(WAITING_ID, msgs), true, 60, (3, 3));
        let out = render(Transcript::Rows(&rows), session, 3, 3);
        assert_eq!(out, "┌─ You\n│ Message 1\n\n");
    }

    #[test]
    fn long_messages_wrap_inside_the_block() {
        let long = "word ".repeat(30);
        let long = conversation(WAITING_ID, vec![message(MessageRole::User, &long)]);
        let rows = shown(&long, true, 40, (0, 100)).window.rows;
        let bodies = rows
            .iter()
            .filter(|r| matches!(r, TranscriptRow::Body { .. }))
            .count();
        assert!(bodies > 1);
    }

    #[test]
    fn only_new_messages_are_wrapped_unless_the_view_changes() {
        let session = &sample_sessions()[0];
        let mut conv = every_role();
        let messages = conv.messages.len();
        let mut cache = TranscriptCache::default();
        let first = cache.line_count(session, Some(&conv), None, true, 60);
        cache.line_count(session, Some(&conv), None, true, 60);
        assert_eq!(cache.wrapped, messages);

        conv.messages
            .push(message(MessageRole::Assistant, "more").into());
        let grown = cache.line_count(session, Some(&conv), None, true, 60);
        assert_eq!(grown, first + 3);
        assert_eq!(cache.wrapped, messages + 1);

        for (show_tools, width) in [(true, 40), (false, 40)] {
            cache.wrapped = 0;
            cache.line_count(session, Some(&conv), None, show_tools, width);
            assert_eq!(cache.wrapped, messages + 1);
        }
    }

    /// Two assistant texts of the same message are merged: the last entry changes in place.
    #[test]
    fn a_message_that_changed_is_shown_again() {
        let session = &sample_sessions()[0];
        let mut conv = every_role();
        let mut cache = shown(&conv, true, 60, (0, 100));
        let last = conv.messages.len() - 1;
        conv.messages[last] = message(MessageRole::System, "Compacted twice").into();

        cache.line_count(session, Some(&conv), None, true, 60);
        cache.show(0, 100);

        assert!(cache.window.rows.contains(&TranscriptRow::System {
            text: "• [System] Compacted twice".into()
        }));
    }

    #[test]
    fn the_messages_on_screen_are_wrapped_once() {
        let msgs = (0..100).map(|i| message(MessageRole::User, &format!("Message {i}")));
        let conv = conversation(WAITING_ID, msgs.collect());
        let mut cache = shown(&conv, true, 60, (150, 6));
        let counted = conv.messages.len();
        assert_eq!(cache.wrapped, counted + 2);
        assert_eq!(cache.window.rows.len(), 6);

        cache.show(150, 6);
        assert_eq!(cache.wrapped, counted + 2);
    }

    /// A plugin sends its transcript anew at every load.
    #[test]
    fn the_messages_of_the_previous_load_are_let_go() {
        let session = &sample_sessions()[0];
        let previous = every_role();
        let mut cache = shown(&previous, true, 60, (0, 10));
        let wrapped = cache.wrapped;

        cache.line_count(session, Some(&every_role()), None, true, 60);

        assert_eq!(cache.wrapped, wrapped);
        for message in &previous.messages {
            assert_eq!(Arc::strong_count(message), 1);
        }
    }

    fn arb_message() -> impl Strategy<Value = ConversationMessage> {
        let role = prop_oneof![
            Just(MessageRole::User),
            Just(MessageRole::Assistant),
            Just(MessageRole::Tool),
            Just(MessageRole::System),
        ];
        (role, "[a-c \n]{0,60}").prop_map(|(role, content)| message(role, &content))
    }

    proptest! {
        /// Wherever the view is scrolled, it shows the same rows as if all of them were wrapped.
        #[test]
        fn the_rows_on_screen_are_those_of_the_whole_transcript(
            before in vec(arb_message(), 0..8),
            after in vec(arb_message(), 1..8),
            kept in any::<Index>(),
            show_tools in any::<bool>(),
            scrolls in vec((0usize..60, 0usize..20), 1..4),
        ) {
            let session = &sample_sessions()[0];
            let mut cache = TranscriptCache::default();
            let before = conversation(WAITING_ID, before);
            cache.line_count(session, Some(&before), None, show_tools, 24);
            cache.show(scrolls[0].0, scrolls[0].1);

            // The next load keeps some of the messages, and the others are new.
            let mut now = before.clone();
            now.messages.truncate(kept.index(before.messages.len() + 1));
            now.messages.extend(after.into_iter().map(Arc::new));
            let lines = cache.line_count(session, Some(&now), None, show_tools, 24);

            let mut all = Vec::new();
            for message in &now.messages {
                push_message(&mut all, message, &session.agent_display_name, show_tools, 24);
            }
            prop_assert_eq!(lines, all.len() + 1);
            for (scroll, height) in scrolls {
                cache.show(scroll, height);
                for index in scroll..scroll + height {
                    prop_assert_eq!(cache.row(index), all.get(index), "row {}", index);
                }
            }
        }
    }

    #[test]
    fn error_and_loading_count_one_line() {
        let session = &sample_sessions()[0];
        let mut cache = TranscriptCache::default();
        assert_eq!(cache.line_count(session, None, None, true, 60), 1);
        assert_eq!(
            cache.line_count(session, Some(&every_role()), Some("x"), true, 60),
            1
        );
        assert_eq!(cache.wrapped, 0);
    }
}
