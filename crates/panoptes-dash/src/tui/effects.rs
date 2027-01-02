//! Performing [`Effect`]s. Each effect runs in the background (a task, or a blocking task for
//! terminal focus and file writes) and reports back as an [`AppEvent`] on the results channel;
//! nothing here blocks the event loop. [`PendingWork`] is what still runs when the dashboard
//! closes, and decides what quitting waits for.

use super::action::{AppEvent, Effect};
use crate::changes::SharedStore;
use crate::factories::{FactoryStore, export_blueprint, read_blueprint};
use crate::group_summaries::{GroupSummaryStore, delete_group_file};
use crate::pending::resolved_folder;
use crate::session_titles::SessionTitleStore;
use crate::tab_groups::TabGroupStore;
use anyhow::{Result, bail};
use panoptes_dash_core::engine::ConversationService;
use panoptes_dash_core::terminal::focus_session;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

/// How long quitting waits for the actions it must not cut short.
///
/// Every command an action runs has a timeout of its own (10 s at most). This covers a restart in
/// which each of them runs out: checking the session, stopping it (5 s), trying to reopen it
/// beside its group, then in the dashboard's own terminal.
const FINISH_TIMEOUT: Duration = Duration::from_secs(45);

/// How long quitting waits before it tells the user what it is waiting for.
const NOTICE_DELAY: Duration = Duration::from_millis(500);

/// How long quitting waits for a terminal switch: normally enough for `s` directly followed by
/// `q` to do both, without waiting for a terminal that does not answer.
const SWITCH_GRACE: Duration = Duration::from_millis(500);

/// Brings a session's terminal to the front.
pub trait SessionFocus: Send + Sync {
    /// Focuses `session`'s terminal; returns what was focused, or why it failed. Blocks.
    fn focus(&self, session: &SessionSnapshot) -> Result<String, String>;
}

/// [`SessionFocus`] on the real terminal.
#[derive(Debug, Clone, Copy, Default)]
pub struct TerminalFocus;

impl SessionFocus for TerminalFocus {
    fn focus(&self, session: &SessionSnapshot) -> Result<String, String> {
        focus_session(session)
            .map(|outcome| outcome.description)
            .map_err(|err| err.to_string())
    }
}

/// Whether the event loop goes on after an effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// Keep running.
    Continue,
    /// Leave the dashboard.
    Quit,
}

/// Starts effects and routes their results to the event loop.
pub struct EffectRunner {
    conversations: ConversationService,
    dismiss_tx: mpsc::UnboundedSender<SessionEndpoint>,
    focus: Arc<dyn SessionFocus>,
    results: mpsc::UnboundedSender<AppEvent>,
    tab_groups: mpsc::UnboundedSender<StoreJob<TabGroupStore>>,
    factories: mpsc::UnboundedSender<StoreJob<FactoryStore>>,
    /// Actions that quitting waits for, and the tasks that save tab groups and factories.
    actions: JoinSet<()>,
    switches: JoinSet<()>,
}

impl EffectRunner {
    /// A runner reporting results on `results`.
    pub fn new(
        conversations: ConversationService,
        dismiss_tx: mpsc::UnboundedSender<SessionEndpoint>,
        focus: Arc<dyn SessionFocus>,
        results: mpsc::UnboundedSender<AppEvent>,
    ) -> Self {
        let (tab_groups, tab_group_jobs) = mpsc::unbounded_channel();
        let (factories, factory_jobs) = mpsc::unbounded_channel();
        let mut actions = JoinSet::new();
        actions.spawn(keep_store(
            "the tab groups",
            tab_group_jobs,
            results.clone(),
            AppEvent::TabGroupsSaved,
            AppEvent::TabGroupsLoaded,
        ));
        actions.spawn(keep_store(
            "factories",
            factory_jobs,
            results.clone(),
            AppEvent::FactoriesSaved,
            AppEvent::FactoriesLoaded,
        ));
        Self {
            conversations,
            dismiss_tx,
            focus,
            results,
            tab_groups,
            factories,
            actions,
            switches: JoinSet::new(),
        }
    }

