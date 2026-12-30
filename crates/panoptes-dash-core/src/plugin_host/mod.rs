//! Host for 3rd-party coding-agent plugins speaking JSON-RPC 2.0 over stdio.
//!
//! [`StdioPluginAdapter`] starts a plugin process, performs `agent.handshake`, and exposes the
//! plugin as an [`AgentAdapter`]. Notifications the plugin pushes on its own are forwarded to
//! the channel given at spawn time, normally the engine's bounded
//! [`ingest_sender`](crate::engine::DashboardEngine::ingest_sender). When that channel is full
//! the host waits for room (it drops no notification for lack of it) and meanwhile stops
//! reading the plugin's stdout, which pushes back on the plugin.
//!
//! # Behaviour towards plugins
//!
//! * **Malformed output is skipped.** Lines on the plugin's stdout that are not JSON-RPC
//!   replies or known notifications are logged at `warn` level and ignored; they never stop
//!   the plugin or fail a call. Replies that arrive after their call timed out are dropped.
//! * **Output is bounded.** A line of more than 64 MiB is skipped without being held in memory.
//!   The call it answers fails with [`TransportError::ReplyTooLong`], or times out when the
//!   start of the line does not tell which call that is.
//! * **Plugins speak for their own agent only.** Notifications about an agent other than the one
//!   in the plugin's manifest are logged and dropped (see `push_gate.rs`), and a plugin that
//!   claims the `agent_id` of a registered adapter is refused with
//!   [`PluginHostError::AgentIdTaken`].
//! * **Missing methods are features turned off.** A `-32601` (*Method not found*) reply to
//!   `agent.list_links` or `agent.get_conversation` yields no links or an empty transcript.
//! * **Messages go through the plugin only.** `agent.send_message` is called only when the
//!   manifest sets `supports_send_message`; a `-32601` reply is
//!   [`SendError::Unsupported`]. The host never types into a terminal on a plugin's behalf,
//!   because it cannot trust the PID a plugin reports. Messages arrive already validated by
//!   the engine's send path, so the host does not check them again.
//! * **Sessions are started and resumed by the plugin.** `agent.start_session` and
//!   `agent.resume_session` are called only when the manifest sets `supports_start_session`
//!   or `supports_resume_session`; a `-32601` reply is [`StartSessionError::Unsupported`] or
//!   [`ResumeSessionError::Unsupported`].
//! * **Slow plugins cannot block the host.** A call's timeout includes the time the plugin
//!   takes to read the request, so a plugin that stops reading its stdin makes calls time out
//!   and no more. A request that has not started to reach the plugin when its call times out or
//!   is cancelled is never sent.
//! * **A plugin that stops is started again**, with [`OnExit::Restart`], after a growing delay and
//!   a limited number of times (see `supervisor.rs`). It has stopped when its process exits or
//!   closes its stdout. Until it is back, its sessions are closed and calls fail at once with
//!   [`CallError::Stopped`]. No call is ever repeated: a message or a launch that was under way
//!   fails, and it is up to the user to try again. The new process must report the same
//!   `agent_id`, and gets no capability that the first one did not have.
//! * **Shutdown is `agent.shutdown`, then the end of stdin.** A plugin that has not exited
//!   shortly after that is killed. Every process is reaped, however it ends.
//! * **stderr is discarded**, so plugin logs cannot corrupt the TUI.
//!
//! Starting a plugin fails with a [`PluginHostError`]. Adapter calls fail with an
//! [`AdapterError`]: [`AdapterError::Plugin`] carries the [`CallError`] (an [`RpcError`] when
//! the plugin answered with an error, a [`TransportError`] when no usable answer arrived, a
//! [`PluginStopped`] when the plugin was not running),
//! [`AdapterError::Send`] the [`SendError`] of a failed delivery, and
//! [`AdapterError::StartSession`] / [`AdapterError::ResumeSession`] a failed launch.

mod discovery;
mod error;
mod lines;
mod process;
mod push_gate;
mod rpc;
mod supervisor;

#[cfg(test)]
mod fake_plugin;
#[cfg(test)]
mod restart_tests;
#[cfg(test)]
mod tests;

pub use discovery::{default_plugin_dir, discover_plugin_executables};
pub use error::{PluginHostError, PluginStopped};
pub use process::PluginCommand;
pub use rpc::{CallError, RpcError, TransportError};
pub use supervisor::OnExit;

