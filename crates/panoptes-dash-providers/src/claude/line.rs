//! Serde view of one Claude Code transcript (JSONL) line, plus borrowed views of its
//! `content` blocks.
//!
//! Only the fields the dashboard reads are declared, so multi-megabyte payloads such as
//! `toolUseResult` or `api-request-blob` are skipped by serde without building a JSON tree.

use chrono::DateTime;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// One transcript line. Every field is optional: Claude Code writes many line shapes.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TranscriptLine {
    #[serde(rename = "type")]
    pub event_type: Option<String>,
    #[serde(default)]
    pub subtype: Option<String>,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub is_meta: Option<bool>,
    #[serde(default)]
    pub is_sidechain: Option<bool>,
    #[serde(default)]
    pub custom_title: Option<String>,
    #[serde(default)]
    pub ai_title: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub last_prompt: Option<String>,
    #[serde(default)]
    pub content: Option<Value>,
    #[serde(default)]
    pub message: Option<RawMessage>,
    #[serde(default, rename = "totalCostUSD")]
    pub total_cost_usd: Option<f64>,
    #[serde(default)]
    pub model_usage: Option<BTreeMap<String, RawModelUsage>>,
    #[serde(default)]
    pub compact_metadata: Option<RawCompactMetadata>,
    #[serde(default)]
    pub params: Option<RawApiRequestParams>,
}

/// The `message` object of `user` and `assistant` lines.
#[derive(Debug, Default, Deserialize)]
pub(super) struct RawMessage {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub content: Option<Value>,
    #[serde(default)]
    pub usage: Option<RawMessageUsage>,
}

/// Token usage reported on an assistant message.
#[derive(Debug, Default, Deserialize)]
pub(super) struct RawMessageUsage {
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_creation: Option<RawCacheCreation>,
    #[serde(default)]
    pub server_tool_use: Option<RawServerToolUse>,
}

/// Split of cache-creation tokens by cache lifetime.
#[derive(Debug, Default, Deserialize)]
pub(super) struct RawCacheCreation {
    #[serde(default)]
    pub ephemeral_1h_input_tokens: Option<u64>,
}

/// Server-side tool usage billed per request.
#[derive(Debug, Default, Deserialize)]
pub(super) struct RawServerToolUse {
    #[serde(default)]
    pub web_search_requests: Option<u64>,
}

/// Per-model totals in a `cost-state` line.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RawModelUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    #[serde(default, rename = "costUSD")]
    pub cost_usd: f64,
}

/// `compactMetadata` of a `compact_boundary` system line.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RawCompactMetadata {
    #[serde(default)]
    pub post_tokens: Option<u64>,
}

/// `params` of an `api-request` line.
#[derive(Debug, Default, Deserialize)]
pub(super) struct RawApiRequestParams {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub betas: Option<Vec<String>>,
}

/// What tells one transcript record from another. A record can be written to a transcript more
/// than once, and is then the same one, whereas two records with the same content are two events.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum RecordId {
    /// The line's `uuid`.
    Uuid(String),
    /// When it was written, for a line without a `uuid`.
    Time(Option<u64>),
}

/// What a transcript line describes, from its `type` (and `subtype` for system lines).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EventKind {
    User,
    Assistant,
    QueueOperation,
    LocalCommand,
    CompactBoundary,
    AwaySummary,
    CustomTitle,
    AiTitle,
    Summary,
    AgentName,
    LastPrompt,
    ApiRequest,
    CostState,
    Other,
}

impl TranscriptLine {
    /// Parses one raw line. Returns `None` for anything that is not a JSON object of the
    /// expected shape: transcripts are append-only logs written by another program, so a
    /// malformed line is skipped rather than treated as an error.
    pub fn parse(raw: &str) -> Option<Self> {
        serde_json::from_str(raw).ok()
    }

    /// Classifies the line.
    pub fn kind(&self) -> EventKind {
        match (self.event_type.as_deref(), self.subtype.as_deref()) {
            (Some("user"), _) => EventKind::User,
            (Some("assistant"), _) => EventKind::Assistant,
            (Some("queue-operation"), _) => EventKind::QueueOperation,
            (Some("system"), Some("local_command")) => EventKind::LocalCommand,
            (Some("system"), Some("compact_boundary")) => EventKind::CompactBoundary,
            (Some("system"), Some("away_summary")) => EventKind::AwaySummary,
            (Some("custom-title"), _) => EventKind::CustomTitle,
            (Some("ai-title"), _) => EventKind::AiTitle,
            (Some("summary"), _) => EventKind::Summary,
            (Some("agent-name"), _) => EventKind::AgentName,
            (Some("last-prompt"), _) => EventKind::LastPrompt,
            (Some("api-request"), _) => EventKind::ApiRequest,
            (Some("cost-state"), _) => EventKind::CostState,
            _ => EventKind::Other,
        }
    }

