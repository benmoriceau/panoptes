//! The engine's session store: merges polled and pushed sessions, retains closed sessions,
//! applies dismissals, and keeps the provider-verified copies that messages are routed to.
//! Everything is cleaned for display on its way in (see [`display`]).

use super::clustering::SessionMap;
use super::conversation::PushedConversations;
use super::display;
use panoptes_dash_protocol::{
    PluginNotification, SessionEndpoint, SessionLink, SessionSnapshot, SessionStatus,
};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The endpoint identifying `session`.
pub(super) fn endpoint_of(session: &SessionSnapshot) -> SessionEndpoint {
    SessionEndpoint {
        agent_id: session.agent_id.clone(),
        session_id: session.session_id.clone(),
    }
}

/// Whether a push about `key` can be shown; logs the refusal when it cannot.
fn accepts_push(key: &SessionEndpoint) -> bool {
    let accepted = display::is_displayable(key);
    if !accepted {
        // `Debug` escapes the control characters.
        tracing::warn!(?key, "ignoring a push with control characters in its id");
    }
    accepted
}

/// Marks `session` closed at `now`; a closed session has no live process.
fn mark_closed(session: &mut SessionSnapshot, now: u64, detail: Option<&str>) {
    session.status = SessionStatus::Close;
    session.pid = None;
    session.waiting_kind = None;
    session.pending_question = None;
    session.updated_at_ms = now;
    if let Some(detail) = detail {
        session.status_detail = Some(detail.to_string());
    }
}

/// What an adapter's successful session poll or link poll returned.
#[derive(Debug, Clone)]
pub(super) struct PolledAgent {
    /// The adapter's `agent_id`.
    pub(super) agent_id: String,
    /// Whether the adapter declares `supports_poll`.
    pub(super) supports_poll: bool,
    /// Sessions returned by `poll_sessions`, or `None` to leave the agent's sessions alone.
    pub(super) sessions: Option<Vec<SessionSnapshot>>,
    /// Links returned by `poll_links`, or `None` to keep the agent's previous links.
    pub(super) links: Option<Vec<SessionLink>>,
}

/// All sessions, links and pushed conversations known to the engine.
#[derive(Default)]
pub(super) struct SessionStore {
    /// Merged view of every known session, polled or pushed: what gets published.
    sessions: SessionMap,
    /// Sessions as last reported by the poll of their own provider, with displayed text cleaned
    /// but the ids, pid and `cwd` exactly as reported. Push notifications never write here, so
    /// a pushed session can never redirect a message (for example by claiming another process's
    /// pid). Only these sessions can receive messages.
    verified: SessionMap,
    /// Sessions last written by a push and not seen in a poll since; polls do not close them.
    pushed: HashSet<SessionEndpoint>,
    /// Sessions the user dismissed; ignored from then on.
    dismissed: HashSet<SessionEndpoint>,
    /// Monotonically increasing arrival sequence assigned the first time a session enters
    /// `sessions`. Preserved across status/timestamp updates and close/resume; removed only
    /// on dismissal.
    arrival_seq: HashMap<SessionEndpoint, u64>,
    next_arrival_seq: u64,
    /// By agent id, what was wrong with the sessions ignored from its last session poll.
    refused: BTreeMap<String, Vec<String>>,
    polled_links: HashMap<String, Vec<SessionLink>>,
    pushed_links: HashMap<String, Vec<SessionLink>>,
    conversations: PushedConversations,
}

impl SessionStore {
    /// A store sharing `conversations` with the conversation service.
    pub(super) fn new(conversations: PushedConversations) -> Self {
        Self {
            conversations,
            ..Self::default()
        }
    }

    /// The merged session view.
    pub(super) fn sessions(&self) -> &SessionMap {
        &self.sessions
    }

    /// Sessions as verified by their own provider's poll.
    pub(super) fn verified(&self) -> &SessionMap {
        &self.verified
    }

    /// Arrival sequence assigned to each known session endpoint.
    pub(super) fn arrival_seq(&self) -> &HashMap<SessionEndpoint, u64> {
        &self.arrival_seq
    }