use crate::adapter::{
    AdapterError, AdapterRegistry, AdapterResult, AgentAdapter, LaunchOptions, PollContext,
};
use crate::error::{
    RestartSessionError, ResumeSessionError, SendError, SetModelError, SetTitleError,
    StartSessionError, error_chain,
};
use crate::terminal::SanitizedMessage;
use async_trait::async_trait;
use panoptes_dash_protocol::{
    GetConversationParams, GetConversationResult, ListLinksResult, ListModelsResult,
    ListSessionsParams, ListSessionsResult, ModelOption, PluginNotification, ProviderManifest,
    RestartSessionParams, RestartSessionResult, ResumeSessionParams, ResumeSessionResult,
    SendMessageParams, SendMessageResult, SessionConversation, SessionEndpoint, SessionLink,
    SessionSnapshot, SetModelParams, SetModelResult, SetTitleParams, SetTitleResult,
    StartSessionParams, StartSessionResult, methods,
};
use process::PluginProcess;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use supervisor::{Connection, RestartPolicy, Supervisor};
use tokio::sync::{Mutex, mpsc, watch};
use tokio::task::JoinHandle;
use tracing::warn;

/// How long the host waits for each kind of call.
#[derive(Debug, Clone, Copy)]
struct Timeouts {
    handshake: Duration,
    /// `agent.list_sessions` and `agent.list_links`, each.
    poll: Duration,
    conversation: Duration,
    send: Duration,
    start_session: Duration,
    resume_session: Duration,
    /// For the `agent.shutdown` reply, then again for the process to exit.
    shutdown: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(3),
            poll: Duration::from_millis(800),
            conversation: Duration::from_millis(1500),
            send: Duration::from_secs(3),
            start_session: Duration::from_secs(5),
            resume_session: Duration::from_secs(5),
            shutdown: Duration::from_millis(250),
        }
    }
}

/// Wraps a 3rd-party plugin as a standard [`AgentAdapter`].
///
/// The plugin's process is looked after by a task of its own, which also restarts it if
/// [`OnExit::Restart`] was asked for. [`AgentAdapter::shutdown`] ends both; dropping the adapter
/// kills the process.
pub struct StdioPluginAdapter {
    connection: Arc<Connection>,
    label: String,
    timeouts: Timeouts,
    /// Tells the supervisor to shut the plugin down. Closed when the adapter is dropped.
    stop: watch::Sender<bool>,
    /// `None` once it has ended.
    supervisor: Mutex<Option<JoinHandle<()>>>,
}

impl StdioPluginAdapter {
    /// Spawns a user-supplied `--plugin` value (see [`PluginCommand::from_cli_arg`]) and
    /// performs `agent.handshake`.
    pub async fn spawn(
        command: &str,
        registered: &AdapterRegistry,
        event_tx: mpsc::Sender<PluginNotification>,
        on_exit: OnExit,
    ) -> Result<Self, PluginHostError> {
        let command = PluginCommand::from_cli_arg(command);
        Self::spawn_command(command, registered, event_tx, on_exit).await
    }

    /// Spawns a discovered plugin executable directly, without a shell, and performs
    /// `agent.handshake`.
    pub async fn spawn_executable(
        path: &Path,
        registered: &AdapterRegistry,
        event_tx: mpsc::Sender<PluginNotification>,
        on_exit: OnExit,
    ) -> Result<Self, PluginHostError> {
        let command = PluginCommand::Executable(path.to_path_buf());
        Self::spawn_command(command, registered, event_tx, on_exit).await
    }

    /// Spawns `command`, performs `agent.handshake`, and routes the plugin's notifications to
    /// `event_tx`. The process is killed if the handshake fails or the adapter is dropped, and
    /// `on_exit` says what happens when it stops by itself later on.
    ///
    /// A plugin whose manifest claims the `agent_id` of an adapter in `registered` is shut down
    /// and refused with [`PluginHostError::AgentIdTaken`], and none of its notifications are
    /// routed: under that id they would pass for the other adapter's.
    pub async fn spawn_command(
        command: PluginCommand,
        registered: &AdapterRegistry,
        event_tx: mpsc::Sender<PluginNotification>,
        on_exit: OnExit,
    ) -> Result<Self, PluginHostError> {
        let timeouts = Timeouts::default();
        Self::start(command, registered, event_tx, timeouts, on_exit.into()).await
    }

