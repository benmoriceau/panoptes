//! Agent providers: the manifest a provider introduces itself with, its answer to a shutdown, and
//! the remaining quota of its account.

use serde::{Deserialize, Serialize};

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
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderManifest {
    /// Stable identifier of the agent, e.g. `"agent-alpha"`. Sessions carry the same value.
    pub agent_id: String,
    /// Human-readable agent name shown in the dashboard.
    pub display_name: String,
    /// Protocol version the plugin speaks; see
    /// [`PROTOCOL_VERSION`](crate::PROTOCOL_VERSION).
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
}

fn default_true() -> bool {
    true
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

/// Result returned by `agent.shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownResult {
    /// Always `true`.
    pub ok: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PROTOCOL_VERSION;
    use crate::test_support::round_trip;
    use serde_json::json;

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
    fn a_quota_without_a_timestamp_still_parses() {
        let raw = json!({ "agent_id": "claude-code", "label": "Claude" });
        let quota: ProviderQuota = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(quota.updated_at_ms, None);
        assert_eq!(serde_json::to_value(&quota).unwrap(), raw);
    }
}
