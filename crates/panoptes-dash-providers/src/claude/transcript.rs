//! Session metadata folded from a transcript: identity, timing, title candidates, peer
//! messaging and usage.

use super::line::{Block, Content, EventKind, RawMessage, TranscriptLine, text_of};
use super::model_catalog::clean_model_name;
use super::peers::PeerActivity;
use super::usage::{TurnUsage, UsageLedger};
use panoptes_dash_core::provider_support::jsonl::LineSink;
use panoptes_dash_core::provider_support::process::validate_effort_level;
use panoptes_dash_core::provider_support::text::clean_non_empty;
use panoptes_dash_protocol::question::{extract_pending_question, normalize_question_text};
use panoptes_dash_protocol::title::{clean_prompt_title, contains_worker_registration};
use std::collections::HashMap;

/// An unanswered main-chain tool call recorded in a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingToolCall {
    pub name: String,
    pub started_at_ms: Option<u64>,
}

/// Everything the session list needs from one transcript.
#[derive(Debug, Default)]
pub(super) struct TranscriptMetadata {
    /// `sessionId` of the first line that has one.
    pub session_id: Option<String>,
    /// Latest working directory.
    pub cwd: Option<String>,
    /// Latest Claude Code version.
    pub version: Option<String>,
    /// Latest git branch.
    pub git_branch: Option<String>,
    /// First parseable timestamp.
    pub started_at_ms: Option<u64>,
    /// Latest timestamp.
    pub updated_at_ms: Option<u64>,
    pub titles: TitleSources,
    pub peers: PeerActivity,
    pub usage: UsageLedger,
    /// Pending `AskUserQuestion` tool call id, cleared when its `tool_result` or a new user
    /// prompt arrives.
    pub pending_question_tool_id: Option<String>,
    /// Pending question extracted from `AskUserQuestion` or a plain-text assistant reply.
    pub pending_question: Option<String>,
    /// Unanswered main-chain tool calls keyed by `tool_use.id`.
    pub pending_tool_calls: HashMap<String, PendingToolCall>,
}

/// Title candidates found in a transcript (see `snapshot::resolve_title` for precedence).
#[derive(Debug, Clone, Default)]
pub(super) struct TitleSources {
    pub custom_title: Option<String>,
    pub ai_title: Option<String>,
    pub summary: Option<String>,
    pub agent_name: Option<String>,
    pub last_prompt: Option<String>,
    pub first_user_prompt: Option<String>,
    pub started_with_worker_registration: bool,
    pub seen_first_user_prompt: bool,
    pub away_summary: Option<String>,
}

impl TitleSources {
    /// Whether the transcript holds a real conversation worth listing as a closed session:
    /// a prompt or a title. (An agent name or away summary alone is not enough.)
    pub fn has_conversation(&self) -> bool {
        self.first_user_prompt.is_some()
            || self.last_prompt.is_some()
            || self.ai_title.is_some()
            || self.custom_title.is_some()
            || self.summary.is_some()
    }
}

impl LineSink for TranscriptMetadata {
    type Line = TranscriptLine;

    fn parse(raw: &str) -> Option<Self::Line> {
        TranscriptLine::parse(raw)
    }

