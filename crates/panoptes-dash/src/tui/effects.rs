//! Performing [`Effect`]s. Each effect runs in the background (a task, or a blocking task for
//! terminal focus and file writes) and reports back as an [`AppEvent`] on the results channel;
//! nothing here blocks the event loop.

use super::action::{AppEvent, Effect};
use crate::group_summaries::{GroupSummaryStore, delete_group_file};
use crate::session_titles::SessionTitleStore;
use crate::tab_groups::TabGroupStore;
use panoptes_dash_core::engine::ConversationService;
use panoptes_dash_core::terminal::focus_session;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// How long quitting waits for pending tab group saves.
const SAVE_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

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
    saver: TabGroupSaver,
}

impl EffectRunner {
    /// A runner reporting results on `results`.
    pub fn new(
        conversations: ConversationService,
        dismiss_tx: mpsc::UnboundedSender<SessionEndpoint>,
        focus: Arc<dyn SessionFocus>,
        results: mpsc::UnboundedSender<AppEvent>,
    ) -> Self {
        let saver = TabGroupSaver::spawn(results.clone());
        Self {
            conversations,
            dismiss_tx,
            focus,
            results,
            saver,
        }
    }

    /// Starts `effect`.
    pub fn run(&self, effect: Effect) -> Flow {
        match effect {
            Effect::Quit => return Flow::Quit,
            Effect::SwitchSession { session, label } => {
                let focus = Arc::clone(&self.focus);
                let results = self.results.clone();
                tokio::task::spawn_blocking(move || {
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
                let results = self.results.clone();
                tokio::spawn(async move {
                    let result = conversations
                        .send_to(&target, &message)
                        .await
                        .map(|sent| sent.delivery)
                        .map_err(|err| err.to_string());
                    let _ = results.send(AppEvent::MessageSent {
                        target,
                        label,
                        result,
                    });
                });
            }
            Effect::ResumeSession {
                target,
                label,
                co_locate_with,
            } => {
                let conversations = self.conversations.clone();
                let results = self.results.clone();
                tokio::spawn(async move {
                    let result = conversations
                        .resume_session(&target, None, co_locate_with.as_ref())
                        .await
                        .map_err(|err| err.to_string());
                    let _ = results.send(AppEvent::SessionResumed { label, result });
                });
            }
            Effect::RestartSession {
                target,
                label,
                model,
                co_locate_with,
            } => {
                let conversations = self.conversations.clone();
                let results = self.results.clone();
                tokio::spawn(async move {
                    let result = conversations
                        .restart_session(&target, model.as_deref(), co_locate_with.as_ref())
                        .await
                        .map_err(|err| err.to_string());
                    let _ = results.send(AppEvent::SessionRestarted { label, result });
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
            } => {
                let conversations = self.conversations.clone();
                let results = self.results.clone();
                tokio::spawn(async move {
                    let result = conversations
                        .set_model(&target, &model)
                        .await
                        .map_err(|err| err.to_string());
                    let _ = results.send(AppEvent::ModelSet {
                        label,
                        model,
                        result,
                    });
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
                let results = self.results.clone();
                tokio::spawn(async move {
                    let result = conversations
                        .start_session(&agent_id, &params, co_locate_with.as_ref())
                        .await
                        .map_err(|err| err.to_string());
                    let _ = results.send(AppEvent::SessionStarted {
                        ticket,
                        agent_id,
                        display_name,
                        result,
                    });
                });
            }
            Effect::SaveTabGroups(store) => self.saver.save(store),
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
                tokio::task::spawn_blocking(move || {
                    if let Err(err) = delete_group_file(&dir, &group) {
                        tracing::warn!("delete group summary '{group}': {err}");
                    }
                });
            }
        }
        Flow::Continue
    }

    /// Waits (briefly) for pending tab group saves before the dashboard exits.
    pub async fn shutdown(self) {
        self.saver.flush(SAVE_FLUSH_TIMEOUT).await;
    }
}

/// Writes tab groups to disk one save at a time, skipping to the newest version when saves
/// pile up.
struct TabGroupSaver {
    tx: mpsc::UnboundedSender<TabGroupStore>,
    task: JoinHandle<()>,
}

impl TabGroupSaver {
    fn spawn(results: mpsc::UnboundedSender<AppEvent>) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<TabGroupStore>();
        let task = tokio::spawn(async move {
            while let Some(mut store) = rx.recv().await {
                while let Ok(newer) = rx.try_recv() {
                    store = newer;
                }
                let result = match tokio::task::spawn_blocking(move || store.save()).await {
                    Ok(saved) => saved.map_err(|err| err.to_string()),
                    Err(err) => Err(err.to_string()),
                };
                let _ = results.send(AppEvent::TabGroupsSaved(result));
            }
        });
        Self { tx, task }
    }

    fn save(&self, store: TabGroupStore) {
        // The task only stops once this sender is dropped.
        let _ = self.tx.send(store);
    }

    async fn flush(self, timeout: Duration) {
        drop(self.tx);
        let _ = tokio::time::timeout(timeout, self.task).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::LoadTicket;
    use crate::tui::test_support::{FakeFocus, StubConversations, endpoint, sample_sessions};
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
        let h = harness(StubConversations::default());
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
    async fn saves_are_written_and_flushed_on_shutdown() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("groups.json");
        let (mut store, warning) = TabGroupStore::load_from_path(path.clone());
        assert!(warning.is_none());
        let mut h = harness(StubConversations::default());
        for name in ["One", "Two"] {
            store.create_group(name).unwrap();
            h.runner.run(Effect::SaveTabGroups(store.clone()));
        }
        h.runner.shutdown().await;
        let (saved, _) = TabGroupStore::load_from_path(path);
        assert_eq!(saved.groups(), ["One", "Two"]);
        while let Ok(event) = h.results.try_recv() {
            assert!(matches!(event, AppEvent::TabGroupsSaved(Ok(()))));
        }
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
}
