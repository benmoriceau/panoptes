//! Polling coordinator that merges polled and pushed agent sessions, keeps closed sessions for a
//! while, and publishes live state updates.
//!
//! - `poll`: the session and link polls, at most one of each running per adapter.
//! - `quotas`: the account-quota checks, and the figures as of each provider's last good one.
//! - `store`: the merged session view, closing, dismissal, provider-verified copies.
//! - `retention`: which closed and pushed sessions the store lets go of.
//! - `pushed_conversations`: the transcripts that plugins pushed.
//! - `links` and `clustering`: link merging, communication clusters, published order.
//! - `conversation`: [`ConversationService`], transcripts, sending, starting and resuming
//!   sessions.
//! - `send`: message routing and trust policy.
//! - `start`: session-launch routing and parameter validation.
//! - `resume`: resume routing and trust policy.
//! - `restart`: restart routing and trust policy.
//! - `model`: model discovery and live model-selection routing and trust policy.
//! - `display`: cleaning displayed text as it enters the engine.

mod clustering;
mod conversation;
mod display;
mod links;
mod model;
mod poll;
mod pushed_conversations;
mod quotas;
mod restart;
mod resume;
mod retention;
mod send;
mod start;
mod store;
mod title;

pub use conversation::ConversationService;
pub use poll::is_loading_message;
pub use quotas::QUOTA_STALE_AFTER;
pub use send::CommandPolicy;

use crate::adapter::{AdapterRegistry, PollContext};
use crate::clock::{Clock, SystemClock};
use crate::display_text::clean_line_in_place;
use crate::peer_links::{FileStamp, reload_if_changed};
use panoptes_dash_protocol::{
    DashboardState, PluginNotification, SessionEndpoint, SessionLink, StatusCounts,
};
use poll::AdapterPolls;
use pushed_conversations::PushedConversations;
use quotas::QuotaBoard;
use retention::Retention;
use send::SendTargets;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use store::{PolledAgent, SessionStore};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

/// How long a tick of [`DashboardEngine::run`] waits for the adapters it polls. What is still
/// missing then is reported as loading, and applied when it arrives.
const ADAPTER_POLL_TIMEOUT: Duration = Duration::from_millis(850);

/// How long [`DashboardEngine::tick_once`] waits for the adapters it polls. Its caller gets a
/// single answer, where a missing session looks like one that does not exist, and the first
/// poll of a large history can take seconds.
const ONE_SHOT_POLL_TIMEOUT: Duration = Duration::from_secs(10);

/// Shortest time between a published state and the next one that is only due to pushes.
///
/// Publishing rebuilds the whole state and redraws the dashboard, so a plugin that pushes hundreds
/// of times per second would otherwise keep a CPU core busy. The first push after a quiet moment
/// is still published at once.
const PUSH_PUBLISH_INTERVAL: Duration = Duration::from_millis(100);

/// How many push notifications from stdio plugins may wait for the engine. When the queue is
/// full, plugins wait for room (their notifications are never dropped).
pub const INGEST_CAPACITY: usize = 1024;

/// Coordinates periodic polling (default every 1s) and asynchronous push updates.
pub struct DashboardEngine {
    registry: AdapterRegistry,
    polls: AdapterPolls,
    interval: Duration,
    clock: Arc<dyn Clock>,
    state_tx: watch::Sender<DashboardState>,
    targets_tx: watch::Sender<Arc<SendTargets>>,
    ingest_tx: mpsc::Sender<PluginNotification>,
    ingest_rx: mpsc::Receiver<PluginNotification>,
    dismiss_tx: mpsc::UnboundedSender<SessionEndpoint>,
    dismiss_rx: mpsc::UnboundedReceiver<SessionEndpoint>,
    store: SessionStore,
    pushed_conversations: PushedConversations,
    quota_polling: bool,
    quotas: QuotaBoard,
    link_store_path: Option<PathBuf>,
    persisted_links: Vec<SessionLink>,
    link_store_stamp: Option<FileStamp>,
    /// When a state was last published, unless none was yet.
    published_at: Option<Instant>,
    /// Whether pushes were applied since then.
    has_unpublished_pushes: bool,
}

