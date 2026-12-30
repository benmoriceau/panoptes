//! Built-in coding agent providers for Panoptes.
//!
//! Each provider implements [`panoptes_dash_core::adapter::AgentAdapter`] using the shared
//! primitives in [`panoptes_dash_core::provider_support`] and is registered into an
//! [`AdapterRegistry`] via [`register_builtin_providers`].

#![warn(missing_docs)]

pub mod antigravity;
pub mod claude;
pub(crate) mod panoptes_peers;
pub(crate) mod pricing;
pub(crate) mod timestamp;
pub(crate) mod transcript_cache;

use antigravity::AntigravityAdapter;
use claude::ClaudeAdapter;
use panoptes_dash_core::adapter::AdapterRegistry;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Registers all built-in coding agent adapters into `registry`.
///
/// Entries in `provider_dirs` override the default state directory of the matching provider
/// keyed by its `agent_id` (e.g. `"claude-code"`, `"antigravity"`).
pub fn register_builtin_providers(
    registry: &mut AdapterRegistry,
    provider_dirs: &BTreeMap<String, PathBuf>,
) {
    let claude = match provider_dirs.get("claude-code") {
        Some(dir) => ClaudeAdapter::new(dir.clone()),
        None => ClaudeAdapter::default_location(),
    };
    registry.register(Arc::new(claude));

    let antigravity = match provider_dirs.get("antigravity") {
        Some(dir) => AntigravityAdapter::new(dir.clone()),
        None => AntigravityAdapter::default_location(),
    };
    registry.register(Arc::new(antigravity));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn registers_builtin_providers_for_custom_dirs() {
        let tmp = TempDir::new().unwrap();
        let mut registry = AdapterRegistry::new();
        let dirs = BTreeMap::from([
            ("claude-code".to_string(), tmp.path().join("claude")),
            ("antigravity".to_string(), tmp.path().join("gemini")),
        ]);
        register_builtin_providers(&mut registry, &dirs);

        let manifests = registry.manifests();
        assert_eq!(manifests.len(), 2);
        assert_eq!(manifests[0].agent_id, "claude-code");
        assert!(manifests[0].supports_poll);
        assert!(!manifests[0].supports_push);
        assert!(manifests[0].supports_send_message);
        assert!(manifests[0].supports_resume_session);

        assert_eq!(manifests[1].agent_id, "antigravity");
        assert_eq!(manifests[1].display_name, "Antigravity");
        assert!(manifests[1].supports_poll);
        assert!(!manifests[1].supports_push);
        assert!(manifests[1].supports_send_message);
        assert!(manifests[1].supports_resume_session);
    }

    #[test]
    fn registers_builtin_providers_for_default_dirs() {
        let mut registry = AdapterRegistry::new();
        register_builtin_providers(&mut registry, &BTreeMap::new());
        assert!(registry.find("claude-code").is_some());
        assert!(registry.find("antigravity").is_some());
    }
}
