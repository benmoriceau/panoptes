//! Tracks newly launched sessions waiting to be discovered on a later poll.
//!
//! When the user starts a session through the app (from any tab, or as a new group's control
//! plane), the provider may return a `session_id` immediately or `None` (the session only appears
//! on a later poll). [`PendingAttachments`] holds these in-flight launches until either the launch
//! response gives an ID, a subsequent poll discovers a matching new open session, or the entry
//! expires after [`PENDING_ATTACHMENT_TTL_MS`]. Matched sessions are always recorded as
//! app-created, and are also attached to their target tab group when one was requested and still
//! exists.

use crate::tab_groups::TabGroupStore;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot};
use std::collections::HashSet;

/// How long a pending launch waits for its session to appear before expiring (2 minutes).
pub const PENDING_ATTACHMENT_TTL_MS: u64 = 120_000;

/// Grace period during which a pending launch with an `expected_title` only matches a session
/// carrying that title or peer name, before falling back to `cwd` + `started_at_ms` ranking.
pub const EXPECTED_TITLE_FALLBACK_MS: u64 = 10_000;

/// A session launch started through the app, optionally targeting a tab group once discovered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAttachment {
    /// Launch ticket matching [`Effect::StartSession`](crate::tui::action::Effect::StartSession)
    /// and [`AppEvent::SessionStarted`](crate::tui::action::AppEvent::SessionStarted).
    pub ticket: u64,
    /// Provider `agent_id` that was launched.
    pub agent_id: String,
    /// Optional tab group to attach the newly started session to.
    pub group: Option<String>,
    /// Requested working directory (or default cwd), used to prefer matching candidates.
    pub cwd: Option<String>,
    /// Session IDs of `agent_id` already present when the launch was submitted.
    pub known: HashSet<String>,
    /// Timestamp when the launch was submitted, in Unix milliseconds.
    pub created_ms: u64,
    /// Whether this launched session should also be recorded as the group's control plane.
    pub is_control_plane: bool,
    /// Expected session title or peer name (from `--name`) for deterministic matching.
    pub expected_title: Option<String>,
    /// Factory unit title to bind this session to in `FactoryStore`, if any.
    pub factory_unit: Option<String>,
}

/// Outcome of matching pending launches against newly discovered sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryOutcome {
    /// Whether at least one session was newly recorded as app-created.
    pub recorded_any: bool,
    /// Whether at least one session was assigned to a tab group (requiring a save).
    pub assigned_any: bool,
    /// Factory unit bindings discovered during this pass: `(group, unit_title, endpoint)`.
    pub matched_units: Vec<(String, String, SessionEndpoint)>,
    /// Expected titles discovered for matched sessions: `(endpoint, expected_title)`.
    pub matched_titles: Vec<(SessionEndpoint, String)>,
}

/// FIFO queue of recently launched sessions waiting to be discovered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingAttachments {
    entries: Vec<PendingAttachment>,
}

impl PendingAttachments {
    /// Adds a pending launch to the queue.
    pub fn push(&mut self, entry: PendingAttachment) {
        self.entries.push(entry);
    }

    /// Removes and returns the pending launch with `ticket`, if present.
    pub fn take_by_ticket(&mut self, ticket: u64) -> Option<PendingAttachment> {
        let pos = self.entries.iter().position(|e| e.ticket == ticket)?;
        Some(self.entries.remove(pos))
    }

    /// Clears the target group on any pending launch targeting `group` (keeping the launch
    /// tracked so the session is still recorded as app-created when it appears).
    pub fn remove_group(&mut self, group: &str) {
        for entry in &mut self.entries {
            if entry.group.as_deref() == Some(group) {
                entry.group = None;
                entry.is_control_plane = false;
            }
        }
    }

    /// Drops expired entries and clears target groups that no longer exist.
    pub fn prune(&mut self, now_ms: u64, tab_groups: &TabGroupStore) {
        self.entries
            .retain(|e| now_ms.saturating_sub(e.created_ms) < PENDING_ATTACHMENT_TTL_MS);
        for entry in &mut self.entries {
            if let Some(group) = entry.group.as_deref()
                && !tab_groups.contains_group(group)
            {
                entry.group = None;
                entry.is_control_plane = false;
            }
        }
    }