    fn apply(&mut self, mut line: TranscriptLine) {
        self.record_identity(&mut line);
        let ts_ms = self.record_timestamp(line.timestamp_ms());
        match line.kind() {
            EventKind::CustomTitle => {
                replace_if_some(&mut self.titles.custom_title, line.custom_title.as_deref());
            }
            EventKind::AiTitle => {
                replace_if_some(&mut self.titles.ai_title, line.ai_title.as_deref())
            }
            EventKind::Summary => {
                replace_if_some(&mut self.titles.summary, line.summary.as_deref())
            }
            EventKind::AgentName => {
                replace_if_some(&mut self.titles.agent_name, line.agent_name.as_deref());
            }
            EventKind::LastPrompt => {
                if let Some(prompt) = line.last_prompt.as_deref().and_then(clean_prompt_title) {
                    self.titles.last_prompt = Some(prompt);
                }
            }
            EventKind::AwaySummary => {
                let text = text_of(line.content.as_ref());
                replace_if_some(&mut self.titles.away_summary, text.as_deref());
            }
            EventKind::CompactBoundary => {
                if let Some(post) = line.compact_metadata.and_then(|m| m.post_tokens) {
                    self.usage.record_compaction(post);
                }
            }
            EventKind::ApiRequest => {
                if let Some(params) = &line.params {
                    self.usage.record_api_request(params);
                }
            }
            EventKind::CostState => self.usage.record_cost_state(
                line.total_cost_usd,
                line.model_usage.as_ref(),
                line.timestamp_ms().or(self.updated_at_ms),
            ),
            EventKind::QueueOperation => {}
            EventKind::Assistant => self.record_assistant(&line, ts_ms),
            EventKind::User => self.record_user(&line, ts_ms),
            EventKind::LocalCommand | EventKind::Other => {}
        }
    }
}

impl TranscriptMetadata {
    /// If every unanswered tool call is `Bash`, returns the earliest start timestamp among
    /// them (when all have timestamps). Returns `None` otherwise.
    pub fn oldest_pending_bash_ms(&self) -> Option<u64> {
        if self.pending_tool_calls.is_empty() {
            return None;
        }
        let mut oldest: Option<u64> = None;
        for call in self.pending_tool_calls.values() {
            if call.name != "Bash" {
                return None;
            }
            let ts = call.started_at_ms?;
            oldest = Some(oldest.map_or(ts, |prev| prev.min(ts)));
        }
        oldest
    }

    /// Session id is sticky (first wins); cwd, version and branch track the latest line.
    fn record_identity(&mut self, line: &mut TranscriptLine) {
        if self.session_id.is_none() {
            self.session_id = line.session_id.take();
        }
        replace_with_some(&mut self.cwd, line.cwd.take());
        replace_with_some(&mut self.version, line.version.take());
        replace_with_some(&mut self.git_branch, line.git_branch.take());
    }

    /// Extends the session's time span with `ts_ms` and returns the timestamp to use for
    /// the line: its own, else the latest seen so far (0 before any).
    fn record_timestamp(&mut self, ts_ms: Option<u64>) -> u64 {
        let Some(ts_ms) = ts_ms else {
            return self.updated_at_ms.unwrap_or(0);
        };
        self.started_at_ms.get_or_insert(ts_ms);
        self.updated_at_ms = Some(self.updated_at_ms.map_or(ts_ms, |prev| prev.max(ts_ms)));
        ts_ms
    }

    fn record_assistant(&mut self, line: &TranscriptLine, ts_ms: u64) {
        let Some(message) = &line.message else {
            return;
        };
        self.record_turn_usage(line, message);
        let content = message.content.as_ref().map(Content::of);
        let is_main_chain = !line.is_sidechain() && message.model.as_deref() != Some("<synthetic>");
        let call_ts_ms = line.timestamp_ms().or(self.updated_at_ms);
        let mut saw_tool_use = false;
        let mut ask_question_call: Option<(String, Option<String>)> = None;
        for block in content.into_iter().flat_map(Content::blocks) {
            if let Block::ToolUse(tool_use) = block {
                saw_tool_use = true;
                self.peers.record_tool_use(&tool_use, ts_ms);
                if is_main_chain {
                    if let Some(id) = tool_use.id.filter(|s| !s.is_empty()) {
                        self.pending_tool_calls
                            .entry(id.to_string())
                            .or_insert_with(|| PendingToolCall {
                                name: tool_use.name.unwrap_or("").to_string(),
                                started_at_ms: call_ts_ms,
                            });
                    }
                    if tool_use.name == Some("AskUserQuestion") {
                        let id = tool_use.id.unwrap_or_default().to_string();
                        let question = extract_claude_ask_question(tool_use.input);
                        ask_question_call = Some((id, question));
                    }
                }
            }
        }
        if !is_main_chain {
            return;
        }
        if let Some((id, question)) = ask_question_call {
            self.pending_question_tool_id = Some(id);
            self.pending_question = question;
        } else if saw_tool_use {
            self.pending_question = None;
        } else if self.pending_question_tool_id.is_none() {
            self.pending_question = content
                .and_then(Content::joined_text)
                .as_deref()
                .and_then(extract_pending_question);
        }
    }