    /// Starts `effect`.
    pub fn run(&mut self, effect: Effect) -> Flow {
        match effect {
            Effect::Quit => return Flow::Quit,
            Effect::SwitchSession { session, label } => {
                let focus = Arc::clone(&self.focus);
                let results = self.results.clone();
                self.switches.spawn_blocking(move || {
                    let result = focus.focus(&session);
                    let _ = results.send(AppEvent::SwitchDone { label, result });
                });
            }
            Effect::DismissSession { endpoint, label } => {
                let result = self
                    .dismiss_tx
                    .send(endpoint)
                    .map_err(|_| "the dashboard engine stopped".to_string());
                let _ = self.results.send(AppEvent::DismissDone { label, result });
            }
            Effect::LoadConversation {
                target,
                ticket,
                delay,
            } => {
                let conversations = self.conversations.clone();
                let results = self.results.clone();
                tokio::spawn(async move {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    let result = conversations
                        .get_conversation(&target.agent_id, &target.session_id)
                        .await
                        .map_err(|err| err.to_string());
                    let _ = results.send(AppEvent::ConversationLoaded {
                        target,
                        ticket,
                        result,
                    });
                });
            }
            Effect::SendMessage {
                target,
                label,
                message,
            } => {
                let conversations = self.conversations.clone();
                self.spawn_action(async move {
                    let result = conversations
                        .send_to(&target, &message)
                        .await
                        .map(|sent| sent.delivery)
                        .map_err(|err| err.to_string());
                    AppEvent::MessageSent {
                        target,
                        label,
                        result,
                    }
                });
            }
            Effect::ResumeSession {
                target,
                label,
                reopen,
                co_locate_with,
            } => {
                let conversations = self.conversations.clone();
                self.spawn_action(async move {
                    let result = conversations
                        .resume_session(&target, &reopen, co_locate_with.as_ref())
                        .await
                        .map_err(|err| err.to_string());
                    AppEvent::SessionResumed { label, result }
                });
            }
            Effect::RestartSession {
                target,
                label,
                reopen,
                picked,
                co_locate_with,
            } => {
                let conversations = self.conversations.clone();
                self.spawn_action(async move {
                    let result = conversations
                        .restart_session(&target, &reopen, co_locate_with.as_ref())
                        .await
                        .map_err(|err| err.to_string());
                    AppEvent::SessionRestarted {
                        target,
                        label,
                        picked,
                        result,
                    }
                });
            }
            Effect::LoadModels { agent_id } => {
                let conversations = self.conversations.clone();
                let results = self.results.clone();
                tokio::spawn(async move {
                    let result = conversations
                        .list_models(&agent_id)
                        .await
                        .map_err(|err| err.to_string());
                    let _ = results.send(AppEvent::ModelsLoaded { agent_id, result });
                });
            }
            Effect::SetModel {
                target,
                label,
                model,
                effort,
            } => {
                let conversations = self.conversations.clone();
                self.spawn_action(async move {
                    let result = conversations
                        .set_model(&target, &model, effort.as_deref())
                        .await
                        .map_err(|err| err.to_string());
                    AppEvent::ModelSet {
                        target,
                        label,
                        model,
                        result,
                    }
                });
            }
            Effect::StartSession {
                ticket,
                agent_id,
                display_name,
                params,
                co_locate_with,
            } => {
                let conversations = self.conversations.clone();
                self.spawn_action(async move {
                    let result = conversations
                        .start_session(&agent_id, &params, co_locate_with.as_ref())
                        .await
                        .map_err(|err| err.to_string());
                    let folder =
                        tokio::task::spawn_blocking(move || resolved_folder(params.cwd.as_deref()))
                            .await
                            .unwrap_or_default();
                    AppEvent::SessionStarted {
                        ticket,
                        agent_id,
                        display_name,
                        folder,
                        result,
                    }
                });
            }
            Effect::SaveTabGroups(store) => {
                // The saving task only stops once this sender is dropped.
                let _ = self.tab_groups.send(StoreJob::Save(store));
            }
            Effect::SaveFactories(store) => {
                let _ = self.factories.send(StoreJob::Save(store));
            }
            Effect::ReloadTabGroups(path) => {
                let _ = self.tab_groups.send(StoreJob::Reload(path));
            }
            Effect::ReloadFactories(path) => {
                let _ = self.factories.send(StoreJob::Reload(path));
            }
            Effect::ExportBlueprint {
                ticket,
                blueprint,
                folder,
            } => {
                let name = blueprint.name.clone();
                let results = self.results.clone();
                self.actions.spawn_blocking(move || {
                    let home = dirs::home_dir();
                    let result = export_blueprint(&blueprint, &folder, false, home.as_deref())
                        .map_err(|err| err.to_string());
                    let _ = results.send(AppEvent::BlueprintExported {
                        ticket,
                        blueprint: name,
                        result,
                    });
                });
            }
            Effect::ReadBlueprint { ticket, file, name } => {
                let results = self.results.clone();
                tokio::task::spawn_blocking(move || {
                    let home = dirs::home_dir();
                    let result =
                        read_blueprint(&file, home.as_deref()).map_err(|err| err.to_string());
                    let _ = results.send(AppEvent::BlueprintRead {
                        ticket,
                        name,
                        result,
                    });
                });
            }
            Effect::SaveSessionTitles(store) => {
                self.actions.spawn_blocking(move || {
                    if let Err(err) = store.save() {
                        tracing::warn!("cannot save session titles: {err}");
                    }
                });
            }
            Effect::ReloadGroupSummaries(dir) => {
                let results = self.results.clone();
                tokio::task::spawn_blocking(move || {
                    let (store, warnings) = GroupSummaryStore::load_from_dir(dir);
                    for warning in warnings {
                        tracing::warn!("group summary reload: {warning}");
                    }
                    let _ = results.send(AppEvent::GroupSummariesLoaded(store));
                });
            }
            Effect::ReloadSessionTitles(path) => {
                let results = self.results.clone();
                tokio::task::spawn_blocking(move || {
                    let (store, warning) = SessionTitleStore::load_from_path(path);
                    if let Some(warning) = warning {
                        tracing::warn!("session titles reload: {warning}");
                    }
                    let _ = results.send(AppEvent::SessionTitlesLoaded(store));
                });
            }
            Effect::DeleteGroupSummary { dir, group } => {
                self.actions.spawn_blocking(move || {
                    if let Err(err) = delete_group_file(&dir, &group) {
                        tracing::warn!("delete group summary '{group}': {err}");
                    }
                });
            }
        }
        Flow::Continue
    }

