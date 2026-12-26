//! Incremental metadata, waiting-state, usage, and peer-link extraction from
//! `<appDataDir>/brain/<conversation-id>/.system_generated/logs/transcript.jsonl`.

use super::peers::OutgoingPeerEvent;
use super::summary_db::parse_timestamp_ms;
use super::usage::UsageTracker;
use panoptes_dash_core::provider_support::jsonl::LineSink;
use panoptes_dash_core::provider_support::text::{normalize_whitespace, truncate_chars};
use panoptes_dash_protocol::title::{clean_prompt_title, contains_worker_registration};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

const PEER_SUMMARY_CHARS: usize = 120;

/// One tool call inside a `PLANNER_RESPONSE` step.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct ToolCallEntry {
    pub name: String,
    pub args: Value,
}

/// One step line from Antigravity's `transcript.jsonl`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct TranscriptStep {
    pub step_index: Option<u64>,
    pub source: Option<String>,
    #[serde(rename = "type")]
    pub step_type: Option<String>,
    pub status: Option<String>,
    pub created_at: Option<String>,
    pub model: Option<String>,
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub content: Option<String>,
    pub error: Option<String>,
    pub tool_calls: Vec<ToolCallEntry>,
}

impl TranscriptStep {
    pub fn parse(raw: &str) -> Option<Self> {
        serde_json::from_str(raw).ok()
    }

    pub fn timestamp_ms(&self) -> Option<u64> {
        self.created_at.as_deref().and_then(parse_timestamp_ms)
    }

    pub fn step_type_str(&self) -> &str {
        self.step_type.as_deref().unwrap_or("")
    }

    pub fn status_str(&self) -> &str {
        self.status.as_deref().unwrap_or("")
    }
}

/// Values derived from each transcript step, in file order.
///
/// Antigravity writes a step again, with the same `step_index`, when it updates it (more
/// output tokens, a final status), so a step's values replace those of its earlier copy in
/// place instead of being appended a second time. Steps without a `step_index` are always new.
#[derive(Debug)]
pub(super) struct StepEntries<T> {
    entries: Vec<Vec<T>>,
    positions: HashMap<u64, usize>,
}

impl<T> Default for StepEntries<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            positions: HashMap::new(),
        }
    }
}

impl<T: Clone> StepEntries<T> {
    /// Records `values` as everything step `step_index` contributes.
    pub fn set(&mut self, step_index: Option<u64>, values: Vec<T>) {
        if let Some(&pos) = step_index.and_then(|idx| self.positions.get(&idx)) {
            self.entries[pos] = values;
            return;
        }
        if let Some(idx) = step_index {
            self.positions.insert(idx, self.entries.len());
        }
        self.entries.push(values);
    }

    /// Every recorded value, in step order.
    pub fn to_vec(&self) -> Vec<T> {
        self.entries.iter().flatten().cloned().collect()
    }
}

/// Metadata accumulated incrementally from an Antigravity `transcript.jsonl` file.
#[derive(Debug, Default)]
pub(super) struct TranscriptMetadata {
    pub has_steps: bool,
    pub started_at_ms: Option<u64>,
    pub updated_at_ms: Option<u64>,
    pub first_user_prompt: Option<String>,
    pub last_user_prompt: Option<String>,
    pub started_with_worker_registration: bool,
    seen_first_user_input: bool,
    pub last_step_type: Option<String>,
    pub last_step_status: Option<String>,
    pub last_tool_name: Option<String>,
    pub awaiting_question: bool,
    peer_events: StepEntries<OutgoingPeerEvent>,
    pub usage: UsageTracker,
    latest_step_index: Option<u64>,
}

impl LineSink for TranscriptMetadata {
    type Line = TranscriptStep;

    fn parse(raw: &str) -> Option<Self::Line> {
        TranscriptStep::parse(raw)
    }

    fn apply(&mut self, step: TranscriptStep) {
        self.apply_step(step);
    }
}

impl TranscriptMetadata {
    /// Every outgoing `send_message` call, once per step even when a step was rewritten.
    pub fn peer_events(&self) -> Vec<OutgoingPeerEvent> {
        self.peer_events.to_vec()
    }

