//! Why a plugin could not be started.

use super::rpc::CallError;
use std::io;
use thiserror::Error;

/// Failure to start a stdio plugin and complete its handshake.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PluginHostError {
    /// The plugin process could not be started.
    #[error("failed to spawn plugin `{plugin}`")]
    Spawn {
        /// The plugin's command, as given.
        plugin: String,
        /// The underlying OS error.
        #[source]
        source: io::Error,
    },
    /// The plugin did not answer `agent.handshake` successfully.
    #[error("handshake failed for plugin `{plugin}`")]
    Handshake {
        /// The plugin's command, as given.
        plugin: String,
        /// Why the call failed.
        #[source]
        source: CallError,
    },
    /// The plugin's handshake reply is not a valid provider manifest.
    #[error("invalid handshake manifest from plugin `{plugin}`")]
    InvalidManifest {
        /// The plugin's command, as given.
        plugin: String,
        /// Why the manifest could not be decoded.
        #[source]
        source: serde_json::Error,
    },
    /// The plugin's `agent_id` contains control characters. Ids are shown, matched and passed
    /// on verbatim, so such a plugin is refused.
    #[error("plugin `{plugin}` declares an agent id with control characters")]
    InvalidAgentId {
        /// The plugin's command, as given.
        plugin: String,
    },
    /// The plugin's `agent_id` belongs to an adapter that is already registered, a built-in
    /// provider or another plugin, which this one would shadow or impersonate.
    #[error("agent_id `{agent_id}` is already used by another provider")]
    AgentIdTaken {
        /// The plugin's command, as given.
        plugin: String,
        /// The id it claims.
        agent_id: String,
    },
}
