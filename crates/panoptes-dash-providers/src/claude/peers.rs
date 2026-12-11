//! Cross-session (peer) messaging between Claude Code sessions.
//!
//! A sender's transcript holds a `SendMessage` tool call and, later, its tool result; the
//! receiver's transcript holds a `<cross-session-message from=… from-name=…>` delivery.
//! Messages are matched across transcripts by a hash of their whitespace-normalized body,
//! which also deduplicates a delivery that appears twice (queue operation + meta line).

use super::AGENT_ID;
use super::line::{ToolResult, ToolUse, text_of};
use panoptes_dash_core::provider_support::text::{
    clean_non_empty, extract_xml_attr, normalize_whitespace, truncate_chars,
};
use panoptes_dash_protocol::{LinkDirection, SessionEndpoint, SessionLink};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// Directory where Claude Code creates per-process messaging sockets.
const SOCKET_DIR: &str = "/tmp/cc-socks";

/// Maximum characters of a message's first line kept as its summary.
const SUMMARY_CHARS: usize = 100;

/// Hash of a whitespace-normalized message body. Only compared within one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct BodyHash(u64);

impl BodyHash {
    /// Hashes `body` after normalizing whitespace, so formatting differences between the
    /// sender's and receiver's copies do not matter.
    pub fn of(body: &str) -> Self {
        let mut hasher = DefaultHasher::new();
        normalize_whitespace(body).hash(&mut hasher);
        Self(hasher.finish())
    }
}

/// A `<cross-session-message>` delivered to a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CrossSessionMessage {
    /// `from` attribute: the sender's socket URI, e.g. `uds:/tmp/cc-socks/123.sock`.
    pub from: Option<String>,
    /// `from-name` attribute: the sender's peer name.
    pub from_name: Option<String>,
    /// Trimmed, non-empty body.
    pub body: String,
}

impl CrossSessionMessage {
    /// Finds and parses the first `<cross-session-message …>…</cross-session-message>` in
    /// `raw`. `None` when there is none, it is unterminated, or its body is blank.
    pub fn parse(raw: &str) -> Option<Self> {
        let start = raw.find("<cross-session-message")?;
        let after_open = &raw[start..];
        let header_len = after_open.find('>')?;
        let header = &after_open[..header_len];
        let body_start = start + header_len + 1;
        let body_len = raw[body_start..].find("</cross-session-message>")?;
        let body = raw[body_start..body_start + body_len].trim();
        if body.is_empty() {
            return None;
        }
        Some(Self {
            from: extract_xml_attr(header, "from"),
            from_name: extract_xml_attr(header, "from-name"),
            body: body.to_string(),
        })
    }

    /// The sender label shown in the conversation: name, else socket, else `peer`.
    pub fn sender_label(&self) -> &str {
        self.from_name
            .as_deref()
            .or(self.from.as_deref())
            .unwrap_or("peer")
    }
}

/// A message this session sent with the `SendMessage` tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OutboundMessage {
    /// Recipient as written by the model: a peer name, session id or socket URI.
    pub to: String,
    pub summary: Option<String>,
    pub body_hash: BodyHash,
    pub ts_ms: u64,
}

/// A message this session received from a peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct InboundMessage {
    pub from: Option<String>,
    pub from_name: Option<String>,
    pub summary: Option<String>,
    pub body_hash: BodyHash,
    pub ts_ms: u64,
}

/// Peer messaging observed in one transcript.
#[derive(Debug, Default)]
pub(super) struct PeerActivity {
    /// This session's own peer name, learned from a `ListAgents`-style tool result.
    pub inferred_peer_name: Option<String>,
    /// `SendMessage` calls awaiting their tool result, by tool-use id.
    pending_sends: HashMap<String, OutboundMessage>,
    /// Sends whose tool result reported success.
    pub confirmed_sends: Vec<OutboundMessage>,
    /// Deliveries received, deduplicated by body.
    pub inbound: Vec<InboundMessage>,
    seen_inbound: HashSet<BodyHash>,
}