    pub fn apply_step(&mut self, step: TranscriptStep) {
        self.has_steps = true;
        let ts_ms = step.timestamp_ms();
        if let Some(ts) = ts_ms {
            self.started_at_ms = Some(self.started_at_ms.map_or(ts, |prev| prev.min(ts)));
            self.updated_at_ms = Some(self.updated_at_ms.map_or(ts, |prev| prev.max(ts)));
        }

        let step_type = step.step_type_str().to_string();
        let step_status = step.status_str().to_string();

        if step_type == "USER_INPUT" {
            self.awaiting_question = false;
            if let Some(raw_content) = step.content.as_deref() {
                let extracted = extract_user_request(raw_content);
                if !extracted.trim().is_empty() && !self.seen_first_user_input {
                    self.seen_first_user_input = true;
                    if contains_worker_registration(&extracted) {
                        self.started_with_worker_registration = true;
                    }
                }
                if let Some(prompt) = clean_prompt_title(&extracted) {
                    if self.first_user_prompt.is_none() {
                        self.first_user_prompt = Some(prompt.clone());
                    }
                    self.last_user_prompt = Some(prompt);
                }
            }
        }

        let is_newer_or_equal = match (self.latest_step_index, step.step_index) {
            (Some(prev), Some(curr)) => curr >= prev,
            (None, Some(_)) | (_, None) => true,
        };
        if is_newer_or_equal {
            if let Some(idx) = step.step_index {
                self.latest_step_index = Some(idx);
            }
            self.last_step_type = (!step_type.is_empty()).then_some(step_type.clone());
            self.last_step_status = (!step_status.is_empty()).then_some(step_status.clone());
            if let Some(last_tc) = step.tool_calls.last() {
                self.last_tool_name = (!last_tc.name.is_empty()).then(|| last_tc.name.clone());
            } else if step_type != "PLANNER_RESPONSE" {
                self.last_tool_name = None;
            }
        }

        if step_type == "ASK_QUESTION" || step.tool_calls.iter().any(|tc| tc.name == "ask_question")
        {
            self.awaiting_question = true;
        }

        let fallback_ts = ts_ms.or(self.updated_at_ms).unwrap_or(0);
        let peer_events = step
            .tool_calls
            .iter()
            .filter(|tc| tc.name == "send_message")
            .filter_map(|tc| {
                let target = arg_str(&tc.args, "Recipient")?;
                let summary = arg_str(&tc.args, "Message")
                    .map(|msg| truncate_chars(&normalize_whitespace(&msg), PEER_SUMMARY_CHARS))
                    .unwrap_or_default();
                Some(OutgoingPeerEvent {
                    target_session_id: target,
                    summary,
                    timestamp_ms: fallback_ts,
                })
            })
            .collect();
        self.peer_events.set(step.step_index, peer_events);

        self.usage.record_step(&step);
    }
}

/// Extracts clean user text from Antigravity's `<USER_REQUEST>...</USER_REQUEST>` wrapper,
/// stripping `<ADDITIONAL_METADATA>` / `<USER_SETTINGS_CHANGE>` blocks when unwrapped.
pub(super) fn extract_user_request(raw: &str) -> String {
    if let Some(start_tag) = raw.find("<USER_REQUEST>") {
        let after_start = &raw[start_tag + "<USER_REQUEST>".len()..];
        if let Some(end_tag) = after_start.find("</USER_REQUEST>") {
            return after_start[..end_tag].trim().to_string();
        }
    }
    let stripped = strip_tag_block(raw, "ADDITIONAL_METADATA");
    let stripped = strip_tag_block(&stripped, "USER_SETTINGS_CHANGE");
    stripped.trim().to_string()
}

fn strip_tag_block(raw: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = raw.to_string();
    while let Some(start) = out.find(&open) {
        if let Some(rel_end) = out[start..].find(&close) {
            let end = start + rel_end + close.len();
            out.replace_range(start..end, "");
        } else {
            break;
        }
    }
    out
}

/// Extracts and unquotes a JSON-encoded string argument from `tool_calls[i].args`.
pub(super) fn arg_str(args: &Value, key: &str) -> Option<String> {
    let val = args.get(key)?;
    unquote_arg_value(val).filter(|s| !s.trim().is_empty())
}

/// Unquotes Antigravity's double-encoded string args (`"\"/path\""` -> `"/path"`).
pub(super) fn unquote_arg_value(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => {
            if s.len() >= 2
                && s.starts_with('"')
                && s.ends_with('"')
                && let Ok(decoded) = serde_json::from_str::<String>(s)
            {
                return Some(decoded);
            }
            Some(s.clone())
        }
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unwraps_user_request_and_ignores_metadata() {
        let raw = "<USER_REQUEST>\n  Fix the parser bug  \n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nfoo\n</ADDITIONAL_METADATA>";
        assert_eq!(extract_user_request(raw), "Fix the parser bug");
    }

    #[test]
    fn unquotes_double_encoded_tool_call_args() {
        let args = json!({
            "Path": "\"/Users/dev/repo/main.rs\"",
            "StartLine": 10,
            "Plain": "hello"
        });
        assert_eq!(
            arg_str(&args, "Path").as_deref(),
            Some("/Users/dev/repo/main.rs")
        );
        assert_eq!(arg_str(&args, "StartLine").as_deref(), Some("10"));
        assert_eq!(arg_str(&args, "Plain").as_deref(), Some("hello"));
    }

    #[test]
    fn rewritten_step_does_not_repeat_its_peer_events() {
        let send = |message: &str| {
            json!({
                "step_index": 3,
                "type": "PLANNER_RESPONSE",
                "tool_calls": [{
                    "name": "send_message",
                    "args": { "Recipient": "\"peer-1\"", "Message": format!("\"{message}\"") }
                }]
            })
        };
        let mut meta = TranscriptMetadata::default();
        for step in [send("Ping"), send("Ping, edited")] {
            meta.apply_step(TranscriptStep::parse(&step.to_string()).unwrap());
        }

        let events = meta.peer_events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].summary, "Ping, edited");
    }
}
