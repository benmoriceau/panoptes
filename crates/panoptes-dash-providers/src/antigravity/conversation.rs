//! Reconstructing chronological [`ConversationMessage`] lists from Antigravity
//! `transcript.jsonl` files.

use super::transcript::{
    StepEntries, ToolCallEntry, TranscriptStep, arg_str, extract_user_request, unquote_arg_value,
};
use panoptes_dash_core::provider_support::jsonl::LineSink;
use panoptes_dash_core::provider_support::text::{normalize_whitespace, truncate_chars};
use panoptes_dash_protocol::peer::{
    parse_panoptes_send_command, parse_peer_message, short_endpoint_label,
};
use panoptes_dash_protocol::{ConversationMessage, MessageRole};
use std::sync::Arc;

const TOOL_SUMMARY_CHARS: usize = 140;
const ERROR_SUMMARY_CHARS: usize = 160;

const TOOL_SUMMARY_KEYS: &[&str] = &[
    "CommandLine",
    "Path",
    "query",
    "Prompt",
    "focus",
    "Description",
    "Recipient",
    "TypeName",
    "Action",
    "Url",
    "TargetFile",
];

/// Conversation messages folded incrementally from an Antigravity `transcript.jsonl`.
#[derive(Debug, Default)]
pub(super) struct ConversationState {
    /// Shared with whoever shows the conversation.
    steps: StepEntries<Arc<ConversationMessage>>,
}

impl LineSink for ConversationState {
    type Line = TranscriptStep;

    fn parse(raw: &str) -> Option<Self::Line> {
        TranscriptStep::parse(raw)
    }

    fn apply(&mut self, step: TranscriptStep) {
        self.apply_step(step);
    }
}

impl ConversationState {
    /// Every message, in transcript order, with each rewritten step shown once.
    pub fn messages(&self) -> Vec<Arc<ConversationMessage>> {
        self.steps.to_vec()
    }

    pub fn apply_step(&mut self, step: TranscriptStep) {
        let mut messages = StepMessages::default();
        messages.collect(&step);
        self.steps.set(step.step_index, messages.0);
    }
}

/// The messages one transcript step contributes.
#[derive(Default)]
struct StepMessages(Vec<Arc<ConversationMessage>>);

impl StepMessages {
    fn push(
        &mut self,
        role: MessageRole,
        content: String,
        timestamp_ms: Option<u64>,
        label: Option<String>,
    ) {
        self.0.push(Arc::new(ConversationMessage {
            role,
            content,
            timestamp_ms,
            label,
        }));
    }

    fn collect(&mut self, step: &TranscriptStep) {
        let ts_ms = step.timestamp_ms();
        match step.step_type_str() {
            "USER_INPUT" => {
                if let Some(raw) = step.content.as_deref() {
                    let clean = extract_user_request(raw);
                    if !clean.is_empty() {
                        if let Some(envelope) = parse_peer_message(&clean) {
                            let label =
                                format!("from {}", short_endpoint_label(&envelope.from.session_id));
                            self.push(MessageRole::Peer, envelope.body, ts_ms, Some(label));
                        } else {
                            self.push(MessageRole::User, clean, ts_ms, None);
                        }
                    }
                }
            }
            "PLANNER_RESPONSE" => {
                if let Some(text) = step
                    .content
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.push(MessageRole::Assistant, text.to_string(), ts_ms, None);
                }
                for tc in &step.tool_calls {
                    self.push_tool_call(tc, ts_ms);
                }
            }
            "CHECKPOINT" => {
                self.push(
                    MessageRole::System,
                    "Conversation compacted".to_string(),
                    ts_ms,
                    None,
                );
            }
            "ERROR_MESSAGE" => {
                let text = step
                    .error
                    .as_deref()
                    .or(step.content.as_deref())
                    .map(normalize_whitespace)
                    .filter(|s| !s.is_empty())
                    .map(|s| truncate_chars(&s, ERROR_SUMMARY_CHARS));
                if let Some(msg) = text {
                    self.push(MessageRole::System, msg, ts_ms, Some("error".to_string()));
                }
            }
            _ => {
                let is_error = step.status_str() == "ERROR"
                    || step.error.as_deref().is_some_and(|e| !e.trim().is_empty());
                if is_error {
                    let err_text = step
                        .error
                        .as_deref()
                        .or(step.content.as_deref())
                        .map(normalize_whitespace)
                        .filter(|s| !s.is_empty())
                        .map(|s| truncate_chars(&s, ERROR_SUMMARY_CHARS))
                        .unwrap_or_else(|| "tool step failed".to_string());
                    self.push(
                        MessageRole::Tool,
                        err_text,
                        ts_ms,
                        Some("error".to_string()),
                    );
                }
            }
        }
    }

    fn push_tool_call(&mut self, tc: &ToolCallEntry, ts_ms: Option<u64>) {
        if tc.name == "run_command"
            && let Some(command) = arg_str(&tc.args, "CommandLine")
            && let Some(call) = parse_panoptes_send_command(&command)
        {
            let short = short_endpoint_label(&call.target);
            let content = truncate_chars(&normalize_whitespace(&call.message), TOOL_SUMMARY_CHARS);
            self.push(
                MessageRole::Peer,
                content,
                ts_ms,
                Some(format!("to {short}")),
            );
            return;
        }

        let summary = summarize_tool_args(tc);
        let label = (!tc.name.is_empty()).then(|| tc.name.clone());
        self.push(MessageRole::Tool, summary, ts_ms, label);
    }
}