impl PeerActivity {
    /// Records a `SendMessage` tool call; it counts once its tool result reports success.
    /// Calls without an id or recipient are ignored: they can never be confirmed.
    pub fn record_send_request(&mut self, tool_use: &ToolUse<'_>, ts_ms: u64) {
        if tool_use.name != Some("SendMessage") {
            return;
        }
        let (Some(id), Some(to)) = (tool_use.id, tool_use.input_str("to")) else {
            return;
        };
        let body = tool_use.input_str("message").unwrap_or("");
        let summary = tool_use
            .input_str("summary")
            .and_then(clean_non_empty)
            .or_else(|| first_line_summary(body));
        self.pending_sends.insert(
            id.to_string(),
            OutboundMessage {
                to: to.trim().to_string(),
                summary,
                body_hash: BodyHash::of(body),
                ts_ms,
            },
        );
    }

    /// Records a tool result: it may confirm a pending send or reveal this session's name.
    pub fn record_tool_result(&mut self, result: &ToolResult<'_>, ts_ms: u64) {
        let Some(text) = text_of(result.content) else {
            return;
        };
        if self.inferred_peer_name.is_none() {
            self.inferred_peer_name = infer_own_peer_name(&text);
        }
        if let Some(id) = result.tool_use_id
            && let Some(pending) = self.pending_sends.remove(id)
            && is_send_message_success(&text)
        {
            self.confirmed_sends.push(OutboundMessage {
                ts_ms: ts_ms.max(pending.ts_ms),
                ..pending
            });
        }
    }

    /// Records a delivery if `raw` contains a cross-session message not seen before.
    pub fn record_inbound(&mut self, raw: &str, ts_ms: u64) {
        let Some(message) = CrossSessionMessage::parse(raw) else {
            return;
        };
        let body_hash = BodyHash::of(&message.body);
        if !self.seen_inbound.insert(body_hash) {
            return;
        }
        self.inbound.push(InboundMessage {
            summary: first_line_summary(&message.body),
            from: message.from,
            from_name: message.from_name,
            body_hash,
            ts_ms,
        });
    }
}

/// Whether a `SendMessage` tool result reports success.
///
/// The result is normally JSON (`{"success":true,…}`); some versions wrap it in prose, so a
/// literal `"success":true` anywhere in the text also counts.
pub(super) fn is_send_message_success(raw_result: &str) -> bool {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw_result.trim())
        && let Some(ok) = value.get("success").and_then(serde_json::Value::as_bool)
    {
        return ok;
    }
    raw_result.contains("\"success\":true") || raw_result.contains("\"success\": true")
}

/// The first non-blank line of `body`, cleaned and truncated, as a message summary.
pub(super) fn first_line_summary(body: &str) -> Option<String> {
    body.lines()
        .find_map(clean_non_empty)
        .map(|line| truncate_chars(&line, SUMMARY_CHARS))
}

/// This session's peer name from a tool result starting `This session is <name> …`.
fn infer_own_peer_name(tool_result: &str) -> Option<String> {
    let rest = tool_result.strip_prefix("This session is ")?;
    rest.split(|c: char| c.is_whitespace() || c == '[')
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Peer identities remembered per session across polls, so links still resolve after the
/// session's `<pid>.json` is deleted on exit.
#[derive(Debug, Clone, Default)]
pub(super) struct KnownPeerAliases {
    pub peer_name: Option<String>,
    pub socket_path: Option<String>,
    pub pid: Option<u32>,
}

/// Everything known about one session for link detection.
#[derive(Debug, Clone, Copy)]
pub(super) struct PeerSession<'a> {
    pub session_id: &'a str,
    pub peer_name: Option<&'a str>,
    pub pid: Option<u32>,
    pub known: Option<&'a KnownPeerAliases>,
    pub activity: Option<&'a PeerActivity>,
}

/// Maps every name a session can be addressed by (session id, peer name, socket path or
/// `uds:` URI) to its session id.
#[derive(Debug, Default)]
struct AliasIndex(HashMap<String, String>);