    /// Matches pending launches against newly-appeared open sessions in `sessions`, recording
    /// each match in `app_created` and assigning it to its target group (if any) in
    /// `tab_groups`.
    ///
    /// Uses three deterministic passes so concurrent factory launches in the same `cwd` never
    /// steal each other's sessions:
    /// 1. Entries with `expected_title` match sessions whose `title` or `peer_name` equals it
    ///    (ignoring ASCII case).
    /// 2. Entries without `expected_title` match by `cwd` + `started_at_ms` ranking.
    /// 3. Entries with `expected_title` older than [`EXPECTED_TITLE_FALLBACK_MS`] fall back to
    ///    `cwd` + `started_at_ms` ranking for providers that do not echo `--name`.
    pub fn apply_discovered(
        &mut self,
        sessions: &[SessionSnapshot],
        tab_groups: &mut TabGroupStore,
        app_created: &mut HashSet<SessionEndpoint>,
        now_ms: u64,
    ) -> DiscoveryOutcome {
        self.prune(now_ms, tab_groups);
        if self.entries.is_empty() {
            return DiscoveryOutcome::default();
        }

        let mut outcome = DiscoveryOutcome::default();
        let mut claimed: HashSet<SessionEndpoint> = HashSet::new();
        let drained: Vec<PendingAttachment> = std::mem::take(&mut self.entries);

        let try_match = |pending: &PendingAttachment,
                         require_title: bool,
                         claimed: &mut HashSet<SessionEndpoint>,
                         tab_groups: &mut TabGroupStore,
                         app_created: &mut HashSet<SessionEndpoint>,
                         outcome: &mut DiscoveryOutcome|
         -> bool {
            let best = sessions
                .iter()
                .filter(|s| {
                    let ep = SessionEndpoint {
                        agent_id: s.agent_id.clone(),
                        session_id: s.session_id.clone(),
                    };
                    s.agent_id == pending.agent_id
                        && s.status.is_open()
                        && !pending.known.contains(&s.session_id)
                        && !app_created.contains(&ep)
                        && !claimed.contains(&ep)
                        && (pending.group.is_none()
                            || tab_groups.group_for(&s.agent_id, &s.session_id).is_none())
                        && (!require_title || title_matches(s, pending.expected_title.as_deref()))
                })
                .max_by(|a, b| compare_candidates(a, b, pending.cwd.as_deref()));

            let Some(matched) = best else {
                return false;
            };
            let ep = SessionEndpoint {
                agent_id: matched.agent_id.clone(),
                session_id: matched.session_id.clone(),
            };
            claimed.insert(ep.clone());
            if app_created.insert(ep.clone()) {
                outcome.recorded_any = true;
            }
            if let Some(group) = pending.group.as_deref() {
                let assigned = if pending.is_control_plane {
                    tab_groups
                        .set_control_plane(group, Some(ep.clone()))
                        .is_ok()
                } else {
                    tab_groups
                        .assign_session(&matched.agent_id, &matched.session_id, Some(group))
                        .is_ok()
                };
                if assigned {
                    outcome.assigned_any = true;
                }
                if let Some(unit_title) = pending.factory_unit.as_deref() {
                    outcome.matched_units.push((
                        group.to_string(),
                        unit_title.to_string(),
                        ep.clone(),
                    ));
                }
            }
            if let Some(expected_title) = pending.expected_title.as_deref() {
                outcome
                    .matched_titles
                    .push((ep, expected_title.to_string()));
            }
            true
        };

        // Pass 1: exact title/peer_name matches.
        let mut after_pass1 = Vec::with_capacity(drained.len());
        for pending in drained {
            if pending.expected_title.is_some()
                && try_match(
                    &pending,
                    true,
                    &mut claimed,
                    tab_groups,
                    app_created,
                    &mut outcome,
                )
            {
                continue;
            }
            after_pass1.push(pending);
        }

        // Pass 2: untitled launches match by cwd + recency.
        let mut after_pass2 = Vec::with_capacity(after_pass1.len());
        for pending in after_pass1 {
            if pending.expected_title.is_none()
                && try_match(
                    &pending,
                    false,
                    &mut claimed,
                    tab_groups,
                    app_created,
                    &mut outcome,
                )
            {
                continue;
            }
            after_pass2.push(pending);
        }

        // Pass 3: expired expected_title grace window falls back to cwd + recency.
        let mut remaining = Vec::with_capacity(after_pass2.len());
        for pending in after_pass2 {
            let aged = now_ms.saturating_sub(pending.created_ms) >= EXPECTED_TITLE_FALLBACK_MS;
            if aged
                && try_match(
                    &pending,
                    false,
                    &mut claimed,
                    tab_groups,
                    app_created,
                    &mut outcome,
                )
            {
                continue;
            }
            remaining.push(pending);
        }

        self.entries = remaining;
        outcome
    }

