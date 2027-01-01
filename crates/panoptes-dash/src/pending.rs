//! Tracks newly launched sessions waiting to be discovered on a later poll.
//!
//! When the user starts a session through the dashboard (from any tab, or as a new group's control
//! plane) or with `panoptes factory start`, the provider may return a `session_id` immediately or `None` (the session only appears
//! on a later poll). [`PendingAttachments`] holds these in-flight launches until either the launch
//! response gives an ID, a subsequent poll discovers a matching new open session, or the entry
//! expires ([`PENDING_ATTACHMENT_TTL_MS`], or [`TITLED_ATTACHMENT_TTL_MS`] with a title). Matched sessions are always recorded as
//! app-created, and are also attached to their target tab group when one was requested and still
//! exists.

use crate::factories::{FactoryStore, launch_name};
use crate::factory_prompts::FACTORY_MANAGER_TITLE;
use crate::session_titles::SessionTitleStore;
use crate::tab_groups::TabGroupStore;
use panoptes_dash_core::adapter::ModelChoice;
use panoptes_dash_core::provider_support::resolve_launch_cwd;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot};
use std::collections::HashSet;

/// How long an untitled launch waits for its session, and until when a titled one may take a
/// session without its title (2 minutes).
pub const PENDING_ATTACHMENT_TTL_MS: u64 = 120_000;

/// How long a launch with a `launch_name` waits for that title (30 minutes): its window may be
/// held by a question, such as whether to trust the folder, until the user answers.
pub const TITLED_ATTACHMENT_TTL_MS: u64 = 1_800_000;

/// How long a launch with a `launch_name` takes nothing but that title, before it may take the
/// one new session of its folder.
pub const EXPECTED_TITLE_FALLBACK_MS: u64 = 10_000;

/// A session launch started through the app, optionally targeting a tab group once discovered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAttachment {
    /// Identifies the launch. In the dashboard, matches [`Effect::StartSession`](crate::tui::action::Effect::StartSession)
    /// and [`AppEvent::SessionStarted`](crate::tui::action::AppEvent::SessionStarted).
    pub ticket: u64,
    /// Provider `agent_id` that was launched.
    pub agent_id: String,
    /// Optional tab group to attach the newly started session to.
    pub group: Option<String>,
    /// Requested working directory (or default cwd).
    pub cwd: Option<String>,
    /// The same folder as [`resolved_folder`] gives it, once known.
    pub resolved_cwd: Option<String>,
    /// Session IDs of `agent_id` already present when the launch was submitted.
    pub known: HashSet<String>,
    /// Timestamp when the launch was submitted, in Unix milliseconds.
    pub created_ms: u64,
    /// Whether this launched session should also be recorded as the group's control plane.
    pub is_control_plane: bool,
    /// The name it was launched under, which its session reports as title or peer name.
    pub launch_name: Option<String>,
    /// Title to give its tile.
    pub expected_title: Option<String>,
    /// Factory unit title to bind this session to in `FactoryStore`, if any.
    pub factory_unit: Option<String>,
    /// Model and effort it was launched with by a factory, to be recorded there.
    pub factory_model: ModelChoice,
}

impl PendingAttachment {
    fn age_ms(&self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.created_ms)
    }

    fn is_expired(&self, now_ms: u64) -> bool {
        let ttl = if self.launch_name.is_some() {
            TITLED_ATTACHMENT_TTL_MS
        } else {
            PENDING_ATTACHMENT_TTL_MS
        };
        self.age_ms(now_ms) >= ttl
    }

    /// The launch's folder, as requested and as resolved: a session may report either.
    fn folders(&self) -> impl Iterator<Item = &str> {
        [&self.cwd, &self.resolved_cwd]
            .into_iter()
            .filter_map(|folder| folder.as_deref())
    }

    fn is_in_folder(&self, cwd: Option<&str>) -> bool {
        self.folders().any(|folder| cwd_matches(cwd, Some(folder)))
    }

    /// Whether `cwd` is known to be another folder than the launch's.
    fn is_elsewhere(&self, cwd: Option<&str>) -> bool {
        cwd.is_some() && self.folders().next().is_some() && !self.is_in_folder(cwd)
    }

    /// Whether `other` waits for a session of the same agent in the same folder.
    fn competes_with(&self, other: &Self) -> bool {
        self.agent_id == other.agent_id && other.folders().any(|cwd| self.is_in_folder(Some(cwd)))
    }
}

