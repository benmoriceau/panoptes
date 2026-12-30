//! Cross-session peer link tracking for Claude Code sessions using the `panoptes` protocol.
//!
//! Only `panoptes`-protocol evidence is recorded:
//! - confirmed outbound `Bash` calls invoking `panoptes send [--from <id>] <target> <message>`;
//! - inbound `[Panoptes Peer from <agent_id>/<session_id>]` envelopes delivered to the session.
//!
//! Claude-specific messaging transports (`SendMessage`, `/tmp/cc-socks`, `<cross-session-message>`,
//! `ListAgents`) are intentionally ignored.

use super::AGENT_ID;
use super::line::{ToolResult, ToolUse, text_of};
use crate::panoptes_peers::{
    BodyHash, PanoptesInbound, PanoptesOutbound, PanoptesPeerSession, compute_links as compute,
};
use panoptes_dash_protocol::peer::{
    parse_panoptes_send_command, parse_peer_message, peer_message_summary,
};
use panoptes_dash_protocol::{SessionEndpoint, SessionLink};
use std::collections::{HashMap, HashSet};

/// Panoptes-protocol peer messaging observed in one Claude Code transcript.
#[derive(Debug, Default)]
pub(super) struct PeerActivity {
    /// Pending `Bash` `panoptes send` invocations awaiting their tool result, by tool-use id.
    pending_sends: HashMap<String, PanoptesOutbound>,
    /// Confirmed outbound `panoptes send` invocations.
    pub confirmed_sends: Vec<PanoptesOutbound>,
    /// Deduplicated inbound `[Panoptes Peer from ...]` deliveries.
    pub inbound: Vec<PanoptesInbound>,
    seen_inbound: HashSet<(SessionEndpoint, BodyHash)>,
}

impl PeerActivity {
    /// Records a `Bash` tool call when its command invokes `panoptes send`.
    /// Calls without a tool-use id are ignored because their outcome cannot be confirmed.
    pub fn record_tool_use(&mut self, tool_use: &ToolUse<'_>, ts_ms: u64) {
        if tool_use.name != Some("Bash") {
            return;
        }
        let (Some(id), Some(command)) = (tool_use.id, tool_use.input_str("command")) else {
            return;
        };
        let Some(call) = parse_panoptes_send_command(command) else {
            return;
        };
        self.pending_sends.insert(
            id.to_string(),
            PanoptesOutbound {
                target_query: call.target,
                summary: peer_message_summary(&call.message),
                body_hash: BodyHash::of(&call.message),
                ts_ms,
            },
        );
    }

    /// Confirms a pending `panoptes send` call unless its tool result reported an error.
    pub fn record_tool_result(&mut self, result: &ToolResult<'_>, ts_ms: u64) {
        let Some(id) = result.tool_use_id else {
            return;
        };
        let Some(pending) = self.pending_sends.remove(id) else {
            return;
        };
        if result.is_error {
            return;
        }
        if let Some(text) = text_of(result.content)
            && text.trim_start().starts_with("Error:")
        {
            return;
        }
        self.confirmed_sends.push(PanoptesOutbound {
            ts_ms: ts_ms.max(pending.ts_ms),
            ..pending
        });
    }

    /// Records an inbound message if `raw` is a `[Panoptes Peer from ...]` envelope not seen
    /// before.
    pub fn record_inbound(&mut self, raw: &str, ts_ms: u64) {
        let Some(envelope) = parse_peer_message(raw) else {
            return;
        };
        let body_hash = BodyHash::of(&envelope.body);
        if !self.seen_inbound.insert((envelope.from.clone(), body_hash)) {
            return;
        }
        self.inbound.push(PanoptesInbound {
            from: envelope.from,
            summary: peer_message_summary(&envelope.body),
            body_hash,
            ts_ms,
        });
    }
}

/// Everything known about one Claude Code session for panoptes link detection.
#[derive(Debug, Clone, Copy)]
pub(super) struct PeerSession<'a> {
    pub session_id: &'a str,
    pub activity: Option<&'a PeerActivity>,
}

