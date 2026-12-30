//! Remaining account quotas: the checks that read them from the providers, and the figures to
//! show, which are those of each provider's last successful check.

use super::display;
use crate::adapter::{AdapterRegistry, AgentAdapter};
use crate::error::error_chain;
use panoptes_dash_protocol::{ProviderQuota, QuotaWindow};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, timeout_at};

/// How often the quotas of each provider are refreshed in the background, as long as its checks
/// succeed (see [`retry_delay`]).
const QUOTA_POLL_INTERVAL: Duration = Duration::from_secs(30);

/// The longest pause after a failed check. Well below [`QUOTA_MAX_AGE`], so that figures are not
/// dropped just because the provider is rarely checked.
const QUOTA_RETRY_MAX: Duration = Duration::from_secs(5 * 60);

/// How long [`check_all`] waits for the providers.
const SINGLE_REFRESH_TIMEOUT: Duration = Duration::from_secs(12);

/// How many finished checks may wait for the engine; when full, the providers' tasks wait.
pub(super) const CHECKS_CAPACITY: usize = 8;

/// The age from which quotas should be shown as old: two checks in a row brought nothing new,
/// counting the time a slow one may take.
pub const QUOTA_STALE_AFTER: Duration = Duration::from_secs(75);

/// The age from which quotas are no longer shown. A session window lasts five hours, so its
/// figure can be far off by then.
const QUOTA_MAX_AGE: Duration = Duration::from_secs(15 * 60);

/// What a successful check of one provider found. Failed checks are only logged.
#[derive(Debug)]
pub(super) struct QuotaCheck {
    /// Index of the provider's adapter in the registry.
    provider: usize,
    /// Empty when the provider has no quotas to show, e.g. because the user logged out.
    quotas: Vec<ProviderQuota>,
}

/// The quotas of every provider as of its last successful check, in registration order.
#[derive(Debug)]
pub(super) struct QuotaBoard {
    providers: Vec<Vec<ProviderQuota>>,
}

impl QuotaBoard {
    /// An empty board for `providers` adapters.
    pub(super) fn new(providers: usize) -> Self {
        Self {
            providers: vec![Vec::new(); providers],
        }
    }

    /// Replaces the quotas of the checked provider by those read at `now`.
    pub(super) fn record(&mut self, check: QuotaCheck, now: u64) {
        let QuotaCheck {
            provider,
            mut quotas,
        } = check;
        for quota in &mut quotas {
            quota.updated_at_ms = Some(now);
        }
        self.providers[provider] = quotas;
    }

    /// The quotas to show at `now`: without those older than [`QUOTA_MAX_AGE`], and without
    /// the windows that were reset since they were read.
    pub(super) fn current(&self, now: u64) -> Vec<ProviderQuota> {
        self.providers
            .iter()
            .flatten()
            .filter_map(|quota| usable_at(quota, now))
            .collect()
    }
}

fn usable_at(quota: &ProviderQuota, now: u64) -> Option<ProviderQuota> {
    let age = now.saturating_sub(quota.updated_at_ms.unwrap_or(now));
    if Duration::from_millis(age) >= QUOTA_MAX_AGE {
        return None;
    }
    let was_reset = |window: &mut QuotaWindow| window.resets_at_ms.is_some_and(|at| at <= now);
    let mut quota = quota.clone();
    let session_reset = quota.session.take_if(was_reset).is_some();
    let weekly_reset = quota.weekly.take_if(was_reset).is_some();
    let nothing_left = quota.session.is_none() && quota.weekly.is_none();
    (!nothing_left || !(session_reset || weekly_reset)).then_some(quota)
}

