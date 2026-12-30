//! Keeps a plugin running: notices when its process stops, reaps it, and starts another one.
//!
//! One task per plugin, [`Supervisor::run`], owns the process from its handshake until it is
//! reaped. The adapter reaches whichever process is running through the [`Connection`] they
//! share, and gets a [`PluginStopped`] error while there is none.
//!
//! - **Nothing is replayed.** A call belongs to the process it was sent to, and fails when that
//!   one stops. Calls made while no process is running fail at once, without being queued.
//! - **A new process is let in like the first one**, by a handshake and behind a push gate of its
//!   own, and stands in for the first one only: it must report the same `agent_id`, and gets no
//!   capability that the first one did not declare (see [`narrowed`]).
//! - **Attempts are limited** by a [`RestartPolicy`].
//! - **The sessions of a stopped plugin are closed**, by telling the engine that the plugin has
//!   none any more. The engine applies that in order with what the plugin pushes, so it affects
//!   what the old process pushed, and nothing that a new one does.

use super::process::{PluginCommand, PluginProcess};
use super::rpc::RpcClient;
use super::{PluginHostError, PluginStopped, Timeouts};
use crate::error::error_chain;
use panoptes_dash_protocol::{PluginNotification, ProviderManifest};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep};
use tracing::{info, warn};

/// What the host does about a plugin that stops on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnExit {
    /// Start it again after a while, and give up when it keeps stopping.
    Restart,
    /// Leave it stopped, for a caller that needs one answer and then ends.
    StayStopped,
}

/// How often, and how soon, a plugin that stopped is started again.
#[derive(Debug, Clone, Copy)]
pub(super) struct RestartPolicy {
    /// How many restarts in a row may fail to keep the plugin running.
    pub(super) limit: u32,
    /// The delay before the first restart. It doubles with each further one.
    pub(super) first_delay: Duration,
    /// A plugin that ran for this long has all its restarts again.
    pub(super) healthy_after: Duration,
}

impl From<OnExit> for RestartPolicy {
    fn from(on_exit: OnExit) -> Self {
        Self {
            limit: match on_exit {
                OnExit::Restart => 5,
                OnExit::StayStopped => 0,
            },
            first_delay: Duration::from_secs(1),
            healthy_after: Duration::from_secs(60),
        }
    }
}

impl RestartPolicy {
    /// How long to wait before restart number `attempt`, counted from 1.
    fn delay_before(&self, attempt: u32) -> Duration {
        let doublings = attempt.saturating_sub(1);
        self.first_delay
            .saturating_mul(2u32.saturating_pow(doublings))
    }
}

/// The way to the running process of a plugin, shared by its adapter and its [`Supervisor`].
pub(super) struct Connection {
    state: Mutex<State>,
    events: mpsc::Sender<PluginNotification>,
}

struct State {
    /// What the plugin may be asked to do. Its `agent_id` never changes.
    manifest: ProviderManifest,
    rpc: Result<Arc<RpcClient>, PluginStopped>,
}

impl Connection {
    fn lock(&self) -> MutexGuard<'_, State> {
        // The state is only ever replaced field by field, so it is usable after a panic.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn manifest(&self) -> ProviderManifest {
        self.lock().manifest.clone()
    }

    /// The client of the running process.
    pub(super) fn rpc(&self) -> Result<Arc<RpcClient>, PluginStopped> {
        self.lock().rpc.clone()
    }

    /// Fails while no process is running, and then has the plugin's sessions closed once more.
    ///
    /// For polls. The answer to an earlier one, given right before the plugin stopped, may be
    /// applied after the sessions were closed, and open them again.
    pub(super) fn ensure_running(&self) -> Result<(), PluginStopped> {
        let state = self.lock();
        let Err(stopped) = &state.rpc else {
            return Ok(());
        };
        // Sent under the lock, so never after something that a new process pushed. If there is
        // no room, the next poll tries again.
        let _ = self.events.try_send(no_sessions(&state.manifest));
        Err(stopped.clone())
    }

    /// Makes calls fail with `why` from now on, and has the plugin's sessions closed.
    async fn set_stopped(&self, why: PluginStopped) {
        let no_sessions = {
            let mut state = self.lock();
            state.rpc = Err(why);
            no_sessions(&state.manifest)
        };
        // Fails only when the engine is gone.
        let _ = self.events.send(no_sessions).await;
    }

    /// Lets calls and pushes through to and from a new process.
    fn set_running(&self, rpc: Arc<RpcClient>, manifest: ProviderManifest) {
        let mut state = self.lock();
        rpc.accept_pushes(manifest.agent_id.clone());
        state.rpc = Ok(rpc);
        state.manifest = manifest;
    }
}