    /// Runs `action`, which quitting waits for, and reports its result.
    fn spawn_action(&mut self, action: impl Future<Output = AppEvent> + Send + 'static) {
        // Drop the ones that are done.
        while self.actions.try_join_next().is_some() {}
        let results = self.results.clone();
        self.actions.spawn(async move {
            if let Err(mpsc::error::SendError(event)) = results.send(action.await) {
                tracing::info!(?event, "action finished after the dashboard closed");
            }
        });
    }

    /// Takes no more effects; returns the work that is still running.
    pub fn close(self) -> PendingWork {
        // Dropping `tab_groups` ends the saving task once every queued save is written.
        PendingWork {
            actions: self.actions,
            switches: self.switches,
        }
    }
}

/// Work still running after the dashboard has closed. Dropping it gives that work up.
#[derive(Default)]
pub struct PendingWork {
    actions: JoinSet<()>,
    switches: JoinSet<()>,
}

impl PendingWork {
    /// Waits for what quitting must not cut short: a message or `/model` command being typed, a
    /// session being started, resumed or restarted (which may already have been stopped, and must
    /// be reopened), and state files being written. Calls `on_wait` if that takes a while.
    ///
    /// A terminal switch only gets a short grace period, and nothing else is waited for: what
    /// is still loading would only have been shown on the closed screen.
    ///
    /// # Errors
    /// An action did not finish in time and is given up.
    pub async fn finish(mut self, on_wait: impl FnOnce()) -> Result<()> {
        let drained = drain(&mut self.actions);
        tokio::pin!(drained);
        if tokio::time::timeout(NOTICE_DELAY, &mut drained)
            .await
            .is_err()
        {
            on_wait();
            if tokio::time::timeout(FINISH_TIMEOUT, drained).await.is_err() {
                bail!(
                    "gave up on an action that was still in progress after {} s",
                    FINISH_TIMEOUT.as_secs()
                );
            }
        }
        // Nothing to report: the user asked for a switch, then left the dashboard anyway.
        let _ = tokio::time::timeout(SWITCH_GRACE, drain(&mut self.switches)).await;
        Ok(())
    }
}