    /// The line's RFC 3339 `timestamp` in Unix milliseconds (clamped at 0), if it parses.
    pub fn timestamp_ms(&self) -> Option<u64> {
        let parsed = DateTime::parse_from_rfc3339(self.timestamp.as_deref()?).ok()?;
        Some(u64::try_from(parsed.timestamp_millis()).unwrap_or(0))
    }

    /// The record this line holds.
    pub fn record_id(&self) -> RecordId {
        match &self.uuid {
            Some(uuid) => RecordId::Uuid(uuid.clone()),
            None => RecordId::Time(self.timestamp_ms()),
        }
    }

    /// Whether the line belongs to a subagent (sidechain) rather than the main conversation.
    pub fn is_sidechain(&self) -> bool {
        self.is_sidechain == Some(true)
    }

    /// Whether the line is hidden bookkeeping (reminders, injected context).
    pub fn is_meta(&self) -> bool {
        self.is_meta == Some(true)
    }
}

impl RawMessage {
    /// Whether this message was written by the assistant, even if the line type says `user`.
    pub fn is_from_assistant(&self) -> bool {
        self.role.as_deref() == Some("assistant")
    }
}

/// Borrowed view of a `content` value: a plain string or a list of typed blocks.
#[derive(Debug, Clone, Copy)]
pub(super) enum Content<'a> {
    Text(&'a str),
    Blocks(&'a [Value]),
    Other,
}

impl<'a> Content<'a> {
    /// Classifies a raw `content` value.
    pub fn of(value: &'a Value) -> Self {
        match value {
            Value::String(text) => Content::Text(text),
            Value::Array(items) => Content::Blocks(items),
            _ => Content::Other,
        }
    }

    /// Iterates over the typed blocks (empty for plain-string content).
    pub fn blocks(self) -> impl Iterator<Item = Block<'a>> {
        let items: &'a [Value] = match self {
            Content::Blocks(items) => items,
            Content::Text(_) | Content::Other => &[],
        };
        items.iter().map(Block::classify)
    }

    /// The content as text: the string itself, or the `text` blocks joined with spaces.
    /// `None` when there is no text at all.
    pub fn joined_text(self) -> Option<String> {
        match self {
            Content::Text(text) => Some(text.to_string()),
            Content::Blocks(_) => {
                let parts: Vec<&str> = self
                    .blocks()
                    .filter_map(|block| match block {
                        Block::Text(text) => Some(text),
                        _ => None,
                    })
                    .collect();
                (!parts.is_empty()).then(|| parts.join(" "))
            }
            Content::Other => None,
        }
    }
}

/// Text of an optional raw `content` value (see [`Content::joined_text`]).
pub(super) fn text_of(value: Option<&Value>) -> Option<String> {
    Content::of(value?).joined_text()
}

/// One block of a `content` array. Blocks of unknown type, or with fields of the wrong
/// type, become [`Block::Other`] so one odd block never hides the rest of the message.
#[derive(Debug, Clone, Copy)]
pub(super) enum Block<'a> {
    Text(&'a str),
    ToolUse(ToolUse<'a>),
    ToolResult(ToolResult<'a>),
    Other,
}

/// A `tool_use` block written by the assistant.
#[derive(Debug, Clone, Copy)]
pub(super) struct ToolUse<'a> {
    pub id: Option<&'a str>,
    pub name: Option<&'a str>,
    pub input: Option<&'a Value>,
}

/// A `tool_result` block sent back to the assistant.
#[derive(Debug, Clone, Copy)]
pub(super) struct ToolResult<'a> {
    pub tool_use_id: Option<&'a str>,
    pub content: Option<&'a Value>,
    pub is_error: bool,
}

impl<'a> Block<'a> {
    /// Classifies one raw block by its `type`.
    pub fn classify(item: &'a Value) -> Self {
        let str_field = |key: &str| item.get(key).and_then(Value::as_str);
        match str_field("type") {
            Some("text") => str_field("text").map_or(Block::Other, Block::Text),
            Some("tool_use") => Block::ToolUse(ToolUse {
                id: str_field("id"),
                name: str_field("name"),
                input: item.get("input"),
            }),
            Some("tool_result") => Block::ToolResult(ToolResult {
                tool_use_id: str_field("tool_use_id"),
                content: item.get("content"),
                is_error: item.get("is_error").and_then(Value::as_bool) == Some(true),
            }),
            _ => Block::Other,
        }
    }
}