/// Computes canonical [`SessionLink`]s across `sessions` using only panoptes-protocol activity.
pub(super) fn compute_links(sessions: &[PeerSession<'_>]) -> Vec<SessionLink> {
    let entries: Vec<PanoptesPeerSession<'_>> = sessions
        .iter()
        .map(|s| PanoptesPeerSession {
            session_id: s.session_id,
            outbound: s.activity.map_or(&[], |a| a.confirmed_sends.as_slice()),
            inbound: s.activity.map_or(&[], |a| a.inbound.as_slice()),
        })
        .collect();
    compute(AGENT_ID, &entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_protocol::LinkDirection;
    use serde_json::json;

    fn bash_tool_use<'a>(id: &'a str, input: &'a serde_json::Value) -> ToolUse<'a> {
        ToolUse {
            id: Some(id),
            name: Some("Bash"),
            input: Some(input),
        }
    }

    fn tool_result<'a>(
        id: &'a str,
        content: &'a serde_json::Value,
        is_error: bool,
    ) -> ToolResult<'a> {
        ToolResult {
            tool_use_id: Some(id),
            content: Some(content),
            is_error,
        }
    }

    #[test]
    fn confirms_successful_panoptes_send_and_drops_failed_ones() {
        let mut activity = PeerActivity::default();
        let ok_cmd = json!({ "command": r#"panoptes send --from s1 s2 "Run tests""# });
        let err_cmd = json!({ "command": r#"panoptes send --from s1 s3 "Should drop""# });
        let stderr_cmd = json!({ "command": r#"panoptes send --from s1 s4 "CLI error""# });

        activity.record_tool_use(&bash_tool_use("t1", &ok_cmd), 10);
        activity.record_tool_result(
            &tool_result("t1", &json!("Sent message to s2 (s2) via tmux %1"), false),
            20,
        );
        activity.record_tool_use(&bash_tool_use("t2", &err_cmd), 30);
        activity.record_tool_result(&tool_result("t2", &json!("exit 1"), true), 40);
        activity.record_tool_use(&bash_tool_use("t3", &stderr_cmd), 50);
        activity.record_tool_result(
            &tool_result("t3", &json!("Error: session is closed"), false),
            60,
        );

        assert_eq!(activity.confirmed_sends.len(), 1);
        assert_eq!(activity.confirmed_sends[0].target_query, "s2");
        assert_eq!(
            activity.confirmed_sends[0].summary.as_deref(),
            Some("Run tests")
        );
        assert_eq!(activity.confirmed_sends[0].ts_ms, 20);
    }

    #[test]
    fn ignores_claude_native_send_message_and_cross_session_xml() {
        let mut activity = PeerActivity::default();
        let native_send = json!({ "to": "peer-b", "message": "Native ping" });
        activity.record_tool_use(
            &ToolUse {
                id: Some("n1"),
                name: Some("SendMessage"),
                input: Some(&native_send),
            },
            10,
        );
        activity.record_tool_result(&tool_result("n1", &json!(r#"{"success":true}"#), false), 20);
        activity.record_inbound(
            "<cross-session-message from=\"uds:/tmp/cc-socks/1.sock\" from-name=\"peer-a\">hi</cross-session-message>",
            30,
        );
        assert!(activity.confirmed_sends.is_empty());
        assert!(activity.inbound.is_empty());
    }

    #[test]
    fn deduplicates_identical_inbound_panoptes_envelopes() {
        let mut activity = PeerActivity::default();
        let raw = "[Panoptes Peer from antigravity/agy-1] Check schema";
        activity.record_inbound(raw, 100);
        activity.record_inbound(raw, 200);
        assert_eq!(activity.inbound.len(), 1);
        assert_eq!(activity.inbound[0].from.agent_id, "antigravity");
        assert_eq!(activity.inbound[0].from.session_id, "agy-1");
    }

    #[test]
    fn computes_cross_agent_and_same_agent_links() {
        let mut s1 = PeerActivity::default();
        let cmd = json!({ "command": r#"panoptes send --from s1 s2 "Ping""# });
        s1.record_tool_use(&bash_tool_use("t1", &cmd), 10);
        s1.record_tool_result(&tool_result("t1", &json!("Sent message to s2"), false), 15);
        s1.record_inbound("[Panoptes Peer from antigravity/agy-1] Hello", 25);

        let s2 = PeerActivity::default();
        let links = compute_links(&[
            PeerSession {
                session_id: "s1",
                activity: Some(&s1),
            },
            PeerSession {
                session_id: "s2",
                activity: Some(&s2),
            },
        ]);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].source.agent_id, "antigravity");
        assert_eq!(links[0].target.session_id, "s1");
        assert_eq!(links[1].source.session_id, "s1");
        assert_eq!(links[1].target.session_id, "s2");
        assert_eq!(links[1].direction, LinkDirection::SourceToTarget);
    }
}
