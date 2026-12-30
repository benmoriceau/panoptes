//! Runs the adapters' session and link polls, with at most one of each in flight per adapter.
//!
//! A built-in provider polls on Tokio's blocking pool, where a poll that has started cannot be
//! cancelled: it keeps its thread, and usually its provider's cache lock, until it is done. A
//! second poll would only queue behind it. So a poll that outlasts its round is left running,
//! and its result is used when it arrives.

use super::store::PolledAgent;
use crate::adapter::{AdapterRegistry, AdapterResult, AgentAdapter, PollContext};
use crate::error::error_chain;
use panoptes_dash_protocol::{SessionLink, SessionSnapshot};
use std::future::{Future, pending};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::{self, JoinSet};
use tokio::time::{Instant, sleep_until};

/// What [`AdapterPolls::problems`] says, after the agent id, of a poll that has outlasted its
/// round.
const LOADING_SESSIONS: &str = "still loading sessions";
const LOADING_LINKS: &str = "still loading links";

/// Whether an entry of `DashboardState::errors` only says that a provider has not answered yet
/// (`"<agent_id>: still loading sessions"`, or `links`). All the others report a failure.
pub fn is_loading_message(entry: &str) -> bool {
    entry
        .split_once(": ")
        .is_some_and(|(_, text)| [LOADING_SESSIONS, LOADING_LINKS].contains(&text))
}

/// The polls of every registered adapter.
///
/// Dropping it gives up on the running polls without waiting for them.
pub(super) struct AdapterPolls {
    ctx: PollContext,
    adapters: Vec<PolledAdapter>,
    sessions: InFlight<Vec<SessionSnapshot>>,
    links: InFlight<Vec<SessionLink>>,
    round: Option<Round>,
}

struct PolledAdapter {
    adapter: Arc<dyn AgentAdapter>,
    agent_id: String,
    supports_poll: bool,
}

/// One refresh of every adapter: what it brought in so far, and how long it may still wait.
struct Round {
    deadline: Instant,
    polled: Vec<PolledAgent>,
}

impl AdapterPolls {
    /// Polls the adapters of `registry` with `ctx`; nothing runs before
    /// [`Self::start_round`].
    pub(super) fn new(registry: &AdapterRegistry, ctx: PollContext) -> Self {
        let adapters: Vec<PolledAdapter> = registry
            .adapters()
            .iter()
            .map(|adapter| {
                let manifest = adapter.manifest();
                PolledAdapter {
                    adapter: Arc::clone(adapter),
                    agent_id: manifest.agent_id,
                    supports_poll: manifest.supports_poll,
                }
            })
            .collect();
        Self {
            ctx,
            sessions: InFlight::new(adapters.len()),
            links: InFlight::new(adapters.len()),
            adapters,
            round: None,
        }
    }

    /// Whether a round has started and [`Self::next_batch`] has not returned its results yet.
    pub(super) fn in_round(&self) -> bool {
        self.round.is_some()
    }

    /// Polls every adapter that has no session poll running any more. The round lasts until
    /// these polls (and the link polls that follow them) are done, but at most `limit`.
    pub(super) fn start_round(&mut self, limit: Duration) {
        for (index, polled) in self.adapters.iter().enumerate() {
            let adapter = Arc::clone(&polled.adapter);
            let ctx = self.ctx;
            self.sessions
                .start(index, async move { adapter.poll_sessions(&ctx).await });
        }
        self.round = Some(Round {
            deadline: Instant::now() + limit,
            polled: Vec::new(),
        });
    }