impl AliasIndex {
    fn build(sessions: &[PeerSession<'_>], senders: &SenderIndex<'_>) -> Self {
        let mut index = Self::default();
        for session in sessions {
            index.add_session(session);
        }
        // A delivery whose body matches a known send identifies the sender's `from` and
        // `from-name`, even when its pid file is long gone.
        for session in sessions {
            for inbound in session.activity.into_iter().flat_map(|a| &a.inbound) {
                if let Some(sender) = senders.sender_of(inbound.body_hash) {
                    for alias in [&inbound.from, &inbound.from_name].into_iter().flatten() {
                        index.insert_if_absent(alias, sender);
                    }
                }
            }
        }
        index
    }

    fn add_session(&mut self, session: &PeerSession<'_>) {
        let sid = session.session_id;
        self.insert(sid, sid);
        if let Some(name) = session.peer_name {
            self.insert(name, sid);
        }
        if let Some(pid) = session.pid {
            self.insert_socket(&default_socket_path(pid), sid);
        }
        if let Some(known) = session.known {
            if let Some(name) = &known.peer_name {
                self.insert(name, sid);
            }
            if let Some(socket) = &known.socket_path {
                self.insert_socket(socket, sid);
            }
            if let Some(pid) = known.pid {
                self.insert_socket(&default_socket_path(pid), sid);
            }
        }
        if let Some(name) = session
            .activity
            .and_then(|a| a.inferred_peer_name.as_deref())
        {
            self.insert(name, sid);
        }
    }

    fn insert(&mut self, alias: &str, sid: &str) {
        self.0.insert(alias.to_string(), sid.to_string());
    }

    fn insert_if_absent(&mut self, alias: &str, sid: &str) {
        self.0
            .entry(alias.to_string())
            .or_insert_with(|| sid.to_string());
    }

    fn insert_socket(&mut self, socket_path: &str, sid: &str) {
        self.insert(&format!("uds:{socket_path}"), sid);
        self.insert(socket_path, sid);
    }

    /// The session addressed by `raw`, accepting `uds:`-prefixed socket URIs.
    fn resolve(&self, raw: &str) -> Option<&str> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.0
            .get(trimmed)
            .or_else(|| self.0.get(trimmed.strip_prefix("uds:")?))
            .map(String::as_str)
    }
}

fn default_socket_path(pid: u32) -> String {
    format!("{SOCKET_DIR}/{pid}.sock")
}

/// Maps the body of every confirmed send to the session that sent it (first sender wins).
#[derive(Debug, Default)]
struct SenderIndex<'a>(HashMap<BodyHash, &'a str>);

impl<'a> SenderIndex<'a> {
    fn build(sessions: &[PeerSession<'a>]) -> Self {
        let mut index = Self::default();
        for session in sessions {
            for send in session
                .activity
                .into_iter()
                .flat_map(|a| &a.confirmed_sends)
            {
                index.0.entry(send.body_hash).or_insert(session.session_id);
            }
        }
        index
    }

    fn sender_of(&self, body_hash: BodyHash) -> Option<&'a str> {
        self.0.get(&body_hash).copied()
    }
}

/// One message from one session to another, identified by its body.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct DirectedMessage {
    from: String,
    to: String,
    body_hash: BodyHash,
}

/// When a directed message was last seen, and its summary.
#[derive(Debug, Default)]
struct MessageSighting {
    ts_ms: u64,
    summary: Option<String>,
}