impl ToolUse<'_> {
    /// A string field of the tool input, e.g. `to` or `message` for `SendMessage`.
    pub fn input_str(&self, key: &str) -> Option<&str> {
        self.input?.get(key)?.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    fn system(subtype: &str) -> Value {
        json!({"type": "system", "subtype": subtype})
    }

    #[rstest]
    #[case::user(json!({"type": "user"}), EventKind::User)]
    #[case::assistant(json!({"type": "assistant"}), EventKind::Assistant)]
    #[case::queue(json!({"type": "queue-operation"}), EventKind::QueueOperation)]
    #[case::local_command(system("local_command"), EventKind::LocalCommand)]
    #[case::compact(system("compact_boundary"), EventKind::CompactBoundary)]
    #[case::away(system("away_summary"), EventKind::AwaySummary)]
    #[case::other_system(system("informational"), EventKind::Other)]
    #[case::custom_title(json!({"type": "custom-title"}), EventKind::CustomTitle)]
    #[case::ai_title(json!({"type": "ai-title"}), EventKind::AiTitle)]
    #[case::summary(json!({"type": "summary"}), EventKind::Summary)]
    #[case::agent_name(json!({"type": "agent-name"}), EventKind::AgentName)]
    #[case::last_prompt(json!({"type": "last-prompt"}), EventKind::LastPrompt)]
    #[case::api_request(json!({"type": "api-request"}), EventKind::ApiRequest)]
    #[case::cost_state(json!({"type": "cost-state"}), EventKind::CostState)]
    #[case::unknown(json!({"type": "file-history-snapshot"}), EventKind::Other)]
    #[case::untyped(json!({}), EventKind::Other)]
    fn classifies_event_kinds(#[case] raw: Value, #[case] expected: EventKind) {
        let line = TranscriptLine::parse(&raw.to_string()).unwrap();
        assert_eq!(line.kind(), expected);
    }

    #[rstest]
    #[case::not_json("{not json")]
    #[case::not_an_object("[1, 2]")]
    #[case::wrong_field_type(r#"{"type": 42}"#)]
    fn rejects_malformed_lines(#[case] raw: &str) {
        assert!(TranscriptLine::parse(raw).is_none());
    }

    #[rstest]
    #[case::rfc3339("2026-12-02T12:00:00Z", Some(1_796_212_800_000))]
    #[case::before_epoch_clamps_to_zero("1960-01-01T00:00:00Z", Some(0))]
    #[case::garbage("yesterday", None)]
    fn parses_timestamps(#[case] raw: &str, #[case] expected: Option<u64>) {
        let line = TranscriptLine {
            timestamp: Some(raw.into()),
            ..TranscriptLine::default()
        };
        assert_eq!(line.timestamp_ms(), expected);
    }

    #[test]
    fn joined_text_keeps_only_text_blocks() {
        let content = json!([
            { "type": "tool_result", "content": "ignore" },
            { "type": "text", "text": "hello" },
            { "type": "text", "text": "world" }
        ]);
        assert_eq!(text_of(Some(&content)).as_deref(), Some("hello world"));
    }

    #[test]
    fn joined_text_of_a_string_is_the_string() {
        assert_eq!(text_of(Some(&json!("plain"))).as_deref(), Some("plain"));
    }

    #[rstest]
    #[case::number(json!(42))]
    #[case::no_text_blocks(json!([{ "type": "image" }]))]
    fn joined_text_is_none_without_text(#[case] content: Value) {
        assert_eq!(text_of(Some(&content)), None);
    }

    #[test]
    fn a_text_block_with_a_non_string_text_is_other() {
        let block = json!({ "type": "text", "text": 42 });
        assert!(matches!(Block::classify(&block), Block::Other));
    }

    #[test]
    fn classifies_tool_result_error_flag() {
        let block = json!({ "type": "tool_result", "tool_use_id": "t1", "is_error": true });
        let Block::ToolResult(result) = Block::classify(&block) else {
            panic!("expected a tool result");
        };
        assert_eq!(result.tool_use_id, Some("t1"));
        assert!(result.is_error);
    }
}
