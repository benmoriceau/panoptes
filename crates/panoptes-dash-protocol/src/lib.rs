//! Wire types and plugin SDK for the `panoptes` multi-agent session dashboard.
//!
//! External coding agents integrate with the dashboard as **stdio JSON-RPC 2.0 plugins**: the
//! dashboard spawns the plugin and exchanges newline-delimited JSON-RPC 2.0 messages over the
//! plugin's stdin and stdout. Rust plugins implement [`sdk::PluginHandler`] and call
//! [`sdk::run_stdio_plugin`]. Plugins written in other languages speak the same wire format
//! directly; [`methods`] lists the method names and [`error_codes`] the error codes.
//!
//! # Writing a plugin in Rust
//!
//! Implement [`sdk::PluginHandler`]; only [`manifest`](sdk::PluginHandler::manifest) and
//! [`list_sessions`](sdk::PluginHandler::list_sessions) are required. Every other method has a
//! default that tells the dashboard the feature is not available.
//!
//! ```
//! use panoptes_dash_protocol::sdk::{self, PluginError, PluginHandler};
//! use panoptes_dash_protocol::{
//!     JsonRpcRequest, ListSessionsParams, ListSessionsResult, PROTOCOL_VERSION, ProviderManifest,
//!     SessionSnapshot, SessionStatus, error_codes, methods,
//! };
//!
//! struct MyAgent;
//!
//! impl PluginHandler for MyAgent {
//!     fn manifest(&self) -> ProviderManifest {
//!         ProviderManifest {
//!             agent_id: "my-agent".into(),
//!             display_name: "My Agent".into(),
//!             protocol_version: PROTOCOL_VERSION.into(),
//!             supports_poll: true,
//!             supports_push: false,
//!             supports_send_message: false,
//!             supports_start_session: false,
//!             supports_resume_session: false,
//!             supports_restart_session: false,
//!             supports_model_selection: false,
//!             supports_set_title: false,
//!             supports_subagent_block: false,
//!         }
//!     }
//!
//!     fn list_sessions(
//!         &mut self,
//!         params: ListSessionsParams,
//!     ) -> Result<Vec<SessionSnapshot>, PluginError> {
//!         if params.recent_hours > 24 * 365 {
//!             return Err(PluginError::invalid_params("history is limited to one year"));
//!         }
//!         Ok(vec![SessionSnapshot {
//!             session_id: "s-1".into(),
//!             agent_id: "my-agent".into(),
//!             agent_display_name: "My Agent".into(),
//!             title: "Fix the login bug".into(),
//!             status: SessionStatus::Working,
//!             status_detail: None,
//!             waiting_kind: None,
//!             pending_question: None,
//!             cwd: Some("/src/app".into()),
//!             pid: None,
//!             started_at_ms: None,
//!             updated_at_ms: 1_700_000_000_000,
//!             peer_name: None,
//!             group_id: None,
//!             usage: None,
//!             metadata: Default::default(),
//!         }])
//!     }
//! }
//!
//! // `handle_request` runs one request through the same dispatcher as the stdio loop, which
//! // makes handlers easy to unit-test.
//! let request = JsonRpcRequest::new(1, methods::LIST_SESSIONS, None);
//! let response = sdk::handle_request(&mut MyAgent, request);
//! let result: ListSessionsResult = serde_json::from_value(response.result.unwrap()).unwrap();
//! assert_eq!(result.sessions[0].title, "Fix the login bug");
//!
//! // Methods the handler does not override answer "Method not found", which the dashboard
//! // reads as "feature not available".
//! let params = serde_json::json!({ "session_id": "s-1", "message": "hi" });
//! let request = JsonRpcRequest::new(2, methods::SEND_MESSAGE, Some(params));
//! let response = sdk::handle_request(&mut MyAgent, request);
//! assert_eq!(response.error.unwrap().code, error_codes::METHOD_NOT_FOUND);
//! ```
//!
//! A plugin's `main` hands the handler to the stdio loop, which returns once the dashboard
//! sends `agent.shutdown` or closes the plugin's stdin:
//!
//! ```no_run
//! # use panoptes_dash_protocol::sdk::{PluginError, PluginHandler};
//! # use panoptes_dash_protocol::{ListSessionsParams, ProviderManifest, SessionSnapshot};
//! # struct MyAgent;
//! # impl PluginHandler for MyAgent {
//! #     fn manifest(&self) -> ProviderManifest { unimplemented!() }
//! #     fn list_sessions(&mut self, _: ListSessionsParams)
//! #         -> Result<Vec<SessionSnapshot>, PluginError> { unimplemented!() }
//! # }
//! fn main() -> std::io::Result<()> {
//!     panoptes_dash_protocol::sdk::run_stdio_plugin(MyAgent)
//! }
//! ```
//!
//! Plugins must never print to stdout themselves: stdout carries the protocol. Log to stderr
//! or a file instead (the dashboard discards plugin stderr).

#![warn(missing_docs)]

pub mod peer;
pub mod question;
pub mod sdk;
pub mod title;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Current wire protocol version spoken between the dashboard core and plugins.
pub const PROTOCOL_VERSION: &str = "0.1.0";

/// JSON-RPC 2.0 method names.
///
/// The first group are requests the dashboard core sends to a plugin; the second group are
/// notifications a plugin sends to the core on its own.
pub mod methods {
    /// Core → plugin: returns the plugin's [`ProviderManifest`](crate::ProviderManifest).
    pub const HANDSHAKE: &str = "agent.handshake";
    /// Core → plugin: returns a [`ListSessionsResult`](crate::ListSessionsResult).
    pub const LIST_SESSIONS: &str = "agent.list_sessions";
    /// Core → plugin: returns a [`ListLinksResult`](crate::ListLinksResult).
    pub const LIST_LINKS: &str = "agent.list_links";
    /// Core → plugin: returns a [`GetConversationResult`](crate::GetConversationResult).
    pub const GET_CONVERSATION: &str = "agent.get_conversation";
    /// Core → plugin: returns a [`SendMessageResult`](crate::SendMessageResult).
    pub const SEND_MESSAGE: &str = "agent.send_message";
    /// Core → plugin: returns a [`StartSessionResult`](crate::StartSessionResult).
    pub const START_SESSION: &str = "agent.start_session";
    /// Core → plugin: returns a [`ResumeSessionResult`](crate::ResumeSessionResult).
    pub const RESUME_SESSION: &str = "agent.resume_session";
    /// Core → plugin: returns a [`RestartSessionResult`](crate::RestartSessionResult).
    pub const RESTART_SESSION: &str = "agent.restart_session";
    /// Core → plugin: returns a [`ListModelsResult`](crate::ListModelsResult).
    pub const LIST_MODELS: &str = "agent.list_models";
    /// Core → plugin: returns a [`SetModelResult`](crate::SetModelResult).
    pub const SET_MODEL: &str = "agent.set_model";
    /// Core → plugin: returns a [`SetTitleResult`](crate::SetTitleResult).
    pub const SET_TITLE: &str = "agent.set_title";
    /// Core → plugin: returns a [`ShutdownResult`](crate::ShutdownResult); the plugin then exits.
    pub const SHUTDOWN: &str = "agent.shutdown";