    async fn start(
        command: PluginCommand,
        registered: &AdapterRegistry,
        event_tx: mpsc::Sender<PluginNotification>,
        timeouts: Timeouts,
        restarts: RestartPolicy,
    ) -> Result<Self, PluginHostError> {
        let label = command.to_string();
        let mut process = PluginProcess::spawn(&command, event_tx.clone())?;
        let id_is_free = |manifest: &ProviderManifest| match registered.find(&manifest.agent_id) {
            None => Ok(()),
            Some(_) => Err(PluginHostError::AgentIdTaken {
                plugin: label.clone(),
                agent_id: manifest.agent_id.clone(),
            }),
        };
        let manifest = process.handshake(&timeouts, id_is_free).await?;

        let supervisor = Supervisor::new(command, process, manifest, event_tx, timeouts);
        let connection = supervisor.connection();
        let (stop, stopping) = watch::channel(false);
        let supervisor = tokio::spawn(supervisor.run(restarts, stopping));
        Ok(Self {
            connection,
            label,
            timeouts,
            stop,
            supervisor: Mutex::new(Some(supervisor)),
        })
    }

    /// Calls the running process. Fails at once while there is none.
    async fn call(
        &self,
        method: &str,
        params: Option<serde_json::Value>,
        timeout: Duration,
    ) -> Result<serde_json::Value, CallError> {
        let rpc = self.connection.rpc()?;
        rpc.call(method, params, timeout).await
    }

    fn decode<T: DeserializeOwned>(
        &self,
        method: &str,
        raw: serde_json::Value,
    ) -> AdapterResult<T> {
        serde_json::from_value(raw).map_err(|source| AdapterError::InvalidData {
            context: format!("invalid `{method}` result from plugin `{}`", self.label),
            source,
        })
    }

    fn encode<T: Serialize>(method: &str, params: &T) -> AdapterResult<serde_json::Value> {
        serde_json::to_value(params).map_err(|source| AdapterError::InvalidData {
            context: format!("cannot encode `{method}` params"),
            source,
        })
    }

    fn empty_conversation(&self, session_id: &str) -> SessionConversation {
        SessionConversation {
            agent_id: self.manifest().agent_id,
            session_id: session_id.to_string(),
            messages: Vec::new(),
        }
    }

    fn unsupported(&self) -> AdapterError {
        SendError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into()
    }

    fn start_unsupported(&self) -> AdapterError {
        StartSessionError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into()
    }

    fn resume_unsupported(&self) -> AdapterError {
        ResumeSessionError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into()
    }

    fn restart_unsupported(&self) -> AdapterError {
        RestartSessionError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into()
    }

    fn model_unsupported(&self) -> AdapterError {
        SetModelError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into()
    }

    fn title_unsupported(&self) -> AdapterError {
        SetTitleError::Unsupported {
            agent_id: self.manifest().agent_id,
        }
        .into()
    }
}

#[async_trait]
impl AgentAdapter for StdioPluginAdapter {
    fn manifest(&self) -> ProviderManifest {
        self.connection.manifest()
    }

    async fn poll_sessions(&self, ctx: &PollContext) -> AdapterResult<Vec<SessionSnapshot>> {
        // First, so that a plugin that is not polled is reported too when it has stopped.
        self.connection.ensure_running().map_err(CallError::from)?;
        if !self.manifest().supports_poll {
            return Ok(Vec::new());
        }
        let params = Self::encode(
            methods::LIST_SESSIONS,
            &ListSessionsParams {
                recent_hours: ctx.recent_hours,
            },
        )?;
        let raw = self
            .call(methods::LIST_SESSIONS, Some(params), self.timeouts.poll)
            .await?;
        let result: ListSessionsResult = self.decode(methods::LIST_SESSIONS, raw)?;
        Ok(result.sessions)
    }

