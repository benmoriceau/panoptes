//! The conversation shown in a session's detail view, folded from its transcript.

use super::line::{Block, Content, EventKind, RawMessage, ToolUse, TranscriptLine, text_of};
use super::peers::{BodyHash, CrossSessionMessage};
use panoptes_dash_core::provider_support::jsonl::LineSink;
use panoptes_dash_core::provider_support::text::{
    extract_xml_tag, normalize_whitespace, truncate_chars,
};
use panoptes_dash_protocol::{ConversationMessage, MessageRole};
use serde_json::Value;
use std::collections::HashSet;

/// Maximum characters of a tool error shown in the conversation.
const TOOL_ERROR_CHARS: usize = 160;

/// Maximum characters of a tool-call summary.
const TOOL_SUMMARY_CHARS: usize = 140;

/// Tool input fields that best describe a call, in order of preference.
const TOOL_SUMMARY_KEYS: &[&str] = &[
    "command",
    "file_path",
    "path",
    "pattern",
    "query",
    "url",
    "description",
];

/// Conversation messages rebuilt from a transcript.
#[derive(Debug, Default)]
pub(super) struct ConversationState {
    /// Id of the assistant message the last assistant text belongs to; consecutive text
    /// blocks of the same message are merged into one entry.
    last_assistant_msg_id: Option<String>,
    /// Bodies of peer deliveries already shown (they can appear twice in a transcript).
    seen_peer_messages: HashSet<BodyHash>,
    pub messages: Vec<ConversationMessage>,
}

impl LineSink for ConversationState {
    type Line = TranscriptLine;

    /// Only lines that can produce a message are parsed; this skips large tool-output and
    /// snapshot lines cheaply. The check is a superset of what [`Self::apply`] uses.
    fn wants(raw: &str) -> bool {
        !raw.is_empty()
            && (raw.contains("\"user\"")
                || raw.contains("\"assistant\"")
                || raw.contains("\"system\"")
                || raw.contains("\"queue-operation\""))
    }

    fn parse(raw: &str) -> Option<Self::Line> {
        TranscriptLine::parse(raw)
    }

    fn apply(&mut self, line: TranscriptLine) {
        // Subagent (sidechain) traffic is not part of the main conversation.
        if line.is_sidechain() {
            return;
        }
        let ts_ms = line.timestamp_ms();
        match line.kind() {
            EventKind::QueueOperation => self.push_peer_delivery(line.content.as_ref(), ts_ms),
            // Meta lines are hidden, except a peer delivery injected as a meta user line.
            EventKind::User if line.is_meta() => {
                let content = line.message.as_ref().and_then(|m| m.content.as_ref());
                self.push_peer_delivery(content, ts_ms);
            }
            _ if line.is_meta() => {}
            EventKind::User => self.apply_user(line.message.as_ref(), ts_ms),
            EventKind::Assistant => self.apply_assistant(line.message.as_ref(), ts_ms),
            EventKind::LocalCommand => {
                if let Some(raw) = text_of(line.content.as_ref()) {
                    self.messages.extend(local_command_messages(&raw, ts_ms));
                }
            }
            EventKind::CompactBoundary => {
                self.last_assistant_msg_id = None;
                self.push(
                    MessageRole::System,
                    "Conversation compacted".into(),
                    ts_ms,
                    None,
                );
            }
            _ => {}
        }
    }
}

impl ConversationState {
    fn push(
        &mut self,
        role: MessageRole,
        content: String,
        ts_ms: Option<u64>,
        label: Option<String>,
    ) {
        self.messages.push(ConversationMessage {
            role,
            content,
            timestamp_ms: ts_ms,
            label,
        });
    }

    fn push_peer_delivery(&mut self, content: Option<&Value>, ts_ms: Option<u64>) {
        if let Some(raw) = text_of(content) {
            self.try_push_peer_delivery(&raw, ts_ms);
        }
    }

    /// Shows the cross-session message in `raw`, once per body. Returns whether `raw` was a
    /// peer delivery (even an already shown one), so it is not also shown as user text.
    fn try_push_peer_delivery(&mut self, raw: &str, ts_ms: Option<u64>) -> bool {
        let Some(message) = CrossSessionMessage::parse(raw) else {
            return false;
        };
        if self.seen_peer_messages.insert(BodyHash::of(&message.body)) {
            let label = format!("from {}", message.sender_label());
            self.push(MessageRole::Peer, message.body, ts_ms, Some(label));
        }
        true
    }