    /// Records the turn's token usage. `<synthetic>` messages are local error placeholders
    /// with made-up usage, so they are ignored.
    fn record_turn_usage(&mut self, line: &TranscriptLine, message: &RawMessage) {
        if message.model.as_deref() == Some("<synthetic>") {
            return;
        }
        let Some(raw_usage) = &message.usage else {
            return;
        };
        let model = message.model.as_deref().and_then(clean_model_name);
        let effort = line
            .effort
            .as_deref()
            .and_then(|raw| validate_effort_level(raw).ok());
        let turn = TurnUsage::from_raw(
            raw_usage,
            model,
            effort,
            line.timestamp_ms().or(self.updated_at_ms),
        );
        let key = message
            .id
            .clone()
            .or_else(|| line.request_id.clone())
            .or_else(|| line.uuid.clone());
        self.usage.record_turn(key, turn, line.is_sidechain());
    }

    fn record_user(&mut self, line: &TranscriptLine, ts_ms: u64) {
        let Some(message) = &line.message else {
            return;
        };
        if message.is_from_assistant() {
            return;
        }
        let Some(content) = message.content.as_ref().map(Content::of) else {
            return;
        };
        if !line.is_meta()
            && let Some(raw) = content.joined_text()
        {
            if !self.titles.seen_first_user_prompt && !raw.trim().is_empty() {
                self.titles.seen_first_user_prompt = true;
                if contains_worker_registration(&raw) {
                    self.titles.started_with_worker_registration = true;
                }
            }
            if self.titles.first_user_prompt.is_none()
                && let Some(prompt) = clean_prompt_title(&raw)
            {
                self.titles.first_user_prompt = Some(prompt);
            }
        }
        let mut saw_human_text = false;
        match content {
            Content::Text(raw) => {
                if !line.is_meta() && !raw.trim().is_empty() {
                    saw_human_text = true;
                    self.peers.record_inbound(raw, ts_ms);
                }
            }
            Content::Blocks(_) => {
                for block in content.blocks() {
                    match block {
                        Block::Text(raw) => {
                            if !line.is_meta() && !raw.trim().is_empty() {
                                saw_human_text = true;
                                self.peers.record_inbound(raw, ts_ms);
                            }
                        }
                        Block::ToolResult(result) => {
                            if !line.is_sidechain() {
                                if let Some(id) = result.tool_use_id {
                                    self.pending_tool_calls.remove(id);
                                }
                                if self.pending_question_tool_id.as_deref().is_some_and(|id| {
                                    id.is_empty() || Some(id) == result.tool_use_id
                                }) {
                                    self.pending_question_tool_id = None;
                                    self.pending_question = None;
                                }
                            }
                            self.peers.record_tool_result(&result, ts_ms);
                        }
                        Block::ToolUse(_) | Block::Other => {}
                    }
                }
            }
            Content::Other => {}
        }
        if !line.is_sidechain() && saw_human_text {
            self.pending_question_tool_id = None;
            self.pending_question = None;
            self.pending_tool_calls.clear();
        }
    }
}

/// Extracts the first question string from Claude Code's `AskUserQuestion` tool input.
fn extract_claude_ask_question(input: Option<&serde_json::Value>) -> Option<String> {
    let input = input?;
    if let Some(questions) = input.get("questions").and_then(serde_json::Value::as_array) {
        for q in questions {
            if let Some(text) = q
                .get("question")
                .and_then(serde_json::Value::as_str)
                .and_then(normalize_question_text)
            {
                return Some(text);
            }
        }
    }
    input
        .get("question")
        .and_then(serde_json::Value::as_str)
        .and_then(normalize_question_text)
}

