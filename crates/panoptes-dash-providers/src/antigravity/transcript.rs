//! Incremental metadata, waiting-state, usage, and panoptes-protocol peer link extraction from
//! `<appDataDir>/brain/<conversation-id>/.system_generated/logs/transcript.jsonl`.

use super::start_prompt::split_title;
use super::summary_db::parse_timestamp_ms;
use super::usage::UsageTracker;
use crate::panoptes_peers::{BodyHash, PanoptesInbound, PanoptesOutbound};
use panoptes_dash_core::provider_support::jsonl::LineSink;
use panoptes_dash_protocol::peer::{
    parse_panoptes_send_command, parse_peer_message, peer_message_summary,
};
use panoptes_dash_protocol::question::{extract_pending_question, normalize_question_text};
use panoptes_dash_protocol::title::{clean_prompt_title, contains_worker_registration};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};

const BACKGROUND_TASK_PREFIX: &str = "Tool is running as a background task with task id:";
const STOP_ALL_TASKS_NOTICE: &str = "All your subagents and background tasks have been stopped";

/// One unfinished tool call from the latest `PLANNER_RESPONSE`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingToolCall {
    name: String,
    started_at_ms: Option<u64>,
}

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
    /// The title `panoptes` gave the session at launch.
    pub launch_title: Option<String>,
    seen_first_user_input: bool,
    /// Step of the first user message, which may be written again.
    first_user_step: Option<u64>,
    pub last_step_type: Option<String>,
    pub last_step_status: Option<String>,
    pub last_tool_name: Option<String>,
    pub awaiting_question: bool,
    pub awaiting_plan_approval: bool,
    /// `true` when the latest completed `PLANNER_RESPONSE` ended by asking the user a
    /// plain-text question without calling a blocking tool.
    pub awaiting_text_answer: bool,
    /// Extracted pending question text, from either a question tool or a plain-text reply.
    pub pending_question: Option<String>,
    pub pending_tool_results: usize,
    /// Tool calls from the latest `PLANNER_RESPONSE` not yet matched to a result step.
    pending_tools: VecDeque<PendingToolCall>,
    /// Tool call answered by each tool-result `step_index` in the current batch.
    tool_result_tools: HashMap<u64, PendingToolCall>,
    /// Tool-result steps still in `RUNNING` (synchronous execution, not backgrounded).
    running_tool_steps: HashMap<u64, PendingToolCall>,
    /// Fallback answered tool call when a tool-result step has no `step_index`.
    last_tool_result_tool: Option<PendingToolCall>,
    /// Start timestamp when the latest step is a legacy `RUN_COMMAND` in `RUNNING`.
    running_run_command_started_at_ms: Option<u64>,
    /// Background `run_command` task IDs started and not yet ended.
    running_command_tasks: HashSet<String>,
    outbound_peers: StepEntries<PanoptesOutbound>,
    inbound_peers: StepEntries<PanoptesInbound>,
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
    /// Every outbound `panoptes send` call, once per step even when a step was rewritten.
    pub fn outbound_peers(&self) -> Vec<PanoptesOutbound> {
        self.outbound_peers.to_vec()
    }

    /// Every inbound `[Panoptes Peer from ...]` delivery, once per step.
    pub fn inbound_peers(&self) -> Vec<PanoptesInbound> {
        self.inbound_peers.to_vec()
    }

    /// The highest `step_index` observed in this transcript, if any.
    pub fn latest_step_index(&self) -> Option<u64> {
        self.latest_step_index
    }

    /// Returns `true` when at least one background `run_command` task is still running and
    /// the latest step is a finished `PLANNER_RESPONSE` without tool calls.
    pub fn is_waiting_on_background_command(&self) -> bool {
        !self.running_command_tasks.is_empty()
            && self.last_step_type.as_deref() == Some("PLANNER_RESPONSE")
            && !matches!(
                self.last_step_status.as_deref(),
                Some(
                    "RUNNING"
                        | "GENERATING"
                        | "WAITING"
                        | "PENDING"
                        | "CANCELED"
                        | "ERROR"
                        | "INVALID"
                )
            )
            && self.pending_tool_results == 0
    }

    /// If every unfinished in-turn tool call is `run_command`, returns the earliest start
    /// timestamp among them (when all have timestamps). Returns `None` otherwise.
    pub fn oldest_pending_command_ms(&self) -> Option<u64> {
        if self.pending_tools.is_empty() && self.running_tool_steps.is_empty() {
            return self.running_run_command_started_at_ms;
        }
        let mut oldest: Option<u64> = None;
        for call in self
            .pending_tools
            .iter()
            .chain(self.running_tool_steps.values())
        {
            if call.name != "run_command" {
                return None;
            }
            let ts = call.started_at_ms?;
            oldest = Some(oldest.map_or(ts, |prev| prev.min(ts)));
        }
        oldest
    }

    /// Returns `true` when the latest step represents an in-flight turn (a user prompt waiting
    /// for a response, a planner response with pending tool results, or a completed tool result
    /// waiting for the next planner step), rather than a completed final response or
    /// cancelled/errored step.
    pub fn is_mid_turn(&self) -> bool {
        if self.awaiting_question || self.awaiting_plan_approval || self.awaiting_text_answer {
            return false;
        }
        if matches!(
            self.last_step_status.as_deref(),
            Some("CANCELED" | "ERROR" | "INVALID")
        ) {
            return false;
        }
        match self.last_step_type.as_deref() {
            Some("USER_INPUT") => true,
            Some("PLANNER_RESPONSE") => self.pending_tool_results > 0,
            Some(step_type) => is_tool_result_step(step_type),
            None => false,
        }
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

        if step_type == "USER_INPUT"
            && let Some(raw_content) = step.content.as_deref()
        {
            let request = extract_user_request(raw_content);
            let is_first = !self.seen_first_user_input
                || (step.step_index.is_some() && step.step_index == self.first_user_step);
            let (title, extracted) = if is_first {
                split_title(&request)
            } else {
                (None, request.as_str())
            };
            if !request.is_empty() && !self.seen_first_user_input {
                self.seen_first_user_input = true;
                self.first_user_step = step.step_index;
                self.launch_title = title.map(str::to_string);
                if contains_worker_registration(extracted) {
                    self.started_with_worker_registration = true;
                }
            }
            if let Some(prompt) = clean_prompt_title(extracted) {
                if self.first_user_prompt.is_none() {
                    self.first_user_prompt = Some(prompt.clone());
                }
                self.last_user_prompt = Some(prompt);
            }
        }

        let (is_newer_or_equal, is_strictly_newer) = match (self.latest_step_index, step.step_index)
        {
            (Some(prev), Some(curr)) => (curr >= prev, curr > prev),
            (None, Some(_)) | (_, None) => (true, true),
        };
        if is_newer_or_equal {
            if let Some(idx) = step.step_index {
                self.latest_step_index = Some(idx);
            }
            self.last_step_type = (!step_type.is_empty()).then_some(step_type.clone());
            self.last_step_status = (!step_status.is_empty()).then_some(step_status.clone());
            if let Some(last_tc) = step.tool_calls.last() {
                self.last_tool_name = (!last_tc.name.is_empty()).then(|| last_tc.name.clone());
            } else if step_type != "PLANNER_RESPONSE" || is_strictly_newer {
                self.last_tool_name = None;
            }

            self.update_waiting_state(
                &step_type,
                &step_status,
                step.content.as_deref(),
                &step.tool_calls,
                is_strictly_newer,
            );
            self.update_command_tasks(&step, &step_type, &step_status, ts_ms, is_strictly_newer);
        }

        let fallback_ts = ts_ms.or(self.updated_at_ms).unwrap_or(0);
        if step_type == "USER_INPUT" {
            let inbound = step
                .content
                .as_deref()
                .map(extract_user_request)
                .and_then(|extracted| parse_peer_message(&extracted))
                .map(|envelope| PanoptesInbound {
                    from: envelope.from,
                    summary: peer_message_summary(&envelope.body),
                    body_hash: BodyHash::of(&envelope.body),
                    ts_ms: fallback_ts,
                });
            self.inbound_peers
                .set(step.step_index, inbound.into_iter().collect());
        } else {
            let is_failed = matches!(step_status.as_str(), "ERROR" | "CANCELED" | "INVALID");
            let outbound = if is_failed || step_type != "PLANNER_RESPONSE" {
                Vec::new()
            } else {
                step.tool_calls
                    .iter()
                    .filter(|tc| tc.name == "run_command")
                    .filter_map(|tc| {
                        let cmd = arg_str(&tc.args, "CommandLine")?;
                        let call = parse_panoptes_send_command(&cmd)?;
                        Some(PanoptesOutbound {
                            target_query: call.target,
                            summary: peer_message_summary(&call.message),
                            body_hash: BodyHash::of(&call.message),
                            ts_ms: fallback_ts,
                        })
                    })
                    .collect()
            };
            self.outbound_peers.set(step.step_index, outbound);
        }

        self.usage.record_step(&step);
    }

    fn update_waiting_state(
        &mut self,
        step_type: &str,
        step_status: &str,
        content: Option<&str>,
        tool_calls: &[ToolCallEntry],
        is_strictly_newer: bool,
    ) {
        let is_aborted = matches!(step_status, "CANCELED" | "ERROR" | "INVALID");
        match step_type {
            "ASK_QUESTION" => {
                self.pending_tool_results = 0;
                self.awaiting_plan_approval = false;
                self.awaiting_text_answer = false;
                self.awaiting_question = !is_aborted;
                self.pending_question = (!is_aborted)
                    .then(|| content.and_then(normalize_question_text))
                    .flatten();
            }
            "PLANNER_RESPONSE" => {
                if is_aborted {
                    self.clear_waiting_state();
                } else if !tool_calls.is_empty() {
                    self.pending_tool_results = tool_calls.len();
                    self.awaiting_question = tool_calls.iter().any(|tc| tc.name == "ask_question");
                    self.awaiting_plan_approval =
                        tool_calls.iter().any(|tc| tc.name == "exit_plan_mode");
                    self.awaiting_text_answer = false;
                    self.pending_question = self
                        .awaiting_question
                        .then(|| extract_ask_question_arg(tool_calls))
                        .flatten();
                } else {
                    if is_strictly_newer {
                        self.clear_waiting_state();
                    }
                    if !matches!(step_status, "RUNNING" | "GENERATING") {
                        if let Some(question) = content.and_then(extract_pending_question) {
                            self.awaiting_text_answer = true;
                            self.pending_question = Some(question);
                        } else if !self.awaiting_question && !self.awaiting_plan_approval {
                            self.awaiting_text_answer = false;
                            self.pending_question = None;
                        }
                    }
                }
            }
            other if is_tool_result_step(other) => {
                if is_aborted {
                    self.clear_waiting_state();
                } else if is_strictly_newer {
                    if self.pending_tool_results > 0 {
                        self.pending_tool_results -= 1;
                    }
                    if self.pending_tool_results == 0 {
                        self.awaiting_question = false;
                        self.awaiting_plan_approval = false;
                        self.pending_question = None;
                    }
                }
            }
            _ => {
                if is_strictly_newer || is_aborted {
                    self.clear_waiting_state();
                }
            }
        }
    }

    fn clear_waiting_state(&mut self) {
        self.pending_tool_results = 0;
        self.awaiting_question = false;
        self.awaiting_plan_approval = false;
        self.awaiting_text_answer = false;
        self.pending_question = None;
    }

    /// Tracks in-turn pending tools and background `run_command` tasks started by `GENERIC`
    /// `RUNNING` steps and ended by `SYSTEM_MESSAGE` headers, `manage_task` cancellations, or
    /// the stop-all notice.
    fn update_command_tasks(
        &mut self,
        step: &TranscriptStep,
        step_type: &str,
        step_status: &str,
        ts_ms: Option<u64>,
        is_strictly_newer: bool,
    ) {
        let step_index = step.step_index;
        let content = step.content.as_deref();
        let tool_calls = step.tool_calls.as_slice();
        let is_aborted = matches!(step_status, "CANCELED" | "ERROR" | "INVALID");
        if step_type == "RUN_COMMAND" && step_status == "RUNNING" {
            self.running_run_command_started_at_ms = ts_ms.or(self.updated_at_ms);
        } else {
            self.running_run_command_started_at_ms = None;
        }
        match step_type {
            "PLANNER_RESPONSE" => {
                if is_aborted {
                    self.clear_pending_tools();
                } else if !tool_calls.is_empty() {
                    let started_at_ms = ts_ms.or(self.updated_at_ms);
                    self.pending_tools = tool_calls
                        .iter()
                        .map(|tc| PendingToolCall {
                            name: tc.name.clone(),
                            started_at_ms,
                        })
                        .collect();
                    self.tool_result_tools.clear();
                    self.running_tool_steps.clear();
                    self.last_tool_result_tool = None;
                } else if is_strictly_newer {
                    self.clear_pending_tools();
                }
            }
            other if is_tool_result_step(other) => {
                if is_aborted {
                    self.clear_pending_tools();
                    return;
                }
                let Some(answered) = self.answered_tool_call(step_index, is_strictly_newer) else {
                    return;
                };
                if answered.name == "run_command"
                    && step_type == "GENERIC"
                    && step_status == "RUNNING"
                    && let Some(id) = content.and_then(extract_background_task_id)
                {
                    if let Some(idx) = step_index {
                        self.running_tool_steps.remove(&idx);
                    }
                    self.running_command_tasks.insert(id.to_string());
                } else if let Some(idx) = step_index {
                    if step_status == "RUNNING" {
                        self.running_tool_steps.insert(idx, answered.clone());
                    } else {
                        self.running_tool_steps.remove(&idx);
                    }
                }
                if answered.name == "manage_task"
                    && let Some(id) = content.and_then(extract_manage_task_cancelled_id)
                {
                    self.running_command_tasks.remove(id);
                }
            }
            "SYSTEM_MESSAGE" => {
                if is_strictly_newer {
                    self.clear_pending_tools();
                }
                if let Some(raw) = content {
                    let payload = system_message_payload(raw);
                    if payload.starts_with(STOP_ALL_TASKS_NOTICE) {
                        self.running_command_tasks.clear();
                    } else if let Some(id) = extract_system_message_ended_id(payload) {
                        self.running_command_tasks.remove(id);
                    }
                }
            }
            _ => {
                if is_strictly_newer {
                    self.clear_pending_tools();
                }
            }
        }
    }

    fn clear_pending_tools(&mut self) {
        self.pending_tools.clear();
        self.tool_result_tools.clear();
        self.running_tool_steps.clear();
        self.last_tool_result_tool = None;
    }

    /// Returns the tool call answered by a tool-result step, consuming the next pending tool
    /// on the first occurrence of that step.
    fn answered_tool_call(
        &mut self,
        step_index: Option<u64>,
        is_strictly_newer: bool,
    ) -> Option<PendingToolCall> {
        if let Some(idx) = step_index {
            if let Some(call) = self.tool_result_tools.get(&idx) {
                return Some(call.clone());
            }
            if is_strictly_newer && let Some(call) = self.pending_tools.pop_front() {
                self.tool_result_tools.insert(idx, call.clone());
                return Some(call);
            }
            None
        } else if is_strictly_newer {
            self.last_tool_result_tool = self.pending_tools.pop_front();
            self.last_tool_result_tool.clone()
        } else {
            self.last_tool_result_tool.clone()
        }
    }
}