    fn apply_user(&mut self, message: Option<&RawMessage>, ts_ms: Option<u64>) {
        // Any user line ends the assistant message being merged.
        self.last_assistant_msg_id = None;
        let Some(message) = message else {
            return;
        };
        if message.is_from_assistant() {
            return;
        }
        match message.content.as_ref().map(Content::of) {
            Some(Content::Text(raw)) => {
                if !self.try_push_peer_delivery(raw, ts_ms) {
                    self.push_user_text(raw, ts_ms);
                }
            }
            Some(content @ Content::Blocks(_)) => self.apply_user_blocks(content, ts_ms),
            Some(Content::Other) | None => {}
        }
    }

    /// Shows tool errors, then the visible text blocks joined as one user message. Successful
    /// tool results are omitted: they are often huge and the tool call is already shown.
    fn apply_user_blocks(&mut self, content: Content<'_>, ts_ms: Option<u64>) {
        let mut text_parts = Vec::new();
        for block in content.blocks() {
            match block {
                Block::Text(text) => {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() && !is_hidden_user_text(trimmed) {
                        text_parts.push(trimmed);
                    }
                }
                Block::ToolResult(result) if result.is_error => {
                    let Some(error) = text_of(result.content) else {
                        continue;
                    };
                    let summary = truncate_chars(&normalize_whitespace(&error), TOOL_ERROR_CHARS);
                    if !summary.is_empty() {
                        self.push(MessageRole::Tool, summary, ts_ms, Some("error".into()));
                    }
                }
                _ => {}
            }
        }
        if !text_parts.is_empty() {
            self.push_user_text(&text_parts.join("\n\n"), ts_ms);
        }
    }

    /// Shows user text, or the slash command and its output when the text is command markup.
    fn push_user_text(&mut self, raw: &str, ts_ms: Option<u64>) {
        let trimmed = raw.trim();
        if trimmed.is_empty() || is_hidden_user_text(trimmed) {
            return;
        }
        if is_local_command_markup(trimmed) {
            self.messages.extend(local_command_messages(trimmed, ts_ms));
        } else {
            self.push(MessageRole::User, trimmed.to_string(), ts_ms, None);
        }
    }

    fn apply_assistant(&mut self, message: Option<&RawMessage>, ts_ms: Option<u64>) {
        let Some(message) = message else {
            return;
        };
        let msg_id = message.id.as_deref();
        match message.content.as_ref().map(Content::of) {
            Some(Content::Text(text)) => self.push_assistant_text(text, msg_id, ts_ms),
            Some(content @ Content::Blocks(_)) => {
                for block in content.blocks() {
                    match block {
                        Block::Text(text) => self.push_assistant_text(text, msg_id, ts_ms),
                        Block::ToolUse(tool_use) => self.push_tool_use(&tool_use, ts_ms),
                        Block::ToolResult(_) | Block::Other => {}
                    }
                }
            }
            Some(Content::Other) | None => {}
        }
    }

    /// Appends assistant text, merging it into the previous entry when it continues the same
    /// assistant message.
    fn push_assistant_text(&mut self, raw: &str, msg_id: Option<&str>, ts_ms: Option<u64>) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let same_message = msg_id.is_some() && self.last_assistant_msg_id.as_deref() == msg_id;
        if same_message
            && let Some(last) = self.messages.last_mut()
            && last.role == MessageRole::Assistant
        {
            last.content.push_str("\n\n");
            last.content.push_str(trimmed);
            if ts_ms.is_some() {
                last.timestamp_ms = ts_ms;
            }
            return;
        }
        self.last_assistant_msg_id = msg_id.map(str::to_string);
        self.push(MessageRole::Assistant, trimmed.to_string(), ts_ms, None);
    }

    /// Shows a tool call; `SendMessage` calls are shown as outgoing peer messages.
    fn push_tool_use(&mut self, tool_use: &ToolUse<'_>, ts_ms: Option<u64>) {
        self.last_assistant_msg_id = None;
        let name = tool_use.name.unwrap_or("Tool");
        if name == "SendMessage"
            && let Some(input) = tool_use.input
        {
            let to = tool_use.input_str("to").unwrap_or("peer");
            self.push(
                MessageRole::Peer,
                outgoing_peer_text(input),
                ts_ms,
                Some(format!("to {to}")),
            );
            return;
        }
        let summary = tool_use.input.map(summarize_tool_input).unwrap_or_default();
        self.push(MessageRole::Tool, summary, ts_ms, Some(name.to_string()));
    }
}

/// Injected context the user never typed.
fn is_hidden_user_text(trimmed: &str) -> bool {
    trimmed.starts_with("<system-reminder>") || trimmed.starts_with("<local-command-caveat>")
}

