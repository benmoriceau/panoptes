//! Why a plugin could not be started, or is not running any more.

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
    /// The plugin's `agent_id` is too long, or contains control characters, or invisible ones that
    /// make it look like another. Ids are shown, matched and passed on verbatim, so such a plugin
    /// is refused.
    #[error(
        "plugin `{plugin}` declares an agent id that is too long, or has control or invisible \
         characters"
    )]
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
    /// A plugin that was started again now declares another `agent_id`. The engine and the user
    /// know it by the first one, so it is refused.
    #[error("plugin `{plugin}` came back as agent `{agent_id}` instead of `{expected}`")]
    AgentIdChanged {
        /// The plugin's command, as given.
        plugin: String,
        /// The id it was registered with.
        expected: String,
        /// The id it declares now.
        agent_id: String,
    },
}

/// The plugin has no process that could be called, because the last one stopped. Nothing was
/// sent, and nothing will be sent later.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum PluginStopped {
    /// It is about to be started again.
    #[error("plugin stopped, restarting it (attempt {attempt} of {limit}): {reason}")]
    Restarting {
        /// Which restart in a row this is, counted from 1.
        attempt: u32,
        /// How many are made before the plugin is given up on.
        limit: u32,
        /// Why it stopped, or why the last restart failed.
        reason: String,
    },
    /// It was started again several times, and is now given up on.
    #[error("plugin stopped, not restarted after {restarts} attempts: {reason}")]
    GivenUp {
        /// How many restarts in a row did not keep it running.
        restarts: u32,
        /// Why it stopped, or why the last restart failed.
        reason: String,
    },
    /// It is not started again: nobody asked for that, or it came back as another agent.
    #[error("plugin stopped: {reason}")]
    NotRestarted {
        /// Why it stopped, or was refused.
        reason: String,
    },
}