    /// Plugin → core: [`PluginNotification::SessionUpsert`](crate::PluginNotification).
    pub const SESSION_UPSERT: &str = "agent.session_upsert";
    /// Plugin → core: [`PluginNotification::SessionRemove`](crate::PluginNotification).
    pub const SESSION_REMOVE: &str = "agent.session_remove";
    /// Plugin → core: [`PluginNotification::SessionsSnapshot`](crate::PluginNotification).
    pub const SESSIONS_SNAPSHOT: &str = "agent.sessions_snapshot";
    /// Plugin → core: [`PluginNotification::LinksSnapshot`](crate::PluginNotification).
    pub const LINKS_SNAPSHOT: &str = "agent.links_snapshot";
    /// Plugin → core: [`PluginNotification::ConversationSnapshot`](crate::PluginNotification).
    pub const CONVERSATION_SNAPSHOT: &str = "agent.conversation_snapshot";
}

/// JSON-RPC 2.0 error codes used on the wire.
///
/// The `-32700..=-32600` range is defined by the JSON-RPC 2.0 specification. Plugins report
/// their own failures with [`SERVER_ERROR`](error_codes::SERVER_ERROR) or another code in
/// `-32099..=-32000`.
pub mod error_codes {
    /// The request line is not valid JSON.
    pub const PARSE_ERROR: i64 = -32700;
    /// The JSON is not a valid request object (missing `method`, bad `id`, wrong `jsonrpc`).
    pub const INVALID_REQUEST: i64 = -32600;
    /// The plugin does not implement the requested method.
    ///
    /// The dashboard treats this code as "feature not available" rather than as a failure.
    pub const METHOD_NOT_FOUND: i64 = -32601;
    /// The request's `params` are missing or do not match the method's parameter type.
    pub const INVALID_PARAMS: i64 = -32602;
    /// The plugin failed internally, for example while encoding its result.
    pub const INTERNAL_ERROR: i64 = -32603;
    /// A generic, implementation-defined failure reported by a plugin handler.
    pub const SERVER_ERROR: i64 = -32000;
}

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

/// Metadata describing an agent provider (built-in or 3rd-party plugin).
///
/// A plugin returns its manifest from `agent.handshake`. The capability flags are optional on
/// the wire:
///
/// ```
/// use panoptes_dash_protocol::ProviderManifest;
///
/// let manifest: ProviderManifest = serde_json::from_str(
///     r#"{"agent_id":"my-agent","display_name":"My Agent","protocol_version":"0.1.0"}"#,
/// )
/// .unwrap();
/// assert!(manifest.supports_poll);
/// assert!(!manifest.supports_push);
/// assert!(!manifest.supports_send_message);
/// assert!(!manifest.supports_start_session);
/// assert!(!manifest.supports_resume_session);
/// assert!(!manifest.supports_restart_session);
/// assert!(!manifest.supports_model_selection);
/// assert!(!manifest.supports_set_title);
/// assert!(!manifest.supports_subagent_block);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderManifest {
    /// Stable identifier of the agent, e.g. `"agent-alpha"`. Sessions carry the same value.
    pub agent_id: String,
    /// Human-readable agent name shown in the dashboard.
    pub display_name: String,
    /// Protocol version the plugin speaks; see [`PROTOCOL_VERSION`].
    pub protocol_version: String,
    /// The dashboard may call `agent.list_sessions`, `agent.list_links` and
    /// `agent.get_conversation`. Defaults to `true`.
    #[serde(default = "default_true")]
    pub supports_poll: bool,
    /// The plugin pushes notifications on its own. Defaults to `false`.
    #[serde(default)]
    pub supports_push: bool,
    /// The plugin implements `agent.send_message`. Defaults to `false`; the dashboard never
    /// sends messages to a plugin that leaves this unset.
    #[serde(default)]
    pub supports_send_message: bool,
    /// The plugin implements `agent.start_session`. Defaults to `false`; the dashboard only
    /// offers providers with this flag set in the "Start New Session" picker.
    #[serde(default)]
    pub supports_start_session: bool,
    /// The plugin implements `agent.resume_session`. Defaults to `false`; the dashboard only
    /// offers to resume the closed sessions of providers with this flag set.
    #[serde(default)]
    pub supports_resume_session: bool,
    /// The plugin implements `agent.restart_session`. Defaults to `false`; the dashboard only
    /// offers to restart sessions of providers with this flag set.
    #[serde(default)]
    pub supports_restart_session: bool,
    /// The plugin implements `agent.set_model` (and optionally `agent.list_models`). Defaults
    /// to `false`.
    #[serde(default)]
    pub supports_model_selection: bool,
    /// The plugin implements `agent.set_title`. Defaults to `false`.
    #[serde(default)]
    pub supports_set_title: bool,
    /// The agent itself enforces `allow_subagents: false` of [`StartSessionParams`]. Defaults to
    /// `false`: the user is then told that the rule is only in the prompt.
    #[serde(default)]
    pub supports_subagent_block: bool,
}

fn default_true() -> bool {
    true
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
    /// Reasoning effort level reported for the session's model, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// What kind of wait a session is in, refining [`SessionSnapshot::status`].
///
/// [`Self::Approval`] and [`Self::Choice`] apply only to [`SessionStatus::WaitingForInput`];
/// [`Self::Command`] applies only to [`SessionStatus::Working`]. The engine clears any other
/// combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum WaitingKind {
    /// Waiting for the user to approve a tool call, plan, or permission prompt.
    Approval,
    /// Waiting for the user to answer a question or choose an option.
    Choice,
    /// Waiting for a shell command to finish; no user action is required.
    Command,
    /// A kind this version of the protocol does not know (serialized as `"unknown"`).
    #[serde(other)]
    Unknown,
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
    /// Identifier of the agent that owns the session; matches [`ProviderManifest::agent_id`].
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
    /// What the session is waiting on, refining [`Self::status`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_kind: Option<WaitingKind>,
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

impl SessionSnapshot {
    /// Human-readable status label, returning `"waiting on command"` when a working session
    /// is waiting on a command and [`SessionStatus::as_str`] otherwise.
    pub fn status_label(&self) -> &'static str {
        if self.status == SessionStatus::Working && self.waiting_kind == Some(WaitingKind::Command)
        {
            "waiting on command"
        } else {
            self.status.as_str()
        }
    }
}

/// Identifies a specific session endpoint inside a communication link or group.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SessionEndpoint {
    /// Agent that owns the session.
    pub agent_id: String,
    /// Session identifier, unique within its agent.
    pub session_id: String,
}

/// Directionality of observed communication between two sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LinkDirection {
    /// Both sessions sent messages to each other.
    Bidirectional,
    /// Only the source sent messages to the target.
    SourceToTarget,
    /// A direction this version of the protocol does not know (serialized as `"unknown"`).
    ///
    /// Any unrecognized direction string decodes to this variant, so one unexpected value no
    /// longer fails a whole link list. The dashboard shows such a link as undirected.
    #[serde(other)]
    Unknown,
}

/// Communication relationship between two coding-agent sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLink {
    /// Session that sent (or first sent) messages.
    pub source: SessionEndpoint,
    /// Session that received them.
    pub target: SessionEndpoint,
    /// Whether messages flowed one way or both ways.
    pub direction: LinkDirection,
    /// Number of messages observed in either direction.
    pub message_count: usize,
    /// Short summary of the most recent message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_summary: Option<String>,
    /// When the most recent message was sent, in milliseconds since the Unix epoch.
    pub last_activity_ms: u64,
}