fn summarize_tool_args(tc: &ToolCallEntry) -> String {
    for key in TOOL_SUMMARY_KEYS {
        if let Some(val) = arg_str(&tc.args, key) {
            return truncate_chars(&normalize_whitespace(&val), TOOL_SUMMARY_CHARS);
        }
    }
    if let Some(obj) = tc.args.as_object() {
        for val in obj.values() {
            if let Some(s) = unquote_arg_value(val) {
                let clean = normalize_whitespace(&s);
                if !clean.is_empty() {
                    return truncate_chars(&clean, TOOL_SUMMARY_CHARS);
                }
            }
        }
    }
    tc.name.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn folds_steps_into_chronological_conversation_messages() {
        let mut conv = ConversationState::default();
        for raw in [
            json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "created_at": "2026-12-10T06:26:21Z",
                "content": "<USER_REQUEST>\nRun tests\n</USER_REQUEST>\n<ADDITIONAL_METADATA>ignored</ADDITIONAL_METADATA>"
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-12-10T06:26:22Z",
                "content": "Checking files.",
                "tool_calls": [
                    { "name": "read_file", "args": { "Path": "\"/repo/lib.rs\"" } },
                    { "name": "run_command", "args": { "CommandLine": "\"panoptes send --from s1 conv-12345678-abcd \\\"Please check CI\\\"\"" } },
                    { "name": "send_message", "args": { "Recipient": "\"native-peer\"", "Message": "\"Ignored as peer\"" } }
                ]
            }),
            json!({
                "step_index": 2,
                "type": "USER_INPUT",
                "created_at": "2026-12-10T06:26:22Z",
                "content": "<USER_REQUEST>[Panoptes Peer from claude-code/coord-112233] Ack</USER_REQUEST>"
            }),
            json!({
                "step_index": 3,
                "type": "RUN_COMMAND",
                "status": "ERROR",
                "created_at": "2026-12-10T06:26:23Z",
                "content": "cargo test failed"
            }),
            json!({
                "step_index": 4,
                "type": "CHECKPOINT",
                "created_at": "2026-12-10T06:26:24Z"
            }),
        ] {
            let step = ConversationState::parse(&raw.to_string()).unwrap();
            conv.apply(step);
        }

        let messages = conv.messages();
        assert_eq!(messages.len(), 8);
        assert_eq!(messages[0].role, MessageRole::User);
        assert_eq!(messages[0].content, "Run tests");
        assert_eq!(messages[1].role, MessageRole::Assistant);
        assert_eq!(messages[1].content, "Checking files.");
        assert_eq!(messages[2].role, MessageRole::Tool);
        assert_eq!(messages[2].label.as_deref(), Some("read_file"));
        assert_eq!(messages[2].content, "/repo/lib.rs");
        assert_eq!(messages[3].role, MessageRole::Peer);
        assert_eq!(messages[3].label.as_deref(), Some("to conv-123"));
        assert_eq!(messages[3].content, "Please check CI");
        // Native Antigravity send_message renders as an ordinary tool call, not Peer.
        assert_eq!(messages[4].role, MessageRole::Tool);
        assert_eq!(messages[4].label.as_deref(), Some("send_message"));
        assert_eq!(messages[5].role, MessageRole::Peer);
        assert_eq!(messages[5].label.as_deref(), Some("from coord-11"));
        assert_eq!(messages[5].content, "Ack");
        assert_eq!(messages[6].role, MessageRole::Tool);
        assert_eq!(messages[6].label.as_deref(), Some("error"));
        assert_eq!(messages[7].role, MessageRole::System);
        assert_eq!(messages[7].content, "Conversation compacted");
    }

    #[test]
    fn rewritten_step_replaces_its_earlier_messages() {
        let mut conv = ConversationState::default();
        for raw in [
            json!({ "step_index": 0, "type": "USER_INPUT", "content": "<USER_REQUEST>Go</USER_REQUEST>" }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "content": "Draft",
                "tool_calls": [{ "name": "read_file", "args": { "Path": "\"/a\"" } }]
            }),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "content": "Final",
                "tool_calls": [{ "name": "read_file", "args": { "Path": "\"/a\"" } }]
            }),
            json!({ "step_index": 2, "type": "CHECKPOINT" }),
            json!({ "type": "CHECKPOINT" }),
            json!({ "type": "CHECKPOINT" }),
        ] {
            conv.apply(ConversationState::parse(&raw.to_string()).unwrap());
        }

        let messages = conv.messages();
        let contents: Vec<&str> = messages.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(
            contents,
            [
                "Go",
                "Final",
                "/a",
                "Conversation compacted",
                "Conversation compacted",
                "Conversation compacted"
            ]
        );
    }
}