/// Checks the provider of `adapter`. A failure or a panic is logged at debug level and gives
/// `None`, so missing tools never surface as dashboard errors.
async fn check(provider: usize, adapter: &Arc<dyn AgentAdapter>) -> Option<QuotaCheck> {
    let agent_id = adapter.manifest().agent_id;
    let adapter = Arc::clone(adapter);
    // A task of its own confines a panic. Dropping the set aborts the task.
    let mut task = JoinSet::new();
    task.spawn(async move { adapter.poll_quota().await });
    match task.join_next().await? {
        Ok(Ok(quotas)) => Some(QuotaCheck {
            provider,
            quotas: display::clean_quotas(quotas),
        }),
        Ok(Err(err)) => {
            tracing::debug!(agent_id, error = %error_chain(&err), "quota check failed");
            None
        }
        Err(err) => {
            tracing::debug!(agent_id, error = %err, "quota check panicked");
            None
        }
    }
}

/// Checks every provider once, concurrently, and returns the checks that succeeded within
/// [`SINGLE_REFRESH_TIMEOUT`].
pub(super) async fn check_all(registry: &AdapterRegistry) -> Vec<QuotaCheck> {
    let deadline = Instant::now() + SINGLE_REFRESH_TIMEOUT;
    let mut tasks = JoinSet::new();
    for (provider, adapter) in registry.adapters().iter().cloned().enumerate() {
        tasks.spawn(async move { check(provider, &adapter).await });
    }
    let mut checks = Vec::new();
    while let Ok(Some(finished)) = timeout_at(deadline, tasks.join_next()).await {
        checks.extend(finished.ok().flatten());
    }
    checks
}

/// The pause after `failures` failed checks in a row (at least one): [`QUOTA_POLL_INTERVAL`] at
/// first, so that a passing failure does not make the figures old, then twice as long each time,
/// up to [`QUOTA_RETRY_MAX`]. A service that is down or refuses the request is left alone.
fn retry_delay(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1);
    QUOTA_POLL_INTERVAL
        .saturating_mul(2_u32.saturating_pow(doublings))
        .min(QUOTA_RETRY_MAX)
}