/// Detects links between `sessions` from their peer activity. Only messages between two
/// different sessions of the list count; each message counts once even when seen on both
/// sides. Links are sorted by most recent activity.
pub(super) fn compute_links(sessions: &[PeerSession<'_>]) -> Vec<SessionLink> {
    let senders = SenderIndex::build(sessions);
    let aliases = AliasIndex::build(sessions, &senders);
    let messages = collect_messages(sessions, &aliases, &senders);
    let mut links: Vec<SessionLink> = aggregate_pairs(messages)
        .into_iter()
        .map(|(pair, stats)| stats.into_link(pair))
        .collect();
    links.sort_by(|a, b| {
        b.last_activity_ms
            .cmp(&a.last_activity_ms)
            .then_with(|| a.source.session_id.cmp(&b.source.session_id))
            .then_with(|| a.target.session_id.cmp(&b.target.session_id))
    });
    links
}

fn collect_messages(
    sessions: &[PeerSession<'_>],
    aliases: &AliasIndex,
    senders: &SenderIndex<'_>,
) -> BTreeMap<DirectedMessage, MessageSighting> {
    let known: HashSet<&str> = sessions.iter().map(|s| s.session_id).collect();
    let is_link = |from: &str, to: &str| known.contains(from) && known.contains(to) && from != to;
    let mut messages: BTreeMap<DirectedMessage, MessageSighting> = BTreeMap::new();

    // Sender side first: its summary (the SendMessage `summary`) is the most descriptive.
    for session in sessions {
        let from = session.session_id;
        for send in session
            .activity
            .into_iter()
            .flat_map(|a| &a.confirmed_sends)
        {
            let Some(to) = aliases.resolve(&send.to) else {
                continue;
            };
            if !is_link(from, to) {
                continue;
            }
            let sighting = messages
                .entry(directed(from, to, send.body_hash))
                .or_default();
            sighting.ts_ms = sighting.ts_ms.max(send.ts_ms);
            if send.summary.is_some() {
                sighting.summary.clone_from(&send.summary);
            }
        }
    }

    for session in sessions {
        let to = session.session_id;
        for inbound in session.activity.into_iter().flat_map(|a| &a.inbound) {
            let from = [&inbound.from, &inbound.from_name]
                .into_iter()
                .flatten()
                .find_map(|alias| aliases.resolve(alias))
                .or_else(|| senders.sender_of(inbound.body_hash));
            let Some(from) = from else {
                continue;
            };
            if !is_link(from, to) {
                continue;
            }
            let sighting = messages
                .entry(directed(from, to, inbound.body_hash))
                .or_default();
            sighting.ts_ms = sighting.ts_ms.max(inbound.ts_ms);
            if sighting.summary.is_none() {
                sighting.summary.clone_from(&inbound.summary);
            }
        }
    }
    messages
}

fn directed(from: &str, to: &str, body_hash: BodyHash) -> DirectedMessage {
    DirectedMessage {
        from: from.to_string(),
        to: to.to_string(),
        body_hash,
    }
}

/// Two sessions, ordered so that `low < high`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct SessionPair {
    low: String,
    high: String,
}

/// Message counts in each direction between a [`SessionPair`].
#[derive(Debug, Default)]
struct PairStats {
    low_to_high: usize,
    high_to_low: usize,
    last_activity_ms: u64,
    last_message_summary: Option<String>,
}

impl PairStats {
    fn into_link(self, pair: SessionPair) -> SessionLink {
        let (source, target, direction) = match (self.low_to_high > 0, self.high_to_low > 0) {
            (true, true) => (pair.low, pair.high, LinkDirection::Bidirectional),
            (true, false) => (pair.low, pair.high, LinkDirection::SourceToTarget),
            _ => (pair.high, pair.low, LinkDirection::SourceToTarget),
        };
        SessionLink {
            source: endpoint(source),
            target: endpoint(target),
            direction,
            message_count: self.low_to_high + self.high_to_low,
            last_message_summary: self.last_message_summary,
            last_activity_ms: self.last_activity_ms,
        }
    }
}

fn endpoint(session_id: String) -> SessionEndpoint {
    SessionEndpoint {
        agent_id: AGENT_ID.to_string(),
        session_id,
    }
}

fn aggregate_pairs(
    messages: BTreeMap<DirectedMessage, MessageSighting>,
) -> BTreeMap<SessionPair, PairStats> {
    let mut pairs: BTreeMap<SessionPair, PairStats> = BTreeMap::new();
    for (message, sighting) in messages {
        let low_to_high = message.from < message.to;
        let pair = if low_to_high {
            SessionPair {
                low: message.from,
                high: message.to,
            }
        } else {
            SessionPair {
                low: message.to,
                high: message.from,
            }
        };
        let stats = pairs.entry(pair).or_default();
        if low_to_high {
            stats.low_to_high += 1;
        } else {
            stats.high_to_low += 1;
        }
        if sighting.ts_ms >= stats.last_activity_ms {
            stats.last_activity_ms = sighting.ts_ms;
            if sighting.summary.is_some() {
                stats.last_message_summary = sighting.summary;
            }
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rstest::rstest;
    use serde_json::json;

    #[test]
    fn parses_sender_attributes_and_trimmed_body() {
        let raw = concat!(
            "<cross-session-message from=\"s1\" from-name=\"peer-1\">",
            "\nhello\n</cross-session-message>"
        );
        let parsed = CrossSessionMessage::parse(raw).unwrap();
        assert_eq!(parsed.from.as_deref(), Some("s1"));
        assert_eq!(parsed.from_name.as_deref(), Some("peer-1"));
        assert_eq!(parsed.body, "hello");
    }

    #[rstest]
    #[case::blank_body("<cross-session-message from=\"a\"></cross-session-message>")]
    #[case::unterminated("<cross-session-message from=\"a\">hi")]
    #[case::absent("just text")]
    fn rejects_incomplete_cross_session_messages(#[case] raw: &str) {
        assert_eq!(CrossSessionMessage::parse(raw), None);
    }

    #[rstest]
    #[case::name_first(Some("name"), Some("uds:/x"), "name")]
    #[case::socket_fallback(None, Some("uds:/x"), "uds:/x")]
    #[case::anonymous(None, None, "peer")]
    fn sender_label_precedence(
        #[case] from_name: Option<&str>,
        #[case] from: Option<&str>,
        #[case] expected: &str,
    ) {
        let message = CrossSessionMessage {
            from: from.map(str::to_string),
            from_name: from_name.map(str::to_string),
            body: "b".into(),
        };
        assert_eq!(message.sender_label(), expected);
    }

    #[rstest]
    #[case::json_true("{\"success\":true}", true)]
    #[case::json_false("{\"success\":false}", false)]
    #[case::prose_true("prefix \"success\": true suffix", true)]
    #[case::error_text("error sending", false)]
    fn detects_send_message_success(#[case] raw: &str, #[case] expected: bool) {
        assert_eq!(is_send_message_success(raw), expected);
    }

    #[test]
    fn body_hash_ignores_whitespace_differences() {
        assert_eq!(
            BodyHash::of("hello   world\n"),
            BodyHash::of(" hello world")
        );
    }

    #[test]
    fn summary_is_the_first_non_blank_line() {
        assert_eq!(
            first_line_summary("\n  \n first  line \nsecond").as_deref(),
            Some("first line")
        );
    }

    fn send_tool_use<'a>(id: &'a str, input: &'a serde_json::Value) -> ToolUse<'a> {
        ToolUse {
            id: Some(id),
            name: Some("SendMessage"),
            input: Some(input),
        }
    }

    fn tool_result<'a>(id: &'a str, content: &'a serde_json::Value) -> ToolResult<'a> {
        ToolResult {
            tool_use_id: Some(id),
            content: Some(content),
            is_error: false,
        }
    }

    #[test]
    fn successful_send_is_confirmed_with_the_later_timestamp() {
        let mut activity = PeerActivity::default();
        let input = json!({ "to": " peer-b ", "summary": "Plan", "message": "Body" });
        activity.record_send_request(&send_tool_use("t1", &input), 10);
        activity.record_tool_result(&tool_result("t1", &json!("{\"success\":true}")), 20);

        assert_eq!(
            activity.confirmed_sends,
            [OutboundMessage {
                to: "peer-b".into(),
                summary: Some("Plan".into()),
                body_hash: BodyHash::of("Body"),
                ts_ms: 20,
            }]
        );
    }

    #[test]
    fn failed_send_is_dropped() {
        let mut activity = PeerActivity::default();
        let input = json!({ "to": "x", "message": "m" });
        activity.record_send_request(&send_tool_use("t1", &input), 1);
        activity.record_tool_result(&tool_result("t1", &json!("{\"success\":false}")), 2);
        assert!(activity.confirmed_sends.is_empty());
    }

    #[test]
    fn send_summary_falls_back_to_the_first_body_line() {
        let mut activity = PeerActivity::default();
        let input = json!({ "to": "x", "message": "\nFirst line\nmore" });
        activity.record_send_request(&send_tool_use("t1", &input), 1);
        activity.record_tool_result(&tool_result("t1", &json!("{\"success\":true}")), 2);
        assert_eq!(
            activity.confirmed_sends[0].summary.as_deref(),
            Some("First line")
        );
    }

    #[test]
    fn infers_own_peer_name_from_a_tool_result() {
        let mut activity = PeerActivity::default();
        let content = json!("This session is minesweeper-b0 [abc] — peers:");
        activity.record_tool_result(&tool_result("t_la", &content), 1);
        assert_eq!(
            activity.inferred_peer_name.as_deref(),
            Some("minesweeper-b0")
        );
    }

    #[test]
    fn duplicate_deliveries_are_recorded_once() {
        let mut activity = PeerActivity::default();
        let raw = "<cross-session-message from-name=\"a\">\nhi\n</cross-session-message>";
        activity.record_inbound(raw, 1);
        activity.record_inbound(&format!("Another Claude session sent a message:\n{raw}"), 2);
        assert_eq!(activity.inbound.len(), 1);
    }

    fn alias_index(entries: &[(&str, &str)]) -> AliasIndex {
        AliasIndex(
            entries
                .iter()
                .map(|(alias, sid)| ((*alias).to_string(), (*sid).to_string()))
                .collect(),
        )
    }

    #[rstest]
    #[case::blank("", None)]
    #[case::peer_name("peer-a", Some("sid-2"))]
    #[case::uds_uri("uds:/tmp/1.sock", Some("sid-1"))]
    #[case::padded(" peer-a ", Some("sid-2"))]
    #[case::unknown("unknown", None)]
    fn resolves_aliases(#[case] raw: &str, #[case] expected: Option<&str>) {
        let index = alias_index(&[("/tmp/1.sock", "sid-1"), ("peer-a", "sid-2")]);
        assert_eq!(index.resolve(raw), expected);
    }

    fn session<'a>(sid: &'a str, activity: &'a PeerActivity) -> PeerSession<'a> {
        PeerSession {
            session_id: sid,
            peer_name: None,
            pid: None,
            known: None,
            activity: Some(activity),
        }
    }

    fn confirmed(to: &str, body: &str, ts_ms: u64) -> OutboundMessage {
        OutboundMessage {
            to: to.into(),
            summary: first_line_summary(body),
            body_hash: BodyHash::of(body),
            ts_ms,
        }
    }

    #[test]
    fn one_way_send_makes_a_source_to_target_link() {
        let sender = PeerActivity {
            confirmed_sends: vec![confirmed("b", "hello", 5)],
            ..PeerActivity::default()
        };
        let receiver = PeerActivity::default();
        let links = compute_links(&[session("a", &sender), session("b", &receiver)]);

        assert_eq!(links.len(), 1);
        assert_eq!(links[0].source.session_id, "a");
        assert_eq!(links[0].target.session_id, "b");
        assert_eq!(links[0].direction, LinkDirection::SourceToTarget);
        assert_eq!(links[0].last_message_summary.as_deref(), Some("hello"));
    }

    #[test]
    fn a_message_seen_on_both_sides_counts_once() {
        let sender = PeerActivity {
            confirmed_sends: vec![confirmed("b", "hello", 5)],
            ..PeerActivity::default()
        };
        let mut receiver = PeerActivity::default();
        receiver.record_inbound(
            "<cross-session-message from=\"uds:/gone.sock\">hello</cross-session-message>",
            6,
        );
        let links = compute_links(&[session("a", &sender), session("b", &receiver)]);

        assert_eq!(links[0].message_count, 1);
        assert_eq!(links[0].last_activity_ms, 6);
    }

    #[test]
    fn messages_to_unlisted_or_same_sessions_are_ignored() {
        let sender = PeerActivity {
            confirmed_sends: vec![confirmed("elsewhere", "x", 1), confirmed("a", "y", 2)],
            ..PeerActivity::default()
        };
        assert!(compute_links(&[session("a", &sender)]).is_empty());
    }

    #[test]
    fn known_socket_paths_resolve_after_the_pid_file_is_gone() {
        let sender = PeerActivity {
            confirmed_sends: vec![confirmed("uds:/tmp/cc-socks/42.sock", "ping", 1)],
            ..PeerActivity::default()
        };
        let receiver = PeerActivity::default();
        let known = KnownPeerAliases {
            pid: Some(42),
            ..KnownPeerAliases::default()
        };
        let receiver_session = PeerSession {
            known: Some(&known),
            ..session("b", &receiver)
        };
        assert_eq!(
            compute_links(&[session("a", &sender), receiver_session]).len(),
            1
        );
    }

    #[test]
    fn links_are_sorted_by_latest_activity() {
        let a = PeerActivity {
            confirmed_sends: vec![confirmed("b", "old", 1), confirmed("c", "new", 9)],
            ..PeerActivity::default()
        };
        let idle = PeerActivity::default();
        let links = compute_links(&[session("a", &a), session("b", &idle), session("c", &idle)]);
        let targets: Vec<&str> = links.iter().map(|l| l.target.session_id.as_str()).collect();
        assert_eq!(targets, ["c", "b"]);
    }

    proptest! {
        #[test]
        fn cross_session_parsing_never_panics(raw in ".*") {
            let _ = CrossSessionMessage::parse(&raw);
            let _ = CrossSessionMessage::parse(&format!("<cross-session-message {raw}"));
        }
    }
}
