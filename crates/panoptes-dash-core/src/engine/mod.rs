//! Polling coordinator that merges polled and pushed agent sessions, retains closed sessions
//! during the dashboard lifetime, and publishes live state updates.
//!
//! - `store`: the merged session view, closing, dismissal, provider-verified copies.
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
mod restart;
mod resume;
mod send;
mod start;
mod store;
mod title;

pub use conversation::ConversationService;

use crate::adapter::{AdapterError, AdapterRegistry, AgentAdapter, PollContext};
use crate::clock::now_ms;
use crate::display_text::clean_line_in_place;
use crate::error::error_chain;
use crate::peer_links::{FileStamp, reload_if_changed};
use conversation::PushedConversations;
use panoptes_dash_protocol::{
    DashboardState, PluginNotification, ProviderManifest, ProviderQuota, SessionEndpoint,
    SessionLink, SessionSnapshot, StatusCounts,
};
use send::SendTargets;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use store::{PolledAgent, SessionStore};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, timeout_at};

/// How long one adapter's poll (its sessions, then their links) may take before what is
/// missing is reported as timed out for this tick.
const ADAPTER_POLL_TIMEOUT: Duration = Duration::from_millis(850);

/// How often remaining provider quotas are refreshed in the background.
const QUOTA_POLL_INTERVAL: Duration = Duration::from_secs(30);

/// How long one adapter's quota lookup may take before it is skipped for this cycle.
const QUOTA_POLL_TIMEOUT: Duration = Duration::from_secs(12);

/// How many push notifications from stdio plugins may wait for the engine. When the queue is
/// full, plugins wait for room (their notifications are never dropped).
pub const INGEST_CAPACITY: usize = 1024;

/// Coordinates periodic polling (default every 1s) and asynchronous push updates.
pub struct DashboardEngine {
    registry: AdapterRegistry,
    poll_ctx: PollContext,
    interval: Duration,
    state_tx: watch::Sender<DashboardState>,
    targets_tx: watch::Sender<Arc<SendTargets>>,
    ingest_tx: mpsc::Sender<PluginNotification>,
    ingest_rx: mpsc::Receiver<PluginNotification>,
    dismiss_tx: mpsc::UnboundedSender<SessionEndpoint>,
    dismiss_rx: mpsc::UnboundedReceiver<SessionEndpoint>,
    store: SessionStore,
    pushed_conversations: PushedConversations,
    quota_polling: bool,
    quotas: Vec<ProviderQuota>,
    quotas_updated_at_ms: Option<u64>,
    last_errors: Vec<String>,
    link_store_path: Option<PathBuf>,
    persisted_links: Vec<SessionLink>,
    link_store_stamp: Option<FileStamp>,
}

impl DashboardEngine {
    /// Creates an engine polling every adapter of `registry` every `interval`.
    pub fn new(registry: AdapterRegistry, poll_ctx: PollContext, interval: Duration) -> Self {
        let initial = DashboardState {
            generated_at_ms: now_ms(),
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
            registry,
            poll_ctx,
            interval,
            state_tx,
            targets_tx,
            ingest_tx,
            ingest_rx,
            dismiss_tx,
            dismiss_rx,
            store: SessionStore::new(pushed_conversations.clone()),
            pushed_conversations,
            quota_polling: true,
            quotas: Vec::new(),
            quotas_updated_at_ms: None,
            last_errors: Vec::new(),
            link_store_path: None,
            persisted_links: Vec::new(),
            link_store_stamp: None,
        }
    }

    /// Configures a persisted [`PeerLinkStore`](crate::peer_links::PeerLinkStore) file that
    /// records confirmed panoptes peer sends and merges cross-agent links on every poll.
    pub fn with_link_store(mut self, path: Option<PathBuf>) -> Self {
        self.link_store_path = path;
        self
    }