/// Connected cluster of two or more communicating sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionGroup {
    /// Identifier of the cluster.
    pub group_id: String,
    /// Sessions in the cluster, ordered by arrival sequence ascending (oldest first).
    pub members: Vec<SessionEndpoint>,
    /// Links between members.
    pub links: Vec<SessionLink>,
    /// Most recent activity across the cluster, in milliseconds since the Unix epoch.
    pub last_activity_ms: u64,
}

/// Aggregate session counts by status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusCounts {
    /// Number of sessions of any status, including [`SessionStatus::Unknown`] ones (which
    /// have no counter of their own).
    pub total: usize,
    /// Sessions in [`SessionStatus::WaitingForInput`].
    pub waiting_for_input: usize,
    /// Sessions in [`SessionStatus::Working`], including those waiting on a command.
    pub working: usize,
    /// Working sessions whose `waiting_kind` is [`WaitingKind::Command`].
    #[serde(default)]
    pub waiting_on_command: usize,
    /// Sessions in [`SessionStatus::Idle`].
    pub idle: usize,
    /// Sessions in [`SessionStatus::Close`].
    pub close: usize,
}

impl StatusCounts {
    /// Counts `sessions` by status.
    pub fn from_sessions(sessions: &[SessionSnapshot]) -> Self {
        let mut counts = Self {
            total: sessions.len(),
            ..Default::default()
        };
        for session in sessions {
            match session.status {
                SessionStatus::WaitingForInput => counts.waiting_for_input += 1,
                SessionStatus::Working => {
                    counts.working += 1;
                    if session.waiting_kind == Some(WaitingKind::Command) {
                        counts.waiting_on_command += 1;
                    }
                }
                SessionStatus::Idle => counts.idle += 1,
                SessionStatus::Close => counts.close += 1,
                SessionStatus::Unknown => {}
            }
        }
        counts
    }
}

/// Remaining quota for a single rate-limit window (for example, a 5-hour session or 7-day
/// weekly window).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindow {
    /// Remaining quota percentage in `0.0..=100.0`.
    pub remaining_percent: f64,
    /// When the quota window resets, in milliseconds since the Unix epoch, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<u64>,
}

/// Account quota snapshot reported by a coding-agent provider (or one of its model groups).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderQuota {
    /// Stable identifier of the provider; matches [`ProviderManifest::agent_id`].
    pub agent_id: String,
    /// Short human-readable label shown in the dashboard (e.g. `"Claude"`, `"Antigravity"`).
    pub label: String,
    /// Current session (e.g. 5-hour rolling window) remaining quota, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<QuotaWindow>,
    /// Weekly (e.g. 7-day rolling window) remaining quota, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly: Option<QuotaWindow>,
    /// When these figures were read, in milliseconds since the Unix epoch. Set by the engine,
    /// which keeps showing the last figures for a while when a later check fails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<u64>,
}

/// Full dashboard snapshot shown by the TUI and printed by `panoptes list --json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DashboardState {
    /// When the snapshot was taken, in milliseconds since the Unix epoch.
    pub generated_at_ms: u64,
    /// Every known session.
    pub sessions: Vec<SessionSnapshot>,
    /// Session counts by status.
    pub counts: StatusCounts,
    /// Every registered provider.
    pub providers: Vec<ProviderManifest>,
    /// Communication links between sessions.
    #[serde(default)]
    pub links: Vec<SessionLink>,
    /// Connected clusters of communicating sessions.
    #[serde(default)]
    pub groups: Vec<SessionGroup>,
    /// Remaining account quotas reported by available providers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotas: Vec<ProviderQuota>,
    /// When the most recently read of `quotas` was read, in milliseconds since the Unix epoch.
    /// The others can be older: see [`ProviderQuota::updated_at_ms`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quotas_updated_at_ms: Option<u64>,
    /// Errors from the last poll, one per failing provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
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

/// Result returned by `agent.list_links`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListLinksResult {
    /// Observed links between the plugin's sessions.
    pub links: Vec<SessionLink>,
}

/// Role of a single entry in a coding-agent conversation transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum MessageRole {
    /// A message typed by the user.
    User,
    /// A reply from the model.
    Assistant,
    /// A tool call or its result.
    Tool,
    /// A message exchanged with another session.
    Peer,
    /// A system event, e.g. context compaction.
    System,
    /// A role this version of the protocol does not know (serialized as `"unknown"`).
    ///
    /// Any unrecognized role string decodes to this variant, so one unexpected value no
    /// longer fails a whole transcript.
    #[serde(other)]
    Unknown,
}

/// Normalized conversation turn/event rendered in the session detail view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationMessage {
    /// Who produced the entry.
    pub role: MessageRole,
    /// Text of the entry.
    pub content: String,
    /// When the entry was produced, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_ms: Option<u64>,
    /// Short label, e.g. the tool name or the peer the message came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Full conversation transcript for a specific coding-agent session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConversation {
    /// Agent that owns the session.
    pub agent_id: String,
    /// Session the transcript belongs to.
    pub session_id: String,
    /// Entries in chronological order.
    pub messages: Vec<ConversationMessage>,
}

/// Parameters sent with `agent.get_conversation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetConversationParams {
    /// Session whose transcript is requested.
    pub session_id: String,
}

/// Result returned by `agent.get_conversation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetConversationResult {
    /// The transcript.
    pub conversation: SessionConversation,
}

/// Parameters sent with `agent.send_message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendMessageParams {
    /// Session that should receive the message.
    pub session_id: String,
    /// Sanitized message text (control characters removed, newlines kept).
    pub message: String,
    /// Sending session when this message originated from another session via the `panoptes`
    /// peer protocol (`panoptes send --from ...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<SessionEndpoint>,
}

/// Result returned by `agent.send_message`, and printed by `panoptes send --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendMessageResult {
    /// Whether the message was delivered.
    pub ok: bool,
    /// How the message was delivered, e.g. `"tmux %3"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
}

/// Parameters sent with `agent.start_session`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartSessionParams {
    /// Working directory for the new session, if specified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional sanitized initial prompt to run when the session starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Optional model identifier or alias to launch the session with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional effort level for that model, as its [`ModelOption::effort_levels`] spells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Optional display name / title to pass when starting the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional override enabling (`Some(true)`) or disabling (`Some(false)`) sub-agents in the
    /// launched session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_subagents: Option<bool>,
    /// Optional list of file paths attached to the session as extra context.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_files: Vec<String>,
}

/// Result returned by `agent.start_session`, and printed by `panoptes start --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartSessionResult {
    /// Whether starting the session succeeded.
    pub ok: bool,
    /// Identifier of the newly started session, when known at launch time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Human-readable launch description, e.g. `"tmux main:2"` or `"iTerm2 tab"` (or failure
    /// reason when `ok` is `false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
}

