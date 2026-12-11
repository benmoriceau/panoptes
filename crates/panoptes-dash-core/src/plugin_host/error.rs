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
}