fn is_local_command_markup(text: &str) -> bool {
    text.contains("<command-name>")
        || text.contains("<local-command-stdout>")
        || text.contains("<local-command-stderr>")
}

/// Messages for a local slash command: the command line as typed, then its stdout and
/// stderr when non-empty.
fn local_command_messages(raw: &str, ts_ms: Option<u64>) -> Vec<ConversationMessage> {
    let message = |role, content, label: Option<&str>| ConversationMessage {
        role,
        content,
        timestamp_ms: ts_ms,
        label: label.map(str::to_string),
    };
    let mut messages = Vec::new();
    if let Some(command) = extract_xml_tag(raw, "command-name") {
        let line = match extract_xml_tag(raw, "command-args") {
            Some(args) => format!("{command} {args}"),
            None => command,
        };
        messages.push(message(MessageRole::User, line, None));
    }
    if let Some(stdout) = extract_xml_tag(raw, "local-command-stdout") {
        messages.push(message(MessageRole::System, stdout, None));
    }
    if let Some(stderr) = extract_xml_tag(raw, "local-command-stderr") {
        messages.push(message(MessageRole::System, stderr, Some("stderr")));
    }
    messages
}

/// Text of an outgoing `SendMessage`: summary and body, whichever are present.
fn outgoing_peer_text(input: &Value) -> String {
    let field = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    match (field("summary"), field("message")) {
        (Some(summary), Some(body)) => format!("{summary}\n\n{body}"),
        (Some(summary), None) => summary.to_string(),
        (None, Some(body)) => body.to_string(),
        (None, None) => summarize_tool_input(input),
    }
}