/// Parameters sent with `agent.resume_session`.
///
/// ```
/// use panoptes_dash_protocol::ResumeSessionParams;
///
/// let params: ResumeSessionParams = serde_json::from_str(r#"{"session_id":"s-1"}"#).unwrap();
/// assert_eq!(params.session_id, "s-1");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeSessionParams {
    /// Closed session to reopen, as the plugin reported it from `agent.list_sessions`.
    pub session_id: String,
    /// Optional model identifier or alias to pass when reopening the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional effort level for that model, as its [`ModelOption::effort_levels`] spells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// `Some(false)` when sub-agents must stay blocked in the reopened session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_subagents: Option<bool>,
    /// Files outside its working directory that the reopened session may read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_files: Vec<String>,
}

/// Result returned by `agent.resume_session`, and printed by `panoptes resume --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeSessionResult {
    /// Whether the session was reopened.
    pub ok: bool,
    /// Human-readable launch description, e.g. `"tmux main:2"` or `"iTerm2 tab"` (or failure
    /// reason when `ok` is `false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
}

/// Parameters sent with `agent.restart_session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartSessionParams {
    /// Session to restart, as the plugin reported it from `agent.list_sessions`.
    pub session_id: String,
    /// Optional model identifier or alias to pass when reopening the restarted session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional effort level for that model, as its [`ModelOption::effort_levels`] spells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// `Some(false)` when sub-agents must stay blocked in the reopened session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_subagents: Option<bool>,
    /// Files outside its working directory that the reopened session may read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_files: Vec<String>,
}

/// Result returned by `agent.restart_session`, and printed by `panoptes restart --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartSessionResult {
    /// Whether the session was restarted.
    pub ok: bool,
    /// Human-readable launch description, e.g. `"tmux main:2"` or `"iTerm2 tab"` (or failure
    /// reason when `ok` is `false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
}

/// A model offered by a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    /// Stable model identifier or alias passed to the provider CLI (e.g. `"opus"`, `"gemini-4-neon-high"`).
    pub id: String,
    /// Optional human-readable label (e.g. `"Gemini Neon (High)"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Effort levels the model accepts, in the provider's own words, lowest to highest (empty
    /// when its effort cannot be chosen).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effort_levels: Vec<String>,
}

/// Result returned by `agent.list_models`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListModelsResult {
    /// Available models in display order.
    pub models: Vec<ModelOption>,
}

/// Parameters sent with `agent.set_model`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetModelParams {
    /// Live session whose model should be changed.
    pub session_id: String,
    /// Model identifier or alias to select.
    pub model: String,
    /// Optional effort level for that model, as its [`ModelOption::effort_levels`] spells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// Result returned by `agent.set_model`, and printed by `panoptes model --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetModelResult {
    /// Whether the model change was delivered.
    pub ok: bool,
    /// Human-readable description of how the model was updated (e.g. `"tmux %3"`), or failure
    /// reason when `ok` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Parameters sent with `agent.set_title`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetTitleParams {
    /// Session whose title should be updated.
    pub session_id: String,
    /// Concise functional title for the session (at most [`title::MAX_TITLE_WORDS`] words).
    pub title: String,
}

/// Result returned by `agent.set_title`, and printed by `panoptes title set --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetTitleResult {
    /// Whether the title update succeeded.
    pub ok: bool,
    /// Human-readable description of how the title was updated, or failure reason when `ok`
    /// is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Result returned by `agent.shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownResult {
    /// Always `true`.
    pub ok: bool,
}

/// JSON-RPC 2.0 request sent from the dashboard core to a stdio plugin.
///
/// ```
/// use panoptes_dash_protocol::{JsonRpcRequest, methods};
///
/// let params = serde_json::json!({ "session_id": "s-1" });
/// let request = JsonRpcRequest::new(7, methods::GET_CONVERSATION, Some(params));
/// let line = serde_json::to_string(&request).unwrap();
/// assert_eq!(
///     serde_json::from_str::<serde_json::Value>(&line).unwrap(),
///     serde_json::json!({
///         "jsonrpc": "2.0",
///         "id": 7,
///         "method": "agent.get_conversation",
///         "params": { "session_id": "s-1" },
///     }),
/// );
/// assert_eq!(serde_json::from_str::<JsonRpcRequest>(&line).unwrap(), request);
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    /// Always `"2.0"`.
    pub jsonrpc: String,
    /// Request identifier, echoed in the response.
    pub id: u64,
    /// Method name; one of the request constants in [`methods`].
    pub method: String,
    /// Method parameters, if the method takes any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}

impl JsonRpcRequest {
    /// Builds a JSON-RPC 2.0 request.
    pub fn new(id: u64, method: impl Into<String>, params: Option<serde_json::Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: method.into(),
            params,
        }
    }
}

/// JSON-RPC 2.0 error payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcError {
    /// Error code; see [`error_codes`].
    pub code: i64,
    /// Human-readable description.
    pub message: String,
    /// Optional structured detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl JsonRpcError {
    /// Builds an error payload without `data`.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

/// JSON-RPC 2.0 response returned by a stdio plugin.
///
/// Exactly one of `result` and `error` is set. `id` echoes the request's id; it is `None`
/// (serialized as `null`) only when the request's id could not be read, as JSON-RPC 2.0
/// requires for parse errors and invalid requests.
///
/// ```
/// use panoptes_dash_protocol::{JsonRpcResponse, error_codes};
///
/// let ok = JsonRpcResponse::ok(7, serde_json::json!({ "ok": true }));
/// assert_eq!(
///     serde_json::to_string(&ok).unwrap(),
///     r#"{"jsonrpc":"2.0","id":7,"result":{"ok":true}}"#,
/// );
///
/// let err = JsonRpcResponse::err(8, error_codes::METHOD_NOT_FOUND, "Method not found");
/// assert_eq!(
///     serde_json::to_value(&err).unwrap(),
///     serde_json::json!({
///         "jsonrpc": "2.0",
///         "id": 8,
///         "error": { "code": -32601, "message": "Method not found" },
///     }),
/// );
///
/// let parse_error: JsonRpcResponse = serde_json::from_str(
///     r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}"#,
/// )
/// .unwrap();
/// assert_eq!(parse_error.id, None);
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    /// Always `"2.0"`.
    pub jsonrpc: String,
    /// The request's id, or `None` when it could not be read.
    pub id: Option<u64>,
    /// The method's result, on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    /// The failure, on error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    /// Builds a success response for request `id`.
    pub fn ok(id: u64, result: serde_json::Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: Some(id),
            result: Some(result),
            error: None,
        }
    }

    /// Builds an error response for request `id`, without `data`.
    pub fn err(id: u64, code: i64, message: impl Into<String>) -> Self {
        Self::from_error(Some(id), JsonRpcError::new(code, message))
    }

    /// Builds an error response; pass `None` when the request's id could not be read.
    pub fn from_error(id: Option<u64>, error: JsonRpcError) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(error),
        }
    }
}