async fn drain(tasks: &mut JoinSet<()>) {
    while tasks.join_next().await.is_some() {}
}

/// Something to do with the file of a store.
enum StoreJob<S> {
    Save(S),
    Reload(PathBuf),
}

/// Does the `jobs` on one file, one at a time and in order, so that a store read before a save is
/// never reported after it. When jobs pile up, only the newest save runs; its result includes
/// what the other jobs would have done. Ends when the sender is dropped.
async fn keep_store<S: SharedStore>(
    name: &'static str,
    mut jobs: mpsc::UnboundedReceiver<StoreJob<S>>,
    results: mpsc::UnboundedSender<AppEvent>,
    saved: fn(Result<S, String>) -> AppEvent,
    loaded: fn(S) -> AppEvent,
) {
    while let Some(mut job) = jobs.recv().await {
        while let Ok(newer) = jobs.try_recv() {
            if matches!(newer, StoreJob::Save(_)) || matches!(job, StoreJob::Reload(_)) {
                job = newer;
            }
        }
        let event = match job {
            StoreJob::Save(mut store) => {
                let save = move || store.save().map(|()| store).map_err(|err| err.to_string());
                let result = tokio::task::spawn_blocking(save)
                    .await
                    .unwrap_or_else(|err| Err(err.to_string()));
                if let Err(err) = &result {
                    tracing::warn!("cannot save {name}: {err}");
                }
                Some(saved(result))
            }
            StoreJob::Reload(path) => tokio::task::spawn_blocking(move || S::reload(path))
                .await
                .unwrap_or_default()
                .map(loaded),
        };
        if let Some(event) = event {
            let _ = results.send(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::LoadTicket;
    use crate::tui::test_support::{FakeFocus, StubConversations, endpoint, sample_sessions};
    use panoptes_dash_core::adapter::ReopenOptions;
    use panoptes_dash_protocol::StartSessionParams;
    use rstest::rstest;
    use tempfile::TempDir;

    struct Harness {
        runner: EffectRunner,
        results: mpsc::UnboundedReceiver<AppEvent>,
        dismissed: mpsc::UnboundedReceiver<SessionEndpoint>,
        focus: Arc<FakeFocus>,
    }

    fn harness(conversations: StubConversations) -> Harness {
        let (results_tx, results) = mpsc::unbounded_channel();
        let (dismiss_tx, dismissed) = mpsc::unbounded_channel();
        let focus = Arc::new(FakeFocus::default());
        let runner = EffectRunner::new(
            conversations.service(),
            dismiss_tx,
            Arc::clone(&focus) as Arc<dyn SessionFocus>,
            results_tx,
        );
        Harness {
            runner,
            results,
            dismissed,
            focus,
        }
    }

    #[tokio::test]
    async fn quit_stops_the_loop() {
        let mut h = harness(StubConversations::default());
        assert_eq!(h.runner.run(Effect::Quit), Flow::Quit);
    }

    #[tokio::test]
    async fn switch_focuses_the_session_in_the_background() {
        let mut h = harness(StubConversations::default());
        let session = sample_sessions()[1].clone();
        let flow = h.runner.run(Effect::SwitchSession {
            session: Box::new(session.clone()),
            label: "snake-c9".into(),
        });
        assert_eq!(flow, Flow::Continue);
        let event = h.results.recv().await.unwrap();
        assert!(matches!(
            event,
            AppEvent::SwitchDone { label, result: Ok(description) }
                if label == "snake-c9" && description == "fake terminal"
        ));
        assert_eq!(h.focus.focused(), [session.session_id]);
    }

    #[tokio::test]
    async fn dismiss_forwards_the_endpoint() {
        let mut h = harness(StubConversations::default());
        h.runner.run(Effect::DismissSession {
            endpoint: endpoint("s1"),
            label: "s1".into(),
        });
        assert_eq!(h.dismissed.recv().await.unwrap(), endpoint("s1"));
        assert!(matches!(
            h.results.recv().await.unwrap(),
            AppEvent::DismissDone { result: Ok(()), .. }
        ));
    }

    #[tokio::test]
    async fn dismiss_reports_a_stopped_engine() {
        let mut h = harness(StubConversations::default());
        drop(h.dismissed);
        h.runner.run(Effect::DismissSession {
            endpoint: endpoint("s1"),
            label: "s1".into(),
        });
        assert!(matches!(
            h.results.recv().await.unwrap(),
            AppEvent::DismissDone { result: Err(err), .. } if err.contains("stopped")
        ));
    }

    #[tokio::test]
    async fn load_reports_the_conversation_with_its_ticket() {
        let mut h = harness(StubConversations::default());
        let target = StubConversations::endpoint();
        h.runner.run(Effect::LoadConversation {
            target: target.clone(),
            ticket: LoadTicket(7),
            delay: Duration::ZERO,
        });
        match h.results.recv().await.unwrap() {
            AppEvent::ConversationLoaded {
                target: loaded,
                ticket,
                result,
            } => {
                assert_eq!((loaded, ticket), (target, LoadTicket(7)));
                assert_eq!(result.unwrap().messages[0].content, "loaded");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn load_failure_is_reported_as_text() {
        let mut h = harness(StubConversations { fail_loads: true });
        h.runner.run(Effect::LoadConversation {
            target: StubConversations::endpoint(),
            ticket: LoadTicket(0),
            delay: Duration::ZERO,
        });
        assert!(matches!(
            h.results.recv().await.unwrap(),
            AppEvent::ConversationLoaded { result: Err(err), .. } if err.contains("stub conv err")
        ));
    }

    #[tokio::test]
    async fn send_to_an_unknown_session_fails_without_fallback() {
        let mut h = harness(StubConversations::default());
        h.runner.run(Effect::SendMessage {
            target: endpoint("gone"),
            label: "gone".into(),
            message: "hello".into(),
        });
        match h.results.recv().await.unwrap() {
            AppEvent::MessageSent { target, result, .. } => {
                assert_eq!(target, endpoint("gone"));
                assert!(result.is_err());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn resume_of_a_session_no_provider_reported_fails_without_launching() {
        let mut h = harness(StubConversations::default());
        h.runner.run(Effect::ResumeSession {
            target: endpoint("gone"),
            label: "gone".into(),
            reopen: ReopenOptions::default(),
            co_locate_with: None,
        });
        match h.results.recv().await.unwrap() {
            AppEvent::SessionResumed { label, result } => {
                assert_eq!(label, "gone");
                assert!(result.unwrap_err().contains("does not support resuming"));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn saves_are_written_before_the_dashboard_exits() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("groups.json");
        let (mut store, warning) = TabGroupStore::load_from_path(path.clone());
        assert!(warning.is_none());
        let mut h = harness(StubConversations::default());
        for name in ["One", "Two"] {
            store.create_group(name).unwrap();
            h.runner.run(Effect::SaveTabGroups(store.clone()));
        }
        h.runner.close().finish(|| {}).await.unwrap();
        let (saved, _) = TabGroupStore::load_from_path(path);
        assert_eq!(saved.groups(), ["One", "Two"]);
        while let Ok(event) = h.results.try_recv() {
            assert!(matches!(event, AppEvent::TabGroupsSaved(Ok(_))));
        }
    }

    #[tokio::test]
    async fn saves_and_reloads_of_one_file_are_reported_in_order() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("groups.json");
        let mut h = harness(StubConversations::default());
        // Nothing to report: there is no file yet.
        h.runner.run(Effect::ReloadTabGroups(path.clone()));
        let (mut store, _) = TabGroupStore::load_from_path(path.clone());
        store.create_group("One").unwrap();
        h.runner.run(Effect::SaveTabGroups(store));
        let Some(AppEvent::TabGroupsSaved(Ok(saved))) = h.results.recv().await else {
            panic!("no save");
        };
        assert_eq!(saved.groups(), ["One"]);
        h.runner.run(Effect::ReloadTabGroups(path));
        let Some(AppEvent::TabGroupsLoaded(loaded)) = h.results.recv().await else {
            panic!("no reload");
        };
        assert_eq!(loaded.groups(), ["One"]);
    }

    #[tokio::test(start_paused = true)]
    async fn quitting_waits_for_an_action_and_says_so() {
        let mut h = harness(StubConversations::default());
        let (done_tx, mut done) = tokio::sync::oneshot::channel();
        h.runner.spawn_action(async move {
            tokio::time::sleep(FINISH_TIMEOUT - Duration::from_secs(1)).await;
            done_tx.send(()).unwrap();
            AppEvent::Tick
        });
        // The screen is gone, so nothing listens for the result.
        drop(h.results);

        let mut notices = 0;
        h.runner.close().finish(|| notices += 1).await.unwrap();

        assert_eq!(done.try_recv(), Ok(()));
        assert_eq!(notices, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn quitting_gives_up_on_an_action_that_never_ends() {
        let mut h = harness(StubConversations::default());
        h.runner.spawn_action(std::future::pending());

        let asked = tokio::time::Instant::now();
        let err = h.runner.close().finish(|| {}).await.unwrap_err();

        assert_eq!(asked.elapsed(), NOTICE_DELAY + FINISH_TIMEOUT);
        assert!(err.to_string().contains("still in progress"), "{err}");
    }

    #[tokio::test(start_paused = true)]
    async fn quitting_waits_for_neither_a_load_nor_a_stuck_terminal_switch() {
        let mut h = harness(StubConversations::default());
        h.runner.run(Effect::LoadConversation {
            target: StubConversations::endpoint(),
            ticket: LoadTicket(0),
            delay: Duration::from_secs(3600),
        });
        h.runner.switches.spawn(std::future::pending());

        let asked = tokio::time::Instant::now();
        let mut notices = 0;
        h.runner.close().finish(|| notices += 1).await.unwrap();

        assert_eq!(asked.elapsed(), SWITCH_GRACE);
        assert_eq!(notices, 0);
    }

    #[rstest]
    #[case::message(Effect::SendMessage {
        target: endpoint("s1"),
        label: "s1".into(),
        message: "hello".into(),
    })]
    #[case::start(Effect::StartSession {
        ticket: 0,
        agent_id: "stub".into(),
        display_name: "Stub".into(),
        params: StartSessionParams::default(),
        co_locate_with: None,
    })]
    #[case::resume(Effect::ResumeSession {
        target: endpoint("s1"),
        label: "s1".into(),
        reopen: ReopenOptions::default(),
        co_locate_with: None,
    })]
    #[case::restart(Effect::RestartSession {
        target: endpoint("s1"),
        label: "s1".into(),
        reopen: ReopenOptions::default(),
        picked: false,
        co_locate_with: None,
    })]
    #[case::model(Effect::SetModel {
        target: endpoint("s1"),
        label: "s1".into(),
        model: "m1".into(),
        effort: None,
    })]
    #[case::delete_summary(Effect::DeleteGroupSummary {
        dir: std::path::PathBuf::from("/nonexistent"),
        group: "Backend".into(),
    })]
    #[tokio::test]
    async fn actions_are_finished_before_the_dashboard_exits(#[case] effect: Effect) {
        let mut h = harness(StubConversations::default());
        let before = h.runner.actions.len();
        h.runner.run(effect);
        assert_eq!(h.runner.actions.len(), before + 1);
    }

    #[tokio::test]
    async fn failed_saves_are_reported() {
        let dir = TempDir::new().unwrap();
        let blocker = dir.path().join("file");
        std::fs::write(&blocker, "").unwrap();
        let (mut store, _) = TabGroupStore::load_from_path(blocker.join("groups.json"));
        store.create_group("One").unwrap();
        let mut h = harness(StubConversations::default());
        h.runner.run(Effect::SaveTabGroups(store));
        assert!(matches!(
            h.results.recv().await.unwrap(),
            AppEvent::TabGroupsSaved(Err(_))
        ));
    }

    #[tokio::test]
    async fn reload_and_delete_group_summaries_run_in_background() {
        let dir = TempDir::new().unwrap();
        let summaries_dir = dir.path().join("summaries");
        let (mut store, _) = GroupSummaryStore::load_from_dir(summaries_dir.clone());
        store
            .set("Backend", "Coordinating workers", 1_000, None)
            .unwrap();
        store.save_group("Backend").unwrap();

        let mut h = harness(StubConversations::default());
        h.runner
            .run(Effect::ReloadGroupSummaries(summaries_dir.clone()));
        match h.results.recv().await.unwrap() {
            AppEvent::GroupSummariesLoaded(loaded) => {
                assert_eq!(
                    loaded.get("Backend").map(|s| s.summary.as_str()),
                    Some("• Coordinating workers")
                );
            }
            other => panic!("unexpected {other:?}"),
        }

        h.runner.run(Effect::DeleteGroupSummary {
            dir: summaries_dir.clone(),
            group: "Backend".into(),
        });
        // Wait briefly for the blocking delete to finish, then reload.
        tokio::time::sleep(Duration::from_millis(50)).await;
        h.runner.run(Effect::ReloadGroupSummaries(summaries_dir));
        match h.results.recv().await.unwrap() {
            AppEvent::GroupSummariesLoaded(loaded) => {
                assert!(loaded.get("Backend").is_none());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn export_and_read_blueprint_run_in_background() {
        let dir = TempDir::new().unwrap();
        let bp = crate::factories::FactoryBlueprint::new("Acme", Some("/tmp/acme".into()));
        let mut h = harness(StubConversations::default());

        h.runner.run(Effect::ExportBlueprint {
            ticket: 11,
            blueprint: Box::new(bp.clone()),
            folder: dir.path().to_path_buf(),
        });
        let exported = match h.results.recv().await.unwrap() {
            AppEvent::BlueprintExported {
                ticket,
                blueprint,
                result,
            } => {
                assert_eq!(ticket, 11);
                assert_eq!(blueprint, "Acme");
                result.unwrap()
            }
            other => panic!("unexpected {other:?}"),
        };

        h.runner.run(Effect::ReadBlueprint {
            ticket: 12,
            file: exported,
            name: Some("Acme 2".into()),
        });
        match h.results.recv().await.unwrap() {
            AppEvent::BlueprintRead {
                ticket,
                name,
                result,
            } => {
                assert_eq!(ticket, 12);
                assert_eq!(name.as_deref(), Some("Acme 2"));
                assert_eq!(result.unwrap(), bp);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