    /// Whether [`Self::run`] refreshes provider quotas in the background (on by default).
    ///
    /// When off, [`Self::run`] never calls [`AgentAdapter::poll_quota`], so nothing a provider
    /// does to look its quotas up (reading credentials, contacting a service) happens at all.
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
    pub async fn tick_once(&mut self) -> DashboardState {
        self.drain_queues();
        let (polls, mut errors) = self.poll_while_ingesting().await;
        errors.extend(self.store.apply_polls(polls, now_ms()));
        self.refresh_persisted_links().await;
        errors.iter_mut().for_each(clean_line_in_place);
        self.last_errors = errors;
        self.publish()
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

    /// Polls every adapter, applying the notifications that arrive meanwhile.
    ///
    /// A plugin's stdout carries both its notifications and its poll replies, and the plugin
    /// host waits for room in the ingest queue before reading on. Consuming the queue during
    /// the poll keeps a full queue from holding back the very replies the poll waits for.
    async fn poll_while_ingesting(&mut self) -> (Vec<PolledAgent>, Vec<String>) {
        let poll = poll_all(&self.registry, self.poll_ctx);
        tokio::pin!(poll);
        loop {
            tokio::select! {
                biased;
                outcome = &mut poll => return outcome,
                Some(notification) = self.ingest_rx.recv() => {
                    self.store.apply_notification(notification, now_ms());
                }
            }
        }
    }

    /// Polls every adapter for remaining account quotas once and publishes the updated state,
    /// whatever [`Self::with_quota_polling`] says about the background refresh.
    pub async fn refresh_quotas_once(&mut self) -> DashboardState {
        self.quotas = poll_all_quotas(&self.registry).await;
        if !self.quotas.is_empty() {
            self.quotas_updated_at_ms = Some(now_ms());
        }
        self.publish()
    }

    /// Runs the engine loop until `shutdown_rx` turns `true` or closes, then shuts every
    /// adapter down.
    pub async fn run(mut self, mut shutdown_rx: watch::Receiver<bool>) {
        // Immediate initial poll so callers see data right away
        self.tick_once().await;

        let (quota_tx, mut quota_rx) = mpsc::channel::<Vec<ProviderQuota>>(2);
        // With polling off, `quota_tx` is dropped here and the `quota_rx` branch never fires.
        let quota_task = self
            .quota_polling
            .then(|| spawn_quota_poller(self.registry.clone(), shutdown_rx.clone(), quota_tx));

        let mut ticker = tokio::time::interval(self.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume the immediate first tick since we already polled above
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    self.tick_once().await;
                }
                Some(quotas) = quota_rx.recv() => {
                    let changed = self.quotas != quotas;
                    self.quotas = quotas;
                    if !self.quotas.is_empty() {
                        self.quotas_updated_at_ms = Some(now_ms());
                        self.publish();
                    } else if changed {
                        self.quotas_updated_at_ms = None;
                        self.publish();
                    }
                }
                Some(notification) = self.ingest_rx.recv() => {
                    self.store.apply_notification(notification, now_ms());
                    self.drain_queues();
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

        if let Some(task) = quota_task {
            task.abort();
        }
        // Refuse further notifications first: a plugin waiting for room in the queue is
        // released, so it can still answer `agent.shutdown`.
        self.ingest_rx.close();
        for adapter in self.registry.adapters() {
            Arc::clone(adapter).shutdown().await;
        }
    }

    /// Applies every queued notification, then every queued dismissal (so a dismissal wins
    /// over a notification queued at the same time).
    fn drain_queues(&mut self) {
        let now = now_ms();
        while let Ok(notification) = self.ingest_rx.try_recv() {
            self.store.apply_notification(notification, now);
        }
        while let Ok(endpoint) = self.dismiss_rx.try_recv() {
            self.store.dismiss(endpoint);
        }
    }

    fn publish(&self) -> DashboardState {
        let state = self.build_state(now_ms());
        // Delivery targets first, so a client reacting to the new state can already send.
        self.targets_tx
            .send_replace(Arc::new(self.store.verified().clone()));
        self.state_tx.send_replace(state.clone());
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
        DashboardState {
            generated_at_ms: now,
            counts: StatusCounts::from_sessions(&sessions),
            sessions,
            providers: self.registry.manifests(),
            links,
            groups,
            quotas: self.quotas.clone(),
            quotas_updated_at_ms: self.quotas_updated_at_ms,
            errors: self.last_errors.clone(),
        }
    }
}

/// What polling one adapter produced.
enum PollOutcome {
    Polled {
        sessions: Vec<SessionSnapshot>,
        links: LinkOutcome,
    },
    Failed(AdapterError),
    TimedOut,
}

/// What asking an adapter for the links between its sessions produced.
enum LinkOutcome {
    Links(Vec<SessionLink>),
    Failed(AdapterError),
    TimedOut,
}

/// Polls the sessions of `adapter`, then the links between them, in at most
/// [`ADAPTER_POLL_TIMEOUT`] together. Sessions that arrived are returned whatever becomes of
/// the links.
async fn poll_adapter(adapter: Arc<dyn AgentAdapter>, ctx: PollContext) -> PollOutcome {
    let deadline = Instant::now() + ADAPTER_POLL_TIMEOUT;
    let sessions = match timeout_at(deadline, adapter.poll_sessions(&ctx)).await {
        Ok(Ok(sessions)) => sessions,
        Ok(Err(err)) => return PollOutcome::Failed(err),
        Err(_elapsed) => return PollOutcome::TimedOut,
    };
    let links = match timeout_at(deadline, adapter.poll_links(&ctx, &sessions)).await {
        Ok(Ok(links)) => LinkOutcome::Links(links),
        Ok(Err(err)) => LinkOutcome::Failed(err),
        Err(_elapsed) => LinkOutcome::TimedOut,
    };
    PollOutcome::Polled { sessions, links }
}

/// Polls every adapter concurrently. Returns the successful polls and one message per failure.
async fn poll_all(registry: &AdapterRegistry, ctx: PollContext) -> (Vec<PolledAgent>, Vec<String>) {
    let tasks: Vec<(ProviderManifest, _)> = registry
        .adapters()
        .iter()
        .map(|adapter| {
            let task = tokio::spawn(poll_adapter(Arc::clone(adapter), ctx));
            (adapter.manifest(), task)
        })
        .collect();

    let mut polls = Vec::with_capacity(tasks.len());
    let mut errors = Vec::new();
    for (manifest, task) in tasks {
        let agent_id = manifest.agent_id;
        match task.await {
            Ok(PollOutcome::Polled { sessions, links }) => {
                let links = match links {
                    LinkOutcome::Links(links) => Some(links),
                    LinkOutcome::Failed(err) => {
                        errors.push(format!(
                            "{agent_id}: link poll failed: {}",
                            error_chain(&err)
                        ));
                        None
                    }
                    LinkOutcome::TimedOut => {
                        errors.push(format!("{agent_id}: link poll timed out"));
                        None
                    }
                };
                polls.push(PolledAgent {
                    agent_id,
                    supports_poll: manifest.supports_poll,
                    sessions,
                    links,
                });
            }
            Ok(PollOutcome::Failed(err)) => {
                errors.push(format!("{agent_id}: {}", error_chain(&err)));
            }
            Ok(PollOutcome::TimedOut) => errors.push(format!("{agent_id}: poll timed out")),
            Err(err) => errors.push(format!("{agent_id}: adapter task panicked: {err}")),
        }
    }
    (polls, errors)
}

/// Polls every adapter for remaining quotas concurrently. Failures and timeouts are logged at
/// debug level and omitted so missing tools never surface as dashboard errors.
async fn poll_all_quotas(registry: &AdapterRegistry) -> Vec<ProviderQuota> {
    let tasks: Vec<(String, _)> = registry
        .adapters()
        .iter()
        .map(|adapter| {
            let agent_id = adapter.manifest().agent_id;
            let adapter = Arc::clone(adapter);
            let task = tokio::spawn(async move {
                tokio::time::timeout(QUOTA_POLL_TIMEOUT, adapter.poll_quota()).await
            });
            (agent_id, task)
        })
        .collect();

    let mut quotas = Vec::new();
    for (agent_id, task) in tasks {
        match task.await {
            Ok(Ok(Ok(entries))) => quotas.extend(display::clean_quotas(entries)),
            Ok(Ok(Err(err))) => {
                tracing::debug!(agent_id, error = %error_chain(&err), "quota poll failed");
            }
            Ok(Err(_elapsed)) => {
                tracing::debug!(agent_id, "quota poll timed out");
            }
            Err(err) => {
                tracing::debug!(agent_id, error = %err, "quota poll task panicked");
            }
        }
    }
    quotas
}

/// Periodically refreshes provider quotas in the background without slowing session polls.
fn spawn_quota_poller(
    registry: AdapterRegistry,
    mut shutdown_rx: watch::Receiver<bool>,
    quota_tx: mpsc::Sender<Vec<ProviderQuota>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(QUOTA_POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    let quotas = poll_all_quotas(&registry).await;
                    if quota_tx.send(quotas).await.is_err() {
                        break;
                    }
                }
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{FakeAdapter, endpoint, link, lock, session};
    use panoptes_dash_protocol::{LinkDirection, SessionStatus};
    use rstest::rstest;
    use std::sync::atomic::Ordering;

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

    #[tokio::test(start_paused = true)]
    async fn slow_adapter_times_out_and_its_sessions_stay_open() {
        let adapter = Arc::new(
            FakeAdapter::new("slow-agent")
                .with_sessions(vec![session("slow-agent", "sl1").build()]),
        );
        let mut engine = engine_with([adapter.clone()]);
        engine.tick_once().await;

        *lock(&adapter.poll_delay) = Some(ADAPTER_POLL_TIMEOUT * 2);
        let state = engine.tick_once().await;
        assert_eq!(state.errors, vec!["slow-agent: poll timed out"]);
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

    #[tokio::test(start_paused = true)]
    async fn slow_links_do_not_hide_the_sessions_and_keep_the_previous_links() {
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .with_sessions(vec![session("ag", "a").build(), session("ag", "b").build()])
                .with_links(vec![
                    link("ag", "a", "b", LinkDirection::Bidirectional).build(),
                ]),
        );
        let mut engine = engine_with([adapter.clone()]);
        assert_eq!(engine.tick_once().await.links.len(), 1);

        *lock(&adapter.links_delay) = Some(Duration::from_secs(2));
        adapter.set_links(Vec::new());
        adapter.set_sessions(vec![
            session("ag", "a").status(SessionStatus::Working).build(),
            session("ag", "b").build(),
            session("ag", "new").build(),
        ]);
        let started = Instant::now();
        let state = engine.tick_once().await;

        assert_eq!(state.counts.total, 3);
        assert_eq!(state.counts.working, 1);
        assert_eq!(state.links.len(), 1);
        assert_eq!(state.errors, vec!["ag: link poll timed out"]);
        assert_eq!(started.elapsed(), ADAPTER_POLL_TIMEOUT);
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

    #[tokio::test]
    async fn run_publishes_an_initial_state_then_each_push_immediately() {
        let engine = engine_with([Arc::new(FakeAdapter::new("ag"))]);
        let mut rx = engine.state_receiver();
        let ingest_tx = engine.ingest_sender();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = tokio::spawn(engine.run(shutdown_rx));

        assert!(next_state(&mut rx).await.sessions.is_empty());

        ingest_tx
            .send(PluginNotification::SessionUpsert {
                session: session("ag", "live-1").build(),
            })
            .await
            .unwrap();
        assert_eq!(next_state(&mut rx).await.sessions[0].session_id, "live-1");

        shutdown_tx.send(true).unwrap();
        handle.await.unwrap();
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

    #[tokio::test]
    async fn quota_refresh_collects_available_quotas_and_ignores_failing_providers() {
        use panoptes_dash_protocol::QuotaWindow;

        let ok_adapter = Arc::new(FakeAdapter::new("ok").with_quotas(vec![ProviderQuota {
            agent_id: "ok".into(),
            label: "Ok".into(),
            session: Some(QuotaWindow {
                remaining_percent: 88.0,
                resets_at_ms: None,
            }),
            weekly: Some(QuotaWindow {
                remaining_percent: 71.0,
                resets_at_ms: None,
            }),
        }]));
        let failing_adapter = Arc::new(FakeAdapter::new("missing"));
        *lock(&failing_adapter.quota_error) = Some("tool not installed".into());

        let mut engine = engine_with([ok_adapter, failing_adapter]);
        let state = engine.refresh_quotas_once().await;
        assert!(state.errors.is_empty());
        assert_eq!(state.quotas.len(), 1);
        assert_eq!(state.quotas[0].label, "Ok");
        assert_eq!(
            state.quotas[0].session.as_ref().unwrap().remaining_percent,
            88.0
        );
        assert_eq!(
            state.quotas[0].weekly.as_ref().unwrap().remaining_percent,
            71.0
        );
    }

    #[tokio::test]
    async fn run_publishes_quotas_from_background_poller() {
        use panoptes_dash_protocol::QuotaWindow;

        let adapter = Arc::new(FakeAdapter::new("ok").with_quotas(vec![ProviderQuota {
            agent_id: "ok".into(),
            label: "Ok".into(),
            session: Some(QuotaWindow {
                remaining_percent: 95.0,
                resets_at_ms: None,
            }),
            weekly: Some(QuotaWindow {
                remaining_percent: 80.0,
                resets_at_ms: None,
            }),
        }]));
        let engine = engine_with([adapter]);
        let mut rx = engine.state_receiver();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = tokio::spawn(engine.run(shutdown_rx));

        let mut found = false;
        for _ in 0..5 {
            let state = next_state(&mut rx).await;
            if !state.quotas.is_empty() {
                assert_eq!(state.quotas[0].label, "Ok");
                found = true;
                break;
            }
        }
        assert!(found, "background quota poller did not publish quotas");

        shutdown_tx.send(true).unwrap();
        handle.await.unwrap();
    }

    #[rstest]
    #[case::enabled(true, 3)]
    #[case::disabled(false, 0)]
    #[tokio::test(start_paused = true)]
    async fn run_polls_quotas_at_start_and_every_interval_unless_disabled(
        #[case] enabled: bool,
        #[case] expected_polls: usize,
    ) {
        let adapter = Arc::new(FakeAdapter::new("ok").with_quotas(vec![ProviderQuota {
            agent_id: "ok".into(),
            label: "Ok".into(),
            session: None,
            weekly: None,
        }]));
        let engine = engine_with([adapter.clone()]).with_quota_polling(enabled);
        let rx = engine.state_receiver();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let handle = tokio::spawn(engine.run(shutdown_rx));

        tokio::time::sleep(QUOTA_POLL_INTERVAL * 2 + Duration::from_secs(5)).await;

        assert_eq!(adapter.quota_polls.load(Ordering::SeqCst), expected_polls);
        assert_eq!(!rx.borrow().quotas.is_empty(), enabled);

        shutdown_tx.send(true).unwrap();
        handle.await.unwrap();
        assert!(adapter.was_shut_down());
    }
}