/// Push notifications emitted by a 3rd-party stdio plugin.
///
/// On the wire the variant is the JSON-RPC `method` and its fields are the `params`; see
/// [`JsonRpcNotificationEnvelope`] for the full stdio message.
///
/// ```
/// use panoptes_dash_protocol::{PluginNotification, methods};
///
/// let notification: PluginNotification = serde_json::from_value(serde_json::json!({
///     "method": "agent.session_remove",
///     "params": { "agent_id": "my-agent", "session_id": "s-1" },
/// }))
/// .unwrap();
/// assert_eq!(notification.method(), methods::SESSION_REMOVE);
/// ```
// Notifications are short-lived wire values. Boxing the large `SessionUpsert` variant would
// change the public field type that every consumer matches on.
#[expect(
    clippy::large_enum_variant,
    reason = "boxing would change the public field type"
)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
#[non_exhaustive]
pub enum PluginNotification {
    /// Adds a session or replaces the stored copy ([`methods::SESSION_UPSERT`]).
    #[serde(rename = "agent.session_upsert")]
    SessionUpsert {
        /// The new state of the session.
        session: SessionSnapshot,
    },
    /// Forgets a session ([`methods::SESSION_REMOVE`]).
    #[serde(rename = "agent.session_remove")]
    SessionRemove {
        /// Agent that owns the session.
        agent_id: String,
        /// Session to forget.
        session_id: String,
    },
    /// Replaces every pushed session of an agent ([`methods::SESSIONS_SNAPSHOT`]).
    #[serde(rename = "agent.sessions_snapshot")]
    SessionsSnapshot {
        /// Agent whose sessions are replaced.
        agent_id: String,
        /// The agent's complete set of sessions.
        sessions: Vec<SessionSnapshot>,
    },
    /// Replaces every pushed link of an agent ([`methods::LINKS_SNAPSHOT`]).
    #[serde(rename = "agent.links_snapshot")]
    LinksSnapshot {
        /// Agent whose links are replaced.
        agent_id: String,
        /// The agent's complete set of links.
        links: Vec<SessionLink>,
    },
    /// Stores a session's transcript ([`methods::CONVERSATION_SNAPSHOT`]).
    #[serde(rename = "agent.conversation_snapshot")]
    ConversationSnapshot {
        /// The full transcript.
        conversation: SessionConversation,
    },
}

impl PluginNotification {
    /// JSON-RPC method name of this notification; one of the plugin → core [`methods`].
    pub fn method(&self) -> &'static str {
        match self {
            Self::SessionUpsert { .. } => methods::SESSION_UPSERT,
            Self::SessionRemove { .. } => methods::SESSION_REMOVE,
            Self::SessionsSnapshot { .. } => methods::SESSIONS_SNAPSHOT,
            Self::LinksSnapshot { .. } => methods::LINKS_SNAPSHOT,
            Self::ConversationSnapshot { .. } => methods::CONVERSATION_SNAPSHOT,
        }
    }
}

/// Wire wrapper ensuring `"jsonrpc": "2.0"` is included on serialized notifications.
///
/// ```
/// use panoptes_dash_protocol::{JsonRpcNotificationEnvelope, PluginNotification};
///
/// let envelope = JsonRpcNotificationEnvelope::new(PluginNotification::SessionRemove {
///     agent_id: "my-agent".into(),
///     session_id: "s-1".into(),
/// });
/// let line = serde_json::to_string(&envelope).unwrap();
/// assert_eq!(
///     serde_json::from_str::<serde_json::Value>(&line).unwrap(),
///     serde_json::json!({
///         "jsonrpc": "2.0",
///         "method": "agent.session_remove",
///         "params": { "agent_id": "my-agent", "session_id": "s-1" },
///     }),
/// );
/// let decoded: JsonRpcNotificationEnvelope = serde_json::from_str(&line).unwrap();
/// assert_eq!(decoded, envelope);
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcNotificationEnvelope {
    /// Always `"2.0"`.
    pub jsonrpc: String,
    /// The notification's `method` and `params`.
    #[serde(flatten)]
    pub notification: PluginNotification,
}

impl JsonRpcNotificationEnvelope {
    /// Wraps `notification` with `"jsonrpc": "2.0"`.
    pub fn new(notification: PluginNotification) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            notification,
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Builders shared by the unit tests of this crate.

    use super::*;

    /// A minimal session of `cfg-agent` with the given id and status.
    pub(crate) fn session(id: &str, status: SessionStatus) -> SessionSnapshot {
        SessionSnapshot {
            session_id: id.into(),
            agent_id: "cfg-agent".into(),
            agent_display_name: "Configurable Agent".into(),
            title: format!("Title {id}"),
            status,
            status_detail: None,
            waiting_kind: None,
            pending_question: None,
            cwd: None,
            pid: None,
            started_at_ms: None,
            updated_at_ms: 100,
            peer_name: None,
            group_id: None,
            usage: None,
            metadata: BTreeMap::new(),
        }
    }

    /// A session with every optional field set.
    pub(crate) fn full_session() -> SessionSnapshot {
        SessionSnapshot {
            status_detail: Some("running tests".into()),
            cwd: Some("/tmp/repo".into()),
            pid: Some(1234),
            started_at_ms: Some(100),
            updated_at_ms: 200,
            peer_name: Some("opencode-1".into()),
            group_id: Some("g-1".into()),
            usage: Some(SessionUsage {
                context_tokens: Some(42_500),
                context_limit_tokens: Some(200_000),
                total_tokens: 185_000,
                input_tokens: 1_200,
                output_tokens: 8_800,
                cache_read_tokens: 150_000,
                cache_creation_tokens: 25_000,
                cost_usd: Some(0.42),
                model: Some("demo-model-fast".into()),
                effort: Some("high".into()),
            }),
            metadata: BTreeMap::from([("branch".into(), serde_json::json!("main"))]),
            ..session("s-full", SessionStatus::Working)
        }
    }

    /// An endpoint of `cfg-agent`.
    pub(crate) fn endpoint(session_id: &str) -> SessionEndpoint {
        SessionEndpoint {
            agent_id: "cfg-agent".into(),
            session_id: session_id.into(),
        }
    }

    /// A link from `source` to `target`.
    pub(crate) fn link(source: &str, target: &str, direction: LinkDirection) -> SessionLink {
        SessionLink {
            source: endpoint(source),
            target: endpoint(target),
            direction,
            message_count: 2,
            last_message_summary: Some("sync".into()),
            last_activity_ms: 30,
        }
    }

    /// A message with the given role and content.
    pub(crate) fn message(role: MessageRole, content: &str) -> ConversationMessage {
        ConversationMessage {
            role,
            content: content.into(),
            timestamp_ms: Some(1_700_000_000_000),
            label: None,
        }
    }

    /// A conversation of `cfg-agent` session `session_id`.
    pub(crate) fn conversation(
        session_id: &str,
        messages: Vec<ConversationMessage>,
    ) -> SessionConversation {
        SessionConversation {
            agent_id: "cfg-agent".into(),
            session_id: session_id.into(),
            messages,
        }
    }