    /// Whether there are no pending launches.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of pending launches.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Number of pending launches targeting a tab group.
    #[cfg(test)]
    pub fn group_attachment_count(&self) -> usize {
        self.entries.iter().filter(|e| e.group.is_some()).count()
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

fn title_matches(session: &SessionSnapshot, expected: Option<&str>) -> bool {
    let Some(expected) = expected.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    session.title.eq_ignore_ascii_case(expected)
        || session
            .peer_name
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(expected))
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
        group: Option<&str>,
        cwd: Option<&str>,
        known: &[&str],
        created_ms: u64,
    ) -> PendingAttachment {
        PendingAttachment {
            ticket,
            agent_id: AGENT_ID.into(),
            group: group.map(str::to_string),
            cwd: cwd.map(str::to_string),
            known: known.iter().map(|s| (*s).to_string()).collect(),
            created_ms,
            is_control_plane: false,
            expected_title: None,
            factory_unit: None,
        }
    }

    #[test]
    fn expected_title_matches_out_of_order_factory_sessions_without_swapping() {
        let mut store = store_with(&["Acme"]);
        let mut app_created = HashSet::new();
        let mut queue = PendingAttachments::default();
        queue.push(PendingAttachment {
            ticket: 1,
            agent_id: AGENT_ID.into(),
            group: Some("Acme".into()),
            cwd: Some("/tmp/acme".into()),
            known: HashSet::new(),
            created_ms: FIXED_NOW_MS,
            is_control_plane: true,
            expected_title: Some("Factory Manager".into()),
            factory_unit: None,
        });
        queue.push(PendingAttachment {
            ticket: 2,
            agent_id: AGENT_ID.into(),
            group: Some("Acme".into()),
            cwd: Some("/tmp/acme".into()),
            known: HashSet::new(),
            created_ms: FIXED_NOW_MS,
            is_control_plane: false,
            expected_title: Some("Backend API".into()),
            factory_unit: Some("Backend API".into()),
        });
        queue.push(PendingAttachment {
            ticket: 3,
            agent_id: AGENT_ID.into(),
            group: Some("Acme".into()),
            cwd: Some("/tmp/acme".into()),
            known: HashSet::new(),
            created_ms: FIXED_NOW_MS,
            is_control_plane: false,
            expected_title: Some("Frontend UI".into()),
            factory_unit: Some("Frontend UI".into()),
        });

        // First poll sees only Frontend UI — Manager must NOT steal it!
        let front = SessionBuilder::new("s-front")
            .cwd("/tmp/acme")
            .title("Frontend UI")
            .build();
        let out = queue.apply_discovered(
            std::slice::from_ref(&front),
            &mut store,
            &mut app_created,
            FIXED_NOW_MS + 1_000,
        );
        assert!(out.assigned_any);
        assert!(store.control_plane_for("Acme").is_none());
        assert_eq!(out.matched_units.len(), 1);
        assert_eq!(out.matched_units[0].1, "Frontend UI");
        assert_eq!(queue.len(), 2);

        // Next poll sees Backend API and Factory Manager (by peer_name).
        let back = SessionBuilder::new("s-back")
            .cwd("/tmp/acme")
            .title("Backend API")
            .build();
        let mgr = SessionBuilder::new("s-mgr")
            .cwd("/tmp/acme")
            .title("Control plane prompt")
            .peer("Factory Manager")
            .build();
        let out = queue.apply_discovered(
            &[front, back, mgr],
            &mut store,
            &mut app_created,
            FIXED_NOW_MS + 2_000,
        );
        assert!(queue.is_empty());
        assert_eq!(
            store
                .control_plane_for("Acme")
                .map(|e| e.session_id.as_str()),
            Some("s-mgr")
        );
        assert_eq!(out.matched_units[0].1, "Backend API");
        assert_eq!(out.matched_units[0].2.session_id, "s-back");
    }