/// The notification that closes every session of the plugin with `manifest`.
fn no_sessions(manifest: &ProviderManifest) -> PluginNotification {
    PluginNotification::SessionsSnapshot {
        agent_id: manifest.agent_id.clone(),
        sessions: Vec::new(),
    }
}

/// `accepted`, the manifest that the plugin was registered with, without the capabilities that
/// its new process, which reported `now`, does not declare.
///
/// The user, the other plugins and the engine know the plugin by the first manifest, so a
/// restart changes nothing else about it, and never adds a capability.
fn narrowed(accepted: &ProviderManifest, now: &ProviderManifest) -> ProviderManifest {
    // Without `..`, so that a new capability cannot be forgotten here.
    let ProviderManifest {
        agent_id,
        display_name,
        protocol_version,
        supports_poll,
        supports_push,
        supports_send_message,
        supports_start_session,
        supports_resume_session,
        supports_restart_session,
        supports_model_selection,
        supports_set_title,
    } = accepted.clone();
    ProviderManifest {
        agent_id,
        display_name,
        protocol_version,
        supports_poll: supports_poll && now.supports_poll,
        supports_push: supports_push && now.supports_push,
        supports_send_message: supports_send_message && now.supports_send_message,
        supports_start_session: supports_start_session && now.supports_start_session,
        supports_resume_session: supports_resume_session && now.supports_resume_session,
        supports_restart_session: supports_restart_session && now.supports_restart_session,
        supports_model_selection: supports_model_selection && now.supports_model_selection,
        supports_set_title: supports_set_title && now.supports_set_title,
    }
}

/// Owns a plugin's process, and replaces it when it stops.
pub(super) struct Supervisor {
    command: PluginCommand,
    label: String,
    timeouts: Timeouts,
    /// The manifest that the plugin was registered with.
    accepted: ProviderManifest,
    connection: Arc<Connection>,
    /// `None` while there is no process.
    process: Option<PluginProcess>,
}

impl Supervisor {
    /// Takes over `process`, which was started with `command` and reported `accepted`, and lets
    /// its notifications through to `events`.
    pub(super) fn new(
        command: PluginCommand,
        process: PluginProcess,
        accepted: ProviderManifest,
        events: mpsc::Sender<PluginNotification>,
        timeouts: Timeouts,
    ) -> Self {
        let rpc = Arc::clone(process.rpc());
        rpc.accept_pushes(accepted.agent_id.clone());
        let state = State {
            manifest: accepted.clone(),
            rpc: Ok(rpc),
        };
        Self {
            label: command.to_string(),
            command,
            timeouts,
            accepted,
            connection: Arc::new(Connection {
                state: Mutex::new(state),
                events,
            }),
            process: Some(process),
        }
    }

    pub(super) fn connection(&self) -> Arc<Connection> {
        Arc::clone(&self.connection)
    }

    /// Looks after the plugin until it is given up on, or `stop` turns `true` or closes. Then
    /// no process is left: the plugin is shut down, or killed if nobody asked for that.
    pub(super) async fn run(mut self, policy: RestartPolicy, mut stop: watch::Receiver<bool>) {
        let asked = tokio::select! {
            // A plugin that exits because it was asked to must not be restarted.
            biased;
            asked = async { stop.wait_for(|stop| *stop).await.is_ok() } => asked,
            () = keep_running(&mut self, policy) => false,
        };
        let Some(process) = &mut self.process else {
            return;
        };
        if asked {
            process.shut_down(self.timeouts.shutdown).await;
        } else {
            process.kill().await;
        }
    }
}

impl Restartable for Supervisor {
    async fn stopped(&mut self) -> String {
        let Some(process) = &mut self.process else {
            return "it is not running".to_string();
        };
        let reason = process.stopped(self.timeouts.shutdown).await;
        self.process = None;
        reason
    }

