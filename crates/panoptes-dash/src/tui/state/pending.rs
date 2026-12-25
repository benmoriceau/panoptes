//! Tracks newly launched sessions waiting to be auto-attached to a tab group.
//!
//! When the user starts a session from a group tab, the provider may return a `session_id`
//! immediately or `None` (the session only appears on a later poll). [`PendingAttachments`]
//! holds these in-flight launches until either the launch response gives an ID, a subsequent
//! poll discovers a matching new open session, the target group is deleted, or the entry
//! expires after [`PENDING_ATTACHMENT_TTL_MS`].

use crate::tab_groups::TabGroupStore;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot};
use std::collections::HashSet;

/// How long a pending attachment waits for its session to appear before expiring (2 minutes).
pub const PENDING_ATTACHMENT_TTL_MS: u64 = 120_000;

/// A session launch that should be attached to a tab group once discovered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAttachment {
    /// Launch ticket matching [`Effect::StartSession`](crate::tui::action::Effect::StartSession)
    /// and [`AppEvent::SessionStarted`](crate::tui::action::AppEvent::SessionStarted).
    pub ticket: u64,
    /// Provider `agent_id` that was launched.
    pub agent_id: String,
    /// Tab group to attach the newly started session to.
    pub group: String,
    /// Requested working directory (or default cwd), used to prefer matching candidates.
    pub cwd: Option<String>,
    /// Session IDs of `agent_id` already present when the launch was submitted.
    pub known: HashSet<String>,
    /// Timestamp when the launch was submitted, in Unix milliseconds.
    pub created_ms: u64,
    /// Whether this launched session should also be recorded as the group's control plane.
    pub is_control_plane: bool,
}

/// FIFO queue of recently launched sessions waiting to be attached to a tab group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingAttachments {
    entries: Vec<PendingAttachment>,
}

impl PendingAttachments {
    /// Adds a pending attachment to the queue.
    pub fn push(&mut self, entry: PendingAttachment) {
        self.entries.push(entry);
    }

    /// Removes and returns the pending attachment with `ticket`, if present.
    pub fn take_by_ticket(&mut self, ticket: u64) -> Option<PendingAttachment> {
        let pos = self.entries.iter().position(|e| e.ticket == ticket)?;
        Some(self.entries.remove(pos))
    }

    /// Drops all pending attachments targeting `group`.
    pub fn remove_group(&mut self, group: &str) {
        self.entries.retain(|e| e.group != group);
    }

    /// Drops entries that have expired or whose target group no longer exists.
    pub fn prune(&mut self, now_ms: u64, tab_groups: &TabGroupStore) {
        self.entries.retain(|e| {
            now_ms.saturating_sub(e.created_ms) < PENDING_ATTACHMENT_TTL_MS
                && tab_groups.contains_group(&e.group)
        });
    }

    /// Matches pending attachments (FIFO) against newly-appeared open sessions in `sessions`,
    /// assigning each match to its target group in `tab_groups`.
    ///
    /// Returns `true` if at least one session was assigned.
    pub fn apply_discovered(
        &mut self,
        sessions: &[SessionSnapshot],
        tab_groups: &mut TabGroupStore,
        now_ms: u64,
    ) -> bool {
        self.prune(now_ms, tab_groups);
        if self.entries.is_empty() {
            return false;
        }

        let mut assigned_any = false;
        let mut remaining = Vec::with_capacity(self.entries.len());
        for pending in self.entries.drain(..) {
            let best = sessions
                .iter()
                .filter(|s| {
                    s.agent_id == pending.agent_id
                        && s.status.is_open()
                        && !pending.known.contains(&s.session_id)
                        && tab_groups.group_for(&s.agent_id, &s.session_id).is_none()
                })
                .max_by(|a, b| compare_candidates(a, b, pending.cwd.as_deref()));

            if let Some(matched) = best {
                let assigned = if pending.is_control_plane {
                    tab_groups
                        .set_control_plane(
                            &pending.group,
                            Some(SessionEndpoint {
                                agent_id: matched.agent_id.clone(),
                                session_id: matched.session_id.clone(),
                            }),
                        )
                        .is_ok()
                } else {
                    tab_groups
                        .assign_session(
                            &matched.agent_id,
                            &matched.session_id,
                            Some(&pending.group),
                        )
                        .is_ok()
                };
                if assigned {
                    assigned_any = true;
                }
            } else {
                remaining.push(pending);
            }
        }
        self.entries = remaining;
        assigned_any
    }