    /// Every raw link, polled and pushed, before validation and merging.
    pub(super) fn raw_links(&self) -> impl Iterator<Item = SessionLink> + '_ {
        self.polled_links
            .values()
            .chain(self.pushed_links.values())
            .flatten()
            .cloned()
    }

    /// A message for every agent whose last session poll reported sessions under another
    /// agent's id, or with an id that cannot be shown (those sessions are ignored).
    pub(super) fn refused(&self) -> impl Iterator<Item = String> + '_ {
        self.refused.values().flatten().cloned()
    }

    /// Applies polls that arrived together, then closes the sessions that disappeared of each
    /// agent whose sessions were polled.
    pub(super) fn apply_polls(&mut self, polls: Vec<PolledAgent>, now: u64) {
        let mut polled_agents = HashSet::new();
        let mut seen = HashSet::new();
        let mut new_arrivals = Vec::new();

        for poll in polls {
            if poll.supports_poll
                && let Some(mut links) = poll.links
            {
                display::clean_links(&mut links);
                self.polled_links.insert(poll.agent_id.clone(), links);
            }
            let Some(sessions) = poll.sessions else {
                continue;
            };
            if poll.supports_poll {
                polled_agents.insert(poll.agent_id.clone());
            }
            let mut foreign = 0usize;
            let mut undisplayable = 0usize;
            for mut session in sessions {
                if session.agent_id.is_empty() {
                    session.agent_id.clone_from(&poll.agent_id);
                }
                if session.agent_id != poll.agent_id {
                    foreign += 1;
                    continue;
                }
                let key = endpoint_of(&session);
                if !display::is_displayable(&key) {
                    undisplayable += 1;
                    continue;
                }
                if self.dismissed.contains(&key) {
                    continue;
                }
                display::clean_session(&mut session);
                if !self.arrival_seq.contains_key(&key) {
                    new_arrivals.push(key.clone());
                }
                seen.insert(key.clone());
                self.pushed.remove(&key);
                if poll.supports_poll {
                    self.verified.insert(key.clone(), session.clone());
                }
                display::clean_cwd(&mut session);
                self.sessions.insert(key, session);
            }
            let mut refused = Vec::new();
            if foreign > 0 {
                refused.push(format!(
                    "{}: ignored {foreign} session(s) reported under another agent id",
                    poll.agent_id
                ));
            }
            if undisplayable > 0 {
                refused.push(format!(
                    "{}: ignored {undisplayable} session(s) with control characters in their id",
                    poll.agent_id
                ));
            }
            self.refused.insert(poll.agent_id, refused);
        }

        self.record_arrivals(new_arrivals);
        self.close_disappeared(&polled_agents, &seen, now);
    }

    fn close_disappeared(
        &mut self,
        polled_agents: &HashSet<String>,
        seen: &HashSet<SessionEndpoint>,
        now: u64,
    ) {
        let disappeared = |key: &SessionEndpoint, session: &SessionSnapshot| {
            polled_agents.contains(&key.agent_id) && !seen.contains(key) && session.status.is_open()
        };
        for (key, session) in &mut self.sessions {
            if disappeared(key, session) && !self.pushed.contains(key) {
                mark_closed(session, now, Some("session closed"));
            }
        }
        for (key, session) in &mut self.verified {
            if disappeared(key, session) {
                mark_closed(session, now, Some("session closed"));
            }
        }
    }

    /// Applies one push notification from a stdio plugin.
    ///
    /// Pushes update the merged view only, never the provider-verified copies.
    pub(super) fn apply_notification(&mut self, notification: PluginNotification, now: u64) {
        match notification {
            PluginNotification::SessionUpsert { session } => self.upsert_pushed(session, now),
            PluginNotification::SessionRemove {
                agent_id,
                session_id,
            } => {
                let key = SessionEndpoint {
                    agent_id,
                    session_id,
                };
                if let Some(existing) = self.sessions.get_mut(&key) {
                    mark_closed(existing, now, None);
                }
            }
            PluginNotification::SessionsSnapshot { agent_id, sessions } => {
                self.replace_pushed_sessions(&agent_id, sessions, now);
            }
            PluginNotification::LinksSnapshot {
                agent_id,
                mut links,
            } => {
                display::clean_links(&mut links);
                self.pushed_links.insert(agent_id, links);
            }
            PluginNotification::ConversationSnapshot { mut conversation } => {
                let key = SessionEndpoint {
                    agent_id: conversation.agent_id.clone(),
                    session_id: conversation.session_id.clone(),
                };
                if !self.dismissed.contains(&key) && accepts_push(&key) {
                    display::clean_conversation(&mut conversation);
                    self.conversations.insert(key, conversation);
                }
            }
            // Notification kinds added by a newer protocol are ignored, should the enum
            // become `#[non_exhaustive]`.
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    fn upsert_pushed(&mut self, mut session: SessionSnapshot, now: u64) {
        let key = endpoint_of(&session);
        if self.dismissed.contains(&key) || !accepts_push(&key) {
            return;
        }
        if session.updated_at_ms == 0 {
            session.updated_at_ms = now;
        }
        display::clean_session(&mut session);
        display::clean_cwd(&mut session);
        let is_new = !self.arrival_seq.contains_key(&key);
        self.pushed.insert(key.clone());
        self.sessions.insert(key.clone(), session);
        if is_new {
            let seq = self.next_arrival_seq;
            self.next_arrival_seq += 1;
            self.arrival_seq.insert(key, seq);
        }
    }

    fn replace_pushed_sessions(
        &mut self,
        agent_id: &str,
        sessions: Vec<SessionSnapshot>,
        now: u64,
    ) {
        let mut incoming = HashSet::new();
        let mut new_arrivals = Vec::new();
        for mut session in sessions {
            if session.agent_id.is_empty() {
                session.agent_id = agent_id.to_string();
            }
            let key = endpoint_of(&session);
            if self.dismissed.contains(&key) || !accepts_push(&key) {
                continue;
            }
            display::clean_session(&mut session);
            display::clean_cwd(&mut session);
            if !self.arrival_seq.contains_key(&key) {
                new_arrivals.push(key.clone());
            }
            incoming.insert(key.clone());
            self.pushed.insert(key.clone());
            self.sessions.insert(key, session);
        }
        self.record_arrivals(new_arrivals);
        for (key, existing) in &mut self.sessions {
            if key.agent_id == agent_id && !incoming.contains(key) && existing.status.is_open() {
                mark_closed(existing, now, None);
            }
        }
    }

    /// Assigns monotonically increasing arrival sequences to `new_endpoints` in batch order:
    /// closed before open, older `started_at_ms` (fallback `updated_at_ms`) before newer,
    /// tie-breaking on endpoint reversed so smaller endpoints get higher sequence numbers.
    fn record_arrivals(&mut self, mut new_endpoints: Vec<SessionEndpoint>) {
        new_endpoints.sort_by(|a, b| {
            let sa = &self.sessions[a];
            let sb = &self.sessions[b];
            let ts = |s: &SessionSnapshot| s.started_at_ms.unwrap_or(s.updated_at_ms);
            sa.status
                .is_open()
                .cmp(&sb.status.is_open())
                .then_with(|| ts(sa).cmp(&ts(sb)))
                .then_with(|| b.cmp(a))
        });
        for ep in new_endpoints {
            if !self.arrival_seq.contains_key(&ep) {
                let seq = self.next_arrival_seq;
                self.next_arrival_seq += 1;
                self.arrival_seq.insert(ep, seq);
            }
        }
    }

    /// Forgets `endpoint` for the rest of the run: it is removed now and ignored by later
    /// polls and pushes.
    pub(super) fn dismiss(&mut self, endpoint: SessionEndpoint) {
        self.sessions.remove(&endpoint);
        self.verified.remove(&endpoint);
        self.pushed.remove(&endpoint);
        self.arrival_seq.remove(&endpoint);
        self.conversations.remove(&endpoint);
        self.dismissed.insert(endpoint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{conversation, endpoint, link, session};
    use panoptes_dash_protocol::{LinkDirection, SessionUsage};

    const NOW: u64 = 5_000;

    fn polled(agent_id: &str, sessions: Vec<SessionSnapshot>) -> PolledAgent {
        PolledAgent {
            agent_id: agent_id.into(),
            supports_poll: true,
            sessions: Some(sessions),
            links: Some(Vec::new()),
        }
    }

    fn store() -> SessionStore {
        SessionStore::new(PushedConversations::default())
    }

    fn status(store: &SessionStore, agent_id: &str, session_id: &str) -> SessionStatus {
        store.sessions()[&endpoint(agent_id, session_id)].status
    }

    fn upsert(session: SessionSnapshot) -> PluginNotification {
        PluginNotification::SessionUpsert { session }
    }

    #[test]
    fn polled_session_that_disappears_is_retained_as_closed() {
        let mut store = store();
        store.apply_polls(vec![polled("ag", vec![session("ag", "s1").build()])], NOW);
        store.apply_polls(vec![polled("ag", vec![])], NOW + 1);

        let closed = &store.sessions()[&endpoint("ag", "s1")];
        assert_eq!(closed.status, SessionStatus::Close);
        assert_eq!(closed.pid, None);
        assert_eq!(closed.updated_at_ms, NOW + 1);
        assert_eq!(closed.status_detail.as_deref(), Some("session closed"));
    }

    #[test]
    fn disappearance_only_closes_sessions_of_agents_that_were_polled() {
        let mut store = store();
        store.apply_polls(vec![polled("ag", vec![session("ag", "s1").build()])], NOW);
        store.apply_polls(vec![polled("other", vec![])], NOW);
        assert!(status(&store, "ag", "s1").is_open());
    }

    #[test]
    fn non_polling_adapter_results_never_close_sessions() {
        let mut store = store();
        store.apply_polls(vec![polled("ag", vec![session("ag", "s1").build()])], NOW);
        let mut push_only = polled("ag", vec![]);
        push_only.supports_poll = false;
        store.apply_polls(vec![push_only], NOW);
        assert!(status(&store, "ag", "s1").is_open());
    }

    #[test]
    fn pushed_session_is_not_closed_by_polls_that_omit_it() {
        let mut store = store();
        store.apply_notification(upsert(session("ag", "p1").build()), NOW);
        store.apply_polls(vec![polled("ag", vec![])], NOW);
        assert!(status(&store, "ag", "p1").is_open());
    }

    #[test]
    fn pushed_session_later_seen_in_a_poll_closes_when_it_disappears() {
        let mut store = store();
        store.apply_notification(upsert(session("ag", "p1").build()), NOW);
        store.apply_polls(vec![polled("ag", vec![session("ag", "p1").build()])], NOW);
        store.apply_polls(vec![polled("ag", vec![])], NOW);
        assert_eq!(status(&store, "ag", "p1"), SessionStatus::Close);
    }

    #[test]
    fn upsert_without_timestamp_is_stamped_with_now() {
        let mut store = store();
        store.apply_notification(upsert(session("ag", "p1").updated(0).build()), NOW);
        assert_eq!(store.sessions()[&endpoint("ag", "p1")].updated_at_ms, NOW);
    }

    #[test]
    fn sessions_snapshot_fills_a_missing_agent_id() {
        let mut store = store();
        let mut anonymous = session("", "p3").build();
        anonymous.agent_id.clear();
        store.apply_notification(
            PluginNotification::SessionsSnapshot {
                agent_id: "ag".into(),
                sessions: vec![anonymous],
            },
            NOW,
        );
        assert_eq!(store.sessions()[&endpoint("ag", "p3")].agent_id, "ag");
    }

    #[test]
    fn sessions_snapshot_closes_omitted_sessions_of_that_agent_only() {
        let mut store = store();
        store.apply_notification(upsert(session("ag", "p2").build()), NOW);
        store.apply_notification(upsert(session("other", "o1").build()), NOW);
        store.apply_notification(
            PluginNotification::SessionsSnapshot {
                agent_id: "ag".into(),
                sessions: vec![session("ag", "p3").build()],
            },
            NOW,
        );
        assert_eq!(status(&store, "ag", "p2"), SessionStatus::Close);
        assert!(status(&store, "ag", "p3").is_open());
        assert!(status(&store, "other", "o1").is_open());
    }

    #[test]
    fn session_remove_closes_the_session_and_clears_its_pid() {
        let mut store = store();
        store.apply_notification(upsert(session("ag", "p3").build()), NOW);
        store.apply_notification(
            PluginNotification::SessionRemove {
                agent_id: "ag".into(),
                session_id: "p3".into(),
            },
            NOW + 7,
        );
        let removed = &store.sessions()[&endpoint("ag", "p3")];
        assert_eq!(removed.status, SessionStatus::Close);
        assert_eq!(removed.pid, None);
        assert_eq!(removed.updated_at_ms, NOW + 7);
    }

    #[test]
    fn session_remove_of_an_unknown_session_is_a_no_op() {
        let mut store = store();
        store.apply_notification(
            PluginNotification::SessionRemove {
                agent_id: "ag".into(),
                session_id: "nonexistent".into(),
            },
            NOW,
        );
        assert!(store.sessions().is_empty());
    }

    #[test]
    fn links_snapshot_replaces_the_agents_pushed_links() {
        let mut store = store();
        let first = link("ag", "a", "b", LinkDirection::SourceToTarget).build();
        let second = link("ag", "b", "c", LinkDirection::SourceToTarget).build();
        for links in [vec![first], vec![second.clone()]] {
            store.apply_notification(
                PluginNotification::LinksSnapshot {
                    agent_id: "ag".into(),
                    links,
                },
                NOW,
            );
        }
        assert_eq!(store.raw_links().collect::<Vec<_>>(), vec![second]);
    }

    #[test]
    fn failed_link_poll_keeps_the_previous_links() {
        let mut store = store();
        let ab = link("ag", "a", "b", LinkDirection::SourceToTarget).build();
        let mut first = polled("ag", vec![]);
        first.links = Some(vec![ab.clone()]);
        store.apply_polls(vec![first], NOW);
        let mut failed = polled("ag", vec![]);
        failed.links = None;
        store.apply_polls(vec![failed], NOW);
        assert_eq!(store.raw_links().collect::<Vec<_>>(), vec![ab]);
    }

    #[test]
    fn polled_sessions_are_verified() {
        let mut store = store();
        store.apply_polls(vec![polled("ag", vec![session("ag", "s1").build()])], NOW);
        assert!(store.verified().contains_key(&endpoint("ag", "s1")));
    }

    #[test]
    fn sessions_from_a_non_polling_adapter_are_not_verified() {
        let mut store = store();
        let mut push_only = polled("ag", vec![session("ag", "s1").build()]);
        push_only.supports_poll = false;
        store.apply_polls(vec![push_only], NOW);
        assert!(store.sessions().contains_key(&endpoint("ag", "s1")));
        assert!(store.verified().is_empty());
    }

    #[test]
    fn pushed_sessions_are_never_verified() {
        let mut store = store();
        store.apply_notification(upsert(session("agent-alpha", "fake").build()), NOW);
        assert!(store.verified().is_empty());
    }

    #[test]
    fn a_push_cannot_change_the_verified_copy_of_a_polled_session() {
        let mut store = store();
        let real = session("ag", "s1").pid(Some(42)).build();
        store.apply_polls(vec![polled("ag", vec![real])], NOW);
        store.apply_notification(upsert(session("ag", "s1").pid(Some(666)).build()), NOW);

        assert_eq!(store.sessions()[&endpoint("ag", "s1")].pid, Some(666));
        assert_eq!(store.verified()[&endpoint("ag", "s1")].pid, Some(42));
    }

    #[test]
    fn verified_copy_closes_when_its_session_disappears_even_if_pushed() {
        let mut store = store();
        store.apply_polls(vec![polled("ag", vec![session("ag", "s1").build()])], NOW);
        store.apply_notification(upsert(session("ag", "s1").build()), NOW);
        store.apply_polls(vec![polled("ag", vec![])], NOW);
        assert_eq!(
            store.verified()[&endpoint("ag", "s1")].status,
            SessionStatus::Close
        );
    }

    #[test]
    fn sessions_reported_under_another_agent_id_are_ignored_and_reported() {
        let mut store = store();
        store.apply_polls(
            vec![polled(
                "plugin",
                vec![
                    session("agent-alpha", "spoof").build(),
                    session("plugin", "own").build(),
                ],
            )],
            NOW,
        );
        assert_eq!(
            store.refused().collect::<Vec<_>>(),
            vec!["plugin: ignored 1 session(s) reported under another agent id"]
        );
        assert!(
            !store
                .sessions()
                .contains_key(&endpoint("agent-alpha", "spoof"))
        );
        assert!(store.verified().contains_key(&endpoint("plugin", "own")));
    }

    #[test]
    fn polled_sessions_without_agent_id_take_the_adapters() {
        let mut store = store();
        let mut anonymous = session("", "s1").build();
        anonymous.agent_id.clear();
        store.apply_polls(vec![polled("ag", vec![anonymous])], NOW);
        assert!(store.verified().contains_key(&endpoint("ag", "s1")));
    }

    #[test]
    fn dismiss_removes_the_session_everywhere() {
        let mut store = store();
        store.apply_polls(vec![polled("ag", vec![session("ag", "s1").build()])], NOW);
        store.apply_notification(
            PluginNotification::ConversationSnapshot {
                conversation: conversation("ag", "s1", "hello"),
            },
            NOW,
        );
        store.dismiss(endpoint("ag", "s1"));
        assert!(store.sessions().is_empty());
        assert!(store.verified().is_empty());
        assert!(store.conversations.get(&endpoint("ag", "s1")).is_none());
    }

    #[test]
    fn dismissed_session_is_ignored_by_later_polls() {
        let mut store = store();
        store.dismiss(endpoint("ag", "s1"));
        store.apply_polls(vec![polled("ag", vec![session("ag", "s1").build()])], NOW);
        assert!(store.sessions().is_empty());
        assert!(store.verified().is_empty());
    }

    #[test]
    fn dismissed_session_is_ignored_by_later_pushes() {
        let mut store = store();
        store.dismiss(endpoint("ag", "p1"));
        store.apply_notification(upsert(session("ag", "p1").build()), NOW);
        store.apply_notification(
            PluginNotification::SessionsSnapshot {
                agent_id: "ag".into(),
                sessions: vec![session("ag", "p1").build(), session("ag", "p2").build()],
            },
            NOW,
        );
        store.apply_notification(
            PluginNotification::ConversationSnapshot {
                conversation: conversation("ag", "p1", "ignored"),
            },
            NOW,
        );
        store.apply_notification(
            PluginNotification::SessionRemove {
                agent_id: "ag".into(),
                session_id: "p1".into(),
            },
            NOW,
        );
        let ids: Vec<&String> = store.sessions().keys().map(|k| &k.session_id).collect();
        assert_eq!(ids, vec!["p2"]);
        assert!(store.conversations.get(&endpoint("ag", "p1")).is_none());
    }

    #[test]
    fn arrival_seq_orders_a_batch_closed_then_open_oldest_to_newest_and_preserves_across_updates() {
        let mut store = store();
        store.apply_polls(
            vec![polled(
                "ag",
                vec![
                    session("ag", "open-new").started(Some(300)).build(),
                    session("ag", "closed-old")
                        .status(SessionStatus::Close)
                        .started(Some(100))
                        .build(),
                    session("ag", "open-old").started(Some(100)).build(),
                    session("ag", "closed-new")
                        .status(SessionStatus::Close)
                        .started(Some(200))
                        .build(),
                ],
            )],
            NOW,
        );
        let seq = |store: &SessionStore, id: &str| store.arrival_seq()[&endpoint("ag", id)];
        assert!(seq(&store, "closed-old") < seq(&store, "closed-new"));
        assert!(seq(&store, "closed-new") < seq(&store, "open-old"));
        assert!(seq(&store, "open-old") < seq(&store, "open-new"));

        let initial_seq = seq(&store, "open-old");
        // Closing and later reopening must keep the original arrival sequence.
        store.apply_polls(vec![polled("ag", vec![])], NOW + 10);
        assert_eq!(seq(&store, "open-old"), initial_seq);
        store.apply_polls(
            vec![polled(
                "ag",
                vec![
                    session("ag", "open-old")
                        .status(SessionStatus::Working)
                        .started(Some(9_999))
                        .updated(NOW + 20)
                        .build(),
                ],
            )],
            NOW + 20,
        );
        assert_eq!(seq(&store, "open-old"), initial_seq);

        // Dismiss removes the sequence entry.
        store.dismiss(endpoint("ag", "open-old"));
        assert!(
            !store
                .arrival_seq()
                .contains_key(&endpoint("ag", "open-old"))
        );
    }

    #[test]
    fn arrival_seq_tie_breaks_reversed_so_smaller_endpoint_gets_higher_seq() {
        let mut store = store();
        store.apply_polls(
            vec![polled(
                "ag",
                vec![
                    session("ag", "b").started(Some(100)).build(),
                    session("ag", "a").started(Some(100)).build(),
                ],
            )],
            NOW,
        );
        assert!(
            store.arrival_seq()[&endpoint("ag", "a")] > store.arrival_seq()[&endpoint("ag", "b")]
        );
    }

    #[test]
    fn normalizes_leaked_worker_registration_titles_from_polled_and_pushed_sessions() {
        let mut store = store();
        let mut s1 = session("ag", "s1")
            .title("[Group Control Plane]\nYou are a worker session")
            .build();
        s1.cwd = Some("/work/billing".into());
        store.apply_polls(vec![polled("ag", vec![s1])], NOW);
        assert_eq!(store.sessions()[&endpoint("ag", "s1")].title, "billing");

        let mut s2 = session("ag", "s2")
            .title("Fix OAuth\n\n[Group Control Plane]\nYou are a worker session")
            .build();
        s2.cwd = Some("/work/auth".into());
        store.apply_notification(PluginNotification::SessionUpsert { session: s2 }, NOW);
        assert_eq!(store.sessions()[&endpoint("ag", "s2")].title, "Fix OAuth");
    }

    #[test]
    fn normalizes_pending_questions_on_polled_pushed_and_closed_sessions() {
        let mut store = store();
        let polled_q = session("ag", "s1")
            .status(SessionStatus::Idle)
            .pending_question("  Which database should I use?  ")
            .build();
        store.apply_polls(vec![polled("ag", vec![polled_q])], NOW);
        let s1 = &store.sessions()[&endpoint("ag", "s1")];
        assert_eq!(s1.status, SessionStatus::WaitingForInput);
        assert_eq!(
            s1.pending_question.as_deref(),
            Some("Which database should I use?")
        );

        let pushed_q = session("ag", "p1")
            .status(SessionStatus::Idle)
            .pending_question("Should I proceed?")
            .build();
        store.apply_notification(upsert(pushed_q), NOW);
        let p1 = &store.sessions()[&endpoint("ag", "p1")];
        assert_eq!(p1.status, SessionStatus::WaitingForInput);
        assert_eq!(p1.pending_question.as_deref(), Some("Should I proceed?"));

        // Closing a session clears its pending question.
        store.apply_polls(vec![polled("ag", vec![])], NOW + 1);
        let closed = &store.sessions()[&endpoint("ag", "s1")];
        assert_eq!(closed.status, SessionStatus::Close);
        assert_eq!(closed.pending_question, None);
    }

    /// A session whose every displayed string carries terminal control codes.
    fn hostile_session(session_id: &str) -> SessionSnapshot {
        let mut session = session("ag", session_id)
            .status(SessionStatus::WaitingForInput)
            .title("Fix\x1b]0;OWNED\x07 the\nbug")
            .detail("\x1b]52;c;ZXZpbA==\x07")
            .pending_question("\x1b[31mWhich\x1b[0m database?")
            .build();
        session.agent_display_name = "A\u{9b}1mgent".into();
        session.cwd = Some("/work/\x1b[2Jrepo".into());
        session.peer_name = Some("peer\r\x07".into());
        session.usage = Some(SessionUsage {
            model: Some("opus\x7f\x1b(B".into()),
            ..SessionUsage::default()
        });
        session
    }

    /// Checks that every displayed string of `session` (built by [`hostile_session`]) is clean.
    fn assert_displayed_text_is_clean(session: &SessionSnapshot) {
        assert_eq!(session.agent_display_name, "Agent");
        assert_eq!(session.title, "Fix the bug");
        // Still present, though nothing printable is left: `ensure_sendable` refuses to type
        // into a waiting session because it has a detail.
        assert_eq!(session.status_detail.as_deref(), Some(""));
        assert_eq!(session.pending_question.as_deref(), Some("Which database?"));
        assert_eq!(session.peer_name.as_deref(), Some("peer "));
        let model = session.usage.as_ref().and_then(|u| u.model.as_deref());
        assert_eq!(model, Some("opus"));
    }

    #[test]
    fn polled_sessions_are_published_without_control_codes() {
        let mut store = store();
        store.apply_polls(vec![polled("ag", vec![hostile_session("s1")])], NOW);
        let published = &store.sessions()[&endpoint("ag", "s1")];
        assert_displayed_text_is_clean(published);
        assert_eq!(published.cwd.as_deref(), Some("/work/repo"));
    }

    #[test]
    fn verified_copy_keeps_the_exact_cwd_and_clean_text() {
        let mut store = store();
        store.apply_polls(vec![polled("ag", vec![hostile_session("s1")])], NOW);
        let verified = &store.verified()[&endpoint("ag", "s1")];
        // Resuming launches in this directory; a cleaned path could name another one.
        assert_eq!(verified.cwd.as_deref(), Some("/work/\x1b[2Jrepo"));
        // Its status detail is quoted in "waiting for input" errors.
        assert_displayed_text_is_clean(verified);
    }

    #[test]
    fn pushed_sessions_are_published_without_control_codes() {
        let mut store = store();
        store.apply_notification(upsert(hostile_session("upserted")), NOW);
        store.apply_notification(
            PluginNotification::SessionsSnapshot {
                agent_id: "ag".into(),
                sessions: vec![hostile_session("snapshot")],
            },
            NOW,
        );
        // The snapshot closed the upserted session, which clears its question.
        let upserted = &store.sessions()[&endpoint("ag", "upserted")];
        assert_eq!(upserted.title, "Fix the bug");
        assert_eq!(upserted.cwd.as_deref(), Some("/work/repo"));
        let snapshot = &store.sessions()[&endpoint("ag", "snapshot")];
        assert_displayed_text_is_clean(snapshot);
        assert_eq!(snapshot.cwd.as_deref(), Some("/work/repo"));
    }

    #[test]
    fn cleaning_a_title_leaves_worker_registration_handling_alone() {
        let mut store = store();
        let mut leaked = session("ag", "s1")
            .title("[Group Control Plane]\nYou are a worker session")
            .build();
        leaked.cwd = Some("/work/\x1b[1mbilling".into());
        store.apply_polls(vec![polled("ag", vec![leaked])], NOW);
        assert_eq!(store.sessions()[&endpoint("ag", "s1")].title, "billing");
    }

    #[test]
    fn polled_sessions_with_control_characters_in_their_id_are_refused_and_reported() {
        let mut store = store();
        let hostile = session("ag", "s1\x1b]0;OWNED\x07").build();
        store.apply_polls(
            vec![polled("ag", vec![hostile, session("ag", "s1").build()])],
            NOW,
        );
        assert_eq!(
            store.refused().collect::<Vec<_>>(),
            vec!["ag: ignored 1 session(s) with control characters in their id"]
        );
        let ids: Vec<_> = store.sessions().keys().map(|k| &k.session_id).collect();
        assert_eq!(ids, vec!["s1"]);
        assert_eq!(store.verified().len(), 1);
    }

    #[test]
    fn a_refusal_is_reported_until_the_agents_next_session_poll() {
        let refused = |store: &SessionStore| store.refused().count();
        let mut store = store();
        let spoof = || vec![session("other", "spoof").build()];
        store.apply_polls(vec![polled("ag", spoof()), polled("plugin", spoof())], NOW);
        assert_eq!(refused(&store), 2);

        let mut links_only = polled("ag", vec![]);
        links_only.sessions = None;
        store.apply_polls(vec![links_only], NOW);
        assert_eq!(refused(&store), 2);

        store.apply_polls(vec![polled("ag", vec![])], NOW);
        assert_eq!(refused(&store), 1);
    }

    #[test]
    fn links_that_arrive_alone_leave_the_sessions_alone() {
        let mut store = store();
        store.apply_polls(
            vec![polled(
                "ag",
                vec![session("ag", "s1").build(), session("ag", "s2").build()],
            )],
            NOW,
        );
        let mut links_only = polled("ag", vec![]);
        links_only.sessions = None;
        links_only.links = Some(vec![
            link("ag", "s1", "s2", LinkDirection::Bidirectional).build(),
        ]);
        store.apply_polls(vec![links_only], NOW);
        assert!(status(&store, "ag", "s1").is_open());
        assert_eq!(store.raw_links().count(), 1);
    }

    #[test]
    fn pushes_with_control_characters_in_an_id_are_refused() {
        let mut store = store();
        store.apply_notification(upsert(session("ag", "p1\x07").build()), NOW);
        store.apply_notification(upsert(session("ag\u{9b}", "p1").build()), NOW);
        store.apply_notification(
            PluginNotification::SessionsSnapshot {
                agent_id: "ag\x1b".into(),
                sessions: vec![session("", "p1").build()],
            },
            NOW,
        );
        store.apply_notification(
            PluginNotification::ConversationSnapshot {
                conversation: conversation("ag", "p1\x07", "hello"),
            },
            NOW,
        );
        assert!(store.sessions().is_empty());
        assert!(store.arrival_seq().is_empty());
        let key = endpoint("ag", "p1\x07");
        assert!(store.conversations.get(&key).is_none());
    }

    #[test]
    fn link_summaries_are_stored_without_control_codes() {
        let mut store = store();
        let hostile = |source: &str| {
            link("ag", source, "s2", LinkDirection::SourceToTarget)
                .summary("see\x1b]52;c;ZXZpbA==\x07\nthis")
                .build()
        };
        let mut poll = polled("ag", vec![]);
        poll.links = Some(vec![hostile("polled")]);
        store.apply_polls(vec![poll], NOW);
        store.apply_notification(
            PluginNotification::LinksSnapshot {
                agent_id: "ag".into(),
                links: vec![hostile("pushed")],
            },
            NOW,
        );
        let summaries: Vec<_> = store
            .raw_links()
            .map(|link| link.last_message_summary)
            .collect();
        assert_eq!(summaries, vec![Some("see this".to_string()); 2]);
    }

    #[test]
    fn pushed_conversations_are_stored_without_control_codes() {
        let mut store = store();
        let mut hostile = conversation("ag", "p1", "\x1b[32mok\x1b[0m\n\tdone\x1b]0;OWNED\x07");
        hostile.messages[0].label = Some("Ba\x07sh".into());
        store.apply_notification(
            PluginNotification::ConversationSnapshot {
                conversation: hostile,
            },
            NOW,
        );
        let stored = store.conversations.get(&endpoint("ag", "p1")).unwrap();
        assert_eq!(stored.messages[0].content, "ok\n\tdone");
        assert_eq!(stored.messages[0].label.as_deref(), Some("Bash"));
    }
}