    async fn restart(&mut self) -> Result<(), PluginHostError> {
        let events = self.connection.events.clone();
        // Kept in `self` from the start, so that it is reaped even if a shutdown comes now.
        let process = self
            .process
            .insert(PluginProcess::spawn(&self.command, events)?);
        let same_agent = |manifest: &ProviderManifest| {
            if manifest.agent_id == self.accepted.agent_id {
                return Ok(());
            }
            Err(PluginHostError::AgentIdChanged {
                plugin: self.label.clone(),
                expected: self.accepted.agent_id.clone(),
                agent_id: manifest.agent_id.clone(),
            })
        };
        let now = match process.handshake(&self.timeouts, same_agent).await {
            Ok(manifest) => manifest,
            Err(err) => {
                self.process = None;
                return Err(err);
            }
        };
        let manifest = narrowed(&self.accepted, &now);
        if narrowed(&now, &self.accepted) != now {
            warn!(
                plugin = %self.label,
                "the restarted plugin declares new capabilities: they stay off until panoptes is restarted"
            );
        }
        self.connection
            .set_running(Arc::clone(process.rpc()), manifest);
        info!(plugin = %self.label, "plugin restarted");
        Ok(())
    }

    async fn report(&mut self, stopped: PluginStopped) {
        warn!(plugin = %self.label, "{stopped}");
        self.connection.set_stopped(stopped).await;
    }
}

/// What [`keep_running`] does with a plugin. Tests stand in for it, to run in paused time.
trait Restartable {
    /// Waits until the running process has stopped, reaps it, and says why it stopped.
    async fn stopped(&mut self) -> String;

    /// Starts a new process, ready to be called when this returns. None is left when it fails.
    async fn restart(&mut self) -> Result<(), PluginHostError>;

    /// Makes known that no process is running.
    async fn report(&mut self, stopped: PluginStopped);
}

