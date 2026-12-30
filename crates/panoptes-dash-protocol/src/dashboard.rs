//! The state of the whole dashboard: everything the engine knows at one moment, and the session
//! counts it shows.

use crate::{
    ProviderManifest, ProviderQuota, SessionGroup, SessionLink, SessionSnapshot, SessionStatus,
};
use serde::{Deserialize, Serialize};

/// Aggregate session counts by status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusCounts {
    /// Number of sessions of any status, including [`SessionStatus::Unknown`] ones (which
    /// have no counter of their own).
    pub total: usize,
    /// Sessions in [`SessionStatus::WaitingForInput`].
    pub waiting_for_input: usize,
    /// Sessions in [`SessionStatus::Working`].
    pub working: usize,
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
                SessionStatus::Working => counts.working += 1,
                SessionStatus::Idle => counts.idle += 1,
                SessionStatus::Close => counts.close += 1,
                SessionStatus::Unknown => {}
            }
        }
        counts
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::QuotaWindow;
    use crate::test_support::session;
    use serde_json::json;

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
            idle: 1,
            close: 2,
        };
        assert_eq!(StatusCounts::from_sessions(&sessions), expected);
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
}