/// Checks every provider now and then every [`QUOTA_POLL_INTERVAL`], or less often while its
/// checks fail (see [`retry_delay`]), sending each successful check to `checks_tx` as soon as it
/// is done. Dropping the returned set stops the checks.
///
/// Every provider is checked in a task of its own, one check after the other: a slow one delays
/// only its own figures, and never has two checks running. There is no timeout, because it
/// could not stop a check on the blocking pool; the commands that providers run have theirs.
pub(super) fn spawn_pollers(
    registry: &AdapterRegistry,
    checks_tx: &mpsc::Sender<QuotaCheck>,
) -> JoinSet<()> {
    let mut pollers = JoinSet::new();
    for (provider, adapter) in registry.adapters().iter().cloned().enumerate() {
        let checks_tx = checks_tx.clone();
        pollers.spawn(async move {
            let mut ticker = tokio::time::interval(QUOTA_POLL_INTERVAL);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut failures = 0_u32;
            loop {
                ticker.tick().await;
                let Some(checked) = check(provider, &adapter).await else {
                    failures = failures.saturating_add(1);
                    ticker.reset_after(retry_delay(failures));
                    continue;
                };
                failures = 0;
                if checks_tx.send(checked).await.is_err() {
                    break;
                }
            }
        });
    }
    pollers
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::PollContext;
    use crate::engine::DashboardEngine;
    use crate::test_support::{FakeAdapter, lock};
    use panoptes_dash_protocol::DashboardState;
    use rstest::rstest;
    use std::sync::atomic::Ordering;
    use tokio::sync::watch;
    use tokio::task::JoinHandle;
    use tokio::time::sleep_until;

    fn quota(agent_id: &str, remaining_percent: f64) -> ProviderQuota {
        ProviderQuota {
            agent_id: agent_id.into(),
            label: agent_id.into(),
            session: Some(QuotaWindow {
                remaining_percent,
                resets_at_ms: None,
            }),
            weekly: None,
            updated_at_ms: None,
        }
    }

    fn adapter(agent_id: &str) -> Arc<FakeAdapter> {
        Arc::new(FakeAdapter::new(agent_id).with_quotas(vec![quota(agent_id, 50.0)]))
    }

    fn engine_with(adapters: &[&Arc<FakeAdapter>]) -> DashboardEngine {
        let mut registry = AdapterRegistry::new();
        for adapter in adapters {
            registry.register(Arc::clone(*adapter) as _);
        }
        DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(1))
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

        /// The providers whose quotas are published `ms` after the start, in order.
        async fn shown_at(&self, ms: u64) -> Vec<String> {
            sleep_until(self.started + Duration::from_millis(ms)).await;
            let state = self.state.borrow();
            state.quotas.iter().map(|q| q.agent_id.clone()).collect()
        }

        async fn stop(self) {
            self.shutdown.send_replace(true);
            self.task.await.unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_check_keeps_the_last_quotas() {
        let (flaky, steady) = (adapter("flaky"), adapter("steady"));
        let dashboard = Dashboard::run(engine_with(&[&flaky, &steady]));
        assert_eq!(dashboard.shown_at(1_000).await, ["flaky", "steady"]);

        *lock(&flaky.quota_error) = Some("network is down".into());
        steady.set_quotas(vec![quota("steady", 40.0)]);
        assert_eq!(dashboard.shown_at(31_000).await, ["flaky", "steady"]);
        let state = dashboard.state.borrow().clone();
        assert_eq!(state.quotas[1].session, quota("steady", 40.0).session);
        assert_eq!(state.errors, Vec::<String>::new());
        dashboard.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_provider_does_not_hold_the_others_back() {
        let (slow, fast) = (adapter("slow"), adapter("fast"));
        *lock(&slow.quota_delay) = Some(Duration::from_secs(11));
        let dashboard = Dashboard::run(engine_with(&[&slow, &fast]));

        assert_eq!(dashboard.shown_at(100).await, ["fast"]);
        // In registration order, whichever answered first.
        assert_eq!(dashboard.shown_at(11_100).await, ["slow", "fast"]);
        assert_eq!(dashboard.shown_at(31_000).await, ["slow", "fast"]);
        dashboard.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_provider_never_has_two_checks_running() {
        let (slow, fast) = (adapter("slow"), adapter("fast"));
        *lock(&slow.quota_delay) = Some(Duration::from_secs(70));
        let dashboard = Dashboard::run(engine_with(&[&slow, &fast]));

        assert_eq!(dashboard.shown_at(69_000).await, ["fast"]);
        assert_eq!(slow.quota_polls.started(), 1);
        // The answer is used, however late it comes.
        assert_eq!(dashboard.shown_at(71_000).await, ["slow", "fast"]);

        dashboard.shown_at(100_000).await;
        assert_eq!(slow.quota_polls.started(), 2);
        assert_eq!(slow.quota_polls.most_running(), 1);
        assert_eq!(fast.quota_polls.started(), 4);
        dashboard.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_panicked_check_keeps_the_last_quotas_and_the_next_one_still_runs() {
        let flaky = adapter("flaky");
        let dashboard = Dashboard::run(engine_with(&[&flaky]));
        assert_eq!(dashboard.shown_at(1_000).await, ["flaky"]);

        flaky.quota_panics.store(true, Ordering::SeqCst);
        assert_eq!(dashboard.shown_at(31_000).await, ["flaky"]);
        assert!(!flaky.quota_panics.load(Ordering::SeqCst));

        flaky.set_quotas(Vec::new());
        assert!(dashboard.shown_at(61_000).await.is_empty());
        dashboard.stop().await;
    }

    /// The checks of `adapter` started `seconds` after the start of `dashboard`.
    async fn checks_at(dashboard: &Dashboard, adapter: &FakeAdapter, seconds: u64) -> usize {
        dashboard.shown_at(seconds * 1_000).await;
        adapter.quota_polls.started()
    }

    #[tokio::test(start_paused = true)]
    async fn a_failing_provider_is_checked_less_and_less_often_and_the_others_are_not() {
        let (failing, steady) = (adapter("failing"), adapter("steady"));
        *lock(&failing.quota_error) = Some("network is down".into());
        let dashboard = Dashboard::run(engine_with(&[&failing, &steady]));

        // 30 s after the first failure, then 1, 2 and 4 min after the next ones, then every 5.
        for (checks, second) in [0, 30, 90, 210, 450, 750, 1_050].into_iter().enumerate() {
            if second > 0 {
                assert_eq!(checks_at(&dashboard, &failing, second - 1).await, checks);
            }
            assert_eq!(
                checks_at(&dashboard, &failing, second + 1).await,
                checks + 1
            );
        }
        assert_eq!(steady.quota_polls.started(), 1 + 1_050 / 30);
        dashboard.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_successful_check_ends_the_back_off() {
        let flaky = adapter("flaky");
        *lock(&flaky.quota_error) = Some("network is down".into());
        let dashboard = Dashboard::run(engine_with(&[&flaky]));
        assert_eq!(checks_at(&dashboard, &flaky, 91).await, 3);

        *lock(&flaky.quota_error) = None;
        assert_eq!(dashboard.shown_at(209_000).await, Vec::<String>::new());
        assert_eq!(dashboard.shown_at(211_000).await, ["flaky"]);
        assert_eq!(checks_at(&dashboard, &flaky, 271).await, 6);

        // The next failures count from the start again.
        *lock(&flaky.quota_error) = Some("network is down".into());
        assert_eq!(checks_at(&dashboard, &flaky, 301).await, 7);
        assert_eq!(checks_at(&dashboard, &flaky, 331).await, 8);
        assert_eq!(checks_at(&dashboard, &flaky, 389).await, 8);
        assert_eq!(checks_at(&dashboard, &flaky, 391).await, 9);
        dashboard.stop().await;
    }

    /// Two failures in a row are what makes figures count as old, and dropping them is for a
    /// provider that has not answered for a long time, not for one that is rarely asked.
    #[test]
    fn the_back_off_leaves_the_age_rules_alone() {
        assert_eq!(retry_delay(1), QUOTA_POLL_INTERVAL);
        assert!(QUOTA_POLL_INTERVAL + retry_delay(1) < QUOTA_STALE_AFTER);
        assert!(2 * QUOTA_RETRY_MAX < QUOTA_MAX_AGE);
        assert_eq!(retry_delay(u32::MAX), QUOTA_RETRY_MAX);
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_does_not_wait_for_a_running_check() {
        let slow = adapter("slow");
        *lock(&slow.quota_delay) = Some(Duration::from_secs(3_600));
        let dashboard = Dashboard::run(engine_with(&[&slow]));
        dashboard.shown_at(1_500).await;

        let asked = Instant::now();
        dashboard.stop().await;
        assert_eq!(asked.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_that_hangs_keeps_the_last_quotas() {
        let slow = adapter("slow");
        let dashboard = Dashboard::run(engine_with(&[&slow]));
        assert_eq!(dashboard.shown_at(1_000).await, ["slow"]);

        *lock(&slow.quota_delay) = Some(Duration::from_secs(3_600));
        assert_eq!(dashboard.shown_at(100_000).await, ["slow"]);
        assert_eq!(slow.quota_polls.started(), 2);
        dashboard.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_single_refresh_gives_up_on_a_provider_that_hangs() {
        let (slow, fast) = (adapter("slow"), adapter("fast"));
        *lock(&slow.quota_delay) = Some(Duration::from_secs(3_600));
        let started = Instant::now();

        let state = engine_with(&[&slow, &fast]).refresh_quotas_once().await;

        assert_eq!(started.elapsed(), SINGLE_REFRESH_TIMEOUT);
        assert_eq!(state.quotas.len(), 1);
        assert_eq!(state.quotas[0].agent_id, "fast");
    }

    #[tokio::test(start_paused = true)]
    async fn an_empty_answer_clears_the_quotas() {
        let (leaving, staying) = (adapter("leaving"), adapter("staying"));
        let dashboard = Dashboard::run(engine_with(&[&leaving, &staying]));
        assert_eq!(dashboard.shown_at(1_000).await, ["leaving", "staying"]);

        leaving.set_quotas(Vec::new());
        assert_eq!(dashboard.shown_at(31_000).await, ["staying"]);

        staying.set_quotas(Vec::new());
        assert!(dashboard.shown_at(61_000).await.is_empty());
        assert_eq!(dashboard.state.borrow().quotas_updated_at_ms, None);
        dashboard.stop().await;
    }

    #[rstest]
    #[case::enabled(true, 3)]
    #[case::disabled(false, 0)]
    #[tokio::test(start_paused = true)]
    async fn quotas_are_checked_at_start_and_every_interval_unless_disabled(
        #[case] enabled: bool,
        #[case] expected_checks: usize,
    ) {
        let adapter = adapter("ag");
        let engine = engine_with(&[&adapter]).with_quota_polling(enabled);
        let dashboard = Dashboard::run(engine);

        let shown = dashboard.shown_at(65_000).await;

        assert_eq!(adapter.quota_polls.started(), expected_checks);
        assert_eq!(!shown.is_empty(), enabled);
        dashboard.stop().await;
        assert!(adapter.was_shut_down());
    }

    #[tokio::test]
    async fn a_single_refresh_collects_quotas_and_leaves_failing_providers_out() {
        let (ok, failing) = (adapter("ok"), adapter("missing"));
        *lock(&failing.quota_error) = Some("tool not installed".into());

        let state = engine_with(&[&failing, &ok]).refresh_quotas_once().await;

        assert!(state.errors.is_empty());
        assert_eq!(state.quotas.len(), 1);
        assert_eq!(state.quotas[0].session, quota("ok", 50.0).session);
        assert!(state.quotas[0].updated_at_ms.is_some());
        assert_eq!(state.quotas_updated_at_ms, state.quotas[0].updated_at_ms);
    }

    const NOW: u64 = 1_800_000_000_000;

    fn millis(duration: Duration) -> u64 {
        u64::try_from(duration.as_millis()).unwrap()
    }

    fn board_with(quotas: Vec<ProviderQuota>) -> QuotaBoard {
        let mut board = QuotaBoard::new(1);
        let check = QuotaCheck {
            provider: 0,
            quotas,
        };
        board.record(check, NOW);
        board
    }

    #[test]
    fn quotas_carry_the_time_they_were_read_until_they_are_too_old() {
        let board = board_with(vec![quota("ag", 50.0)]);
        let last = NOW + millis(QUOTA_MAX_AGE) - 1;
        assert_eq!(board.current(last)[0].updated_at_ms, Some(NOW));
        assert_eq!(board.current(last + 1), Vec::new());
        // The clock was set back.
        assert_eq!(board.current(NOW - 5_000).len(), 1);
    }

    #[rstest]
    #[case::before_both(1_999, Some((true, true)))]
    #[case::after_the_session_reset(2_000, Some((false, true)))]
    #[case::after_both(3_000, None)]
    fn a_window_that_was_reset_is_left_out(
        #[case] after: u64,
        #[case] expected: Option<(bool, bool)>,
    ) {
        let window = |resets_after: u64| {
            Some(QuotaWindow {
                remaining_percent: 5.0,
                resets_at_ms: Some(NOW + resets_after),
            })
        };
        let mut both = quota("ag", 5.0);
        both.session = window(2_000);
        both.weekly = window(3_000);

        let shown = board_with(vec![both]).current(NOW + after);

        let windows = shown
            .first()
            .map(|quota| (quota.session.is_some(), quota.weekly.is_some()));
        assert_eq!(windows, expected);
    }
}