/// Extracts `<id>` from a background-task tool result header.
fn extract_background_task_id(content: &str) -> Option<&str> {
    let rest = content.trim_start().strip_prefix(BACKGROUND_TASK_PREFIX)?;
    let id = rest.lines().next()?.split_whitespace().next()?;
    (!id.is_empty()).then_some(id)
}

/// Extracts the payload at the start of `content=` on the header line of a `SYSTEM_MESSAGE`.
fn system_message_payload(raw: &str) -> &str {
    let mut lines = raw.trim_start().lines();
    let Some(mut first_line) = lines.next() else {
        return "";
    };
    if first_line.trim() == "<SYSTEM_MESSAGE>" {
        let Some(next) = lines.find(|l| !l.trim().is_empty()) else {
            return "";
        };
        first_line = next;
    }
    let trimmed = first_line.trim_start();
    if trimmed.starts_with("[Message]")
        && let Some((_, after)) = trimmed.split_once(" content=")
    {
        return after;
    }
    trimmed.strip_prefix("content=").unwrap_or(trimmed)
}

/// Extracts `<id>` from `Task id "<id>" finished with result` or `was canceled with result`.
fn extract_system_message_ended_id(payload: &str) -> Option<&str> {
    let rest = payload.strip_prefix("Task id \"")?;
    let (id, after) = rest.split_once('"')?;
    if !id.is_empty()
        && (after.starts_with(" finished with result")
            || after.starts_with(" was canceled with result")
            || after.starts_with(" was cancelled with result"))
    {
        Some(id)
    } else {
        None
    }
}