    async fn poll_links(
        &self,
        _ctx: &PollContext,
        _sessions: &[SessionSnapshot],
    ) -> AdapterResult<Vec<SessionLink>> {
        if !self.manifest().supports_poll {
            return Ok(Vec::new());
        }
        let reply = self
            .call(methods::LIST_LINKS, None, self.timeouts.poll)
            .await;
        match reply {
            Ok(raw) => Ok(self
                .decode::<ListLinksResult>(methods::LIST_LINKS, raw)?
                .links),
            Err(err) if err.is_method_not_found() => Ok(Vec::new()),
            Err(err) => Err(err.into()),
        }
    }

    async fn get_conversation(&self, session_id: &str) -> AdapterResult<SessionConversation> {
        if !self.manifest().supports_poll {
            return Ok(self.empty_conversation(session_id));
        }
        let params = Self::encode(
            methods::GET_CONVERSATION,
            &GetConversationParams {
                session_id: session_id.to_string(),
            },
        )?;
        let reply = self
            .call(
                methods::GET_CONVERSATION,
                Some(params),
                self.timeouts.conversation,
            )
            .await;
        match reply {
            Ok(raw) => {
                let result: GetConversationResult = self.decode(methods::GET_CONVERSATION, raw)?;
                Ok(result.conversation)
            }
            Err(err) if err.is_method_not_found() => Ok(self.empty_conversation(session_id)),
            Err(err) => Err(err.into()),
        }
    }

    /// Delivers `message` through `agent.send_message`.
    ///
    /// Fails with [`SendError::Unsupported`] when the manifest does not set
    /// `supports_send_message` (the plugin is not called) or the plugin answers `-32601`, and
    /// with [`SendError::Delivery`] when the call fails otherwise.
    async fn send_message(
        &self,
        session: &SessionSnapshot,
        message: &SanitizedMessage,
        from: Option<&SessionEndpoint>,
    ) -> AdapterResult<SendMessageResult> {
        if !self.manifest().supports_send_message {
            return Err(self.unsupported());
        }
        let params = Self::encode(
            methods::SEND_MESSAGE,
            &SendMessageParams {
                session_id: session.session_id.clone(),
                message: message.as_str().to_string(),
                from: from.cloned(),
            },
        )?;
        let reply = match self
            .call(methods::SEND_MESSAGE, Some(params), self.timeouts.send)
            .await
        {
            Ok(raw) => self.decode::<SendMessageResult>(methods::SEND_MESSAGE, raw),
            Err(err) if err.is_method_not_found() => return Err(self.unsupported()),
            Err(err) => Err(err.into()),
        };
        reply.map_err(|err| SendError::Delivery(error_chain(&err)).into())
    }

    /// Starts a new session through `agent.start_session`.
    ///
    /// Fails with [`StartSessionError::Unsupported`] when the manifest does not set
    /// `supports_start_session` (the plugin is not called) or the plugin answers `-32601`, and
    /// with [`StartSessionError::Launch`] when the call fails otherwise.
    async fn start_session(
        &self,
        params: &StartSessionParams,
        _options: &LaunchOptions,
    ) -> AdapterResult<StartSessionResult> {
        if !self.manifest().supports_start_session {
            return Err(self.start_unsupported());
        }
        let encoded = Self::encode(methods::START_SESSION, params)?;
        let reply = match self
            .call(
                methods::START_SESSION,
                Some(encoded),
                self.timeouts.start_session,
            )
            .await
        {
            Ok(raw) => self.decode::<StartSessionResult>(methods::START_SESSION, raw),
            Err(err) if err.is_method_not_found() => return Err(self.start_unsupported()),
            Err(err) => Err(err.into()),
        };
        reply.map_err(|err| StartSessionError::Launch(error_chain(&err)).into())
    }

    /// Reopens a closed session through `agent.resume_session`.
    ///
    /// Fails with [`ResumeSessionError::Unsupported`] when the manifest does not set
    /// `supports_resume_session` (the plugin is not called) or the plugin answers `-32601`,
    /// and with [`ResumeSessionError::Launch`] when the call fails otherwise.
    async fn resume_session(
        &self,
        session: &SessionSnapshot,
        model: Option<&str>,
        _options: &LaunchOptions,
    ) -> AdapterResult<ResumeSessionResult> {
        if !self.manifest().supports_resume_session {
            return Err(self.resume_unsupported());
        }
        let params = Self::encode(
            methods::RESUME_SESSION,
            &ResumeSessionParams {
                session_id: session.session_id.clone(),
                model: model.map(str::to_string),
            },
        )?;
        let reply = match self
            .call(
                methods::RESUME_SESSION,
                Some(params),
                self.timeouts.resume_session,
            )
            .await
        {
            Ok(raw) => self.decode::<ResumeSessionResult>(methods::RESUME_SESSION, raw),
            Err(err) if err.is_method_not_found() => return Err(self.resume_unsupported()),
            Err(err) => Err(err.into()),
        };
        reply.map_err(|err| ResumeSessionError::Launch(error_chain(&err)).into())
    }

