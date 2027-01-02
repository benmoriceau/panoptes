//! The conversation transcript: wrapped rows (cached between frames) and the scrollable view.

use crate::format::{ClockZone, StatusKind};
use crate::text::wrap_text_lines;
use crate::tui::state::DetailState;
use crate::tui::theme::{Theme, spinner};
use panoptes_dash_protocol::{MessageRole, SessionConversation, SessionSnapshot};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};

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

/// Wraps a conversation into rows for a viewport `width` columns wide.
pub fn build_rows(
    conversation: &SessionConversation,
    agent_name: &str,
    show_tools: bool,
    width: usize,
) -> Vec<TranscriptRow> {
    if conversation.messages.is_empty() {
        return vec![TranscriptRow::NoMessages];
    }
    let block_width = width.saturating_sub(4).max(16);
    let line_width = width.saturating_sub(2).max(16);
    let mut rows = Vec::new();
    for msg in &conversation.messages {
        let ts = msg.timestamp_ms;
        match msg.role {
            MessageRole::User => {
                push_block(
                    &mut rows,
                    Speaker::User,
                    "You".into(),
                    ts,
                    &msg.content,
                    block_width,
                );
            }
            MessageRole::Assistant => push_block(
                &mut rows,
                Speaker::Assistant,
                agent_name.to_string(),
                ts,
                &msg.content,
                block_width,
            ),
            MessageRole::Peer => {
                let label = msg.label.as_deref().unwrap_or("peer");
                push_block(
                    &mut rows,
                    Speaker::Peer,
                    format!("⇄ Peer ({label})"),
                    ts,
                    &msg.content,
                    block_width,
                );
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
    rows
}

/// What the cached rows were built from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CacheKey {
    agent_id: String,
    session_id: String,
    message_count: usize,
    last_message_len: usize,
    last_timestamp_ms: Option<u64>,
    agent_name: String,
    show_tools: bool,
    width: usize,
}

impl CacheKey {
    fn new(conv: &SessionConversation, agent_name: &str, show_tools: bool, width: usize) -> Self {
        let last = conv.messages.last();
        Self {
            agent_id: conv.agent_id.clone(),
            session_id: conv.session_id.clone(),
            message_count: conv.messages.len(),
            last_message_len: last.map_or(0, |m| m.content.len()),
            last_timestamp_ms: last.and_then(|m| m.timestamp_ms),
            agent_name: agent_name.to_string(),
            show_tools,
            width,
        }
    }
}

/// Wrapped transcript rows, rebuilt only when the conversation (its length and last
/// message), the tool toggle or the width change — not on every frame.
#[derive(Debug, Clone, Default)]
pub struct TranscriptCache {
    key: Option<CacheKey>,
    rows: Vec<TranscriptRow>,
    builds: usize,
}

impl TranscriptCache {
    /// Rows for `conversation`, rebuilding them only if needed.
    pub fn rows_for(
        &mut self,
        conversation: &SessionConversation,
        agent_name: &str,
        show_tools: bool,
        width: usize,
    ) -> &[TranscriptRow] {
        let key = CacheKey::new(conversation, agent_name, show_tools, width);
        if self.key.as_ref() != Some(&key) {
            self.rows = build_rows(conversation, agent_name, show_tools, width);
            self.key = Some(key);
            self.builds += 1;
        }
        &self.rows
    }

    /// Rows of the last build.
    pub fn rows(&self) -> &[TranscriptRow] {
        &self.rows
    }

    /// How many times rows were (re)built.
    #[cfg(test)]
    pub fn builds(&self) -> usize {
        self.builds
    }

    /// Number of lines the transcript view shows for this state, refreshing the cache.
    pub fn line_count(
        &mut self,
        session: &SessionSnapshot,
        conversation: Option<&SessionConversation>,
        error: Option<&str>,
        show_tools: bool,
        width: usize,
    ) -> usize {
        match (error, conversation) {
            (None, Some(conv)) => {
                self.rows_for(conv, &session.agent_display_name, show_tools, width)
                    .len()
                    + 1
            }
            _ => 1,
        }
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
    Rows(&'a [TranscriptRow]),
}

impl<'a> Transcript<'a> {
    /// The transcript of the detail view (rows must have been refreshed by the layout step).
    pub fn of(detail: &'a DetailState) -> Self {
        match (&detail.error, &detail.conversation) {
            (Some(err), _) => Transcript::Failed(err),
            (None, None) => Transcript::Loading,
            (None, Some(_)) => Transcript::Rows(detail.transcript.rows()),
        }
    }

    /// Number of lines, status line included.
    pub fn len(&self) -> usize {
        match self {
            Transcript::Rows(rows) => rows.len() + 1,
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
        let kind = StatusKind::of_session(s);
        let style = t.status_kind(kind);
        let (text, bold) = match kind {
            StatusKind::Working => (
                format!(
                    "{} {name} is currently working…",
                    spinner(self.spinner_frame)
                ),
                true,
            ),
            StatusKind::WaitingOnCommand => (
                format!("{} {name} is waiting on a command", style.icon),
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
            Transcript::Rows(rows) => match rows.get(index) {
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
    use panoptes_dash_protocol::ConversationMessage;
    use rstest::rstest;

    fn every_role() -> SessionConversation {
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

    #[test]
    fn renders_every_role_and_the_live_status() {
        let session = &sample_sessions()[0];
        let rows = build_rows(&every_role(), "Agent Alpha", true, 60);
        insta::assert_snapshot!(render(Transcript::Rows(&rows), session, 0, 16));
    }

    #[test]
    fn hiding_tools_drops_tool_rows() {
        let rows = build_rows(&every_role(), "Agent Alpha", false, 60);
        assert!(!rows.iter().any(|r| matches!(r, TranscriptRow::Tool { .. })));
        assert!(
            rows.iter()
                .any(|r| matches!(r, TranscriptRow::System { .. }))
        );
    }

    #[test]
    fn empty_conversation_shows_placeholder() {
        let session = &sample_sessions()[2];
        let rows = build_rows(
            &conversation(WAITING_ID, Vec::new()),
            "Agent Alpha",
            true,
            60,
        );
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
        let rows = Vec::new();
        let out = render(Transcript::Rows(&rows), session, 0, 1);
        insta::assert_snapshot!(format!("conversation_status_{:?}", session.status), out);
    }

    #[test]
    fn scroll_skips_leading_rows() {
        let session = &sample_sessions()[0];
        let msgs = (0..25)
            .map(|i| message(MessageRole::User, &format!("Message {i}")))
            .collect();
        let rows = build_rows(&conversation(WAITING_ID, msgs), "Agent Alpha", true, 60);
        let out = render(Transcript::Rows(&rows), session, 3, 3);
        assert_eq!(out, "┌─ You\n│ Message 1\n\n");
    }

    #[test]
    fn long_messages_wrap_inside_the_block() {
        let long = "word ".repeat(30);
        let rows = build_rows(
            &conversation(WAITING_ID, vec![message(MessageRole::User, &long)]),
            "Agent Alpha",
            true,
            40,
        );
        let bodies = rows
            .iter()
            .filter(|r| matches!(r, TranscriptRow::Body { .. }))
            .count();
        assert!(bodies > 1);
    }

    #[test]
    fn cache_rebuilds_only_when_conversation_or_width_changes() {
        let session = &sample_sessions()[0];
        let mut conv = every_role();
        let mut cache = TranscriptCache::default();
        let first = cache.line_count(session, Some(&conv), None, true, 60);
        cache.line_count(session, Some(&conv), None, true, 60);
        assert_eq!(cache.builds(), 1);
        cache.line_count(session, Some(&conv), None, true, 40);
        assert_eq!(cache.builds(), 2);
        conv.messages.push(message(MessageRole::Assistant, "more"));
        let grown = cache.line_count(session, Some(&conv), None, true, 40);
        assert_eq!(cache.builds(), 3);
        assert!(grown > first);
        cache.line_count(session, Some(&conv), None, false, 40);
        assert_eq!(cache.builds(), 4);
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
        assert_eq!(cache.builds(), 0);
    }

    #[test]
    fn waiting_on_command_status_line_uses_command_icon_and_text() {
        let mut session = sample_sessions()[1].clone();
        session.status = panoptes_dash_protocol::SessionStatus::Working;
        session.waiting_kind = Some(panoptes_dash_protocol::WaitingKind::Command);
        session.status_detail = Some("shell command".into());
        let rows: Vec<TranscriptRow> = Vec::new();
        let out = render(Transcript::Rows(&rows), &session, 0, 1);
        assert_eq!(out, "◷ Agent Alpha is waiting on a command\n");
    }
}
