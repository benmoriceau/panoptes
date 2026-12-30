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

mod action;
mod conversation;
mod dashboard;
pub mod error_codes;
mod json_rpc;
mod link;
pub mod methods;
mod notification;
pub mod peer;
mod provider;
pub mod question;
pub mod sdk;
mod session;
#[cfg(test)]
pub(crate) mod test_support;
pub mod title;

pub use action::{
    ListModelsResult, ModelOption, RestartSessionParams, RestartSessionResult, ResumeSessionParams,
    ResumeSessionResult, SendMessageParams, SendMessageResult, SetModelParams, SetModelResult,
    SetTitleParams, SetTitleResult, StartSessionParams, StartSessionResult,
};
pub use conversation::{
    ConversationMessage, GetConversationParams, GetConversationResult, MessageRole,
    SessionConversation,
};
pub use dashboard::{DashboardState, StatusCounts};
pub use json_rpc::{JsonRpcError, JsonRpcRequest, JsonRpcResponse};
pub use link::{LinkDirection, ListLinksResult, SessionGroup, SessionLink};
pub use notification::{JsonRpcNotificationEnvelope, PluginNotification};
pub use provider::{ProviderManifest, ProviderQuota, QuotaWindow, ShutdownResult};
pub use session::{
    ListSessionsParams, ListSessionsResult, SessionEndpoint, SessionSnapshot, SessionStatus,
    SessionUsage,
};

/// Current wire protocol version spoken between the dashboard core and plugins.
pub const PROTOCOL_VERSION: &str = "0.1.0";
