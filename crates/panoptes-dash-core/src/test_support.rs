//! Shared builders and fakes for the core crate's unit tests.

use crate::adapter::{AdapterError, AdapterResult, AgentAdapter, LaunchOptions, PollContext};
use crate::clock::Clock;
use crate::conversation::Conversation;
use crate::error::{ResumeSessionError, SendError, StartSessionError};
use crate::terminal::SanitizedMessage;
use async_trait::async_trait;
use panoptes_dash_protocol::{
    ConversationMessage, LinkDirection, MessageRole, PROTOCOL_VERSION, ProviderManifest,
    ProviderQuota, ResumeSessionResult, SendMessageResult, SessionConversation, SessionEndpoint,
    SessionLink, SessionSnapshot, SessionStatus, StartSessionParams, StartSessionResult,
};
use std::collections::{BTreeMap, HashMap};
#[cfg(unix)]
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::Notify;

/// Locks a test mutex, ignoring poisoning (a panicking test already failed).
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A clock that tests move forward by hand.
#[derive(Debug)]
pub(crate) struct ManualClock(AtomicU64);

impl ManualClock {
    /// A clock that reads `now_ms`, shared with the engine under test.
    pub(crate) fn at(now_ms: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(now_ms)))
    }

    pub(crate) fn advance(&self, by: Duration) {
        let ms = u64::try_from(by.as_millis()).unwrap();
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// The permission bits of `path`.
#[cfg(unix)]
pub(crate) fn mode_of(path: &Path) -> u32 {
    let permissions = std::fs::metadata(path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::mode(&permissions) & 0o777
}

/// Sets the permission bits of `path`.
#[cfg(unix)]
pub(crate) fn set_mode(path: &Path, mode: u32) {
    let permissions: std::fs::Permissions = std::os::unix::fs::PermissionsExt::from_mode(mode);
    std::fs::set_permissions(path, permissions).unwrap();
}

/// Builds an endpoint.
pub(crate) fn endpoint(agent_id: &str, session_id: &str) -> SessionEndpoint {
    SessionEndpoint {
        agent_id: agent_id.into(),
        session_id: session_id.into(),
    }
}

/// Starts a [`SessionSnapshot`] builder for `agent_id/session_id`: an idle session with
/// pid 123, started at 10 ms and updated at 20 ms.
pub(crate) fn session(agent_id: &str, session_id: &str) -> SessionBuilder {
    SessionBuilder(SessionSnapshot {
        session_id: session_id.into(),
        agent_id: agent_id.into(),
        agent_display_name: agent_id.into(),
        title: format!("Task {session_id}"),
        status: SessionStatus::Idle,
        status_detail: None,
        pending_question: None,
        cwd: None,
        pid: Some(123),
        started_at_ms: Some(10),
        updated_at_ms: 20,
        peer_name: Some(format!("peer-{session_id}")),
        group_id: None,
        usage: None,
        metadata: BTreeMap::new(),
    })
}

/// Fluent builder for [`SessionSnapshot`] test fixtures.
#[derive(Debug, Clone)]
pub(crate) struct SessionBuilder(SessionSnapshot);

impl SessionBuilder {
    pub(crate) fn status(mut self, status: SessionStatus) -> Self {
        self.0.status = status;
        self
    }

    pub(crate) fn detail(mut self, detail: &str) -> Self {
        self.0.status_detail = Some(detail.into());
        self
    }

    pub(crate) fn pending_question(mut self, question: &str) -> Self {
        self.0.pending_question = Some(question.into());
        self
    }

    pub(crate) fn pid(mut self, pid: Option<u32>) -> Self {
        self.0.pid = pid;
        self
    }

    pub(crate) fn started(mut self, started_at_ms: Option<u64>) -> Self {
        self.0.started_at_ms = started_at_ms;
        self
    }

    pub(crate) fn updated(mut self, updated_at_ms: u64) -> Self {
        self.0.updated_at_ms = updated_at_ms;
        self
    }

    pub(crate) fn title(mut self, title: &str) -> Self {
        self.0.title = title.into();
        self
    }

    pub(crate) fn build(self) -> SessionSnapshot {
        self.0
    }
}

/// Builds a link between two sessions of the same agent.
pub(crate) fn link(
    agent_id: &str,
    source: &str,
    target: &str,
    direction: LinkDirection,
) -> LinkBuilder {
    LinkBuilder(SessionLink {
        source: endpoint(agent_id, source),
        target: endpoint(agent_id, target),
        direction,
        message_count: 1,
        last_message_summary: None,
        last_activity_ms: 100,
    })
}

/// Fluent builder for [`SessionLink`] test fixtures.
#[derive(Debug, Clone)]
pub(crate) struct LinkBuilder(SessionLink);

impl LinkBuilder {
    pub(crate) fn count(mut self, message_count: usize) -> Self {
        self.0.message_count = message_count;
        self
    }

    pub(crate) fn at(mut self, last_activity_ms: u64) -> Self {
        self.0.last_activity_ms = last_activity_ms;
        self
    }

    pub(crate) fn summary(mut self, summary: &str) -> Self {
        self.0.last_message_summary = Some(summary.into());
        self
    }

    pub(crate) fn build(self) -> SessionLink {
        self.0
    }
}

/// A one-message conversation.
pub(crate) fn conversation(agent_id: &str, session_id: &str, content: &str) -> Conversation {
    wire_conversation(agent_id, session_id, content).into()
}

/// A one-message conversation, as a plugin sends it.
pub(crate) fn wire_conversation(
    agent_id: &str,
    session_id: &str,
    content: &str,
) -> SessionConversation {
    SessionConversation {
        agent_id: agent_id.into(),
        session_id: session_id.into(),
        messages: vec![ConversationMessage {
            role: MessageRole::User,
            content: content.into(),
            timestamp_ms: Some(1),
            label: None,
        }],
    }
}

/// How [`FakeAdapter::send_message`] fails, when configured to.
#[derive(Debug, Clone)]
pub(crate) enum SendFailure {
    /// Fails with this typed error.
    Typed(SendError),
    /// Fails with an [`AdapterError::Other`] carrying this message.
    Untyped(String),
    /// Returns `ok: false` with this delivery note.
    NotOk(String),
}

/// How [`FakeAdapter::start_session`] fails, when configured to.
#[derive(Debug, Clone)]
pub(crate) enum StartFailure {
    /// Fails with this typed error.
    Typed(StartSessionError),
    /// Fails with an [`AdapterError::Other`] carrying this message.
    Untyped(String),
    /// Returns `ok: false` with this launch note.
    NotOk(String),
}

/// How [`FakeAdapter::resume_session`] fails, when configured to.
#[derive(Debug, Clone)]
pub(crate) enum ResumeFailure {
    /// Fails with this typed error.
    Typed(ResumeSessionError),
    /// Fails with an [`AdapterError::Other`] carrying this message.
    Untyped(String),
    /// Returns `ok: false` with this launch note.
    NotOk(String),
}

/// Records one delivery made through [`FakeAdapter::send_message`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SentMessage {
    pub(crate) session: SessionSnapshot,
    pub(crate) message: String,
    pub(crate) from: Option<SessionEndpoint>,
}

/// Counts the calls of one adapter method, and how many ran at once.
#[derive(Debug, Default)]
pub(crate) struct CallGauge {
    started: AtomicUsize,
    running: AtomicUsize,
    most_running: AtomicUsize,
}

impl CallGauge {
    /// Runs a call that takes `delay`. A delayed call runs in a task of its own, like the
    /// blocking work of a real provider: giving up on the call does not stop the work.
    async fn call(self: &Arc<Self>, delay: Option<Duration>) {
        self.started.fetch_add(1, Ordering::SeqCst);
        let Some(delay) = delay else { return };
        let gauge = Arc::clone(self);
        let work = tokio::spawn(async move {
            let running = gauge.running.fetch_add(1, Ordering::SeqCst) + 1;
            gauge.most_running.fetch_max(running, Ordering::SeqCst);
            tokio::time::sleep(delay).await;
            gauge.running.fetch_sub(1, Ordering::SeqCst);
        });
        work.await.expect("the delay does not panic");
    }

    /// How many calls were made.
    pub(crate) fn started(&self) -> usize {
        self.started.load(Ordering::SeqCst)
    }

    /// The most delayed calls whose work ran at the same time.
    pub(crate) fn most_running(&self) -> usize {
        self.most_running.load(Ordering::SeqCst)
    }
}

/// Configurable in-memory adapter.
pub(crate) struct FakeAdapter {
    agent_id: String,
    supports_poll: bool,
    supports_send_message: bool,
    supports_start_session: bool,
    supports_resume_session: bool,
    supports_restart_session: bool,
    supports_model_selection: bool,
    supports_set_title: bool,
    /// What `not_running` answers.
    pub(crate) stopped: Mutex<Option<String>>,
    pub(crate) sessions: Mutex<Vec<SessionSnapshot>>,
    pub(crate) links: Mutex<Vec<SessionLink>>,
    pub(crate) quotas: Mutex<Vec<ProviderQuota>>,
    pub(crate) quota_error: Mutex<Option<String>>,
    /// How long `poll_quota` takes.
    pub(crate) quota_delay: Mutex<Option<Duration>>,
    /// Calls of `poll_quota`.
    pub(crate) quota_polls: Arc<CallGauge>,
    /// When set, the next `poll_quota` panics.
    pub(crate) quota_panics: AtomicBool,
    pub(crate) conversations: Mutex<HashMap<String, Conversation>>,
    pub(crate) poll_error: Mutex<Option<String>>,
    pub(crate) links_error: Mutex<Option<String>>,
    pub(crate) conversation_error: Mutex<Option<String>>,
    /// How long `poll_sessions` takes.
    pub(crate) poll_delay: Mutex<Option<Duration>>,
    /// Calls of `poll_sessions`.
    pub(crate) session_polls: Arc<CallGauge>,
    /// When set, the next `poll_sessions` panics.
    pub(crate) poll_panics: AtomicBool,
    /// How long `poll_links` takes.
    pub(crate) links_delay: Mutex<Option<Duration>>,
    /// Calls of `poll_links`.
    pub(crate) link_polls: Arc<CallGauge>,
    /// When set, `poll_sessions` waits for this to be notified first.
    pub(crate) poll_gate: Mutex<Option<Arc<Notify>>>,
    pub(crate) send_failure: Mutex<Option<SendFailure>>,
    pub(crate) sent: Mutex<Vec<SentMessage>>,
    pub(crate) start_failure: Mutex<Option<StartFailure>>,
    pub(crate) started: Mutex<Vec<StartSessionParams>>,
    pub(crate) started_options: Mutex<Vec<LaunchOptions>>,
    pub(crate) resume_failure: Mutex<Option<ResumeFailure>>,
    pub(crate) resumed: Mutex<Vec<SessionSnapshot>>,
    pub(crate) resumed_options: Mutex<Vec<LaunchOptions>>,
    pub(crate) restarted: Mutex<Vec<(SessionSnapshot, Option<String>)>>,
    pub(crate) restarted_options: Mutex<Vec<LaunchOptions>>,
    pub(crate) models: Mutex<Vec<panoptes_dash_protocol::ModelOption>>,
    pub(crate) set_models: Mutex<Vec<(SessionSnapshot, String)>>,
    pub(crate) set_titles: Mutex<Vec<(SessionSnapshot, String)>>,
    /// When set, the note of every successful action, in place of the default one.
    pub(crate) receipt: Mutex<Option<String>>,
    pub(crate) shutdown_called: Arc<AtomicBool>,
}

impl FakeAdapter {
    /// A polling adapter that cannot send messages.
    pub(crate) fn new(agent_id: &str) -> Self {
        Self {
            agent_id: agent_id.into(),
            supports_poll: true,
            supports_send_message: false,
            supports_start_session: false,
            supports_resume_session: false,
            supports_restart_session: false,
            supports_model_selection: false,
            supports_set_title: false,
            stopped: Mutex::new(None),
            sessions: Mutex::new(Vec::new()),
            links: Mutex::new(Vec::new()),
            quotas: Mutex::new(Vec::new()),
            quota_error: Mutex::new(None),
            quota_delay: Mutex::new(None),
            quota_polls: Arc::default(),
            quota_panics: AtomicBool::new(false),
            conversations: Mutex::new(HashMap::new()),
            poll_error: Mutex::new(None),
            links_error: Mutex::new(None),
            conversation_error: Mutex::new(None),
            poll_delay: Mutex::new(None),
            session_polls: Arc::default(),
            poll_panics: AtomicBool::new(false),
            links_delay: Mutex::new(None),
            link_polls: Arc::default(),
            poll_gate: Mutex::new(None),
            send_failure: Mutex::new(None),
            sent: Mutex::new(Vec::new()),
            start_failure: Mutex::new(None),
            started: Mutex::new(Vec::new()),
            started_options: Mutex::new(Vec::new()),
            resume_failure: Mutex::new(None),
            resumed: Mutex::new(Vec::new()),
            resumed_options: Mutex::new(Vec::new()),
            restarted: Mutex::new(Vec::new()),
            restarted_options: Mutex::new(Vec::new()),
            models: Mutex::new(Vec::new()),
            set_models: Mutex::new(Vec::new()),
            set_titles: Mutex::new(Vec::new()),
            receipt: Mutex::new(None),
            shutdown_called: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Declares `supports_poll: false` (a push-only provider).
    pub(crate) fn push_only(mut self) -> Self {
        self.supports_poll = false;
        self
    }

    /// Declares `supports_send_message: true`.
    pub(crate) fn send_capable(mut self) -> Self {
        self.supports_send_message = true;
        self
    }

    /// Makes `not_running` answer `reason` from now on.
    pub(crate) fn stop(&self, reason: &str) {
        *lock(&self.stopped) = Some(reason.to_string());
    }

    /// Declares `supports_set_title: true`.
    pub(crate) fn title_capable(mut self) -> Self {
        self.supports_set_title = true;
        self
    }

    /// Declares `supports_start_session: true`.
    pub(crate) fn start_capable(mut self) -> Self {
        self.supports_start_session = true;
        self
    }

    /// Declares `supports_resume_session: true`.
    pub(crate) fn resume_capable(mut self) -> Self {
        self.supports_resume_session = true;
        self
    }

    /// Declares `supports_restart_session: true`.
    pub(crate) fn restart_capable(mut self) -> Self {
        self.supports_restart_session = true;
        self
    }

    /// Declares `supports_model_selection: true`.
    pub(crate) fn model_capable(mut self) -> Self {
        self.supports_model_selection = true;
        self
    }

    pub(crate) fn with_models(self, models: Vec<panoptes_dash_protocol::ModelOption>) -> Self {
        *lock(&self.models) = models;
        self
    }

    pub(crate) fn set_quotas(&self, quotas: Vec<ProviderQuota>) {
        *lock(&self.quotas) = quotas;
    }

    pub(crate) fn with_quotas(self, quotas: Vec<ProviderQuota>) -> Self {
        *lock(&self.quotas) = quotas;
        self
    }

    pub(crate) fn with_sessions(self, sessions: Vec<SessionSnapshot>) -> Self {
        *lock(&self.sessions) = sessions;
        self
    }

    pub(crate) fn with_links(self, links: Vec<SessionLink>) -> Self {
        *lock(&self.links) = links;
        self
    }

    pub(crate) fn with_conversation(self, conversation: Conversation) -> Self {
        lock(&self.conversations).insert(conversation.session_id.clone(), conversation);
        self
    }

    pub(crate) fn set_sessions(&self, sessions: Vec<SessionSnapshot>) {
        *lock(&self.sessions) = sessions;
    }

    pub(crate) fn set_links(&self, links: Vec<SessionLink>) {
        *lock(&self.links) = links;
    }

    pub(crate) fn sent(&self) -> Vec<SentMessage> {
        lock(&self.sent).clone()
    }

    pub(crate) fn started(&self) -> Vec<StartSessionParams> {
        lock(&self.started).clone()
    }

    pub(crate) fn started_options(&self) -> Vec<LaunchOptions> {
        lock(&self.started_options).clone()
    }

    /// The sessions handed to `resume_session`, in order.
    pub(crate) fn resumed(&self) -> Vec<SessionSnapshot> {
        lock(&self.resumed).clone()
    }

    pub(crate) fn resumed_options(&self) -> Vec<LaunchOptions> {
        lock(&self.resumed_options).clone()
    }

    pub(crate) fn restarted(&self) -> Vec<(SessionSnapshot, Option<String>)> {
        lock(&self.restarted).clone()
    }

    pub(crate) fn restarted_options(&self) -> Vec<LaunchOptions> {
        lock(&self.restarted_options).clone()
    }

    pub(crate) fn set_models(&self) -> Vec<(SessionSnapshot, String)> {
        lock(&self.set_models).clone()
    }

    pub(crate) fn set_titles(&self) -> Vec<(SessionSnapshot, String)> {
        lock(&self.set_titles).clone()
    }

    fn receipt(&self, default: String) -> Option<String> {
        Some(lock(&self.receipt).clone().unwrap_or(default))
    }

    pub(crate) fn was_shut_down(&self) -> bool {
        self.shutdown_called.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl AgentAdapter for FakeAdapter {
    fn manifest(&self) -> ProviderManifest {
        ProviderManifest {
            agent_id: self.agent_id.clone(),
            display_name: self.agent_id.clone(),
            protocol_version: PROTOCOL_VERSION.into(),
            supports_poll: self.supports_poll,
            supports_push: true,
            supports_send_message: self.supports_send_message,
            supports_start_session: self.supports_start_session,
            supports_resume_session: self.supports_resume_session,
            supports_restart_session: self.supports_restart_session,
            supports_model_selection: self.supports_model_selection,
            supports_set_title: self.supports_set_title,
        }
    }

    async fn poll_sessions(&self, _ctx: &PollContext) -> AdapterResult<Vec<SessionSnapshot>> {
        let delay = *lock(&self.poll_delay);
        self.session_polls.call(delay).await;
        assert!(
            !self.poll_panics.swap(false, Ordering::SeqCst),
            "scripted panic"
        );
        let gate = lock(&self.poll_gate).clone();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        if let Some(err) = lock(&self.poll_error).clone() {
            return Err(AdapterError::other(err));
        }
        Ok(lock(&self.sessions).clone())
    }

    async fn poll_links(
        &self,
        _ctx: &PollContext,
        _sessions: &[SessionSnapshot],
    ) -> AdapterResult<Vec<SessionLink>> {
        let delay = *lock(&self.links_delay);
        self.link_polls.call(delay).await;
        if let Some(err) = lock(&self.links_error).clone() {
            return Err(AdapterError::other(err));
        }
        Ok(lock(&self.links).clone())
    }

    async fn poll_quota(&self) -> AdapterResult<Vec<ProviderQuota>> {
        let delay = *lock(&self.quota_delay);
        self.quota_polls.call(delay).await;
        assert!(
            !self.quota_panics.swap(false, Ordering::SeqCst),
            "scripted panic"
        );
        if let Some(err) = lock(&self.quota_error).clone() {
            return Err(AdapterError::other(err));
        }
        Ok(lock(&self.quotas).clone())
    }

    async fn get_conversation(&self, session_id: &str) -> AdapterResult<Conversation> {
        if let Some(err) = lock(&self.conversation_error).clone() {
            return Err(AdapterError::other(err));
        }
        Ok(lock(&self.conversations)
            .get(session_id)
            .cloned()
            .unwrap_or_else(|| Conversation::empty(&self.agent_id, session_id)))
    }

    async fn send_message(
        &self,
        session: &SessionSnapshot,
        message: &SanitizedMessage,
        from: Option<&SessionEndpoint>,
    ) -> AdapterResult<SendMessageResult> {
        lock(&self.sent).push(SentMessage {
            session: session.clone(),
            message: message.as_str().into(),
            from: from.cloned(),
        });
        match lock(&self.send_failure).clone() {
            Some(SendFailure::Typed(err)) => Err(err.into()),
            Some(SendFailure::Untyped(msg)) => Err(AdapterError::other(msg)),
            Some(SendFailure::NotOk(note)) => Ok(SendMessageResult {
                ok: false,
                delivery: Some(note),
            }),
            None => Ok(SendMessageResult {
                ok: true,
                delivery: self.receipt(format!("fake:{}:{message}", session.session_id)),
            }),
        }
    }

    async fn start_session(
        &self,
        params: &StartSessionParams,
        options: &LaunchOptions,
    ) -> AdapterResult<StartSessionResult> {
        let mut started = lock(&self.started);
        started.push(params.clone());
        let index = started.len();
        drop(started);
        lock(&self.started_options).push(*options);
        match lock(&self.start_failure).clone() {
            Some(StartFailure::Typed(err)) => Err(err.into()),
            Some(StartFailure::Untyped(msg)) => Err(AdapterError::other(msg)),
            Some(StartFailure::NotOk(note)) => Ok(StartSessionResult {
                ok: false,
                session_id: None,
                launch: Some(note),
            }),
            None => Ok(StartSessionResult {
                ok: true,
                session_id: Some(format!("started-{index}")),
                launch: self.receipt(format!("fake:{}", self.agent_id)),
            }),
        }
    }

    async fn resume_session(
        &self,
        session: &SessionSnapshot,
        _model: Option<&str>,
        options: &LaunchOptions,
    ) -> AdapterResult<ResumeSessionResult> {
        lock(&self.resumed).push(session.clone());
        lock(&self.resumed_options).push(*options);
        match lock(&self.resume_failure).clone() {
            Some(ResumeFailure::Typed(err)) => Err(err.into()),
            Some(ResumeFailure::Untyped(msg)) => Err(AdapterError::other(msg)),
            Some(ResumeFailure::NotOk(note)) => Ok(ResumeSessionResult {
                ok: false,
                launch: Some(note),
            }),
            None => Ok(ResumeSessionResult {
                ok: true,
                launch: self.receipt(format!("fake:resumed:{}", session.session_id)),
            }),
        }
    }

    async fn restart_session(
        &self,
        session: &SessionSnapshot,
        model: Option<&str>,
        options: &LaunchOptions,
    ) -> AdapterResult<panoptes_dash_protocol::RestartSessionResult> {
        lock(&self.restarted).push((session.clone(), model.map(str::to_string)));
        lock(&self.restarted_options).push(*options);
        Ok(panoptes_dash_protocol::RestartSessionResult {
            ok: true,
            launch: self.receipt(format!("fake:restarted:{}", session.session_id)),
        })
    }

    async fn list_models(&self) -> AdapterResult<Vec<panoptes_dash_protocol::ModelOption>> {
        Ok(lock(&self.models).clone())
    }

    async fn set_model(
        &self,
        session: &SessionSnapshot,
        model: &str,
    ) -> AdapterResult<panoptes_dash_protocol::SetModelResult> {
        lock(&self.set_models).push((session.clone(), model.to_string()));
        Ok(panoptes_dash_protocol::SetModelResult {
            ok: true,
            detail: self.receipt(format!("fake:model:{}:{model}", session.session_id)),
        })
    }

    async fn set_title(
        &self,
        session: &SessionSnapshot,
        title: &str,
    ) -> AdapterResult<panoptes_dash_protocol::SetTitleResult> {
        lock(&self.set_titles).push((session.clone(), title.to_string()));
        Ok(panoptes_dash_protocol::SetTitleResult {
            ok: true,
            detail: self.receipt(format!("fake:title:{}:{title}", session.session_id)),
        })
    }

    fn not_running(&self) -> Option<String> {
        lock(&self.stopped).clone()
    }

    async fn shutdown(&self) {
        self.shutdown_called.store(true, Ordering::SeqCst);
    }
}
