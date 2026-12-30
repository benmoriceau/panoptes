//! Core multi-agent session monitoring engine, adapter interfaces, shared provider support,
//! stdio plugin host, and terminal integration.

#![warn(missing_docs)]

pub mod adapter;
pub mod clock;
pub mod conversation;
pub mod display_text;
pub mod engine;
pub mod error;
pub mod peer_links;
pub mod plugin_host;
pub mod private_files;
pub mod provider_support;
pub mod state_file;
pub mod terminal;
#[cfg(test)]
mod test_support;