    /// Whether there are no pending attachments.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of pending attachments.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Orders two candidate sessions so the better match is `Greater`.
///
/// Prefers normalized `cwd` equality when both sides are known, then newest `started_at_ms`,
/// then `session_id` for determinism.
fn compare_candidates(
    a: &SessionSnapshot,
    b: &SessionSnapshot,
    requested_cwd: Option<&str>,
) -> std::cmp::Ordering {
    let a_cwd = cwd_matches(a.cwd.as_deref(), requested_cwd);
    let b_cwd = cwd_matches(b.cwd.as_deref(), requested_cwd);
    a_cwd
        .cmp(&b_cwd)
        .then_with(|| a.started_at_ms.cmp(&b.started_at_ms))
        .then_with(|| a.session_id.cmp(&b.session_id))
}

fn cwd_matches(session_cwd: Option<&str>, requested_cwd: Option<&str>) -> bool {
    match (session_cwd, requested_cwd) {
        (Some(a), Some(b)) => normalize_cwd(a) == normalize_cwd(b),
        _ => false,
    }
}

fn normalize_cwd(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() && !path.is_empty() {
        "/"
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{AGENT_ID, FIXED_NOW_MS, SessionBuilder};
    use panoptes_dash_protocol::SessionStatus;

    fn store_with(groups: &[&str]) -> TabGroupStore {
        let mut store = TabGroupStore::new_in_memory();
        for g in groups {
            store.create_group(g).unwrap();
        }
        store
    }

    fn pending(
        ticket: u64,
        group: &str,
        cwd: Option<&str>,
        known: &[&str],
        created_ms: u64,
    ) -> PendingAttachment {
        PendingAttachment {
            ticket,
            agent_id: AGENT_ID.into(),
            group: group.into(),
            cwd: cwd.map(str::to_string),
            known: known.iter().map(|s| (*s).to_string()).collect(),
            created_ms,
            is_control_plane: false,
        }
    }

    #[test]
    fn normalizes_trailing_slashes_while_preserving_root() {
        assert_eq!(normalize_cwd("/tmp/repo/"), "/tmp/repo");
        assert_eq!(normalize_cwd("/tmp/repo///"), "/tmp/repo");
        assert_eq!(normalize_cwd("/tmp/repo"), "/tmp/repo");
        assert_eq!(normalize_cwd("/"), "/");
        assert_eq!(normalize_cwd("///"), "/");
        assert_eq!(normalize_cwd(""), "");
    }

    #[test]
    fn matches_new_open_session_ignoring_known_and_closed() {
        let mut store = store_with(&["Frontend"]);
        let mut queue = PendingAttachments::default();
        queue.push(pending(
            1,
            "Frontend",
            Some("/tmp/app"),
            &["old-1"],
            FIXED_NOW_MS,
        ));

        let sessions = vec![
            SessionBuilder::new("old-1").cwd("/tmp/app").build(),
            SessionBuilder::new("closed-new")
                .cwd("/tmp/app")
                .status(SessionStatus::Close)
                .build(),
            SessionBuilder::new("other-agent")
                .agent("agent-beta", "Agent Beta")
                .cwd("/tmp/app")
                .build(),
        ];
        assert!(!queue.apply_discovered(&sessions, &mut store, FIXED_NOW_MS + 1_000));
        assert_eq!(queue.len(), 1);

        let mut next = sessions;
        next.push(SessionBuilder::new("fresh-1").cwd("/tmp/app/").build());
        assert!(queue.apply_discovered(&next, &mut store, FIXED_NOW_MS + 2_000));
        assert!(queue.is_empty());
        assert_eq!(store.group_for(AGENT_ID, "fresh-1"), Some("Frontend"));
        assert_eq!(store.group_for(AGENT_ID, "old-1"), None);
    }

    #[test]
    fn prefers_matching_cwd_then_newest_started_at() {
        let mut store = store_with(&["Frontend"]);
        let mut queue = PendingAttachments::default();
        queue.push(pending(
            1,
            "Frontend",
            Some("/tmp/target"),
            &[],
            FIXED_NOW_MS,
        ));

        let mut other_newer = SessionBuilder::new("other-newer").cwd("/tmp/other").build();
        other_newer.started_at_ms = Some(FIXED_NOW_MS + 500);
        let mut match_older = SessionBuilder::new("match-older")
            .cwd("/tmp/target/")
            .build();
        match_older.started_at_ms = Some(FIXED_NOW_MS + 100);

        assert!(queue.apply_discovered(
            &[other_newer, match_older],
            &mut store,
            FIXED_NOW_MS + 1_000
        ));
        assert_eq!(store.group_for(AGENT_ID, "match-older"), Some("Frontend"));
        assert_eq!(store.group_for(AGENT_ID, "other-newer"), None);
    }

    #[test]
    fn falls_back_to_newest_started_at_when_cwd_unknown() {
        let mut store = store_with(&["Frontend"]);
        let mut queue = PendingAttachments::default();
        queue.push(pending(
            1,
            "Frontend",
            Some("/tmp/target"),
            &[],
            FIXED_NOW_MS,
        ));

        let mut older = SessionBuilder::new("s-older").build();
        older.cwd = None;
        older.started_at_ms = Some(FIXED_NOW_MS + 100);
        let mut newer = SessionBuilder::new("s-newer").build();
        newer.cwd = None;
        newer.started_at_ms = Some(FIXED_NOW_MS + 300);

        assert!(queue.apply_discovered(&[older, newer], &mut store, FIXED_NOW_MS + 1_000));
        assert_eq!(store.group_for(AGENT_ID, "s-newer"), Some("Frontend"));
    }

    #[test]
    fn prunes_expired_and_deleted_group_entries() {
        let mut store = store_with(&["Frontend", "Backend"]);
        let mut queue = PendingAttachments::default();
        queue.push(pending(1, "Frontend", None, &[], FIXED_NOW_MS));
        queue.push(pending(2, "Backend", None, &[], FIXED_NOW_MS));

        store.delete_group("Backend").unwrap();
        queue.prune(FIXED_NOW_MS + PENDING_ATTACHMENT_TTL_MS - 1, &store);
        assert_eq!(queue.len(), 1);

        queue.prune(FIXED_NOW_MS + PENDING_ATTACHMENT_TTL_MS, &store);
        assert!(queue.is_empty());
    }
}