    /// Waits for results to apply: those of the whole round when it ends or, between rounds,
    /// a late one as soon as it arrives. Empty when nothing came in or a late poll failed.
    ///
    /// Waits forever while nothing is running. Cancel safe: no result is lost when the
    /// returned future is dropped.
    pub(super) async fn next_batch(&mut self) -> Vec<PolledAgent> {
        loop {
            let deadline = self.round.as_ref().map(|round| round.deadline);
            if deadline.is_some() && !self.sessions.any_awaited() && !self.links.any_awaited() {
                return self.end_round();
            }
            let polled = tokio::select! {
                biased;
                Some((index, sessions)) = self.sessions.next() => {
                    self.finish_sessions(index, sessions)
                }
                Some((index, links)) = self.links.next() => {
                    links.map(|links| self.polled(index, None, Some(links)))
                }
                () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                    return self.end_round();
                }
                else => pending().await,
            };
            match &mut self.round {
                Some(round) => round.polled.extend(polled),
                None => return polled.into_iter().collect(),
            }
        }
    }

    /// One message per poll that failed the last time, or has outlasted a round.
    pub(super) fn problems(&self) -> impl Iterator<Item = String> + '_ {
        let slots = self.sessions.slots.iter().zip(&self.links.slots);
        self.adapters.iter().zip(slots).flat_map(
            |(PolledAdapter { agent_id, .. }, (sessions, links))| {
                let sessions = match &sessions.failure {
                    _ if sessions.late => Some(format!("{agent_id}: {LOADING_SESSIONS}")),
                    Some(failure) => Some(format!("{agent_id}: {failure}")),
                    None => None,
                };
                let links = match &links.failure {
                    _ if links.late => Some(format!("{agent_id}: {LOADING_LINKS}")),
                    Some(failure) => Some(format!("{agent_id}: link poll failed: {failure}")),
                    None => None,
                };
                sessions.into_iter().chain(links)
            },
        )
    }

    /// The adapters whose last session poll failed, or has outlasted a round.
    pub(super) fn without_answer(&self) -> impl Iterator<Item = &str> {
        self.adapters
            .iter()
            .zip(&self.sessions.slots)
            .filter(|(_, slot)| slot.late || slot.failure.is_some())
            .map(|(polled, _)| polled.agent_id.as_str())
    }

    /// Asks an adapter whose sessions arrived for the links between them, unless it is still
    /// busy with an earlier link poll.
    fn finish_sessions(
        &mut self,
        index: usize,
        sessions: Option<Vec<SessionSnapshot>>,
    ) -> Option<PolledAgent> {
        let Some(sessions) = sessions else {
            // Not asked for links, so there is nothing new to say about them.
            self.links.slots[index].failure = None;
            return None;
        };
        let adapter = Arc::clone(&self.adapters[index].adapter);
        let ctx = self.ctx;
        let linked = sessions.clone();
        self.links.start(
            index,
            async move { adapter.poll_links(&ctx, &linked).await },
        );
        Some(self.polled(index, Some(sessions), None))
    }

    fn polled(
        &self,
        index: usize,
        sessions: Option<Vec<SessionSnapshot>>,
        links: Option<Vec<SessionLink>>,
    ) -> PolledAgent {
        let adapter = &self.adapters[index];
        PolledAgent {
            agent_id: adapter.agent_id.clone(),
            supports_poll: adapter.supports_poll,
            sessions,
            links,
        }
    }

    fn end_round(&mut self) -> Vec<PolledAgent> {
        self.sessions.mark_late();
        self.links.mark_late();
        self.round
            .take()
            .map_or_else(Vec::new, |round| round.polled)
    }
}

/// One kind of poll, with at most one task running per adapter.
struct InFlight<T> {
    tasks: JoinSet<AdapterResult<T>>,
    /// By adapter, in registration order.
    slots: Vec<Slot>,
}

/// Where one kind of poll of one adapter stands.
#[derive(Debug, Clone, Default)]
struct Slot {
    /// The running poll, if any.
    task: Option<task::Id>,
    /// Whether a round has ended while the running poll was running.
    late: bool,
    /// Why the last finished poll failed, if it did.
    failure: Option<String>,
}