impl DashboardEngine {
    /// Creates an engine polling every adapter of `registry` every `interval`.
    pub fn new(registry: AdapterRegistry, poll_ctx: PollContext, interval: Duration) -> Self {
        let clock = Arc::new(SystemClock);
        let retention = Retention::new(poll_ctx.recent_hours);
        let initial = DashboardState {
            generated_at_ms: clock.now_ms(),
            sessions: Vec::new(),
            counts: StatusCounts::default(),
            providers: registry.manifests(),
            links: Vec::new(),
            groups: Vec::new(),
            quotas: Vec::new(),
            quotas_updated_at_ms: None,
            errors: Vec::new(),
        };
        let (state_tx, _) = watch::channel(initial);
        let (targets_tx, _) = watch::channel(Arc::new(SendTargets::new()));
        let (ingest_tx, ingest_rx) = mpsc::channel(INGEST_CAPACITY);
        let (dismiss_tx, dismiss_rx) = mpsc::unbounded_channel();
        let pushed_conversations = PushedConversations::default();

        Self {
            polls: AdapterPolls::new(&registry, poll_ctx),
            quotas: QuotaBoard::new(registry.adapters().len()),
            registry,
            interval,
            clock,
            state_tx,
            targets_tx,
            ingest_tx,
            ingest_rx,
            dismiss_tx,
            dismiss_rx,
            store: SessionStore::new(pushed_conversations.clone(), retention),
            pushed_conversations,
            quota_polling: true,
            link_store_path: None,
            persisted_links: Vec::new(),
            link_store_stamp: None,
            published_at: None,
            has_unpublished_pushes: false,
        }
    }

    /// Reads the time from `clock`.
    #[cfg(test)]
    pub(crate) fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Configures a persisted [`PeerLinkStore`](crate::peer_links::PeerLinkStore) file that
    /// records confirmed panoptes peer sends and merges cross-agent links on every poll.
    pub fn with_link_store(mut self, path: Option<PathBuf>) -> Self {
        self.link_store_path = path;
        self
    }

    /// Whether [`Self::run`] refreshes provider quotas in the background (on by default).
    ///
    /// When off, [`Self::run`] never calls
    /// [`AgentAdapter::poll_quota`](crate::adapter::AgentAdapter::poll_quota), so nothing a
    /// provider does to look its quotas up (reading credentials, contacting a service) happens
    /// at all.
    pub fn with_quota_polling(mut self, enabled: bool) -> Self {
        self.quota_polling = enabled;
        self
    }

    /// A handle for reading transcripts and sending messages; stays valid after the engine
    /// moves into [`Self::run`].
    pub fn conversation_service(&self) -> ConversationService {
        ConversationService::new(
            self.registry.clone(),
            self.pushed_conversations.clone(),
            self.targets_tx.subscribe(),
            self.link_store_path.clone(),
        )
    }

    /// The latest published state.
    pub fn state_receiver(&self) -> watch::Receiver<DashboardState> {
        self.state_tx.subscribe()
    }

    /// Queue for push notifications from stdio plugins, bounded to [`INGEST_CAPACITY`].
    ///
    /// The engine keeps consuming it while it waits on adapters, so a sender that awaits room
    /// (as the plugin host does) is delayed, never stuck. Once the engine stops, sends fail.
    pub fn ingest_sender(&self) -> mpsc::Sender<PluginNotification> {
        self.ingest_tx.clone()
    }

    /// Queue for sessions to dismiss for the rest of the run.
    pub fn dismiss_sender(&self) -> mpsc::UnboundedSender<SessionEndpoint> {
        self.dismiss_tx.clone()
    }

    /// Applies queued notifications and dismissals, polls every adapter once, and publishes
    /// the resulting `DashboardState`.
    ///
    /// For callers that need one complete answer: returns as soon as every adapter has
    /// answered, and waits up to 10 s for the slow ones. An adapter that needs longer is
    /// reported in the state's `errors`, and by [`Self::providers_without_answer`].
    pub async fn tick_once(&mut self) -> DashboardState {
        self.drain_queues();
        self.polls.start_round(ONE_SHOT_POLL_TIMEOUT);
        // A plugin's stdout carries both its notifications and its poll replies, and the
        // plugin host waits for room in the ingest queue before reading on. Consuming the
        // queue during the poll keeps a full queue from holding back the very replies the
        // poll waits for.
        let polled = loop {
            tokio::select! {
                biased;
                polled = self.polls.next_batch() => break polled,
                Some(notification) = self.ingest_rx.recv() => {
                    self.store.apply_notification(notification, self.clock.now_ms());
                }
            }
        };
        self.apply_polled(polled).await;
        self.publish()
    }