    /// One notification of each kind, paired with its method-name constant.
    pub(crate) fn one_notification_of_each_kind() -> Vec<(PluginNotification, &'static str)> {
        vec![
            (
                PluginNotification::SessionUpsert {
                    session: full_session(),
                },
                methods::SESSION_UPSERT,
            ),
            (
                PluginNotification::SessionRemove {
                    agent_id: "cfg-agent".into(),
                    session_id: "s1".into(),
                },
                methods::SESSION_REMOVE,
            ),
            (
                PluginNotification::SessionsSnapshot {
                    agent_id: "cfg-agent".into(),
                    sessions: vec![session("s1", SessionStatus::Idle)],
                },
                methods::SESSIONS_SNAPSHOT,
            ),
            (
                PluginNotification::LinksSnapshot {
                    agent_id: "cfg-agent".into(),
                    links: vec![
                        link("s1", "s2", LinkDirection::Bidirectional),
                        link("s2", "s3", LinkDirection::SourceToTarget),
                    ],
                },
                methods::LINKS_SNAPSHOT,
            ),
            (
                PluginNotification::ConversationSnapshot {
                    conversation: conversation(
                        "s1",
                        vec![
                            message(MessageRole::Peer, "Hello peer"),
                            message(MessageRole::System, "Compacted"),
                        ],
                    ),
                },
                methods::CONVERSATION_SNAPSHOT,
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    fn round_trip<T>(value: &T) -> T
    where
        T: Serialize + serde::de::DeserializeOwned,
    {
        serde_json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
    }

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

    #[test]
    fn unknown_link_direction_and_role_decode_instead_of_failing() {
        let direction: LinkDirection = serde_json::from_value(json!("target_to_source")).unwrap();
        let role: MessageRole = serde_json::from_value(json!("narrator")).unwrap();
        assert_eq!(
            (direction, role),
            (LinkDirection::Unknown, MessageRole::Unknown)
        );
    }

    #[test]
    fn status_counts_count_unknown_statuses_in_the_total_only() {
        let counts = StatusCounts::from_sessions(&[
            session("1", SessionStatus::Unknown),
            session("2", SessionStatus::Idle),
        ]);
        assert_eq!(
            counts,
            StatusCounts {
                total: 2,
                idle: 1,
                ..StatusCounts::default()
            }
        );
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
    fn status_counts_of_no_sessions_are_zero() {
        assert_eq!(StatusCounts::from_sessions(&[]), StatusCounts::default());
    }

    #[test]
    fn status_counts_tally_each_status() {
        let sessions = [
            session("1", SessionStatus::WaitingForInput),
            session("2", SessionStatus::WaitingForInput),
            session("3", SessionStatus::Working),
            session("4", SessionStatus::Idle),
            session("5", SessionStatus::Close),
            session("6", SessionStatus::Close),
        ];
        let expected = StatusCounts {
            total: 6,
            waiting_for_input: 2,
            working: 1,
            waiting_on_command: 0,
            idle: 1,
            close: 2,
        };
        assert_eq!(StatusCounts::from_sessions(&sessions), expected);
    }

    #[test]
    fn status_counts_include_waiting_on_command_inside_working() {
        let mut cmd = session("cmd", SessionStatus::Working);
        cmd.waiting_kind = Some(WaitingKind::Command);
        // A non-working session with Command is not counted as waiting on command.
        let mut mismatched = session("idle-cmd", SessionStatus::Idle);
        mismatched.waiting_kind = Some(WaitingKind::Command);
        let sessions = [session("w", SessionStatus::Working), cmd, mismatched];
        assert_eq!(
            StatusCounts::from_sessions(&sessions),
            StatusCounts {
                total: 3,
                waiting_for_input: 0,
                working: 2,
                waiting_on_command: 1,
                idle: 1,
                close: 0,
            }
        );
    }

    #[test]
    fn old_status_counts_json_without_waiting_on_command_defaults_to_zero() {
        let counts: StatusCounts = serde_json::from_value(json!({
            "total": 2,
            "waiting_for_input": 0,
            "working": 1,
            "idle": 1,
            "close": 0
        }))
        .unwrap();
        assert_eq!(counts.waiting_on_command, 0);
    }

    #[rstest]
    #[case(WaitingKind::Approval, "approval")]
    #[case(WaitingKind::Choice, "choice")]
    #[case(WaitingKind::Command, "command")]
    #[case(WaitingKind::Unknown, "unknown")]
    fn waiting_kind_wire_round_trip(#[case] kind: WaitingKind, #[case] wire: &str) {
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(wire));
        let decoded: WaitingKind = serde_json::from_value(json!(wire)).unwrap();
        assert_eq!(decoded, kind);
    }

    #[rstest]
    #[case::unknown_variant("queued")]
    #[case::explicit("unknown")]
    fn unknown_waiting_kind_decodes_to_unknown(#[case] raw: &str) {
        let decoded: WaitingKind = serde_json::from_value(json!(raw)).unwrap();
        assert_eq!(decoded, WaitingKind::Unknown);
    }

    #[test]
    fn old_session_json_without_waiting_kind_decodes_none_and_omits_it() {
        let old = json!({
            "session_id": "s-old",
            "agent_id": "ag",
            "agent_display_name": "Agent",
            "title": "Old",
            "status": "working",
            "updated_at_ms": 100
        });
        let snap: SessionSnapshot = serde_json::from_value(old).unwrap();
        assert_eq!(snap.waiting_kind, None);
        let serialized = serde_json::to_value(&snap).unwrap();
        assert!(serialized.get("waiting_kind").is_none());
    }

    #[rstest]
    #[case(
        SessionStatus::Working,
        Some(WaitingKind::Command),
        "waiting on command"
    )]
    #[case(SessionStatus::Working, None, "working")]
    #[case(SessionStatus::Working, Some(WaitingKind::Approval), "working")]
    #[case(SessionStatus::Idle, Some(WaitingKind::Command), "idle")]
    #[case(
        SessionStatus::WaitingForInput,
        Some(WaitingKind::Approval),
        "waiting for input"
    )]
    #[case(
        SessionStatus::WaitingForInput,
        Some(WaitingKind::Choice),
        "waiting for input"
    )]
    fn session_status_label(
        #[case] status: SessionStatus,
        #[case] kind: Option<WaitingKind>,
        #[case] expected: &str,
    ) {
        let mut s = session("s", status);
        s.waiting_kind = kind;
        assert_eq!(s.status_label(), expected);
    }

    #[test]
    fn old_session_usage_json_without_effort_decodes_none_and_omits_it() {
        let old = json!({
            "total_tokens": 1_000,
            "model": "demo-model"
        });
        let usage: SessionUsage = serde_json::from_value(old).unwrap();
        assert_eq!(usage.effort, None);
        let serialized = serde_json::to_value(&usage).unwrap();
        assert!(serialized.get("effort").is_none());
    }

    #[test]
    fn session_usage_with_effort_round_trips() {
        let usage = SessionUsage {
            total_tokens: 2_500,
            model: Some("claude-opus-5-6".into()),
            effort: Some("xhigh".into()),
            ..SessionUsage::default()
        };
        let serialized = serde_json::to_value(&usage).unwrap();
        assert_eq!(serialized["effort"], json!("xhigh"));
        assert_eq!(round_trip(&usage), usage);
    }

    #[test]
    fn provider_manifest_defaults_when_flags_omitted() {
        let manifest: ProviderManifest = serde_json::from_value(json!({
            "agent_id": "custom",
            "display_name": "Custom",
            "protocol_version": PROTOCOL_VERSION
        }))
        .unwrap();
        assert!(manifest.supports_poll);
        assert!(!manifest.supports_push);
        assert!(!manifest.supports_send_message);
        assert!(!manifest.supports_start_session);
        assert!(!manifest.supports_resume_session);
    }

    #[test]
    fn provider_manifest_reads_the_resume_flag() {
        let manifest: ProviderManifest = serde_json::from_value(json!({
            "agent_id": "custom",
            "display_name": "Custom",
            "protocol_version": PROTOCOL_VERSION,
            "supports_resume_session": true
        }))
        .unwrap();
        assert!(manifest.supports_resume_session);
        assert_eq!(round_trip(&manifest), manifest);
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

    #[rstest]
    #[case(MessageRole::User, "user")]
    #[case(MessageRole::Assistant, "assistant")]
    #[case(MessageRole::Tool, "tool")]
    #[case(MessageRole::Peer, "peer")]
    #[case(MessageRole::System, "system")]
    #[case(MessageRole::Unknown, "unknown")]
    fn message_role_serializes_lowercase(#[case] role: MessageRole, #[case] wire: &str) {
        assert_eq!(serde_json::to_value(role).unwrap(), json!(wire));
    }

    #[test]
    fn conversation_round_trips() {
        let conv = conversation(
            "sess-42",
            vec![
                message(MessageRole::User, "Build snake"),
                ConversationMessage {
                    label: Some("Write".into()),
                    ..message(MessageRole::Tool, "snake.py")
                },
                message(MessageRole::Assistant, "Done."),
            ],
        );
        assert_eq!(round_trip(&conv), conv);
    }

    #[rstest]
    #[case(LinkDirection::Bidirectional, "bidirectional")]
    #[case(LinkDirection::SourceToTarget, "source_to_target")]
    #[case(LinkDirection::Unknown, "unknown")]
    fn link_direction_serializes_snake_case(#[case] direction: LinkDirection, #[case] wire: &str) {
        assert_eq!(serde_json::to_value(direction).unwrap(), json!(wire));
    }

    #[test]
    fn send_message_params_round_trip() {
        let params = SendMessageParams {
            session_id: "sess-1".into(),
            message: "Continue with tests".into(),
            from: None,
        };
        let encoded = serde_json::to_value(&params).unwrap();
        assert!(encoded.get("from").is_none());
        assert_eq!(round_trip(&params), params);

        let with_from = SendMessageParams {
            session_id: "sess-2".into(),
            message: "[Panoptes Peer from claude-code/sess-1] Check CI".into(),
            from: Some(SessionEndpoint {
                agent_id: "claude-code".into(),
                session_id: "sess-1".into(),
            }),
        };
        assert_eq!(round_trip(&with_from), with_from);
    }

    #[test]
    fn send_message_result_round_trips() {
        let result = SendMessageResult {
            ok: true,
            delivery: Some("Terminal.app /dev/ttys005".into()),
        };
        assert_eq!(round_trip(&result), result);
    }

    #[test]
    fn send_message_result_delivery_is_optional() {
        let decoded: SendMessageResult = serde_json::from_str(r#"{"ok":false}"#).unwrap();
        assert_eq!(
            decoded,
            SendMessageResult {
                ok: false,
                delivery: None
            }
        );
    }

    #[test]
    fn start_session_params_round_trip_and_default_to_empty() {
        let empty: StartSessionParams = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, StartSessionParams::default());
        assert_eq!(serde_json::to_value(&empty).unwrap(), json!({}));

        let full = StartSessionParams {
            cwd: Some("/tmp/repo".into()),
            prompt: Some("Audit tests".into()),
            model: Some("opus".into()),
            effort: Some("high".into()),
            title: Some("Backend API".into()),
            allow_subagents: Some(false),
            context_files: vec!["/docs/spec.md".into()],
        };
        assert_eq!(round_trip(&full), full);
    }

    #[test]
    fn start_session_result_round_trips_and_optional_fields_omit() {
        let minimal: StartSessionResult = serde_json::from_str(r#"{"ok":true}"#).unwrap();
        assert_eq!(
            minimal,
            StartSessionResult {
                ok: true,
                session_id: None,
                launch: None,
            }
        );
        assert_eq!(serde_json::to_value(&minimal).unwrap(), json!({"ok": true}));

        let full = StartSessionResult {
            ok: true,
            session_id: Some("sess-9".into()),
            launch: Some("tmux main:2".into()),
        };
        assert_eq!(round_trip(&full), full);
    }

    #[test]
    fn resume_session_params_round_trip_and_require_the_session_id() {
        let params = ResumeSessionParams {
            session_id: "sess-3".into(),
            model: None,
            effort: None,
            allow_subagents: None,
            context_files: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({ "session_id": "sess-3" })
        );
        assert_eq!(round_trip(&params), params);
        let with_model = ResumeSessionParams {
            session_id: "sess-3".into(),
            model: Some("sonnet".into()),
            effort: Some("low".into()),
            allow_subagents: None,
            context_files: Vec::new(),
        };
        assert_eq!(round_trip(&with_model), with_model);
        assert!(serde_json::from_str::<ResumeSessionParams>("{}").is_err());
    }

    #[test]
    fn restart_and_model_types_round_trip() {
        let restart = RestartSessionParams {
            session_id: "sess-3".into(),
            model: Some("opus".into()),
            effort: Some("max".into()),
            allow_subagents: Some(false),
            context_files: vec!["/docs/a.md".into()],
        };
        assert_eq!(round_trip(&restart), restart);
        let restart_res = RestartSessionResult {
            ok: true,
            launch: Some("tmux main:2".into()),
        };
        assert_eq!(round_trip(&restart_res), restart_res);
        let models = ListModelsResult {
            models: vec![
                ModelOption {
                    id: "opus".into(),
                    display_name: Some("Opus".into()),
                    effort_levels: vec!["low".into(), "high".into()],
                },
                ModelOption {
                    id: "sonnet".into(),
                    display_name: None,
                    effort_levels: Vec::new(),
                },
            ],
        };
        assert_eq!(round_trip(&models), models);
        let set = SetModelParams {
            session_id: "sess-3".into(),
            model: "opus".into(),
            effort: Some("low".into()),
        };
        assert_eq!(round_trip(&set), set);
        let set_res = SetModelResult {
            ok: true,
            detail: Some("tmux %3".into()),
        };
        assert_eq!(round_trip(&set_res), set_res);
    }

    #[test]
    fn effort_fields_are_optional_and_omitted_when_empty() {
        fn unchanged<T: serde::de::DeserializeOwned + Serialize>(json: serde_json::Value) {
            let parsed: T = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(serde_json::to_value(&parsed).unwrap(), json);
        }
        let reopen = json!({ "session_id": "s", "model": "opus" });
        unchanged::<StartSessionParams>(json!({ "model": "opus" }));
        unchanged::<ResumeSessionParams>(reopen.clone());
        unchanged::<RestartSessionParams>(reopen.clone());
        unchanged::<SetModelParams>(reopen);
        unchanged::<ModelOption>(json!({ "id": "opus" }));
    }

    #[test]
    fn resume_session_result_round_trips_and_optional_fields_omit() {
        let minimal: ResumeSessionResult = serde_json::from_str(r#"{"ok":true}"#).unwrap();
        assert_eq!(
            minimal,
            ResumeSessionResult {
                ok: true,
                launch: None,
            }
        );
        assert_eq!(serde_json::to_value(&minimal).unwrap(), json!({"ok": true}));

        let full = ResumeSessionResult {
            ok: true,
            launch: Some("iTerm2 tab".into()),
        };
        assert_eq!(round_trip(&full), full);
    }

    #[test]
    fn list_sessions_params_default_to_zero_hours() {
        let params: ListSessionsParams = serde_json::from_str("{}").unwrap();
        assert_eq!(params.recent_hours, 0);
    }

    #[test]
    fn dashboard_state_accepts_payloads_without_links_groups_or_errors() {
        let state: DashboardState = serde_json::from_value(json!({
            "generated_at_ms": 42,
            "sessions": [],
            "counts": { "total": 0, "waiting_for_input": 0, "working": 0, "idle": 0, "close": 0 },
            "providers": []
        }))
        .unwrap();
        assert!(state.links.is_empty());
        assert!(state.groups.is_empty());
        assert!(state.errors.is_empty());
    }

    #[test]
    fn dashboard_state_omits_empty_errors() {
        let raw = serde_json::to_value(DashboardState::default()).unwrap();
        assert!(raw.get("errors").is_none());
    }

    #[test]
    fn json_rpc_request_without_params_omits_the_field() {
        let raw = serde_json::to_value(JsonRpcRequest::new(1, methods::HANDSHAKE, None)).unwrap();
        assert_eq!(
            raw,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "agent.handshake" })
        );
    }

    #[test]
    fn json_rpc_request_with_params_round_trips() {
        let request =
            JsonRpcRequest::new(2, methods::LIST_SESSIONS, Some(json!({"recent_hours": 5})));
        assert_eq!(round_trip(&request), request);
    }

    #[test]
    fn json_rpc_ok_response_has_result_and_no_error() {
        let raw = serde_json::to_value(JsonRpcResponse::ok(10, json!({"ok": true}))).unwrap();
        assert_eq!(
            raw,
            json!({ "jsonrpc": "2.0", "id": 10, "result": { "ok": true } })
        );
    }

    #[test]
    fn json_rpc_err_response_has_error_without_data() {
        let response = JsonRpcResponse::err(11, error_codes::METHOD_NOT_FOUND, "Method not found");
        let raw = serde_json::to_value(&response).unwrap();
        assert_eq!(
            raw,
            json!({
                "jsonrpc": "2.0",
                "id": 11,
                "error": { "code": -32601, "message": "Method not found" }
            })
        );
    }

    #[test]
    fn json_rpc_response_without_id_serializes_null_id() {
        let response = JsonRpcResponse::from_error(
            None,
            JsonRpcError::new(error_codes::PARSE_ERROR, "Parse error"),
        );
        let raw = serde_json::to_value(&response).unwrap();
        assert_eq!(raw["id"], serde_json::Value::Null);
        assert_eq!(round_trip(&response), response);
    }

    #[test]
    fn json_rpc_error_data_round_trips() {
        let error = JsonRpcError {
            data: Some(json!({ "retry_after_ms": 500 })),
            ..JsonRpcError::new(error_codes::SERVER_ERROR, "busy")
        };
        assert_eq!(round_trip(&error), error);
    }

    #[rstest]
    #[case(methods::HANDSHAKE, "agent.handshake")]
    #[case(methods::LIST_SESSIONS, "agent.list_sessions")]
    #[case(methods::LIST_LINKS, "agent.list_links")]
    #[case(methods::GET_CONVERSATION, "agent.get_conversation")]
    #[case(methods::SEND_MESSAGE, "agent.send_message")]
    #[case(methods::START_SESSION, "agent.start_session")]
    #[case(methods::RESUME_SESSION, "agent.resume_session")]
    #[case(methods::SHUTDOWN, "agent.shutdown")]
    #[case(methods::SESSION_UPSERT, "agent.session_upsert")]
    #[case(methods::SESSION_REMOVE, "agent.session_remove")]
    #[case(methods::SESSIONS_SNAPSHOT, "agent.sessions_snapshot")]
    #[case(methods::LINKS_SNAPSHOT, "agent.links_snapshot")]
    #[case(methods::CONVERSATION_SNAPSHOT, "agent.conversation_snapshot")]
    fn method_constants_match_the_documented_wire_names(
        #[case] constant: &str,
        #[case] wire: &str,
    ) {
        assert_eq!(constant, wire);
    }

    #[rstest]
    #[case(-32700, error_codes::PARSE_ERROR)]
    #[case(-32600, error_codes::INVALID_REQUEST)]
    #[case(-32601, error_codes::METHOD_NOT_FOUND)]
    #[case(-32602, error_codes::INVALID_PARAMS)]
    #[case(-32603, error_codes::INTERNAL_ERROR)]
    #[case(-32000, error_codes::SERVER_ERROR)]
    fn error_codes_match_the_json_rpc_specification(#[case] wire: i64, #[case] constant: i64) {
        assert_eq!(constant, wire);
    }

    /// Pins the `#[serde(rename)]` literal of every notification variant to its constant in
    /// [`methods`].
    #[test]
    fn notification_serde_names_match_method_constants() {
        for (notification, constant) in one_notification_of_each_kind() {
            let raw = serde_json::to_value(&notification).unwrap();
            assert_eq!(raw["method"], json!(constant));
        }
    }

    #[test]
    fn dashboard_state_omits_empty_quotas_and_roundtrips_populated_quotas() {
        let empty = DashboardState::default();
        let raw_empty = serde_json::to_value(&empty).unwrap();
        assert!(raw_empty.get("quotas").is_none());
        assert_eq!(
            serde_json::from_value::<DashboardState>(raw_empty).unwrap(),
            empty
        );

        let populated = DashboardState {
            quotas: vec![ProviderQuota {
                agent_id: "claude-code".into(),
                label: "Claude".into(),
                session: Some(QuotaWindow {
                    remaining_percent: 82.5,
                    resets_at_ms: Some(1_700_000_000_000),
                }),
                weekly: Some(QuotaWindow {
                    remaining_percent: 64.0,
                    resets_at_ms: None,
                }),
                updated_at_ms: Some(1_699_999_000_000),
            }],
            ..DashboardState::default()
        };
        let encoded = serde_json::to_string(&populated).unwrap();
        let decoded: DashboardState = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, populated);
    }

    #[test]
    fn a_quota_without_a_timestamp_still_parses() {
        let raw = json!({ "agent_id": "claude-code", "label": "Claude" });
        let quota: ProviderQuota = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(quota.updated_at_ms, None);
        assert_eq!(serde_json::to_value(&quota).unwrap(), raw);
    }

    #[test]
    fn notification_method_returns_its_constant() {
        for (notification, constant) in one_notification_of_each_kind() {
            assert_eq!(notification.method(), constant);
        }
    }

    #[test]
    fn every_notification_kind_round_trips_in_an_envelope() {
        for (notification, constant) in one_notification_of_each_kind() {
            let envelope = JsonRpcNotificationEnvelope::new(notification);
            assert_eq!(round_trip(&envelope), envelope, "{constant}");
        }
    }

    #[test]
    fn notification_envelope_carries_jsonrpc_version() {
        let envelope = JsonRpcNotificationEnvelope::new(PluginNotification::SessionRemove {
            agent_id: "a".into(),
            session_id: "s".into(),
        });
        assert_eq!(
            serde_json::to_value(&envelope).unwrap()["jsonrpc"],
            json!("2.0")
        );
    }
}
