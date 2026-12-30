//! Sessions: their status, usage and snapshot, how one is identified, and how the dashboard asks
//! a plugin for its sessions.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Canonical session status displayed on each dashboard tile.
///
/// Serialized as the exact lowercase strings shown on the tiles. Deserialization also accepts
/// a few common aliases so plugins can report their native vocabulary.
///
/// ```
/// use panoptes_dash_protocol::SessionStatus;
///
/// let json = serde_json::to_string(&SessionStatus::WaitingForInput).unwrap();
/// assert_eq!(json, r#""waiting for input""#);
///
/// let status: SessionStatus = serde_json::from_str(r#""busy""#).unwrap();
/// assert_eq!(status, SessionStatus::Working);
///
/// // A status this version does not know decodes as `Unknown` instead of failing.
/// let status: SessionStatus = serde_json::from_str(r#""compacting""#).unwrap();
/// assert_eq!(status, SessionStatus::Unknown);
/// ```
///
/// New statuses may be added in later protocol versions, so the enum is `#[non_exhaustive]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[non_exhaustive]
pub enum SessionStatus {
    /// Blocked on the user: a question, a permission prompt, or a confirmation dialog.
    ///
    /// Also accepts `"waiting_for_input"` and `"waiting"`.
    #[serde(
        rename = "waiting for input",
        alias = "waiting_for_input",
        alias = "waiting"
    )]
    WaitingForInput,
    /// Actively generating or running tools. Also accepts `"busy"` and `"running"`.
    #[serde(rename = "working", alias = "busy", alias = "running")]
    Working,
    /// Open, but not doing anything.
    #[serde(rename = "idle")]
    Idle,
    /// The session has ended. Also accepts `"closed"`.
    #[serde(rename = "close", alias = "closed")]
    Close,
    /// A status this version of the protocol does not know, e.g. one added by a newer plugin.
    ///
    /// Any unrecognized status string decodes to this variant (serialized as `"unknown"`), so
    /// one unexpected value no longer fails a whole snapshot. The session counts as open.
    #[serde(rename = "unknown", other)]
    Unknown,
}

impl SessionStatus {
    /// Exact lowercase status string required by the dashboard tiles and API.
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionStatus::Close => "close",
            SessionStatus::Idle => "idle",
            SessionStatus::Working => "working",
            SessionStatus::WaitingForInput => "waiting for input",
            SessionStatus::Unknown => "unknown",
        }
    }

    /// Returns true if the session is currently open (not `close`); an
    /// [`Unknown`](SessionStatus::Unknown) status counts as open.
    pub fn is_open(&self) -> bool {
        !matches!(self, SessionStatus::Close)
    }
}

impl std::fmt::Display for SessionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Normalized context size, cumulative token usage, and estimated cost for a session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionUsage {
    /// Tokens currently in the context window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    /// Size of the model's context window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_limit_tokens: Option<u64>,
    /// Total tokens processed over the whole session (all categories below).
    pub total_tokens: u64,
    /// Uncached input tokens.
    #[serde(default)]
    pub input_tokens: u64,
    /// Output tokens.
    #[serde(default)]
    pub output_tokens: u64,
    /// Input tokens served from the prompt cache.
    #[serde(default)]
    pub cache_read_tokens: u64,
    /// Input tokens written to the prompt cache.
    #[serde(default)]
    pub cache_creation_tokens: u64,
    /// Estimated cost of the session so far, in US dollars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// Model identifier the usage was measured for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Normalized snapshot of a single coding-agent session.
///
/// Only the identifiers, `title`, `status` and `updated_at_ms` are required on the wire:
///
/// ```
/// use panoptes_dash_protocol::{SessionSnapshot, SessionStatus};
///
/// let session: SessionSnapshot = serde_json::from_str(
///     r#"{
///         "session_id": "s-1",
///         "agent_id": "my-agent",
///         "agent_display_name": "My Agent",
///         "title": "Fix the login bug",
///         "status": "idle",
///         "updated_at_ms": 1700000000000
///     }"#,
/// )
/// .unwrap();
/// assert_eq!(session.status, SessionStatus::Idle);
/// assert_eq!(session.pid, None);
///
/// let round_trip: SessionSnapshot =
///     serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
/// assert_eq!(round_trip, session);
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    /// Identifier of the session, unique within its agent.
    pub session_id: String,
    /// Identifier of the agent that owns the session; matches
    /// [`ProviderManifest::agent_id`](crate::ProviderManifest::agent_id).
    pub agent_id: String,
    /// Human-readable agent name shown on the tile.
    pub agent_display_name: String,
    /// Short summary of what the session is about.
    pub title: String,
    /// Current status.
    pub status: SessionStatus,
    /// Extra detail about the status, e.g. `"permission prompt"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
    /// Pending question the agent asked the user that needs an answer, if any.
    ///
    /// Populated for explicit question tools (such as `ask_question` / `AskUserQuestion`) and
    /// for plain-text questions where the agent finished its turn waiting for the user's reply
    /// without requiring a tool output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_question: Option<String>,
    /// Working directory of the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Process ID of the agent, for display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// When the session started, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
    /// When the session last changed, in milliseconds since the Unix epoch.
    pub updated_at_ms: u64,
    /// Name other sessions use to address this one in cross-session messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_name: Option<String>,
    /// Communication cluster the session belongs to; assigned by the dashboard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    /// Context size, token usage and cost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<SessionUsage>,
    /// Free-form, agent-specific extra fields.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, serde_json::Value>,
}