    #[test]
    fn expected_title_falls_back_to_cwd_after_grace_period() {
        let mut store = store_with(&["Acme"]);
        let mut app_created = HashSet::new();
        let mut queue = PendingAttachments::default();
        queue.push(PendingAttachment {
            ticket: 1,
            agent_id: AGENT_ID.into(),
            group: Some("Acme".into()),
            cwd: Some("/tmp/acme".into()),
            known: HashSet::new(),
            created_ms: FIXED_NOW_MS,
            is_control_plane: false,
            expected_title: Some("Backend API".into()),
            factory_unit: Some("Backend API".into()),
        });
        let untitled = SessionBuilder::new("s-1")
            .cwd("/tmp/acme")
            .title("Some provider auto title")
            .build();

        // Within grace window: waits for exact title.
        let out = queue.apply_discovered(
            std::slice::from_ref(&untitled),
            &mut store,
            &mut app_created,
            FIXED_NOW_MS + EXPECTED_TITLE_FALLBACK_MS - 1,
        );
        assert!(!out.assigned_any);
        assert_eq!(queue.len(), 1);

        // After grace window: attaches by cwd fallback.
        let out = queue.apply_discovered(
            &[untitled],
            &mut store,
            &mut app_created,
            FIXED_NOW_MS + EXPECTED_TITLE_FALLBACK_MS,
        );
        assert!(out.assigned_any);
        assert!(queue.is_empty());
        assert_eq!(out.matched_units[0].1, "Backend API");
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
        let mut app_created = HashSet::new();
        let mut queue = PendingAttachments::default();
        queue.push(pending(
            1,
            Some("Frontend"),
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
        let outcome = queue.apply_discovered(
            &sessions,
            &mut store,
            &mut app_created,
            FIXED_NOW_MS + 1_000,
        );
        assert_eq!(outcome, DiscoveryOutcome::default());
        assert_eq!(queue.len(), 1);

        let mut next = sessions;
        next.push(SessionBuilder::new("fresh-1").cwd("/tmp/app/").build());
        let outcome =
            queue.apply_discovered(&next, &mut store, &mut app_created, FIXED_NOW_MS + 2_000);
        assert!(outcome.recorded_any && outcome.assigned_any);
        assert!(queue.is_empty());
        assert_eq!(store.group_for(AGENT_ID, "fresh-1"), Some("Frontend"));
        assert_eq!(store.group_for(AGENT_ID, "old-1"), None);
        assert!(app_created.contains(&SessionEndpoint {
            agent_id: AGENT_ID.into(),
            session_id: "fresh-1".into(),
        }));
    }

    #[test]
    fn matches_ungrouped_launches_without_assigning_group() {
        let mut store = store_with(&["Frontend"]);
        let mut app_created = HashSet::new();
        let mut queue = PendingAttachments::default();
        queue.push(pending(1, None, Some("/tmp/app"), &["old-1"], FIXED_NOW_MS));
        queue.push(pending(2, None, Some("/tmp/app"), &["old-1"], FIXED_NOW_MS));

        let sessions = vec![
            SessionBuilder::new("old-1").cwd("/tmp/app").build(),
            SessionBuilder::new("fresh-1").cwd("/tmp/app").build(),
            SessionBuilder::new("fresh-2").cwd("/tmp/app").build(),
        ];
        let outcome = queue.apply_discovered(
            &sessions,
            &mut store,
            &mut app_created,
            FIXED_NOW_MS + 1_000,
        );
        assert!(outcome.recorded_any);
        assert!(!outcome.assigned_any);
        assert!(queue.is_empty());
        assert_eq!(app_created.len(), 2);
        assert!(app_created.contains(&SessionEndpoint {
            agent_id: AGENT_ID.into(),
            session_id: "fresh-1".into(),
        }));
        assert!(app_created.contains(&SessionEndpoint {
            agent_id: AGENT_ID.into(),
            session_id: "fresh-2".into(),
        }));
        assert_eq!(store.group_for(AGENT_ID, "fresh-1"), None);
    }

    #[test]
    fn prefers_matching_cwd_then_newest_started_at() {
        let mut store = store_with(&["Frontend"]);
        let mut app_created = HashSet::new();
        let mut queue = PendingAttachments::default();
        queue.push(pending(
            1,
            Some("Frontend"),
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

        let outcome = queue.apply_discovered(
            &[other_newer, match_older],
            &mut store,
            &mut app_created,
            FIXED_NOW_MS + 1_000,
        );
        assert!(outcome.recorded_any && outcome.assigned_any);
        assert_eq!(store.group_for(AGENT_ID, "match-older"), Some("Frontend"));
        assert_eq!(store.group_for(AGENT_ID, "other-newer"), None);
    }

    #[test]
    fn falls_back_to_newest_started_at_when_cwd_unknown() {
        let mut store = store_with(&["Frontend"]);
        let mut app_created = HashSet::new();
        let mut queue = PendingAttachments::default();
        queue.push(pending(
            1,
            Some("Frontend"),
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

        let outcome = queue.apply_discovered(
            &[older, newer],
            &mut store,
            &mut app_created,
            FIXED_NOW_MS + 1_000,
        );
        assert!(outcome.recorded_any && outcome.assigned_any);
        assert_eq!(store.group_for(AGENT_ID, "s-newer"), Some("Frontend"));
    }

    #[test]
    fn prunes_expired_entries_and_clears_deleted_groups() {
        let mut store = store_with(&["Frontend", "Backend"]);
        let mut queue = PendingAttachments::default();
        queue.push(pending(1, Some("Frontend"), None, &[], FIXED_NOW_MS));
        queue.push(pending(2, Some("Backend"), None, &[], FIXED_NOW_MS));

        store.delete_group("Backend").unwrap();
        queue.prune(FIXED_NOW_MS + PENDING_ATTACHMENT_TTL_MS - 1, &store);
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.group_attachment_count(), 1);

        queue.prune(FIXED_NOW_MS + PENDING_ATTACHMENT_TTL_MS, &store);
        assert!(queue.is_empty());
    }
}
