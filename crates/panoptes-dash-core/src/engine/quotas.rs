//! Remaining account quotas: the checks that read them from the providers, and the figures to
//! show, which are those of each provider's last successful check.

use super::display;
use crate::adapter::AdapterRegistry;
use crate::error::error_chain;
use panoptes_dash_protocol::{ProviderQuota, QuotaWindow};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};

/// How often remaining provider quotas are refreshed in the background.
const QUOTA_POLL_INTERVAL: Duration = Duration::from_secs(30);

/// How long one adapter's quota check may take before it is skipped for this cycle.
const QUOTA_POLL_TIMEOUT: Duration = Duration::from_secs(12);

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

/// Checks every adapter once, concurrently, and returns the checks that succeeded. Failures and
/// timeouts are logged at debug level, so missing tools never surface as dashboard errors.
pub(super) async fn check_all(registry: &AdapterRegistry) -> Vec<QuotaCheck> {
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

    let mut checks = Vec::new();
    for (provider, (agent_id, task)) in tasks.into_iter().enumerate() {
        match task.await {
            Ok(Ok(Ok(quotas))) => checks.push(QuotaCheck {
                provider,
                quotas: display::clean_quotas(quotas),
            }),
            Ok(Ok(Err(err))) => {
                tracing::debug!(agent_id, error = %error_chain(&err), "quota check failed");
            }
            Ok(Err(_elapsed)) => tracing::debug!(agent_id, "quota check timed out"),
            Err(err) => tracing::debug!(agent_id, error = %err, "quota check panicked"),
        }
    }
    checks
}

/// Periodically refreshes provider quotas in the background without slowing session polls.
pub(super) fn spawn_poller(
    registry: AdapterRegistry,
    mut shutdown_rx: watch::Receiver<bool>,
    checks_tx: mpsc::Sender<Vec<QuotaCheck>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(QUOTA_POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if checks_tx.send(check_all(&registry).await).await.is_err() {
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
    use crate::adapter::PollContext;
    use crate::engine::DashboardEngine;
    use crate::test_support::{FakeAdapter, lock};
    use panoptes_dash_protocol::DashboardState;
    use rstest::rstest;
    use tokio::task::JoinHandle;
    use tokio::time::{Instant, sleep_until};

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
    async fn a_check_that_times_out_keeps_the_last_quotas() {
        let slow = adapter("slow");
        let dashboard = Dashboard::run(engine_with(&[&slow]));
        assert_eq!(dashboard.shown_at(1_000).await, ["slow"]);

        *lock(&slow.quota_delay) = Some(Duration::from_secs(600));
        assert_eq!(dashboard.shown_at(50_000).await, ["slow"]);
        dashboard.stop().await;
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