/// Identifies a specific session endpoint inside a communication link or group.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SessionEndpoint {
    /// Agent that owns the session.
    pub agent_id: String,
    /// Session identifier, unique within its agent.
    pub session_id: String,
}

/// Parameters sent with `agent.list_sessions`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListSessionsParams {
    /// Also report sessions that closed within this many hours (`0`: open sessions only).
    #[serde(default)]
    pub recent_hours: u64,
}

/// Result returned by `agent.list_sessions`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ListSessionsResult {
    /// The plugin's sessions.
    pub sessions: Vec<SessionSnapshot>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{full_session, round_trip, session};
    use rstest::rstest;
    use serde_json::json;

    #[rstest]
    #[case(SessionStatus::WaitingForInput, "waiting for input")]
    #[case(SessionStatus::Working, "working")]
    #[case(SessionStatus::Idle, "idle")]
    #[case(SessionStatus::Close, "close")]
    #[case(SessionStatus::Unknown, "unknown")]
    fn status_wire_string_matches_as_str_and_display(
        #[case] status: SessionStatus,
        #[case] wire: &str,
    ) {
        assert_eq!(serde_json::to_value(status).unwrap(), json!(wire));
        assert_eq!(status.as_str(), wire);
        assert_eq!(status.to_string(), wire);
    }

    #[rstest]
    #[case("waiting_for_input", SessionStatus::WaitingForInput)]
    #[case("waiting", SessionStatus::WaitingForInput)]
    #[case("busy", SessionStatus::Working)]
    #[case("running", SessionStatus::Working)]
    #[case("closed", SessionStatus::Close)]
    fn status_accepts_aliases_from_third_party_plugins(
        #[case] alias: &str,
        #[case] expected: SessionStatus,
    ) {
        let decoded: SessionStatus = serde_json::from_value(json!(alias)).unwrap();
        assert_eq!(decoded, expected);
    }

    #[rstest]
    #[case::explicit("unknown")]
    #[case::from_a_newer_plugin("compacting")]
    #[case::empty("")]
    fn status_decodes_unrecognized_strings_as_unknown(#[case] raw: &str) {
        let decoded: SessionStatus = serde_json::from_value(json!(raw)).unwrap();
        assert_eq!(decoded, SessionStatus::Unknown);
    }

    #[test]
    fn status_still_rejects_non_strings() {
        assert!(serde_json::from_value::<SessionStatus>(json!(3)).is_err());
    }

    #[test]
    fn one_unknown_status_no_longer_fails_a_whole_snapshot() {
        let mut first = serde_json::to_value(session("1", SessionStatus::Working)).unwrap();
        let mut second = serde_json::to_value(session("2", SessionStatus::Idle)).unwrap();
        first["status"] = json!("thinking-hard");
        second["status"] = json!("idle");
        let result: ListSessionsResult =
            serde_json::from_value(json!({ "sessions": [first, second] })).unwrap();
        let statuses: Vec<_> = result.sessions.iter().map(|s| s.status).collect();
        assert_eq!(statuses, vec![SessionStatus::Unknown, SessionStatus::Idle]);
    }

    #[rstest]
    #[case(SessionStatus::WaitingForInput, true)]
    #[case(SessionStatus::Working, true)]
    #[case(SessionStatus::Idle, true)]
    #[case(SessionStatus::Close, false)]
    #[case(SessionStatus::Unknown, true)]
    fn status_is_open_for_everything_but_close(#[case] status: SessionStatus, #[case] open: bool) {
        assert_eq!(status.is_open(), open);
    }

    #[test]
    fn status_orders_by_urgency() {
        assert!(SessionStatus::WaitingForInput < SessionStatus::Working);
        assert!(SessionStatus::Working < SessionStatus::Idle);
        assert!(SessionStatus::Idle < SessionStatus::Close);
    }

    #[test]
    fn session_snapshot_with_every_field_round_trips() {
        let session = full_session();
        assert_eq!(round_trip(&session), session);
    }

    #[test]
    fn session_snapshot_deserializes_without_optional_fields() {
        let decoded: SessionSnapshot = serde_json::from_value(json!({
            "session_id": "legacy-1",
            "agent_id": "opencode",
            "agent_display_name": "OpenCode",
            "title": "Legacy payload",
            "status": "idle",
            "updated_at_ms": 123
        }))
        .unwrap();
        assert_eq!(decoded.usage, None);
        assert!(decoded.metadata.is_empty());
    }

    #[test]
    fn session_snapshot_omits_unset_optional_fields() {
        let raw = serde_json::to_value(session("s1", SessionStatus::Idle)).unwrap();
        let keys: Vec<&str> = raw
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "agent_display_name",
                "agent_id",
                "session_id",
                "status",
                "title",
                "updated_at_ms"
            ]
        );
    }

    #[test]
    fn list_sessions_params_default_to_zero_hours() {
        let params: ListSessionsParams = serde_json::from_str("{}").unwrap();
        assert_eq!(params.recent_hours, 0);
    }
}
