//! Which sessions the store lets go of, so that a dashboard left open does not grow without
//! end.
//!
//! Only sessions that the latest poll of their provider did not report are ever let go: closed
//! ones it no longer lists, and pushed ones. They go once they have been closed for long enough,
//! and the oldest go when an agent has too many.

use panoptes_dash_protocol::SessionEndpoint;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const HOUR: Duration = Duration::from_secs(60 * 60);

/// How long a session stays after it closed, at least. With `--recent-hours 0` too, the user
/// gets to see that it ended, and can still resume it.
const MIN_CLOSED_RETENTION: Duration = HOUR;

/// How many sessions missing from its latest poll an agent may have.
pub(super) const MAX_UNREPORTED_PER_AGENT: usize = 2_000;

/// A session missing from the latest poll of its provider.
#[derive(Debug, Clone, Copy)]
pub(super) struct Unreported<'a> {
    /// The session.
    pub(super) endpoint: &'a SessionEndpoint,
    /// When it closed; `None` while it is open.
    pub(super) closed_at: Option<u64>,
    /// When it was last updated.
    pub(super) updated_at: u64,
}

impl Unreported<'_> {
    /// Smaller goes first: closed sessions before open ones, then the older before the newer.
    fn priority(&self) -> (bool, u64, &SessionEndpoint) {
        let since = self.closed_at.unwrap_or(self.updated_at);
        (self.closed_at.is_none(), since, self.endpoint)
    }
}

/// How long closed sessions stay, and how many an agent may have.
#[derive(Debug)]
pub(super) struct Retention {
    closed_for_ms: u64,
    max_per_agent: usize,
    /// Agents whose excess sessions were already logged.
    logged: HashSet<String>,
}

impl Retention {
    /// Closed sessions stay for `recent_hours`, the window in which providers list them, and for
    /// at least [`MIN_CLOSED_RETENTION`].
    pub(super) fn new(recent_hours: u64) -> Self {
        let window = HOUR.saturating_mul(u32::try_from(recent_hours).unwrap_or(u32::MAX));
        let closed_for = window.max(MIN_CLOSED_RETENTION);
        Self {
            closed_for_ms: u64::try_from(closed_for.as_millis()).unwrap_or(u64::MAX),
            max_per_agent: MAX_UNREPORTED_PER_AGENT,
            logged: HashSet::new(),
        }
    }

    /// The same, with room for `max_per_agent` sessions.
    #[cfg(test)]
    pub(super) fn with_max_per_agent(mut self, max_per_agent: usize) -> Self {
        self.max_per_agent = max_per_agent;
        self
    }

    /// The sessions of `unreported` to let go of at `now`.
    pub(super) fn excess<'a>(
        &mut self,
        unreported: impl Iterator<Item = Unreported<'a>>,
        now: u64,
    ) -> Vec<SessionEndpoint> {
        let mut excess = Vec::new();
        let mut kept: HashMap<&str, Vec<Unreported<'a>>> = HashMap::new();
        for session in unreported {
            let closed_for = session.closed_at.map(|at| now.saturating_sub(at));
            if closed_for.is_some_and(|ms| ms >= self.closed_for_ms) {
                excess.push(session.endpoint.clone());
            } else {
                let agent_id = session.endpoint.agent_id.as_str();
                kept.entry(agent_id).or_default().push(session);
            }
        }
        for (agent_id, mut sessions) in kept {
            let Some(surplus @ 1..) = sessions.len().checked_sub(self.max_per_agent) else {
                continue;
            };
            if self.logged.insert(agent_id.to_string()) {
                tracing::warn!(
                    agent_id,
                    limit = self.max_per_agent,
                    "too many closed or pushed sessions: dropping the oldest from now on"
                );
            }
            sessions.sort_unstable_by(|a, b| a.priority().cmp(&b.priority()));
            excess.extend(sessions[..surplus].iter().map(|s| s.endpoint.clone()));
        }
        excess
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::endpoint;
    use rstest::rstest;

    const HOUR_MS: u64 = 3_600_000;
    const NOW: u64 = 1_000 * HOUR_MS;

    /// The ids of `sessions` (id, closed at, updated at) that `retention` lets go of.
    fn excess(
        retention: &mut Retention,
        agent_id: &str,
        sessions: &[(&str, Option<u64>, u64)],
    ) -> Vec<String> {
        let endpoints: Vec<_> = sessions
            .iter()
            .map(|(id, ..)| endpoint(agent_id, id))
            .collect();
        let unreported =
            endpoints
                .iter()
                .zip(sessions)
                .map(|(endpoint, &(_, closed_at, updated_at))| Unreported {
                    endpoint,
                    closed_at,
                    updated_at,
                });
        let mut ids: Vec<_> = retention
            .excess(unreported, NOW)
            .into_iter()
            .map(|endpoint| endpoint.session_id)
            .collect();
        ids.sort();
        ids
    }

    #[rstest]
    #[case::within_the_window(24, 24 * HOUR_MS - 1, false)]
    #[case::at_the_end_of_the_window(24, 24 * HOUR_MS, true)]
    #[case::without_history_within_the_hour(0, HOUR_MS - 1, false)]
    #[case::without_history_after_an_hour(0, HOUR_MS, true)]
    #[case::endless_window(u64::MAX, NOW, false)]
    fn closed_sessions_go_after_the_window(
        #[case] recent_hours: u64,
        #[case] closed_for_ms: u64,
        #[case] gone: bool,
    ) {
        let mut retention = Retention::new(recent_hours);
        let session = ("s", Some(NOW - closed_for_ms), 0);
        assert_eq!(!excess(&mut retention, "ag", &[session]).is_empty(), gone);
    }

    #[test]
    fn open_sessions_stay_however_old_they_are() {
        assert!(excess(&mut Retention::new(0), "ag", &[("s", None, 0)]).is_empty());
    }

    #[test]
    fn the_oldest_closed_sessions_go_first_then_the_oldest_open_ones() {
        let sessions = [
            ("open-old", None, 1),
            ("open-new", None, NOW),
            ("closed-new", Some(NOW - 1), 0),
            ("closed-old", Some(NOW - 2), NOW),
        ];
        let excess_with_room_for = |max| {
            let mut retention = Retention::new(24).with_max_per_agent(max);
            excess(&mut retention, "ag", &sessions)
        };
        assert!(excess_with_room_for(4).is_empty());
        assert_eq!(excess_with_room_for(3), ["closed-old"]);
        assert_eq!(excess_with_room_for(2), ["closed-new", "closed-old"]);
        assert_eq!(
            excess_with_room_for(1),
            ["closed-new", "closed-old", "open-old"]
        );
    }

    #[test]
    fn expired_sessions_do_not_count_towards_the_limit() {
        let mut retention = Retention::new(24).with_max_per_agent(1);
        let sessions = [("expired", Some(0), 0), ("closed", Some(NOW), 0)];
        assert_eq!(excess(&mut retention, "ag", &sessions), ["expired"]);
    }

    #[test]
    fn every_agent_has_a_limit_of_its_own() {
        let endpoints = [endpoint("a", "1"), endpoint("b", "1"), endpoint("b", "2")];
        let unreported = endpoints.iter().map(|endpoint| Unreported {
            endpoint,
            closed_at: Some(NOW),
            updated_at: 0,
        });
        let mut retention = Retention::new(24).with_max_per_agent(1);
        assert_eq!(retention.excess(unreported, NOW), [endpoint("b", "1")]);
    }
}