    /// The `agent_id` of every provider whose last session poll failed or has not finished in
    /// time. Its sessions may be missing from the published state, or out of date.
    pub fn providers_without_answer(&self) -> Vec<String> {
        self.polls.without_answer().map(str::to_string).collect()
    }

    async fn apply_polled(&mut self, polled: Vec<PolledAgent>) {
        self.store.apply_polls(polled, self.clock.now_ms());
        self.refresh_persisted_links().await;
    }

    async fn refresh_persisted_links(&mut self) {
        let Some(path) = self.link_store_path.clone() else {
            return;
        };
        let mut stamp = self.link_store_stamp;
        let reloaded = tokio::task::spawn_blocking(move || {
            let links = reload_if_changed(&path, &mut stamp);
            (stamp, links)
        })
        .await;
        if let Ok((new_stamp, links)) = reloaded {
            self.link_store_stamp = new_stamp;
            if let Some(mut links) = links {
                display::clean_links(&mut links);
                self.persisted_links = links;
            }
        }
    }

    /// Polls every adapter for remaining account quotas once and publishes the updated state,
    /// whatever [`Self::with_quota_polling`] says about the background refresh.
    pub async fn refresh_quotas_once(&mut self) -> DashboardState {
        for check in quotas::check_all(&self.registry).await {
            self.quotas.record(check, self.clock.now_ms());
        }
        self.publish()
    }

    /// Runs the engine loop until `shutdown_rx` turns `true` or closes, then shuts every
    /// adapter down. Polls that are still running then are not waited for.
    ///
    /// Everything that arrives (poll results, pushes, dismissals, quotas) is an event of its
    /// own here, so nothing waits for a slow adapter. Each is applied at once. Pushes that follow
    /// each other closely are published together, at most every 100 ms.
    pub async fn run(mut self, mut shutdown_rx: watch::Receiver<bool>) {
        let (quota_tx, mut quota_rx) = mpsc::channel(quotas::CHECKS_CAPACITY);
        let quota_pollers = self
            .quota_polling
            .then(|| quotas::spawn_pollers(&self.registry, &quota_tx));
        // The pollers hold the only senders left: with polling off, `quota_rx` stays silent.
        drop(quota_tx);

        // The first tick is immediate.
        let mut ticker = tokio::time::interval(self.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            let pushes_due_at = self.pushes_due_at();
            tokio::select! {
                _ = ticker.tick(), if !self.polls.in_round() => {
                    self.polls.start_round(ADAPTER_POLL_TIMEOUT);
                }
                polled = self.polls.next_batch() => {
                    self.drain_queues();
                    self.apply_polled(polled).await;
                    self.publish();
                }
                Some(check) = quota_rx.recv() => {
                    self.quotas.record(check, self.clock.now_ms());
                    self.publish();
                }
                Some(notification) = self.ingest_rx.recv() => {
                    self.store.apply_notification(notification, self.clock.now_ms());
                    self.drain_queues();
                    self.has_unpublished_pushes = true;
                }
                () = until(pushes_due_at) => {
                    self.publish();
                }
                Some(endpoint) = self.dismiss_rx.recv() => {
                    self.store.dismiss(endpoint);
                    self.drain_queues();
                    self.publish();
                }
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }

        // Gives up on the checks and polls that are still running.
        drop(quota_pollers);
        drop(self.polls);
        // Refuse further notifications first: a plugin waiting for room in the queue is
        // released, so it can still answer `agent.shutdown`.
        self.ingest_rx.close();
        for adapter in self.registry.adapters() {
            Arc::clone(adapter).shutdown().await;
        }
    }

    /// When the pushes that are not published yet, if any, must be. It can be in the past.
    fn pushes_due_at(&self) -> Option<Instant> {
        self.has_unpublished_pushes.then(|| {
            self.published_at
                .map_or_else(Instant::now, |at| at + PUSH_PUBLISH_INTERVAL)
        })
    }

    /// Applies the queued notifications, then every queued dismissal (so a dismissal wins
    /// over a notification queued at the same time).
    ///
    /// Stops after as many notifications as the queue holds: a plugin that pushes as fast as
    /// they are applied must not keep the engine here.
    fn drain_queues(&mut self) {
        let now = self.clock.now_ms();
        for _ in 0..INGEST_CAPACITY {
            let Ok(notification) = self.ingest_rx.try_recv() else {
                break;
            };
            self.store.apply_notification(notification, now);
        }
        while let Ok(endpoint) = self.dismiss_rx.try_recv() {
            self.store.dismiss(endpoint);
        }
    }

    fn publish(&mut self) -> DashboardState {
        let now = self.clock.now_ms();
        self.store.evict(now);
        let state = self.build_state(now);
        // Delivery targets first, so a client reacting to the new state can already send.
        self.targets_tx
            .send_replace(Arc::new(self.store.verified().clone()));
        self.state_tx.send_replace(state.clone());
        self.published_at = Some(Instant::now());
        self.has_unpublished_pushes = false;
        state
    }

    fn build_state(&self, now: u64) -> DashboardState {
        let mut sessions = self.store.sessions().clone();
        let links = links::merge_valid_links(
            self.store
                .raw_links()
                .chain(self.persisted_links.iter().cloned()),
            &sessions,
        );
        let arrival_seq = self.store.arrival_seq();
        let groups = clustering::build_clusters(&mut sessions, &links, arrival_seq);
        let sessions = clustering::order_sessions(sessions, &groups, arrival_seq);
        let mut errors: Vec<String> = self.polls.problems().chain(self.store.refused()).collect();
        errors.iter_mut().for_each(clean_line_in_place);
        let quotas = self.quotas.current(now);
        DashboardState {
            generated_at_ms: now,
            counts: StatusCounts::from_sessions(&sessions),
            sessions,
            providers: self.registry.manifests(),
            links,
            groups,
            quotas_updated_at_ms: quotas.iter().filter_map(|quota| quota.updated_at_ms).max(),
            quotas,
            errors,
        }
    }
}

/// Waits until `deadline`, or forever if there is none.
async fn until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{FakeAdapter, endpoint, link, lock, session};
    use panoptes_dash_protocol::{LinkDirection, SessionStatus};