/// Which new sessions a pending launch may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchRule {
    /// Only one with the launch name, not in another folder nor older than the launch.
    Title,
    /// The best one by folder, then by start time, that no factory has launched.
    Newest,
    /// The only one in the launch's folder that has no launch name; none if there are several.
    OnlyInFolder,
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
    /// Factory Managers discovered during this pass: `(group, endpoint)`.
    pub matched_managers: Vec<(String, SessionEndpoint)>,
    /// What factories launched the matched sessions on: `(group, endpoint, model)`.
    pub matched_models: Vec<(String, SessionEndpoint, ModelChoice)>,
    /// Expected titles discovered for matched sessions: `(endpoint, expected_title)`.
    pub matched_titles: Vec<(SessionEndpoint, String)>,
    /// Every match, by launch ticket.
    pub matched: Vec<(u64, SessionEndpoint)>,
}

/// Which stores [`DiscoveryOutcome::record`] changed, and so need a save.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Recorded {
    pub factories: bool,
    pub titles: bool,
}

impl DiscoveryOutcome {
    /// Binds the matched sessions to their factories and gives them their expected titles.
    pub fn record(
        &self,
        factories: &mut FactoryStore,
        session_titles: &mut SessionTitleStore,
    ) -> Recorded {
        let mut recorded = Recorded::default();
        for (group, unit_title, session) in &self.matched_units {
            recorded.factories |= factories.bind_unit_session(group, unit_title, session.clone());
        }
        for (group, session) in &self.matched_managers {
            recorded.factories |= factories.bind_manager(group, session);
        }
        for (group, session, model) in &self.matched_models {
            recorded.factories |= factories.record_model(group, session, model);
        }
        for (session, title) in &self.matched_titles {
            recorded.titles |= session_titles.set(session, title).is_ok();
        }
        recorded
    }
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