/// One-line description of a tool call: its most descriptive input field, else the whole
/// input as compact JSON, truncated.
pub(super) fn summarize_tool_input(input: &Value) -> String {
    let preferred = TOOL_SUMMARY_KEYS.iter().find_map(|key| {
        let cleaned = normalize_whitespace(input.get(*key)?.as_str()?);
        (!cleaned.is_empty()).then_some(cleaned)
    });
    let summary = preferred.unwrap_or_else(|| normalize_whitespace(&input.to_string()));
    truncate_chars(&summary, TOOL_SUMMARY_CHARS)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{apply_lines, arb_line, fixture_values};
    use super::*;
    use proptest::collection::vec;
    use proptest::prelude::*;
    use rstest::rstest;
    use serde_json::json;

    fn conversation(lines: &[Value]) -> Vec<ConversationMessage> {
        apply_lines::<ConversationState>(lines).messages
    }

    fn summary(message: &ConversationMessage) -> (MessageRole, &str, Option<&str>) {
        (
            message.role,
            message.content.as_str(),
            message.label.as_deref(),
        )
    }

    #[test]
    fn rebuilds_a_typical_session() {
        let messages = conversation(&fixture_values(include_str!(
            "testdata/conversation_basic.jsonl"
        )));
        let shown: Vec<_> = messages.iter().map(summary).collect();
        assert_eq!(
            shown,
            [
                (MessageRole::User, "Create a snake game\nwith colors.", None),
                (MessageRole::User, "/login", None),
                (MessageRole::System, "Login successful", None),
                (MessageRole::Assistant, "Sure, inspecting workspace.", None),
                (MessageRole::Tool, "ls -la", Some("Bash")),
                (MessageRole::Tool, "Permission denied", Some("error")),
            ]
        );
    }

    #[test]
    fn keeps_timestamps() {
        let messages = conversation(&[json!({
            "type": "user", "timestamp": "2026-12-02T12:00:00Z",
            "message": {"role": "user", "content": "hi"}
        })]);
        assert_eq!(messages[0].timestamp_ms, Some(1_796_212_800_000));
    }

    #[test]
    fn covers_every_line_shape_in_order() {
        let messages = conversation(&fixture_values(include_str!(
            "testdata/conversation_branches.jsonl"
        )));
        let shown: Vec<_> = messages.iter().map(summary).collect();
        assert_eq!(
            shown,
            [
                (MessageRole::User, "Real array prompt", None),
                (MessageRole::Assistant, "Part one.\n\nPart two.", None),
                (MessageRole::Peer, "Only summary", Some("to p1")),
                (MessageRole::Peer, "Only body", Some("to p2")),
                (MessageRole::Peer, "{\"to\":\"p3\"}", Some("to p3")),
                (MessageRole::User, "/run --fast", None),
                (MessageRole::System, "warn line", Some("stderr")),
                (MessageRole::System, "Conversation compacted", None),
            ]
        );
    }

    #[rstest]
    #[case::sidechain(json!({"type": "assistant", "isSidechain": true,
        "message": {"id": "sc", "role": "assistant", "content": "sidechain hidden"}}))]
    #[case::assistant_role_in_user_line(json!({"type": "user",
        "message": {"role": "assistant", "content": "ignored wrong role"}}))]
    #[case::system_reminder(json!({"type": "user",
        "message": {"role": "user", "content": "<system-reminder>hidden</system-reminder>"}}))]
    #[case::meta(json!({"type": "user", "isMeta": true,
        "message": {"role": "user", "content": "hidden meta message"}}))]
    #[case::thinking(json!({"type": "assistant",
        "message": {"id": "m", "content": [{"type": "thinking", "thinking": "secret"}]}}))]
    #[case::successful_tool_result(json!({"type": "user", "message": {"role": "user",
        "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "huge listing"}]}}))]
    #[case::other_system(json!({"type": "system", "subtype": "informational", "content": "x"}))]
    #[case::snapshot(json!({"type": "file-history-snapshot", "snapshot": {}}))]
    fn hides_lines_the_user_should_not_see(#[case] line: Value) {
        assert!(conversation(&[line]).is_empty());
    }

    #[test]
    fn assistant_text_of_different_messages_is_not_merged() {
        let messages = conversation(&[
            json!({"type": "assistant", "message": {"id": "a", "content": "one"}}),
            json!({"type": "assistant", "message": {"id": "b", "content": "two"}}),
        ]);
        assert_eq!(messages.len(), 2);
    }

    #[test]
    fn a_user_line_ends_assistant_merging() {
        let messages = conversation(&[
            json!({"type": "assistant", "message": {"id": "a", "content": "one"}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t", "content": "ok"}
            ]}}),
            json!({"type": "assistant", "message": {"id": "a", "content": "two"}}),
        ]);
        assert_eq!(messages.len(), 2);
    }

    #[test]
    fn peer_delivery_is_shown_once_with_its_sender() {
        let delivery = concat!(
            "<cross-session-message from=\"uds:/s.sock\" from-name=\"snake\">",
            "\nhi\n</cross-session-message>"
        );
        let user_message = json!({"role": "user", "content": delivery});
        let messages = conversation(&[
            json!({"type": "queue-operation", "content": delivery}),
            json!({"type": "user", "isMeta": true, "message": user_message}),
            json!({"type": "user", "message": user_message}),
        ]);
        assert_eq!(messages.len(), 1);
        assert_eq!(
            summary(&messages[0]),
            (MessageRole::Peer, "hi", Some("from snake"))
        );
    }

    #[test]
    fn local_command_without_args_or_output() {
        let content =
            "<command-name>/clear</command-name><local-command-stdout> </local-command-stdout>";
        let messages = conversation(&[json!({
            "type": "system", "subtype": "local_command", "content": content
        })]);
        assert_eq!(
            messages.iter().map(summary).collect::<Vec<_>>(),
            [(MessageRole::User, "/clear", None)]
        );
    }

    #[test]
    fn send_message_without_input_is_shown_as_a_tool_call() {
        let messages = conversation(&[json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "SendMessage"}
        ]}})]);
        assert_eq!(
            summary(&messages[0]),
            (MessageRole::Tool, "", Some("SendMessage"))
        );
    }

    #[rstest]
    #[case::command(json!({"command": "cargo   test"}), "cargo test")]
    #[case::file_path(json!({"file_path": "/a/b.rs"}), "/a/b.rs")]
    #[case::url(json!({"url": "https://example.com"}), "https://example.com")]
    #[case::blank_preferred_falls_through(json!({"command": " ", "path": "/p"}), "/p")]
    #[case::compact_json(json!({"custom": 123}), "{\"custom\":123}")]
    fn summarizes_tool_inputs(#[case] input: Value, #[case] expected: &str) {
        assert_eq!(summarize_tool_input(&input), expected);
    }

    #[rstest]
    #[case::user(r#"{"type":"user"}"#, true)]
    #[case::queue(r#"{"type":"queue-operation"}"#, true)]
    #[case::snapshot(r#"{"type":"file-history-snapshot"}"#, false)]
    #[case::empty("", false)]
    fn prefilters_lines_that_cannot_produce_messages(#[case] raw: &str, #[case] expected: bool) {
        assert_eq!(ConversationState::wants(raw), expected);
    }

    proptest! {
        /// Whatever a transcript line contains, folding it in never panics.
        #[test]
        fn applying_arbitrary_lines_never_panics(lines in vec(arb_line(), 0..8)) {
            let mut state = ConversationState::default();
            for raw in lines {
                if let Some(line) = TranscriptLine::parse(&raw) {
                    state.apply(line);
                }
            }
        }
    }
}