    fn engine_with(adapters: impl IntoIterator<Item = Arc<FakeAdapter>>) -> DashboardEngine {
        let mut registry = AdapterRegistry::new();
        for adapter in adapters {
            registry.register(adapter);
        }
        DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(60))
    }

    fn ids(state: &DashboardState) -> Vec<&str> {
        state
            .sessions
            .iter()
            .map(|s| s.session_id.as_str())
            .collect()
    }

    async fn next_state(rx: &mut watch::Receiver<DashboardState>) -> DashboardState {
        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("no state published")
            .expect("engine stopped");
        rx.borrow_and_update().clone()
    }

    #[tokio::test]
    async fn disappeared_open_session_is_retained_as_closed() {
        let adapter = Arc::new(FakeAdapter::new("ag").with_sessions(vec![
            session("ag", "s1").status(SessionStatus::Working).build(),
        ]));
        let mut engine = engine_with([adapter.clone()]);
        assert_eq!(
            engine.tick_once().await.sessions[0].status,
            SessionStatus::Working
        );

        adapter.set_sessions(Vec::new());
        let state = engine.tick_once().await;
        assert_eq!(state.sessions.len(), 1);
        assert_eq!(state.sessions[0].status, SessionStatus::Close);
        assert_eq!(state.sessions[0].pid, None);
    }

    #[tokio::test]
    async fn linked_sessions_are_clustered_ahead_of_unlinked_ones() {
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .with_sessions(vec![
                    session("ag", "solo").started(Some(500)).build(),
                    session("ag", "b").started(Some(200)).build(),
                    session("ag", "a").started(Some(100)).build(),
                    session("ag", "c").started(Some(300)).build(),
                ])
                .with_links(vec![
                    link("ag", "a", "b", LinkDirection::Bidirectional)
                        .count(3)
                        .at(900)
                        .build(),
                    link("ag", "a", "c", LinkDirection::SourceToTarget)
                        .at(850)
                        .build(),
                ]),
        );
        let state = engine_with([adapter]).tick_once().await;

        assert_eq!(state.groups.len(), 1);
        assert_eq!(state.groups[0].group_id, "cluster:ag/a");
        assert_eq!(state.groups[0].members.len(), 3);
        assert_eq!(state.groups[0].links.len(), 2);
        assert_eq!(state.links.len(), 2);
        assert_eq!(ids(&state), vec!["a", "b", "c", "solo"]);
        assert_eq!(state.sessions[3].group_id, None);
        assert!(
            state.sessions[..3]
                .iter()
                .all(|s| s.group_id.as_deref() == Some("cluster:ag/a"))
        );
    }

    #[tokio::test]
    async fn removing_links_clears_clusters() {
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .with_sessions(vec![session("ag", "a").build(), session("ag", "b").build()])
                .with_links(vec![
                    link("ag", "a", "b", LinkDirection::Bidirectional).build(),
                ]),
        );
        let mut engine = engine_with([adapter.clone()]);
        assert_eq!(engine.tick_once().await.groups.len(), 1);

        adapter.set_links(Vec::new());
        let state = engine.tick_once().await;
        assert!(state.groups.is_empty());
        assert!(state.sessions.iter().all(|s| s.group_id.is_none()));
    }

    #[tokio::test]
    async fn failing_adapter_is_reported_and_its_sessions_stay_open() {
        let adapter = Arc::new(
            FakeAdapter::new("err-agent").with_sessions(vec![session("err-agent", "e1").build()]),
        );
        let mut engine = engine_with([adapter.clone()]);
        assert!(engine.tick_once().await.errors.is_empty());

        *lock(&adapter.poll_error) = Some("io failure".into());
        let state = engine.tick_once().await;
        assert_eq!(state.errors, vec!["err-agent: io failure"]);
        assert!(state.sessions[0].status.is_open());
    }

    #[tokio::test]
    async fn failing_link_poll_is_reported_and_sessions_still_update() {
        let adapter =
            Arc::new(FakeAdapter::new("ag").with_sessions(vec![session("ag", "s1").build()]));
        *lock(&adapter.links_error) = Some("links offline".into());
        let state = engine_with([adapter]).tick_once().await;
        assert_eq!(state.errors, vec!["ag: link poll failed: links offline"]);
        assert_eq!(ids(&state), vec!["s1"]);
    }

    #[tokio::test]
    async fn pushed_sessions_of_a_push_only_agent_stay_open_across_polls() {
        let adapter = Arc::new(FakeAdapter::new("push-only").push_only());
        let mut engine = engine_with([adapter]);
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert {
                session: session("push-only", "po1").build(),
            })
            .unwrap();
        engine.tick_once().await;
        let state = engine.tick_once().await;
        assert!(state.errors.is_empty());
        assert!(state.sessions[0].status.is_open());
    }

    /// A plugin's poll reply can be queued behind notifications that wait for room in the
    /// ingest queue: the engine must keep consuming the queue while it polls.
    #[tokio::test(start_paused = true)]
    async fn ingest_queue_is_consumed_while_adapters_are_polled() {
        let adapter = Arc::new(FakeAdapter::new("ag"));
        let reply_ready = Arc::new(tokio::sync::Notify::new());
        *lock(&adapter.poll_gate) = Some(Arc::clone(&reply_ready));
        let mut engine = engine_with([adapter]);
        let pushes = INGEST_CAPACITY + 10;
        let tx = engine.ingest_sender();
        let pusher = tokio::spawn(async move {
            for i in 0..pushes {
                let session = session("pusher", &format!("p{i}")).build();
                tx.send(PluginNotification::SessionUpsert { session })
                    .await
                    .unwrap();
            }
            reply_ready.notify_one();
        });

        let state = engine.tick_once().await;
        assert!(state.errors.is_empty(), "{:?}", state.errors);
        pusher.await.unwrap();
        assert_eq!(engine.tick_once().await.sessions.len(), pushes);
    }

    #[tokio::test]
    async fn ingest_sender_fails_once_the_engine_has_stopped() {
        let engine = engine_with([Arc::new(FakeAdapter::new("ag"))]);
        let tx = engine.ingest_sender();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = tokio::spawn(engine.run(shutdown_rx));
        shutdown_tx.send(true).unwrap();
        handle.await.unwrap();

        let upsert = PluginNotification::SessionUpsert {
            session: session("ag", "late").build(),
        };
        assert!(tx.send(upsert).await.is_err());
    }

    #[tokio::test]
    async fn pushed_links_between_pushed_sessions_form_a_cluster() {
        let mut engine = engine_with([]);
        let tx = engine.ingest_sender();
        tx.try_send(PluginNotification::SessionsSnapshot {
            agent_id: "ag".into(),
            sessions: vec![session("ag", "p2").build(), session("ag", "p3").build()],
        })
        .unwrap();
        tx.try_send(PluginNotification::LinksSnapshot {
            agent_id: "ag".into(),
            links: vec![
                link("ag", "p3", "p2", LinkDirection::SourceToTarget)
                    .summary("handoff")
                    .build(),
            ],
        })
        .unwrap();

        let state = engine.tick_once().await;
        assert_eq!(state.links.len(), 1);
        assert_eq!(state.groups.len(), 1);
        assert_eq!(state.groups[0].group_id, "cluster:ag/p2");
    }

    #[tokio::test]
    async fn counts_reflect_published_sessions() {
        let adapter = Arc::new(FakeAdapter::new("ag").with_sessions(vec![
            session("ag", "w").status(SessionStatus::Working).build(),
            session("ag", "i").build(),
        ]));
        let state = engine_with([adapter]).tick_once().await;
        assert_eq!(state.counts.total, 2);
        assert_eq!(state.counts.working, 1);
        assert_eq!(state.counts.idle, 1);
    }

    #[tokio::test]
    async fn state_receiver_created_after_a_tick_sees_the_published_state() {
        let adapter =
            Arc::new(FakeAdapter::new("ag").with_sessions(vec![session("ag", "s1").build()]));
        let mut engine = engine_with([adapter]);
        engine.tick_once().await;
        assert_eq!(engine.state_receiver().borrow().sessions.len(), 1);
    }

    #[tokio::test]
    async fn dismissed_session_leaves_clusters_and_stays_hidden() {
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .with_sessions(vec![
                    session("ag", "s1").status(SessionStatus::Working).build(),
                    session("ag", "s2").build(),
                ])
                .with_links(vec![
                    link("ag", "s1", "s2", LinkDirection::Bidirectional).build(),
                ]),
        );
        let mut engine = engine_with([adapter]);
        let initial = engine.tick_once().await;
        assert_eq!((initial.groups.len(), initial.links.len()), (1, 1));

        engine.dismiss_sender().send(endpoint("ag", "s1")).unwrap();
        let after = engine.tick_once().await;
        assert_eq!(ids(&after), vec!["s2"]);
        assert_eq!((after.counts.total, after.counts.working), (1, 0));
        assert!(after.groups.is_empty());
        assert!(after.links.is_empty());

        assert_eq!(ids(&engine.tick_once().await), vec!["s2"]);
    }

    #[tokio::test]
    async fn dismissal_wins_over_a_notification_queued_with_it() {
        let mut engine = engine_with([]);
        engine.dismiss_sender().send(endpoint("ag", "p1")).unwrap();
        engine
            .ingest_sender()
            .try_send(PluginNotification::SessionUpsert {
                session: session("ag", "p1").build(),
            })
            .unwrap();
        assert!(engine.tick_once().await.sessions.is_empty());
    }

    fn upsert(session_id: &str) -> PluginNotification {
        PluginNotification::SessionUpsert {
            session: session("ag", session_id).build(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn run_publishes_an_initial_state_then_a_push_immediately() {
        let engine = engine_with([Arc::new(FakeAdapter::new("ag"))]);
        let mut rx = engine.state_receiver();
        let ingest_tx = engine.ingest_sender();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = tokio::spawn(engine.run(shutdown_rx));

        assert!(next_state(&mut rx).await.sessions.is_empty());
        tokio::time::sleep(PUSH_PUBLISH_INTERVAL).await;

        let pushed_at = Instant::now();
        ingest_tx.send(upsert("live-1")).await.unwrap();
        assert_eq!(next_state(&mut rx).await.sessions[0].session_id, "live-1");
        assert_eq!(pushed_at.elapsed(), Duration::ZERO);

        shutdown_tx.send(true).unwrap();
        handle.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn pushes_that_follow_each_other_are_published_together() {
        let engine = engine_with([Arc::new(FakeAdapter::new("ag"))]);
        let mut rx = engine.state_receiver();
        let ingest_tx = engine.ingest_sender();
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);
        tokio::spawn(engine.run(shutdown_rx));
        next_state(&mut rx).await;

        let pushes = 1_000;
        let started_at = Instant::now();
        tokio::spawn(async move {
            for i in 0..pushes {
                ingest_tx.send(upsert(&format!("s{i}"))).await.unwrap();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        let mut published = 0;
        loop {
            let known = next_state(&mut rx).await.sessions.len();
            published += 1;
            if known == pushes {
                break;
            }
        }
        // The last push came after 999 ms, and nothing follows it.
        let elapsed = started_at.elapsed();
        assert!(
            elapsed <= Duration::from_millis(999) + PUSH_PUBLISH_INTERVAL,
            "{elapsed:?}"
        );
        assert!((9..=11).contains(&published), "published {published} times");
    }

    #[tokio::test(start_paused = true)]
    async fn pushes_go_out_with_whatever_is_published_first() {
        let adapter =
            Arc::new(FakeAdapter::new("ag").with_sessions(vec![session("ag", "polled").build()]));
        let engine = engine_with([adapter]);
        let mut rx = engine.state_receiver();
        let (ingest_tx, dismiss_tx) = (engine.ingest_sender(), engine.dismiss_sender());
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);
        tokio::spawn(engine.run(shutdown_rx));
        next_state(&mut rx).await;

        let pushed_at = Instant::now();
        ingest_tx.send(upsert("pushed")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(
            !rx.has_changed().unwrap(),
            "published right after another state"
        );
        dismiss_tx.send(endpoint("ag", "polled")).unwrap();
        assert_eq!(ids(&next_state(&mut rx).await), ["pushed"]);
        assert_eq!(pushed_at.elapsed(), Duration::from_millis(1));

        // Nothing is left to publish.
        tokio::time::sleep(PUSH_PUBLISH_INTERVAL * 3).await;
        assert!(!rx.has_changed().unwrap());
    }

    #[tokio::test]
    async fn run_publishes_each_dismissal_immediately() {
        let adapter =
            Arc::new(FakeAdapter::new("ag").with_sessions(vec![session("ag", "live-1").build()]));
        let engine = engine_with([adapter]);
        let mut rx = engine.state_receiver();
        let dismiss_tx = engine.dismiss_sender();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = tokio::spawn(engine.run(shutdown_rx));

        assert_eq!(next_state(&mut rx).await.sessions.len(), 1);
        dismiss_tx.send(endpoint("ag", "live-1")).unwrap();
        assert!(next_state(&mut rx).await.sessions.is_empty());

        shutdown_tx.send(true).unwrap();
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn run_shuts_adapters_down_on_shutdown() {
        let adapter = Arc::new(FakeAdapter::new("ag"));
        let engine = engine_with([adapter.clone()]);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = tokio::spawn(engine.run(shutdown_rx));

        shutdown_tx.send(true).unwrap();
        handle.await.unwrap();
        assert!(adapter.was_shut_down());
    }

    #[tokio::test]
    async fn layout_order_stays_identical_across_status_timestamp_and_link_changes() {
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .with_sessions(vec![
                    session("ag", "c1-a")
                        .status(SessionStatus::Working)
                        .started(Some(100))
                        .updated(100)
                        .build(),
                    session("ag", "c1-b")
                        .status(SessionStatus::Idle)
                        .started(Some(200))
                        .updated(200)
                        .build(),
                    session("ag", "c2-a")
                        .status(SessionStatus::Idle)
                        .started(Some(300))
                        .updated(300)
                        .build(),
                    session("ag", "c2-b")
                        .status(SessionStatus::Idle)
                        .started(Some(400))
                        .updated(400)
                        .build(),
                    session("ag", "u1")
                        .status(SessionStatus::Working)
                        .started(None)
                        .updated(500)
                        .build(),
                    session("ag", "u2")
                        .status(SessionStatus::Idle)
                        .started(Some(600))
                        .updated(600)
                        .build(),
                ])
                .with_links(vec![
                    link("ag", "c1-a", "c1-b", LinkDirection::SourceToTarget)
                        .at(100)
                        .build(),
                    link("ag", "c2-a", "c2-b", LinkDirection::SourceToTarget)
                        .at(200)
                        .build(),
                ]),
        );
        let mut engine = engine_with([adapter.clone()]);
        let initial = engine.tick_once().await;
        let initial_sessions = ids(&initial);
        let initial_groups: Vec<String> =
            initial.groups.iter().map(|g| g.group_id.clone()).collect();
        let initial_members: Vec<Vec<SessionEndpoint>> =
            initial.groups.iter().map(|g| g.members.clone()).collect();

        // Tick 2: flip statuses (Working -> Close, Idle -> WaitingForInput), mutate
        // updated_at_ms, populate started_at_ms (None -> Some), flip link activity and
        // direction (SourceToTarget -> Bidirectional).
        adapter.set_sessions(vec![
            session("ag", "c1-a")
                .status(SessionStatus::Close)
                .started(Some(100))
                .updated(9_000)
                .build(),
            session("ag", "c1-b")
                .status(SessionStatus::WaitingForInput)
                .started(Some(200))
                .updated(9_500)
                .build(),
            session("ag", "c2-a")
                .status(SessionStatus::Close)
                .started(Some(300))
                .updated(1_000)
                .build(),
            session("ag", "c2-b")
                .status(SessionStatus::Close)
                .started(Some(400))
                .updated(1_000)
                .build(),
            session("ag", "u1")
                .status(SessionStatus::Close)
                .started(Some(50))
                .updated(9_999)
                .build(),
            session("ag", "u2")
                .status(SessionStatus::WaitingForInput)
                .started(Some(600))
                .updated(700)
                .build(),
        ]);
        adapter.set_links(vec![
            link("ag", "c1-a", "c1-b", LinkDirection::Bidirectional)
                .at(9_999)
                .build(),
            link("ag", "c2-a", "c2-b", LinkDirection::Bidirectional)
                .at(10)
                .build(),
        ]);
        let after_changes = engine.tick_once().await;

        assert_eq!(ids(&after_changes), initial_sessions);
        assert_eq!(
            after_changes
                .groups
                .iter()
                .map(|g| g.group_id.clone())
                .collect::<Vec<_>>(),
            initial_groups
        );
        assert_eq!(
            after_changes
                .groups
                .iter()
                .map(|g| g.members.clone())
                .collect::<Vec<_>>(),
            initial_members
        );

        // Tick 3: resume closed sessions back to Working.
        adapter.set_sessions(vec![
            session("ag", "c1-a")
                .status(SessionStatus::Working)
                .started(Some(100))
                .updated(10_000)
                .build(),
            session("ag", "c1-b")
                .status(SessionStatus::Working)
                .started(Some(200))
                .updated(10_000)
                .build(),
            session("ag", "c2-a")
                .status(SessionStatus::Working)
                .started(Some(300))
                .updated(10_000)
                .build(),
            session("ag", "c2-b")
                .status(SessionStatus::Working)
                .started(Some(400))
                .updated(10_000)
                .build(),
            session("ag", "u1")
                .status(SessionStatus::Working)
                .started(Some(50))
                .updated(10_000)
                .build(),
            session("ag", "u2")
                .status(SessionStatus::Idle)
                .started(Some(600))
                .updated(10_000)
                .build(),
        ]);
        let after_resume = engine.tick_once().await;
        assert_eq!(ids(&after_resume), initial_sessions);
    }

    #[tokio::test]
    async fn new_session_arrives_at_front_while_existing_sessions_keep_relative_order() {
        let adapter = Arc::new(FakeAdapter::new("ag").with_sessions(vec![
            session("ag", "first").started(Some(100)).build(),
            session("ag", "second").started(Some(200)).build(),
            session("ag", "third").started(Some(300)).build(),
        ]));
        let mut engine = engine_with([adapter.clone()]);
        let initial = engine.tick_once().await;
        assert_eq!(ids(&initial), vec!["third", "second", "first"]);

        // A new session arrives, even with an older started_at_ms or closed status:
        // it gets a higher arrival sequence and appears at the front, while existing
        // sessions keep their exact relative order.
        adapter.set_sessions(vec![
            session("ag", "first")
                .status(SessionStatus::Working)
                .started(Some(100))
                .updated(9_000)
                .build(),
            session("ag", "second").started(Some(200)).build(),
            session("ag", "third")
                .status(SessionStatus::Close)
                .started(Some(300))
                .build(),
            session("ag", "brand-new").started(Some(50)).build(),
        ]);
        let after = engine.tick_once().await;
        assert_eq!(ids(&after), vec!["brand-new", "third", "second", "first"]);
    }
}