    async fn restart_session(
        &self,
        session: &SessionSnapshot,
        model: Option<&str>,
        _options: &LaunchOptions,
    ) -> AdapterResult<RestartSessionResult> {
        if !self.manifest().supports_restart_session {
            return Err(self.restart_unsupported());
        }
        let params = Self::encode(
            methods::RESTART_SESSION,
            &RestartSessionParams {
                session_id: session.session_id.clone(),
                model: model.map(str::to_string),
            },
        )?;
        let reply = match self
            .call(
                methods::RESTART_SESSION,
                Some(params),
                self.timeouts.resume_session,
            )
            .await
        {
            Ok(raw) => self.decode::<RestartSessionResult>(methods::RESTART_SESSION, raw),
            Err(err) if err.is_method_not_found() => return Err(self.restart_unsupported()),
            Err(err) => Err(err.into()),
        };
        reply.map_err(|err| RestartSessionError::Launch(error_chain(&err)).into())
    }

    async fn list_models(&self) -> AdapterResult<Vec<ModelOption>> {
        let reply = self
            .call(methods::LIST_MODELS, None, self.timeouts.conversation)
            .await;
        match reply {
            Ok(raw) => Ok(self
                .decode::<ListModelsResult>(methods::LIST_MODELS, raw)?
                .models),
            Err(err) if err.is_method_not_found() => Ok(Vec::new()),
            Err(err) => Err(err.into()),
        }
    }

    async fn set_model(
        &self,
        session: &SessionSnapshot,
        model: &str,
    ) -> AdapterResult<SetModelResult> {
        if !self.manifest().supports_model_selection {
            return Err(self.model_unsupported());
        }
        let params = Self::encode(
            methods::SET_MODEL,
            &SetModelParams {
                session_id: session.session_id.clone(),
                model: model.to_string(),
            },
        )?;
        let reply = match self
            .call(methods::SET_MODEL, Some(params), self.timeouts.send)
            .await
        {
            Ok(raw) => self.decode::<SetModelResult>(methods::SET_MODEL, raw),
            Err(err) if err.is_method_not_found() => return Err(self.model_unsupported()),
            Err(err) => Err(err.into()),
        };
        reply.map_err(|err| SetModelError::Failed(error_chain(&err)).into())
    }

    async fn set_title(
        &self,
        session: &SessionSnapshot,
        title: &str,
    ) -> AdapterResult<SetTitleResult> {
        if !self.manifest().supports_set_title {
            return Err(self.title_unsupported());
        }
        let params = Self::encode(
            methods::SET_TITLE,
            &SetTitleParams {
                session_id: session.session_id.clone(),
                title: title.to_string(),
            },
        )?;
        let reply = match self
            .call(methods::SET_TITLE, Some(params), self.timeouts.send)
            .await
        {
            Ok(raw) => self.decode::<SetTitleResult>(methods::SET_TITLE, raw),
            Err(err) if err.is_method_not_found() => return Err(self.title_unsupported()),
            Err(err) => Err(err.into()),
        };
        reply.map_err(|err| SetTitleError::Failed(error_chain(&err)).into())
    }

    fn not_running(&self) -> Option<String> {
        match self.connection.rpc() {
            Err(stopped) => Some(stopped.to_string()),
            // Its supervisor has not found out why yet.
            Ok(rpc) if rpc.is_closed() => Some("plugin stopped".to_string()),
            Ok(_) => None,
        }
    }

    async fn shutdown(&self) {
        self.stop.send_replace(true);
        // Held while waiting, so that a second call does not return before the plugin has ended.
        let mut supervisor = self.supervisor.lock().await;
        if let Some(task) = supervisor.as_mut()
            && let Err(err) = task.await
        {
            warn!(plugin = %self.label, error = %err, "the plugin's task failed");
        }
        *supervisor = None;
    }
}