/// Replaces `slot` with the cleaned `raw` text, unless it is absent or blank.
fn replace_if_some(slot: &mut Option<String>, raw: Option<&str>) {
    replace_with_some(slot, raw.and_then(clean_non_empty));
}

/// Replaces `slot` with `value` unless `value` is `None`.
fn replace_with_some(slot: &mut Option<String>, value: Option<String>) {
    if value.is_some() {
        *slot = value;
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{apply_lines, arb_line};
    use super::*;
    use proptest::collection::vec;
    use proptest::prelude::*;
    use serde_json::{Value, json};

    fn metadata(lines: &[Value]) -> TranscriptMetadata {
        apply_lines(lines)
    }

    #[test]
    fn first_session_id_sticks() {
        let meta = metadata(&[json!({"sessionId": "a"}), json!({"sessionId": "b"})]);
        assert_eq!(meta.session_id.as_deref(), Some("a"));
    }

    #[test]
    fn cwd_version_and_branch_track_the_latest_line() {
        let meta = metadata(&[
            json!({"cwd": "/a", "version": "1", "gitBranch": "main"}),
            json!({"cwd": "/b", "version": "2", "gitBranch": "dev"}),
            json!({"type": "user"}),
        ]);
        assert_eq!(meta.cwd.as_deref(), Some("/b"));
        assert_eq!(meta.version.as_deref(), Some("2"));
        assert_eq!(meta.git_branch.as_deref(), Some("dev"));
    }

    #[test]
    fn timestamps_span_first_to_latest() {
        let meta = metadata(&[
            json!({"timestamp": "2026-12-02T12:00:05Z"}),
            json!({"timestamp": "2026-12-02T12:00:01Z"}),
            json!({"timestamp": "not a time"}),
        ]);
        assert_eq!(meta.started_at_ms, Some(1_796_212_805_000));
        assert_eq!(meta.updated_at_ms, Some(1_796_212_805_000));
    }

    #[test]
    fn records_explicit_title_events() {
        let meta = metadata(&[
            json!({"type": "custom-title", "customTitle": "  Custom  "}),
            json!({"type": "ai-title", "aiTitle": "AI"}),
            json!({"type": "summary", "summary": "Sum"}),
            json!({"type": "agent-name", "agentName": "Agent"}),
            json!({"type": "system", "subtype": "away_summary", "content": "Away"}),
        ]);
        assert_eq!(meta.titles.custom_title.as_deref(), Some("Custom"));
        assert_eq!(meta.titles.ai_title.as_deref(), Some("AI"));
        assert_eq!(meta.titles.summary.as_deref(), Some("Sum"));
        assert_eq!(meta.titles.agent_name.as_deref(), Some("Agent"));
        assert_eq!(meta.titles.away_summary.as_deref(), Some("Away"));
    }

    #[test]
    fn blank_titles_do_not_erase_earlier_ones() {
        let meta = metadata(&[
            json!({"type": "ai-title", "aiTitle": "Kept"}),
            json!({"type": "ai-title", "aiTitle": "   "}),
        ]);
        assert_eq!(meta.titles.ai_title.as_deref(), Some("Kept"));
    }

    #[test]
    fn slash_command_last_prompts_are_ignored() {
        let meta = metadata(&[
            json!({"type": "last-prompt", "lastPrompt": "real prompt"}),
            json!({"type": "last-prompt", "lastPrompt": "/login"}),
        ]);
        assert_eq!(meta.titles.last_prompt.as_deref(), Some("real prompt"));
    }

    #[test]
    fn worker_registration_first_prompt_is_skipped_in_favor_of_second_human_prompt() {
        let meta = metadata(&[
            json!({"type": "user", "message": {"role": "user", "content":
                "[Group Control Plane]\nYou are a worker session in the panoptes group \"Backend\"."}}),
            json!({"type": "ai-title", "aiTitle": "Register with panoptes control plane"}),
            json!({"type": "user", "message": {"role": "user", "content": "Fix the OAuth redirect"}}),
            json!({"type": "user", "message": {"role": "user", "content": "Add unit tests"}}),
        ]);
        assert!(meta.titles.started_with_worker_registration);
        assert_eq!(
            meta.titles.first_user_prompt.as_deref(),
            Some("Fix the OAuth redirect")
        );
    }

    #[test]
    fn worker_registration_with_initial_human_prompt_extracts_prefix() {
        let meta = metadata(&[
            json!({"type": "user", "message": {"role": "user", "content":
            "Refactor the router\n\n[Group Control Plane]\nYou are a worker session."}}),
        ]);
        assert!(meta.titles.started_with_worker_registration);
        assert_eq!(
            meta.titles.first_user_prompt.as_deref(),
            Some("Refactor the router")
        );
    }

    #[test]
    fn first_user_prompt_skips_meta_and_tool_results() {
        let meta = metadata(&[
            json!({"type": "user", "isMeta": true, "message": {"role": "user", "content": "meta"}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "content": "ignored"}
            ]}}),
            json!({"type": "user", "message": {"role": "user", "content": "Build   it"}}),
            json!({"type": "user", "message": {"role": "user", "content": "later"}}),
        ]);
        assert_eq!(meta.titles.first_user_prompt.as_deref(), Some("Build it"));
    }

    #[test]
    fn has_conversation_requires_a_prompt_or_title() {
        let agent_only = TitleSources {
            agent_name: Some("agent".into()),
            away_summary: Some("away".into()),
            ..TitleSources::default()
        };
        assert!(!agent_only.has_conversation());
        let with_prompt = TitleSources {
            last_prompt: Some("p".into()),
            ..TitleSources::default()
        };
        assert!(with_prompt.has_conversation());
    }

    #[test]
    fn synthetic_turns_are_not_counted() {
        let meta = metadata(&[json!({"type": "assistant", "message": {
            "id": "m", "model": "<synthetic>", "usage": {"input_tokens": 99999}
        }})]);
        assert!(!meta.usage.has_data());
    }

    #[test]
    fn usage_turn_key_falls_back_to_request_id_then_uuid() {
        let message = json!({"usage": {"input_tokens": 5}});
        let meta = metadata(&[
            json!({"type": "assistant", "requestId": "r1", "uuid": "u1", "message": message}),
            json!({"type": "assistant", "requestId": "r1", "uuid": "u2", "message": message}),
            json!({"type": "assistant", "uuid": "u3", "message": message}),
        ]);
        assert_eq!(meta.usage.session_totals().input, 10);
    }

    #[test]
    fn compaction_and_api_request_feed_usage() {
        let meta = metadata(&[
            json!({"type": "api-request",
                "params": {"model": "claude-opus-5-5", "betas": ["context-1m-x"]}}),
            json!({"type": "system", "subtype": "compact_boundary",
                "compactMetadata": {"postTokens": 42}}),
        ]);
        assert!(meta.usage.has_1m_beta);
        assert_eq!(meta.usage.last_model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(meta.usage.context_tokens, Some(42));
    }

    #[test]
    fn records_confirmed_panoptes_sends_and_inbound_messages() {
        let send = json!({
            "type": "tool_use", "id": "t1", "name": "Bash",
            "input": {"command": "panoptes send --from s1 s2 \"hi\""}
        });
        let meta = metadata(&[
            json!({"type": "assistant", "timestamp": "2026-12-02T12:00:00Z",
                "message": {"content": [send]}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": "Sent message to s2 (s2)"}
            ]}}),
            json!({"type": "user", "timestamp": "2026-12-02T12:00:05Z",
                "message": {"role": "user", "content":
                "[Panoptes Peer from antigravity/s2] reply"}}),
        ]);
        assert_eq!(meta.peers.confirmed_sends.len(), 1);
        assert_eq!(meta.peers.inbound.len(), 1);
        assert_eq!(meta.peers.inbound[0].ts_ms, 1_796_212_805_000);
    }

    #[test]
    fn ignores_claude_native_send_message_and_cross_session_xml() {
        let send = json!({
            "type": "tool_use", "id": "t1", "name": "SendMessage",
            "input": {"to": "peer", "message": "hi"}
        });
        let meta = metadata(&[
            json!({"type": "assistant", "timestamp": "2026-12-02T12:00:00Z",
                "message": {"content": [send]}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": "{\"success\":true}"}
            ]}}),
            json!({"type": "queue-operation", "content":
                "<cross-session-message from-name=\"peer\">\nreply\n</cross-session-message>"}),
        ]);
        assert!(meta.peers.confirmed_sends.is_empty());
        assert!(meta.peers.inbound.is_empty());
    }

    #[test]
    fn user_lines_written_by_the_assistant_are_ignored() {
        let meta =
            metadata(&[json!({"type": "user", "message": {"role": "assistant", "content": "x"}})]);
        assert_eq!(meta.titles.first_user_prompt, None);
    }

    #[test]
    fn plain_text_assistant_question_sets_and_clears_pending_question() {
        let meta = metadata(&[
            json!({"type": "user", "message": {"role": "user", "content": "Migrate the DB"}}),
            json!({"type": "assistant", "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "Should I run the migration against staging first?"}]
            }}),
        ]);
        assert_eq!(meta.pending_question_tool_id, None);
        assert_eq!(
            meta.pending_question.as_deref(),
            Some("Should I run the migration against staging first?")
        );

        // User answer clears the pending question.
        let cleared = metadata(&[
            json!({"type": "assistant", "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "Should I run the migration against staging first?"}]
            }}),
            json!({"type": "user", "message": {"role": "user", "content": "Yes, staging first."}}),
        ]);
        assert_eq!(cleared.pending_question, None);
    }

    #[test]
    fn ask_user_question_tool_tracks_id_and_clears_on_tool_result() {
        let ask = json!({
            "type": "tool_use",
            "id": "ask-1",
            "name": "AskUserQuestion",
            "input": {"questions": [{"question": "Which auth provider should I configure?"}]}
        });
        let meta = metadata(&[
            json!({"type": "assistant", "message": {"role": "assistant", "content": [ask.clone()]}}),
        ]);
        assert_eq!(meta.pending_question_tool_id.as_deref(), Some("ask-1"));
        assert_eq!(
            meta.pending_question.as_deref(),
            Some("Which auth provider should I configure?")
        );

        let answered = metadata(&[
            json!({"type": "assistant", "message": {"role": "assistant", "content": [ask]}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "ask-1", "content": "OAuth2"}
            ]}}),
        ]);
        assert_eq!(answered.pending_question_tool_id, None);
        assert_eq!(answered.pending_question, None);
    }

    #[test]
    fn sidechain_questions_do_not_set_parent_pending_question() {
        let meta = metadata(&[json!({
            "type": "assistant",
            "isSidechain": true,
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "Should I inspect another file?"}]
            }
        })]);
        assert_eq!(meta.pending_question, None);
    }

    #[test]
    fn tracks_unanswered_bash_calls_and_clears_on_result_or_mixed_tools() {
        let bash1 = json!({
            "type": "tool_use", "id": "b1", "name": "Bash",
            "input": {"command": "cargo test"}
        });
        let bash2 = json!({
            "type": "tool_use", "id": "b2", "name": "Bash",
            "input": {"command": "cargo clippy"}
        });
        let read = json!({
            "type": "tool_use", "id": "r1", "name": "Read",
            "input": {"file_path": "/tmp/a.rs"}
        });
        // Two unanswered Bash calls -> returns oldest timestamp.
        let meta = metadata(&[
            json!({"type": "assistant", "timestamp": "2026-12-02T12:00:00Z",
                "message": {"content": [bash1.clone()]}}),
            json!({"type": "assistant", "timestamp": "2026-12-02T12:00:05Z",
                "message": {"content": [bash2.clone()]}}),
        ]);
        assert_eq!(meta.oldest_pending_bash_ms(), Some(1_796_212_800_000));

        // Mixed Bash + Read -> None while Read is unanswered, then Bash timestamp once Read finishes.
        let mixed = metadata(&[
            json!({"type": "assistant", "timestamp": "2026-12-02T12:00:00Z",
                "message": {"content": [bash1.clone(), read.clone()]}}),
        ]);
        assert_eq!(mixed.oldest_pending_bash_ms(), None);

        let after_read = metadata(&[
            json!({"type": "assistant", "timestamp": "2026-12-02T12:00:00Z",
                "message": {"content": [bash1.clone(), read]}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "r1", "content": "ok"}
            ]}}),
        ]);
        assert_eq!(after_read.oldest_pending_bash_ms(), Some(1_796_212_800_000));

        // Completing the Bash call clears it.
        let done = metadata(&[
            json!({"type": "assistant", "timestamp": "2026-12-02T12:00:00Z",
                "message": {"content": [bash1]}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "b1", "content": "ok"}
            ]}}),
        ]);
        assert_eq!(done.oldest_pending_bash_ms(), None);
    }

    #[test]
    fn effort_tracks_main_chain_changes_and_clears_when_missing() {
        let turn = |id: &str, model: &str, effort: Option<&str>, sidechain: bool| {
            let mut obj = json!({
                "type": "assistant",
                "isSidechain": sidechain,
                "message": {
                    "id": id,
                    "model": model,
                    "usage": {"input_tokens": 10}
                }
            });
            if let Some(level) = effort {
                obj["effort"] = json!(level);
            }
            obj
        };

        // Initial turn sets model + effort.
        let mut meta = metadata(&[turn("m1", "claude-opus-5-6", Some("high"), false)]);
        assert_eq!(meta.usage.last_model.as_deref(), Some("claude-opus-5-6"));
        assert_eq!(meta.usage.last_effort.as_deref(), Some("high"));

        // Subagent and <synthetic> lines leave main-chain model and effort untouched.
        for line in [
            turn("sub1", "claude-haiku-4-5", Some("low"), true),
            turn("syn1", "<synthetic>", Some("low"), false),
        ] {
            meta.apply(TranscriptLine::parse(&line.to_string()).unwrap());
        }
        assert_eq!(meta.usage.last_model.as_deref(), Some("claude-opus-5-6"));
        assert_eq!(meta.usage.last_effort.as_deref(), Some("high"));

        // Effort change on the same model updates last_effort.
        let line = turn("m2", "claude-opus-5-6", Some("xhigh"), false);
        meta.apply(TranscriptLine::parse(&line.to_string()).unwrap());
        assert_eq!(meta.usage.last_model.as_deref(), Some("claude-opus-5-6"));
        assert_eq!(meta.usage.last_effort.as_deref(), Some("xhigh"));

        // Model change with a new effort updates both.
        let line = turn("m3", "claude-sonnet-4-6", Some("medium"), false);
        meta.apply(TranscriptLine::parse(&line.to_string()).unwrap());
        assert_eq!(meta.usage.last_model.as_deref(), Some("claude-sonnet-4-6"));
        assert_eq!(meta.usage.last_effort.as_deref(), Some("medium"));

        // Reply without effort clears the old effort instead of pairing it with the new reply.
        let line = turn("m4", "claude-sonnet-4-6", None, false);
        meta.apply(TranscriptLine::parse(&line.to_string()).unwrap());
        assert_eq!(meta.usage.last_model.as_deref(), Some("claude-sonnet-4-6"));
        assert_eq!(meta.usage.last_effort, None);
    }

    proptest! {
        /// Whatever a transcript line contains, folding it in never panics.
        #[test]
        fn applying_arbitrary_lines_never_panics(lines in vec(arb_line(), 0..8)) {
            let mut meta = TranscriptMetadata::default();
            for raw in lines {
                if let Some(line) = TranscriptLine::parse(&raw) {
                    meta.apply(line);
                }
            }
        }
    }
}