/// Restarts `plugin`, which is running, each time it stops. Returns when it is given up on.
async fn keep_running(plugin: &mut impl Restartable, policy: RestartPolicy) {
    let limit = policy.limit;
    let mut restarts = 0;
    loop {
        let running_since = Instant::now();
        let mut reason = plugin.stopped().await;
        if running_since.elapsed() >= policy.healthy_after {
            restarts = 0;
        }
        loop {
            if restarts == limit {
                let given_up = match restarts {
                    0 => PluginStopped::NotRestarted { reason },
                    _ => PluginStopped::GivenUp { restarts, reason },
                };
                return plugin.report(given_up).await;
            }
            restarts += 1;
            let restarting = PluginStopped::Restarting {
                attempt: restarts,
                limit,
                reason,
            };
            plugin.report(restarting).await;
            sleep(policy.delay_before(restarts)).await;
            match plugin.restart().await {
                Ok(()) => break,
                // It would be refused again.
                Err(err @ PluginHostError::AgentIdChanged { .. }) => {
                    let reason = error_chain(&err);
                    let refused = PluginStopped::NotRestarted { reason };
                    return plugin.report(refused).await;
                }
                Err(err) => reason = error_chain(&err),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    const POLICY: RestartPolicy = RestartPolicy {
        limit: 5,
        first_delay: Duration::from_secs(1),
        healthy_after: Duration::from_secs(60),
    };

    /// One start of a [`FakePlugin`].
    enum Start {
        /// It runs for this many seconds, then stops.
        RunsFor(u64),
        /// It fails.
        Fails,
        /// It is refused, because it is another agent now.
        IsAnotherAgent,
    }
    use Start::{Fails, IsAnotherAgent, RunsFor};

    /// A plugin without a process, following a script. After the script it runs for good.
    struct FakePlugin {
        created: Instant,
        running_for: Option<Duration>,
        next: VecDeque<Start>,
        /// When it was started again, in seconds since the first start.
        restarted_at: Vec<u64>,
        reports: Vec<PluginStopped>,
    }

    impl FakePlugin {
        /// A plugin that stops after `first_run` seconds.
        fn running_for(first_run: u64, next: impl IntoIterator<Item = Start>) -> Self {
            Self {
                created: Instant::now(),
                running_for: Some(Duration::from_secs(first_run)),
                next: next.into_iter().collect(),
                restarted_at: Vec::new(),
                reports: Vec::new(),
            }
        }

        fn last_report(&self) -> String {
            self.reports.last().unwrap().to_string()
        }
    }

    impl Restartable for FakePlugin {
        async fn stopped(&mut self) -> String {
            match self.running_for {
                Some(duration) => sleep(duration).await,
                None => std::future::pending().await,
            }
            "exit status: 1".into()
        }

        async fn restart(&mut self) -> Result<(), PluginHostError> {
            self.restarted_at.push(self.created.elapsed().as_secs());
            let plugin = String::from("p");
            match self.next.pop_front() {
                None => self.running_for = None,
                Some(RunsFor(secs)) => self.running_for = Some(Duration::from_secs(secs)),
                Some(Fails) => return Err(PluginHostError::InvalidAgentId { plugin }),
                Some(IsAnotherAgent) => {
                    return Err(PluginHostError::AgentIdChanged {
                        plugin,
                        expected: "a".into(),
                        agent_id: "b".into(),
                    });
                }
            }
            Ok(())
        }

        async fn report(&mut self, stopped: PluginStopped) {
            self.reports.push(stopped);
        }
    }

    /// Runs `plugin` for up to a day. Returns whether it was given up on.
    async fn given_up(plugin: &mut FakePlugin, policy: RestartPolicy) -> bool {
        let day = Duration::from_secs(24 * 60 * 60);
        tokio::time::timeout(day, keep_running(plugin, policy))
            .await
            .is_ok()
    }

    #[tokio::test(start_paused = true)]
    async fn restarts_wait_twice_as_long_each_time_and_end_at_the_limit() {
        // Whether a start fails or the plugin stops right after it makes no difference.
        let mut plugin = FakePlugin::running_for(
            0,
            [RunsFor(0), Fails, RunsFor(0), Fails, RunsFor(0), RunsFor(9)],
        );
        assert!(given_up(&mut plugin, POLICY).await);
        assert_eq!(plugin.restarted_at, [1, 3, 7, 15, 31]);
        assert_eq!(
            plugin.last_report(),
            "plugin stopped, not restarted after 5 attempts: exit status: 1"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_is_announced_with_its_number_and_the_last_failure() {
        let mut plugin = FakePlugin::running_for(0, [Fails]);
        assert!(!given_up(&mut plugin, POLICY).await);
        let reports: Vec<_> = plugin.reports.iter().map(ToString::to_string).collect();
        assert_eq!(
            reports,
            [
                "plugin stopped, restarting it (attempt 1 of 5): exit status: 1",
                "plugin stopped, restarting it (attempt 2 of 5): \
                 plugin `p` declares an agent id that is too long, or has control or \
                 invisible characters",
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_plugin_that_ran_well_for_a_while_has_all_its_restarts_again() {
        let mut plugin =
            FakePlugin::running_for(0, [RunsFor(0), RunsFor(0), RunsFor(60), RunsFor(59)]);
        assert!(!given_up(&mut plugin, POLICY).await);
        // After 60 s, the delay is back to 1 s; after 59 s, it goes on growing.
        assert_eq!(plugin.restarted_at, [1, 3, 7, 7 + 60 + 1, 68 + 59 + 2]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_plugin_that_became_another_agent_is_not_tried_again() {
        let mut plugin = FakePlugin::running_for(0, [IsAnotherAgent, RunsFor(1)]);
        assert!(given_up(&mut plugin, POLICY).await);
        assert_eq!(plugin.restarted_at, [1]);
        assert_eq!(
            plugin.last_report(),
            "plugin stopped: plugin `p` came back as agent `b` instead of `a`"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_plugin_that_shall_stay_stopped_is_reported_at_once() {
        let mut plugin = FakePlugin::running_for(0, []);
        assert!(given_up(&mut plugin, OnExit::StayStopped.into()).await);
        assert_eq!(plugin.created.elapsed(), Duration::ZERO);
        assert_eq!(plugin.restarted_at, Vec::<u64>::new());
        assert_eq!(plugin.last_report(), "plugin stopped: exit status: 1");
    }

    /// A manifest with every capability set to `capable`.
    fn manifest(capable: bool) -> ProviderManifest {
        ProviderManifest {
            agent_id: "a".into(),
            display_name: if capable { "Capable" } else { "Incapable" }.into(),
            protocol_version: "0.1.0".into(),
            supports_poll: capable,
            supports_push: capable,
            supports_send_message: capable,
            supports_start_session: capable,
            supports_resume_session: capable,
            supports_restart_session: capable,
            supports_model_selection: capable,
            supports_set_title: capable,
        }
    }

    #[test]
    fn a_restart_drops_capabilities_but_never_adds_any() {
        let (capable, incapable) = (manifest(true), manifest(false));
        assert_eq!(narrowed(&incapable, &capable), incapable);
        assert_eq!(narrowed(&capable, &capable), capable);
        let dropped = ProviderManifest {
            display_name: "Capable".into(),
            ..incapable.clone()
        };
        assert_eq!(narrowed(&capable, &incapable), dropped);
    }
}