impl<T: Send + 'static> InFlight<T> {
    fn new(adapters: usize) -> Self {
        Self {
            tasks: JoinSet::new(),
            slots: vec![Slot::default(); adapters],
        }
    }

    /// Runs `poll` for the adapter at `index`, unless its previous one is still running.
    fn start(
        &mut self,
        index: usize,
        poll: impl Future<Output = AdapterResult<T>> + Send + 'static,
    ) {
        let slot = &mut self.slots[index];
        if slot.task.is_none() {
            slot.task = Some(self.tasks.spawn(poll).id());
        }
    }

    /// Waits for a poll to finish. Returns its adapter and what it found (`None` if it failed
    /// or panicked), or `None` when nothing is running. Cancel safe.
    async fn next(&mut self) -> Option<(usize, Option<T>)> {
        let (task, outcome) = match self.tasks.join_next_with_id().await? {
            Ok((task, Ok(found))) => (task, Ok(found)),
            Ok((task, Err(err))) => (task, Err(error_chain(&err))),
            Err(err) => (err.id(), Err(format!("adapter task panicked: {err}"))),
        };
        let index = self.slots.iter().position(|slot| slot.task == Some(task))?;
        let (found, failure) = match outcome {
            Ok(found) => (Some(found), None),
            Err(failure) => (None, Some(failure)),
        };
        self.slots[index] = Slot {
            task: None,
            late: false,
            failure,
        };
        Some((index, found))
    }

    /// Whether a poll is running that no round has given up waiting for.
    fn any_awaited(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.task.is_some() && !slot.late)
    }

    fn mark_late(&mut self) {
        for slot in &mut self.slots {
            slot.late = slot.task.is_some();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::adapter::{AdapterRegistry, PollContext};
    use crate::engine::{DashboardEngine, ONE_SHOT_POLL_TIMEOUT, is_loading_message};
    use crate::test_support::{FakeAdapter, link, lock, session};
    use panoptes_dash_protocol::{
        DashboardState, LinkDirection, PluginNotification, SessionStatus,
    };
    use rstest::rstest;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use tokio::sync::{Notify, watch};
    use tokio::task::JoinHandle;
    use tokio::time::{Instant, sleep_until};

    const INTERVAL: Duration = Duration::from_secs(1);

    fn engine_with(adapters: &[&Arc<FakeAdapter>]) -> DashboardEngine {
        let mut registry = AdapterRegistry::new();
        for adapter in adapters {
            registry.register(Arc::clone(*adapter) as _);
        }
        DashboardEngine::new(registry, PollContext::default(), INTERVAL).with_quota_polling(false)
    }

    /// An adapter reporting the open session `s1`, whose polls take `delay`.
    fn slow_adapter(agent_id: &str, delay: Duration) -> Arc<FakeAdapter> {
        let adapter =
            FakeAdapter::new(agent_id).with_sessions(vec![session(agent_id, "s1").build()]);
        *lock(&adapter.poll_delay) = Some(delay);
        Arc::new(adapter)
    }

    /// A running dashboard engine.
    struct Dashboard {
        state: watch::Receiver<DashboardState>,
        shutdown: watch::Sender<bool>,
        task: JoinHandle<()>,
        started: Instant,
    }

    impl Dashboard {
        fn run(engine: DashboardEngine) -> Self {
            let state = engine.state_receiver();
            let (shutdown, shutdown_rx) = watch::channel(false);
            Self {
                state,
                shutdown,
                task: tokio::spawn(engine.run(shutdown_rx)),
                started: Instant::now(),
            }
        }

        /// The state published `ms` after the start.
        async fn at(&self, ms: u64) -> DashboardState {
            sleep_until(self.started + Duration::from_millis(ms)).await;
            self.state.borrow().clone()
        }

        async fn stop(self) {
            self.shutdown.send_replace(true);
            self.task.await.unwrap();
        }
    }

    fn agents(state: &DashboardState) -> Vec<&str> {
        let mut agents: Vec<&str> = state
            .sessions
            .iter()
            .map(|session| session.agent_id.as_str())
            .collect();
        agents.sort_unstable();
        agents
    }

    #[rstest]
    #[case::failure("ag: io failure")]
    #[case::link_failure("ag: link poll failed: links offline")]
    #[case::failure_about_loading("ag: io failure: still loading sessions")]
    #[case::no_agent("still loading sessions")]
    #[case::empty("")]
    fn failures_are_not_loading_messages(#[case] entry: &str) {
        assert!(!is_loading_message(entry));
    }

    #[tokio::test(start_paused = true)]
    async fn an_adapter_never_has_two_session_polls_running() {
        let slow = slow_adapter("slow", Duration::from_millis(2_500));
        let fast = Arc::new(FakeAdapter::new("fast"));
        let dashboard = Dashboard::run(engine_with(&[&slow, &fast]));

        dashboard.at(10_500).await;

        assert_eq!(slow.session_polls.most_running(), 1);
        // Started at 0, 3, 6 and 9 s: the first tick after the previous one ended.
        assert_eq!(slow.session_polls.started(), 4);
        assert_eq!(fast.session_polls.started(), 11);
        dashboard.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_result_is_applied_when_it_arrives() {
        let slow = slow_adapter("slow", Duration::from_millis(2_500));
        let fast =
            Arc::new(FakeAdapter::new("fast").with_sessions(vec![session("fast", "f1").build()]));
        let dashboard = Dashboard::run(engine_with(&[&slow, &fast]));

        for ms in [900, 1_500, 2_400] {
            let loading = dashboard.at(ms).await;
            assert_eq!(agents(&loading), ["fast"], "at {ms} ms");
            assert_eq!(loading.errors, ["slow: still loading sessions"]);
            assert!(is_loading_message(&loading.errors[0]));
        }
        let loaded = dashboard.at(2_600).await;
        assert_eq!(agents(&loaded), ["fast", "slow"]);
        assert_eq!(loaded.errors, Vec::<String>::new());
        dashboard.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn sessions_stay_open_while_their_provider_is_loading() {
        let adapter =
            Arc::new(FakeAdapter::new("ag").with_sessions(vec![session("ag", "s1").build()]));
        let dashboard = Dashboard::run(engine_with(&[&adapter]));
        assert!(dashboard.at(500).await.sessions[0].status.is_open());

        *lock(&adapter.poll_delay) = Some(Duration::from_secs(5));
        adapter.set_sessions(Vec::new());
        let loading = dashboard.at(5_500).await;
        assert!(loading.sessions[0].status.is_open());
        assert_eq!(loading.errors, ["ag: still loading sessions"]);

        let loaded = dashboard.at(6_100).await;
        assert_eq!(loaded.sessions[0].status, SessionStatus::Close);
        dashboard.stop().await;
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
        let dashboard = Dashboard::run(engine_with(&[&adapter]));
        assert_eq!(dashboard.at(500).await.links.len(), 1);

        *lock(&adapter.links_delay) = Some(Duration::from_secs(5));
        adapter.set_links(Vec::new());
        adapter.set_sessions(vec![
            session("ag", "a").status(SessionStatus::Working).build(),
            session("ag", "b").build(),
            session("ag", "new").build(),
        ]);
        let loading = dashboard.at(1_900).await;
        assert_eq!((loading.counts.total, loading.counts.working), (3, 1));
        assert_eq!(loading.links.len(), 1);
        assert_eq!(loading.errors, ["ag: still loading links"]);
        assert!(is_loading_message(&loading.errors[0]));

        assert!(dashboard.at(6_100).await.links.is_empty());
        dashboard.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn slow_links_neither_pile_up_nor_hold_the_sessions_back() {
        let adapter = Arc::new(
            FakeAdapter::new("ag")
                .with_sessions(vec![session("ag", "a").build(), session("ag", "b").build()])
                .with_links(vec![
                    link("ag", "a", "b", LinkDirection::Bidirectional).build(),
                ]),
        );
        *lock(&adapter.links_delay) = Some(Duration::from_millis(2_500));
        let dashboard = Dashboard::run(engine_with(&[&adapter]));

        let loading = dashboard.at(900).await;
        assert_eq!(loading.sessions.len(), 2);
        assert!(loading.links.is_empty());
        assert_eq!(loading.errors, ["ag: still loading links"]);

        adapter.set_sessions(vec![
            session("ag", "a").status(SessionStatus::Working).build(),
            session("ag", "b").build(),
        ]);
        assert_eq!(dashboard.at(1_100).await.counts.working, 1);

        let loaded = dashboard.at(2_600).await;
        assert_eq!(loaded.links.len(), 1);
        assert_eq!(loaded.errors, Vec::<String>::new());

        dashboard.at(10_500).await;
        assert_eq!(adapter.link_polls.most_running(), 1);
        assert_eq!(adapter.session_polls.started(), 11);
        dashboard.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_push_is_published_while_a_poll_is_running() {
        let slow = slow_adapter("slow", Duration::from_secs(5));
        let engine = engine_with(&[&slow]);
        let ingest = engine.ingest_sender();
        let dashboard = Dashboard::run(engine);

        dashboard.at(100).await;
        ingest
            .try_send(PluginNotification::SessionUpsert {
                session: session("pusher", "p1").build(),
            })
            .unwrap();
        assert_eq!(agents(&dashboard.at(110).await), ["pusher"]);
        dashboard.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_panicked_poll_is_reported_and_the_adapter_is_polled_again() {
        let adapter =
            Arc::new(FakeAdapter::new("ag").with_sessions(vec![session("ag", "s1").build()]));
        adapter.poll_panics.store(true, Ordering::SeqCst);
        let dashboard = Dashboard::run(engine_with(&[&adapter]));

        let panicked = dashboard.at(500).await;
        assert!(panicked.sessions.is_empty());
        assert_eq!(panicked.errors.len(), 1);
        assert!(
            panicked.errors[0].starts_with("ag: adapter task panicked"),
            "{:?}",
            panicked.errors
        );

        let recovered = dashboard.at(1_500).await;
        assert_eq!(agents(&recovered), ["ag"]);
        assert_eq!(recovered.errors, Vec::<String>::new());
        dashboard.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_does_not_wait_for_a_running_poll() {
        let adapter = slow_adapter("slow", Duration::from_secs(3_600));
        let dashboard = Dashboard::run(engine_with(&[&adapter]));
        dashboard.at(100).await;

        let asked = Instant::now();
        dashboard.stop().await;
        assert_eq!(asked.elapsed(), Duration::ZERO);
        assert!(adapter.was_shut_down());
    }

    #[tokio::test(start_paused = true)]
    async fn a_single_tick_waits_for_a_slow_first_poll_but_no_longer() {
        let slow = slow_adapter("slow", Duration::from_secs(4));
        let started = Instant::now();
        let state = engine_with(&[&slow]).tick_once().await;

        assert_eq!(agents(&state), ["slow"]);
        assert_eq!(state.errors, Vec::<String>::new());
        assert_eq!(started.elapsed(), Duration::from_secs(4));
    }

    #[tokio::test(start_paused = true)]
    async fn a_single_tick_is_bounded_when_an_adapter_hangs() {
        let hung = Arc::new(FakeAdapter::new("hung"));
        *lock(&hung.poll_gate) = Some(Arc::new(Notify::new()));
        let fast =
            Arc::new(FakeAdapter::new("fast").with_sessions(vec![session("fast", "f1").build()]));
        let mut engine = engine_with(&[&hung, &fast]);
        let started = Instant::now();
        let state = engine.tick_once().await;

        assert_eq!(started.elapsed(), ONE_SHOT_POLL_TIMEOUT);
        assert_eq!(agents(&state), ["fast"]);
        assert_eq!(state.errors, ["hung: still loading sessions"]);
        assert_eq!(engine.providers_without_answer(), ["hung"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_single_tick_returns_the_sessions_when_the_links_hang() {
        let adapter = slow_adapter("ag", Duration::from_secs(4));
        *lock(&adapter.links_delay) = Some(Duration::from_secs(3_600));
        let mut engine = engine_with(&[&adapter]);
        let started = Instant::now();
        let state = engine.tick_once().await;

        assert_eq!(started.elapsed(), ONE_SHOT_POLL_TIMEOUT);
        assert_eq!(agents(&state), ["ag"]);
        assert_eq!(state.errors, ["ag: still loading links"]);
        assert!(engine.providers_without_answer().is_empty());
    }

    #[tokio::test]
    async fn a_failed_poll_is_an_answer_missing_until_the_next_poll_succeeds() {
        let adapter = Arc::new(FakeAdapter::new("ag"));
        let mut engine = engine_with(&[&adapter]);
        *lock(&adapter.links_error) = Some("links offline".into());
        engine.tick_once().await;
        assert!(engine.providers_without_answer().is_empty());

        *lock(&adapter.poll_error) = Some("io failure".into());
        assert_eq!(engine.tick_once().await.errors, ["ag: io failure"]);
        assert_eq!(engine.providers_without_answer(), ["ag"]);

        *lock(&adapter.poll_error) = None;
        *lock(&adapter.links_error) = None;
        assert_eq!(engine.tick_once().await.errors, Vec::<String>::new());
        assert!(engine.providers_without_answer().is_empty());
    }
}