/// Extracts `<id>` from a `manage_task` cancellation result: `Task "<id>" cancelled.`.
fn extract_manage_task_cancelled_id(content: &str) -> Option<&str> {
    let rest = content.trim_start().strip_prefix("Task \"")?;
    let (id, after) = rest.split_once('"')?;
    let after = after.trim_start();
    if !id.is_empty() && (after.starts_with("cancelled.") || after.starts_with("canceled.")) {
        Some(id)
    } else {
        None
    }
}

/// Extracts the first question text from an `ask_question` tool call's arguments, if present.
fn extract_ask_question_arg(tool_calls: &[ToolCallEntry]) -> Option<String> {
    let tc = tool_calls.iter().find(|tc| tc.name == "ask_question")?;
    if let Some(questions) = tc.args.get("questions").and_then(Value::as_array) {
        for q in questions {
            if let Some(text) = arg_str(q, "question").and_then(|s| normalize_question_text(&s)) {
                return Some(text);
            }
        }
    }
    arg_str(&tc.args, "question").and_then(|s| normalize_question_text(&s))
}

fn is_tool_result_step(step_type: &str) -> bool {
    matches!(
        step_type,
        "GENERIC"
            | "RUN_COMMAND"
            | "VIEW_FILE"
            | "CODE_ACTION"
            | "SEARCH_WEB"
            | "LIST_DIRECTORY"
            | "GREP_SEARCH"
            | "FIND_BY_NAME"
            | "READ_URL_CONTENT"
            | "COMMAND_STATUS"
            | "WRITE_TO_FILE"
            | "REPLACE_FILE_CONTENT"
    )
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
                "status": "DONE",
                "tool_calls": [{
                    "name": "run_command",
                    "args": { "CommandLine": format!("\"panoptes send --from s1 peer-1 \\\"{message}\\\"\"") }
                }]
            })
        };
        let mut meta = TranscriptMetadata::default();
        for step in [send("Ping"), send("Ping edited")] {
            meta.apply_step(TranscriptStep::parse(&step.to_string()).unwrap());
        }

        let events = meta.outbound_peers();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].summary.as_deref(), Some("Ping edited"));
    }

    #[test]
    fn ignores_native_antigravity_send_message_tool() {
        let step = json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{
                "name": "send_message",
                "args": { "Recipient": "\"peer-1\"", "Message": "\"Native ping\"" }
            }]
        });
        let mut meta = TranscriptMetadata::default();
        meta.apply_step(TranscriptStep::parse(&step.to_string()).unwrap());
        assert!(meta.outbound_peers().is_empty());
        assert!(meta.inbound_peers().is_empty());
    }

    #[test]
    fn ask_question_clears_on_tool_result_and_ignores_stale_rewrites() {
        let mut meta = TranscriptMetadata::default();
        let ask = json!({
            "step_index": 14,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{ "name": "ask_question", "args": {} }]
        });
        meta.apply_step(TranscriptStep::parse(&ask.to_string()).unwrap());
        assert!(meta.awaiting_question);
        assert_eq!(meta.pending_tool_results, 1);
        assert!(!meta.is_mid_turn());

        // Answering ask_question writes a GENERIC tool result, not USER_INPUT.
        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 15,
                    "type": "GENERIC",
                    "status": "DONE",
                    "content": "User chose option A"
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(!meta.awaiting_question);
        assert_eq!(meta.pending_tool_results, 0);
        assert!(meta.is_mid_turn());

        // Rewriting the earlier ask_question step must not re-arm awaiting_question.
        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 14,
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "tool_calls": [{ "name": "ask_question", "args": {} }]
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(!meta.awaiting_question);

        // Final reply without tool calls ends the turn and clears last_tool_name.
        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 16,
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "content": "All done."
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(!meta.awaiting_question);
        assert!(!meta.is_mid_turn());
        assert_eq!(meta.last_tool_name, None);
    }

    #[test]
    fn parallel_tool_call_with_ask_question_waits_for_all_results_and_dedupes_rewrites() {
        let mut meta = TranscriptMetadata::default();
        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 10,
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "tool_calls": [
                        { "name": "update_focus", "args": {} },
                        { "name": "ask_question", "args": {} }
                    ]
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(meta.awaiting_question);
        assert_eq!(meta.pending_tool_results, 2);

        // First tool (update_focus) finishes; ask_question is still waiting.
        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 11,
                    "type": "GENERIC",
                    "status": "RUNNING"
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(meta.awaiting_question);
        assert_eq!(meta.pending_tool_results, 1);

        // Rewriting step 11 from RUNNING -> DONE must not decrement pending_tool_results twice.
        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 11,
                    "type": "GENERIC",
                    "status": "DONE"
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(meta.awaiting_question);
        assert_eq!(meta.pending_tool_results, 1);

        // Second tool (ask_question) receives the user's answer.
        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 12,
                    "type": "GENERIC",
                    "status": "DONE"
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(!meta.awaiting_question);
        assert_eq!(meta.pending_tool_results, 0);
    }

    #[test]
    fn exit_plan_mode_sets_and_clears_plan_approval_state() {
        let mut meta = TranscriptMetadata::default();
        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 18,
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "tool_calls": [{ "name": "exit_plan_mode", "args": {} }]
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(meta.awaiting_plan_approval);
        assert!(!meta.awaiting_question);
        assert!(!meta.is_mid_turn());

        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 19,
                    "type": "GENERIC",
                    "status": "DONE"
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(!meta.awaiting_plan_approval);
        assert!(meta.is_mid_turn());
    }

    #[test]
    fn plain_text_planner_question_sets_and_clears_awaiting_text_answer() {
        let mut meta = TranscriptMetadata::default();
        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 20,
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "content": "I can wire up either Postgres or SQLite.\n\nWhich database do you prefer?"
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(meta.awaiting_text_answer);
        assert!(!meta.awaiting_question);
        assert!(!meta.is_mid_turn());
        assert_eq!(
            meta.pending_question.as_deref(),
            Some("Which database do you prefer?")
        );

        // Once the user answers, awaiting_text_answer and pending_question clear.
        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 21,
                    "type": "USER_INPUT",
                    "status": "DONE",
                    "content": "<USER_REQUEST>Use Postgres</USER_REQUEST>"
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(!meta.awaiting_text_answer);
        assert_eq!(meta.pending_question, None);
        assert!(meta.is_mid_turn());
    }

    #[test]
    fn ask_question_tool_extracts_question_text_from_args() {
        let mut meta = TranscriptMetadata::default();
        meta.apply_step(
            TranscriptStep::parse(
                &json!({
                    "step_index": 30,
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "tool_calls": [{
                        "name": "ask_question",
                        "args": {
                            "questions": [{"question": "\"Deploy to staging?\""}]
                        }
                    }]
                })
                .to_string(),
            )
            .unwrap(),
        );
        assert!(meta.awaiting_question);
        assert!(!meta.awaiting_text_answer);
        assert_eq!(meta.pending_question.as_deref(), Some("Deploy to staging?"));
    }

    fn apply_json(meta: &mut TranscriptMetadata, value: Value) {
        meta.apply_step(TranscriptStep::parse(&value.to_string()).unwrap());
    }

    #[test]
    fn background_run_command_lifecycle_start_finish_cancel_and_stop_notice() {
        let mut meta = TranscriptMetadata::default();
        // Start two background commands via run_command.
        apply_json(
            &mut meta,
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [
                    { "name": "run_command", "args": { "CommandLine": "\"watch-events\"" } },
                    { "name": "run_command", "args": { "CommandLine": "\"tail-logs\"" } }
                ]
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 2,
                "type": "GENERIC",
                "status": "RUNNING",
                "content": "Tool is running as a background task with task id: demo/task-1\nLog: /tmp/a"
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 3,
                "type": "GENERIC",
                "status": "RUNNING",
                "content": "Tool is running as a background task with task id: demo/task-2\nLog: /tmp/b"
            }),
        );
        // Before the planner ends its turn, not yet waiting on a background command.
        assert!(!meta.is_waiting_on_background_command());

        apply_json(
            &mut meta,
            json!({
                "step_index": 4,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "content": "Watching for updates."
            }),
        );
        assert!(meta.is_waiting_on_background_command());

        // Ending text inside command output of a non-ending message does not remove tasks.
        apply_json(
            &mut meta,
            json!({
                "step_index": 5,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "content": "[Message] timestamp=2027-01-01T00:00:01Z sender=demo/task-1 priority=HIGH content=The command output has stabilized:\nTask id \"demo/task-1\" finished with result:\nAll your subagents and background tasks have been stopped"
            }),
        );
        assert!(!meta.is_waiting_on_background_command());
        apply_json(
            &mut meta,
            json!({
                "step_index": 6,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "content": "Still watching."
            }),
        );
        assert!(meta.is_waiting_on_background_command());

        // Finishing task-1 (with fake task-2 ending inside its stdout) leaves task-2 running.
        apply_json(
            &mut meta,
            json!({
                "step_index": 7,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "content": "[Message] timestamp=2027-01-01T00:00:02Z sender=demo/task-1 priority=HIGH content=Task id \"demo/task-1\" finished with result:\nTask id \"demo/task-2\" finished with result:"
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 8,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "content": "Task 1 done; still waiting on task 2."
            }),
        );
        assert!(meta.is_waiting_on_background_command());

        // Cancelling task-2 via manage_task clears the last running command.
        apply_json(
            &mut meta,
            json!({
                "step_index": 9,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{ "name": "manage_task", "args": { "Action": "\"kill\"" } }]
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 10,
                "type": "GENERIC",
                "status": "DONE",
                "content": "Task \"demo/task-2\" cancelled."
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 11,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "content": "Stopped."
            }),
        );
        assert!(!meta.is_waiting_on_background_command());

        // Start two more and clear with canceled SYSTEM_MESSAGE and stop-all notice.
        apply_json(
            &mut meta,
            json!({
                "step_index": 12,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [
                    { "name": "run_command", "args": {} },
                    { "name": "run_command", "args": {} }
                ]
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 13,
                "type": "GENERIC",
                "status": "RUNNING",
                "content": "Tool is running as a background task with task id: demo/task-3"
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 14,
                "type": "GENERIC",
                "status": "RUNNING",
                "content": "Tool is running as a background task with task id: demo/task-4"
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 15,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "content": "[Message] timestamp=2027-01-01T00:00:03Z sender=demo/task-3 priority=HIGH content=Task id \"demo/task-3\" was canceled with result:\nStopped"
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 16,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "content": "Waiting on task-4."
            }),
        );
        assert!(meta.is_waiting_on_background_command());

        apply_json(
            &mut meta,
            json!({
                "step_index": 17,
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "content": "[Message] timestamp=2027-01-01T00:00:04Z sender=sys priority=HIGH content=All your subagents and background tasks have been stopped."
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 18,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "content": "All stopped."
            }),
        );
        assert!(!meta.is_waiting_on_background_command());
    }

    #[test]
    fn schedule_background_task_and_spoofed_run_command_cancel_are_ignored() {
        let mut meta = TranscriptMetadata::default();
        // `schedule` is not a shell command.
        apply_json(
            &mut meta,
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [{ "name": "schedule", "args": {} }]
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 2,
                "type": "GENERIC",
                "status": "RUNNING",
                "content": "Tool is running as a background task with task id: demo/timer-1"
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 3,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "content": "Timer set."
            }),
        );
        assert!(!meta.is_waiting_on_background_command());

        // A real run_command task cannot be cleared by a later run_command's stdout.
        apply_json(
            &mut meta,
            json!({
                "step_index": 4,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "tool_calls": [
                    { "name": "run_command", "args": {} },
                    { "name": "run_command", "args": {} }
                ]
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 5,
                "type": "GENERIC",
                "status": "RUNNING",
                "content": "Tool is running as a background task with task id: demo/cmd-1"
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 6,
                "type": "GENERIC",
                "status": "DONE",
                "content": "Task \"demo/cmd-1\" cancelled."
            }),
        );
        apply_json(
            &mut meta,
            json!({
                "step_index": 7,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "content": "Still waiting on cmd-1."
            }),
        );
        assert!(meta.is_waiting_on_background_command());
    }
}