    /// Records where the launch with `ticket` turned out to run.
    pub fn set_resolved_cwd(&mut self, ticket: u64, folder: Option<String>) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.ticket == ticket) {
            entry.resolved_cwd = folder;
        }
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
        self.entries.retain(|entry| !entry.is_expired(now_ms));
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
    /// `tab_groups`. `sessions` must have the titles their agents report: a title set in
    /// panoptes hides the launch name.
    ///
    /// Uses three deterministic passes so concurrent factory launches in the same `cwd` never
    /// steal each other's sessions:
    /// 1. Entries with `launch_name` match sessions whose `title` or `peer_name` equals it
    ///    (ignoring ASCII case), unless it runs in another folder or started before the launch.
    /// 2. Entries without `launch_name` match by `cwd` + `started_at_ms` ranking, except for
    ///    sessions with the launch name of a running factory in `factories`, which may be
    ///    waiting for them in another process.
    /// 3. For providers that do not echo the title, an entry with `launch_name` aged between
    ///    [`EXPECTED_TITLE_FALLBACK_MS`] and [`PENDING_ATTACHMENT_TTL_MS`] takes the only new
    ///    session in its `cwd`, if no other launch of that agent waits there. A session with the
    ///    launch name of a factory is left to that one, which another process may have started.
    pub fn apply_discovered(
        &mut self,
        sessions: &[SessionSnapshot],
        tab_groups: &mut TabGroupStore,
        factories: &FactoryStore,
        app_created: &mut HashSet<SessionEndpoint>,
        now_ms: u64,
    ) -> DiscoveryOutcome {
        self.prune(now_ms, tab_groups);
        if self.entries.is_empty() {
            return DiscoveryOutcome::default();
        }

        let mut outcome = DiscoveryOutcome::default();
        let mut claimed: HashSet<SessionEndpoint> = HashSet::new();
        let mut drained: Vec<PendingAttachment> = std::mem::take(&mut self.entries);
        // A deleted factory's launches come last: one started again under its name has the same.
        drained.sort_by_key(|entry| entry.launch_name.is_some() && entry.group.is_none());

        let try_match = |pending: &PendingAttachment,
                         rule: MatchRule,
                         claimed: &mut HashSet<SessionEndpoint>,
                         tab_groups: &mut TabGroupStore,
                         app_created: &mut HashSet<SessionEndpoint>,
                         outcome: &mut DiscoveryOutcome|
         -> bool {
            let candidates = sessions.iter().filter(|s| {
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
                    && match rule {
                        MatchRule::Title => {
                            pending
                                .launch_name
                                .as_deref()
                                .is_some_and(|name| is_named(s, name))
                                && !pending.is_elsewhere(s.cwd.as_deref())
                                && !started_before(s, pending.created_ms)
                        }
                        MatchRule::Newest => !is_of_a_factory(s, factories, tab_groups),
                        MatchRule::OnlyInFolder => {
                            pending.is_in_folder(s.cwd.as_deref())
                                && !is_named_for_a_tab(s, tab_groups)
                        }
                    }
            });
            let best = if rule == MatchRule::OnlyInFolder {
                let mut candidates = candidates;
                candidates.next().filter(|_| candidates.next().is_none())
            } else {
                candidates.max_by(|a, b| compare_candidates(a, b, pending, rule))
            };

            let Some(matched) = best else {
                return false;
            };
            let ep = SessionEndpoint {
                agent_id: matched.agent_id.clone(),
                session_id: matched.session_id.clone(),
            };
            claimed.insert(ep.clone());
            outcome.matched.push((pending.ticket, ep.clone()));
            if app_created.insert(ep.clone()) {
                outcome.recorded_any = true;
            }
            if let Some(group) = pending.group.as_deref() {
                let assigned = if pending.is_control_plane {
                    outcome
                        .matched_managers
                        .push((group.to_string(), ep.clone()));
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
                outcome.matched_models.push((
                    group.to_string(),
                    ep.clone(),
                    pending.factory_model.clone(),
                ));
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
            if pending.launch_name.is_some()
                && try_match(
                    &pending,
                    MatchRule::Title,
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
            if pending.launch_name.is_none()
                && try_match(
                    &pending,
                    MatchRule::Newest,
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

        // Pass 3: a lone titled launch takes the only new session of its folder.
        let mut remaining = Vec::with_capacity(after_pass2.len());
        for (index, pending) in after_pass2.iter().enumerate() {
            let may_fall_back = pending.launch_name.is_some()
                && (EXPECTED_TITLE_FALLBACK_MS..PENDING_ATTACHMENT_TTL_MS)
                    .contains(&pending.age_ms(now_ms))
                && !after_pass2
                    .iter()
                    .enumerate()
                    .any(|(other, entry)| other != index && pending.competes_with(entry));
            if may_fall_back
                && try_match(
                    pending,
                    MatchRule::OnlyInFolder,
                    &mut claimed,
                    tab_groups,
                    app_created,
                    &mut outcome,
                )
            {
                continue;
            }
            remaining.push(pending.clone());
        }

        self.entries = remaining;
        outcome
    }

    /// Whether there are no pending launches.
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

/// The folder a launch in `cwd` runs in, with symbolic links followed, as agents report it.
/// Reads the file system.
pub fn resolved_folder(cwd: Option<&str>) -> Option<String> {
    let folder = resolve_launch_cwd(cwd, dirs::home_dir().as_deref(), None).ok()?;
    let real = folder.canonicalize().ok()?;
    real.to_str().map(str::to_string)
}

/// Orders two candidate sessions so the better match is `Greater`.
///
/// Prefers normalized `cwd` equality when both sides are known, then the newest
/// `started_at_ms`, or for [`MatchRule::Title`] the oldest, but rather one started after the
/// launch: launches of the same name are matched in the order they were made. Then `session_id`
/// for determinism.
fn compare_candidates(
    a: &SessionSnapshot,
    b: &SessionSnapshot,
    pending: &PendingAttachment,
    rule: MatchRule,
) -> std::cmp::Ordering {
    let a_cwd = pending.is_in_folder(a.cwd.as_deref());
    let b_cwd = pending.is_in_folder(b.cwd.as_deref());
    a_cwd
        .cmp(&b_cwd)
        .then_with(|| match (rule, a.started_at_ms, b.started_at_ms) {
            (MatchRule::Title, Some(a), Some(b)) => {
                let is_later = |started| started >= pending.created_ms;
                is_later(a).cmp(&is_later(b)).then(b.cmp(&a))
            }
            (_, a, b) => a.cmp(&b),
        })
        .then_with(|| a.session_id.cmp(&b.session_id))
}

/// Whether `session` is known to have started before `at_ms`. Agents may report whole seconds, so
/// it is not known within one.
pub fn started_before(session: &SessionSnapshot, at_ms: u64) -> bool {
    session
        .started_at_ms
        .is_some_and(|started| started.saturating_add(1_000) < at_ms)
}

/// Whether `session` reports `name`, ignoring ASCII case, as its title or peer name.
pub fn is_named(session: &SessionSnapshot, name: &str) -> bool {
    let name = name.trim();
    let reported = [Some(&session.title), session.peer_name.as_ref()];
    !name.is_empty()
        && reported
            .into_iter()
            .flatten()
            .any(|known| known.eq_ignore_ascii_case(name))
}

/// Whether `session` reports the [`launch_name`] of the Manager or a unit of a running factory.
/// Any other title may be one that its agent gave it, even if it starts with a tab's name.
fn is_of_a_factory(
    session: &SessionSnapshot,
    factories: &FactoryStore,
    tab_groups: &TabGroupStore,
) -> bool {
    factories.running(tab_groups).any(|factory| {
        let units = factory.units.iter().map(|unit| &*unit.title);
        std::iter::once(FACTORY_MANAGER_TITLE)
            .chain(units)
            .any(|title| is_named(session, &launch_name(&factory.group, title)))
    })
}

/// Whether `session` reports a [`launch_name`] for one of the tabs.
///
/// [`launch_name`]: crate::factories::launch_name
fn is_named_for_a_tab(session: &SessionSnapshot, tab_groups: &TabGroupStore) -> bool {
    let reported = [Some(&session.title), session.peer_name.as_ref()];
    reported.into_iter().flatten().any(|name| {
        tab_groups.groups().iter().any(|group| {
            let prefix = launch_name(group, "");
            name.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(&prefix))
        })
    })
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
    use crate::factories::{FactoryBlueprint, UnitSpec};
    use crate::tui::test_support::{AGENT_ID, FIXED_NOW_MS, SessionBuilder};
    use panoptes_dash_protocol::SessionStatus;
    use proptest::strategy::Strategy;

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
            resolved_cwd: None,
            factory_model: ModelChoice::default(),
            known: known.iter().map(|s| (*s).to_string()).collect(),
            created_ms,
            is_control_plane: false,
            launch_name: None,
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
            resolved_cwd: None,
            factory_model: ModelChoice::default(),
            known: HashSet::new(),
            created_ms: FIXED_NOW_MS,
            is_control_plane: true,
            launch_name: Some("Factory Manager".into()),
            expected_title: Some("Factory Manager".into()),
            factory_unit: None,
        });
        queue.push(PendingAttachment {
            ticket: 2,
            agent_id: AGENT_ID.into(),
            group: Some("Acme".into()),
            cwd: Some("/tmp/acme".into()),
            resolved_cwd: None,
            factory_model: ModelChoice::default(),
            known: HashSet::new(),
            created_ms: FIXED_NOW_MS,
            is_control_plane: false,
            launch_name: Some("Backend API".into()),
            expected_title: Some("Backend API".into()),
            factory_unit: Some("Backend API".into()),
        });
        queue.push(PendingAttachment {
            ticket: 3,
            agent_id: AGENT_ID.into(),
            group: Some("Acme".into()),
            cwd: Some("/tmp/acme".into()),
            resolved_cwd: None,
            factory_model: ModelChoice::default(),
            known: HashSet::new(),
            created_ms: FIXED_NOW_MS,
            is_control_plane: false,
            launch_name: Some("Frontend UI".into()),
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
            &FactoryStore::new_in_memory(),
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
            &FactoryStore::new_in_memory(),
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
            resolved_cwd: None,
            factory_model: ModelChoice::default(),
            known: HashSet::new(),
            created_ms: FIXED_NOW_MS,
            is_control_plane: false,
            launch_name: Some("Backend API".into()),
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
            &FactoryStore::new_in_memory(),
            &mut app_created,
            FIXED_NOW_MS + EXPECTED_TITLE_FALLBACK_MS - 1,
        );
        assert!(!out.assigned_any);
        assert_eq!(queue.len(), 1);

        // After grace window: attaches by cwd fallback.
        let out = queue.apply_discovered(
            &[untitled],
            &mut store,
            &FactoryStore::new_in_memory(),
            &mut app_created,
            FIXED_NOW_MS + EXPECTED_TITLE_FALLBACK_MS,
        );
        assert!(out.assigned_any);
        assert!(queue.is_empty());
        assert_eq!(out.matched_units[0].1, "Backend API");
    }

    #[test]
    fn managers_of_one_folder_go_to_their_own_factory_in_launch_order() {
        let mut store = store_with(&["A", "B"]);
        let mut queue = PendingAttachments::default();
        for (ticket, group) in [(1, "A"), (2, "B")] {
            queue.push(PendingAttachment {
                is_control_plane: true,
                launch_name: Some("Factory Manager".into()),
                expected_title: Some("Factory Manager".into()),
                ..pending(ticket, Some(group), Some("/tmp/acme"), &[], FIXED_NOW_MS)
            });
        }
        let manager = |id: &str, started_at_ms| SessionSnapshot {
            started_at_ms,
            ..SessionBuilder::new(id)
                .cwd("/tmp/acme")
                .title("Factory Manager")
                .build()
        };
        let sessions = [
            manager("s-unknown-start", None),
            manager("s-b", Some(FIXED_NOW_MS + 900)),
            manager("s-a", Some(FIXED_NOW_MS + 100)),
        ];
        queue.apply_discovered(
            &sessions,
            &mut store,
            &FactoryStore::new_in_memory(),
            &mut HashSet::new(),
            FIXED_NOW_MS + 1_000,
        );
        let manager_of = |group| store.control_plane_for(group).map(|e| &*e.session_id);
        assert_eq!(manager_of("A"), Some("s-a"));
        assert_eq!(manager_of("B"), Some("s-b"));
    }

    fn titled(ticket: u64, title: &str) -> PendingAttachment {
        PendingAttachment {
            launch_name: Some(title.into()),
            expected_title: Some(title.into()),
            factory_unit: Some(title.into()),
            ..pending(ticket, Some("Acme"), Some("/tmp/acme"), &[], FIXED_NOW_MS)
        }
    }

    fn in_folder(id: &str, cwd: &str) -> SessionSnapshot {
        SessionBuilder::new(id).cwd(cwd).title("Auto title").build()
    }

    /// The titles bound when `queue` sees `sessions` `after_ms` past the launch.
    fn bound(
        queue: &mut PendingAttachments,
        sessions: &[SessionSnapshot],
        after_ms: u64,
    ) -> Vec<String> {
        queue
            .apply_discovered(
                sessions,
                &mut store_with(&["Acme"]),
                &FactoryStore::new_in_memory(),
                &mut HashSet::new(),
                FIXED_NOW_MS + after_ms,
            )
            .matched_units
            .into_iter()
            .map(|(_, unit, _)| unit)
            .collect()
    }

    #[test]
    fn several_waiting_launches_never_share_out_untitled_sessions() {
        let mut queue = PendingAttachments::default();
        queue.push(titled(1, "API"));
        queue.push(titled(2, "UI"));
        let sessions = [in_folder("s-1", "/tmp/acme"), in_folder("s-2", "/tmp/acme")];

        assert!(bound(&mut queue, &sessions, EXPECTED_TITLE_FALLBACK_MS).is_empty());
        assert!(bound(&mut queue, &sessions[..1], EXPECTED_TITLE_FALLBACK_MS).is_empty());
        assert_eq!(queue.len(), 2);
    }

    #[rstest::rstest]
    #[case::another_folder(&[("s-1", "/tmp/other")], EXPECTED_TITLE_FALLBACK_MS)]
    #[case::two_candidates(&[("s-1", "/tmp/acme"), ("s-2", "/tmp/acme")], EXPECTED_TITLE_FALLBACK_MS)]
    #[case::too_late(&[("s-1", "/tmp/acme")], PENDING_ATTACHMENT_TTL_MS)]
    fn a_lone_launch_does_not_guess(#[case] sessions: &[(&str, &str)], #[case] after_ms: u64) {
        let mut queue = PendingAttachments::default();
        queue.push(titled(1, "API"));
        let sessions: Vec<_> = sessions
            .iter()
            .map(|(id, cwd)| in_folder(id, cwd))
            .collect();

        assert!(bound(&mut queue, &sessions, after_ms).is_empty());
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn a_title_that_appears_late_still_binds_until_the_launch_expires() {
        let late = [SessionBuilder::new("s-1")
            .cwd("/tmp/acme")
            .title("API")
            .build()];
        for (after_ms, expected) in [(300_000, 1), (TITLED_ATTACHMENT_TTL_MS, 0)] {
            let mut queue = PendingAttachments::default();
            queue.push(titled(1, "API"));
            assert_eq!(bound(&mut queue, &late, after_ms).len(), expected);
            assert!(queue.is_empty());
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
            &FactoryStore::new_in_memory(),
            &mut app_created,
            FIXED_NOW_MS + 1_000,
        );
        assert_eq!(outcome, DiscoveryOutcome::default());
        assert_eq!(queue.len(), 1);

        let mut next = sessions;
        next.push(SessionBuilder::new("fresh-1").cwd("/tmp/app/").build());
        let outcome = queue.apply_discovered(
            &next,
            &mut store,
            &FactoryStore::new_in_memory(),
            &mut app_created,
            FIXED_NOW_MS + 2_000,
        );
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
            &FactoryStore::new_in_memory(),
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
            &FactoryStore::new_in_memory(),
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
            &FactoryStore::new_in_memory(),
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

    #[test]
    fn a_title_counts_only_in_the_folder_of_the_launch() {
        let manager = |ticket, group: &str, cwd: &str| PendingAttachment {
            is_control_plane: true,
            launch_name: Some("Factory Manager".into()),
            expected_title: Some("Factory Manager".into()),
            ..pending(ticket, Some(group), Some(cwd), &[], FIXED_NOW_MS)
        };
        let mut store = store_with(&["A", "B"]);
        let mut queue = PendingAttachments::default();
        queue.push(manager(1, "A", "/work/a"));
        queue.push(manager(2, "B", "/work/b"));
        // The window of A still waits on a question.
        let b = SessionBuilder::new("s-b")
            .cwd("/work/b")
            .title("Factory Manager")
            .build();
        let now = FIXED_NOW_MS + 5_000;
        queue.apply_discovered(
            &[b],
            &mut store,
            &FactoryStore::new_in_memory(),
            &mut HashSet::new(),
            now,
        );
        let manager_of = |group| {
            store
                .control_plane_for(group)
                .map(|s| s.session_id.as_str())
        };
        assert_eq!(manager_of("A"), None);
        assert_eq!(manager_of("B"), Some("s-b"));
        assert_eq!(queue.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_behind_a_link_is_the_same_folder() {
        let dir = tempfile::TempDir::new().unwrap();
        let real = dir.path().canonicalize().unwrap().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let session = [SessionBuilder::new("s")
            .cwd(real.to_str().unwrap())
            .title("API")
            .build()];

        let mut queue = PendingAttachments::default();
        let cwd = link.to_str().map(str::to_string);
        queue.push(PendingAttachment {
            cwd: cwd.clone(),
            ..titled(1, "API")
        });
        assert!(bound(&mut queue, &session, 0).is_empty());
        queue.set_resolved_cwd(1, resolved_folder(cwd.as_deref()));
        assert_eq!(bound(&mut queue, &session, 0), ["API"]);
    }

    #[test]
    fn a_title_in_an_unknown_folder_counts() {
        let mut queue = PendingAttachments::default();
        queue.push(titled(1, "API"));
        let mut session = SessionBuilder::new("s").title("API").build();
        session.cwd = None;
        assert_eq!(bound(&mut queue, &[session], 0), ["API"]);
    }

    /// Launches the units Manager, API and UI of the factories A and B in one folder.
    fn two_factories() -> (PendingAttachments, Vec<(String, String)>) {
        let mut queue = PendingAttachments::default();
        let mut names = Vec::new();
        for factory in ["A", "B"] {
            for title in ["Manager", "API", "UI"] {
                let name = format!("{factory}: {title}");
                queue.push(PendingAttachment {
                    group: Some(factory.into()),
                    is_control_plane: title == "Manager",
                    launch_name: Some(name.clone()),
                    ..titled(names.len() as u64, title)
                });
                names.push((factory.to_string(), name));
            }
        }
        (queue, names)
    }

    proptest::proptest! {
        #[test]
        fn factories_in_one_folder_never_swap_sessions(
            order in proptest::strategy::Just((0..6usize).collect::<Vec<_>>()).prop_shuffle(),
            per_poll in 1..7usize,
            by_peer_name in proptest::prelude::any::<bool>(),
        ) {
            let (mut queue, names) = two_factories();
            let mut store = store_with(&["A", "B"]);
            let mut taken = HashSet::new();
            let mut sessions = Vec::new();
            for (poll, arrived) in order.chunks(per_poll).enumerate() {
                for &index in arrived {
                    let name = &names[index].1;
                    let session = SessionBuilder::new(name).cwd("/tmp/acme");
                    sessions.push(if by_peer_name {
                        session.title("Auto title").peer(name).build()
                    } else {
                        session.title(name).build()
                    });
                }
                let now = FIXED_NOW_MS + 15_000 * (poll as u64 + 1);
                let found = queue.apply_discovered(&sessions, &mut store, &FactoryStore::new_in_memory(), &mut taken, now);
                for (factory, unit, session) in found.matched_units {
                    proptest::prop_assert_eq!(session.session_id, format!("{factory}: {unit}"));
                }
            }
            proptest::prop_assert!(queue.is_empty());
            for (factory, name) in &names {
                proptest::prop_assert_eq!(store.group_for(AGENT_ID, name), Some(&**factory));
            }
            let manager = store.control_plane_for("B").map(|s| &*s.session_id);
            proptest::prop_assert_eq!(manager, Some("B: Manager"));
        }
    }

    /// A launch of the unit "Planner" of the factory `group` in `/w`.
    fn planner(ticket: u64, group: &str, created_ms: u64) -> PendingAttachment {
        PendingAttachment {
            group: Some(group.into()),
            cwd: Some("/w".into()),
            created_ms,
            launch_name: Some(launch_name(group, "Planner")),
            factory_unit: Some("Planner".into()),
            ..titled(ticket, "Planner")
        }
    }

    #[rstest::rstest]
    #[case::of_another_factory("Acme: API", false)]
    #[case::in_another_case("acme: api", false)]
    #[case::of_another_unit("Acme 2: API", false)]
    #[case::of_no_tab("Website: API", true)]
    #[case::no_launch_name("Acme", true)]
    fn a_lone_launch_leaves_sessions_that_another_process_launched(
        #[case] name: &str,
        #[case] taken: bool,
        #[values(true, false)] as_title: bool,
    ) {
        let mut groups = store_with(&["Acme", "Acme 2"]);
        let mut waiting = PendingAttachments::default();
        waiting.push(planner(1, "Acme 2", FIXED_NOW_MS));
        let mut other = SessionBuilder::new("other").cwd("/w").build();
        if as_title {
            other.title = name.into();
        } else {
            other.peer_name = Some(name.into());
        }
        let now = FIXED_NOW_MS + EXPECTED_TITLE_FALLBACK_MS;
        let out = waiting.apply_discovered(
            &[other],
            &mut groups,
            &FactoryStore::new_in_memory(),
            &mut HashSet::new(),
            now,
        );
        assert_eq!(out.matched_units.len(), usize::from(taken));
    }

    /// The window of the deleted factory's launch waited at a question. `old_opens` is whether
    /// it was answered before the new session was found.
    #[rstest::rstest]
    fn a_factory_started_again_gets_its_own_sessions(#[values(true, false)] old_opens: bool) {
        let mut groups = store_with(&["Acme"]);
        let mut waiting = PendingAttachments::default();
        waiting.push(planner(1, "Acme", FIXED_NOW_MS));
        groups.delete_group("Acme").unwrap();
        waiting.remove_group("Acme");
        groups.create_group("Acme").unwrap();
        let again = FIXED_NOW_MS + 300_000;
        waiting.push(planner(2, "Acme", again));

        let opened = |id: &str, at| {
            let session = SessionBuilder::new(id).title("Acme: Planner").cwd("/w");
            session.started_at(at).build()
        };
        let mut sessions = vec![opened("new", again + 1_000)];
        if old_opens {
            sessions.push(opened("old", again - 1_000));
        }
        let now = again + 2_000;
        let out = waiting.apply_discovered(
            &sessions,
            &mut groups,
            &FactoryStore::new_in_memory(),
            &mut HashSet::new(),
            now,
        );
        let [(group, _, bound)] = &out.matched_units[..] else {
            panic!("{out:?}");
        };
        assert_eq!((&**group, &*bound.session_id), ("Acme", "new"));
        assert_eq!(out.matched.len(), 1 + usize::from(old_opens));
    }

    #[rstest::rstest]
    #[case::unit("Acme: API", None)]
    #[case::manager("acme: factory manager", None)]
    #[case::not_a_unit("Acme: Notes", Some("Docs"))]
    #[case::own_tab("Docs: write the guide", Some("Docs"))]
    #[case::factory_without_a_tab("Gone: API", Some("Docs"))]
    fn a_plain_launch_leaves_the_sessions_of_factories(
        #[case] name: &str,
        #[case] expected: Option<&str>,
        #[values(true, false)] as_title: bool,
    ) {
        let mut groups = store_with(&["Docs", "Acme"]);
        let mut factories = FactoryStore::new_in_memory();
        let blueprint = FactoryBlueprint {
            units: vec![UnitSpec {
                title: "API".into(),
                ..UnitSpec::default()
            }],
            ..FactoryBlueprint::new("Web", None)
        };
        for factory in ["Acme", "Gone"] {
            factories.create_factory(&blueprint, factory, None, 0);
        }
        let mut waiting = PendingAttachments::default();
        waiting.push(pending(1, Some("Docs"), Some("/w"), &[], FIXED_NOW_MS));
        let mut new = SessionBuilder::new("new").cwd("/w").build();
        if as_title {
            new.title = name.into();
        } else {
            new.peer_name = Some(name.into());
        }
        let mut taken = HashSet::new();
        waiting.apply_discovered(&[new], &mut groups, &factories, &mut taken, FIXED_NOW_MS);
        assert_eq!(groups.group_for(AGENT_ID, "new"), expected);
        // The launch still waits for its own session.
        assert_eq!(waiting.is_empty(), expected.is_some());
    }

    /// Only the window that a deleted factory left has opened its session so far.
    #[rstest::rstest]
    #[case::before(Some(1_001), false)]
    #[case::same_second(Some(1_000), true)]
    #[case::not_known(None, true)]
    fn a_session_older_than_its_launch_is_not_taken(
        #[case] started_before_ms: Option<u64>,
        #[case] taken: bool,
    ) {
        let mut groups = store_with(&["Acme"]);
        let factories = FactoryStore::new_in_memory();
        let mut waiting = PendingAttachments::default();
        waiting.push(planner(1, "Acme", FIXED_NOW_MS));
        let mut old = SessionBuilder::new("old").title("Acme: Planner").build();
        old.started_at_ms = started_before_ms.map(|before| FIXED_NOW_MS - before);
        let now = FIXED_NOW_MS + 2_000;
        let mut app_created = HashSet::new();
        let old = [old];
        let out = waiting.apply_discovered(&old, &mut groups, &factories, &mut app_created, now);
        assert_eq!(out.matched_units.len(), usize::from(taken));
        assert_eq!(waiting.is_empty(), taken);
    }
}
