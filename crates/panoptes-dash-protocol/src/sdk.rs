//! SDK for writing coding-agent plugins that serve the dashboard over stdio JSON-RPC 2.0.
//!
//! Implement [`PluginHandler`] and pass it to [`run_stdio_plugin`]. The loop reads one
//! request per line from stdin and writes one reply per line to stdout:
//!
//! * a line that is not JSON gets a `-32700` *Parse error* reply;
//! * JSON that is not a valid request object (no `method`, an `id` that is not an unsigned
//!   integer, `jsonrpc` other than `"2.0"`, a batch array) gets `-32600` *Invalid Request*;
//!   both replies carry `"id": null` when the request's id cannot be read;
//! * missing or malformed `params` get `-32602` *Invalid params*, for every method that takes
//!   parameters (methods without parameters ignore `params`);
//! * an unknown method gets `-32601` *Method not found*;
//! * a handler failure gets the code of the returned [`PluginError`];
//! * blank lines, and messages without an `id` (JSON-RPC notifications), are never answered.
//!
//! Replies and the notifications sent through [`NotificationEmitter`]s share one writer. Each
//! message is serialized to a complete line first, then written and flushed under a single
//! lock, so lines written from background threads never interleave with replies.

use crate::{
    GetConversationParams, GetConversationResult, JsonRpcError, JsonRpcNotificationEnvelope,
    JsonRpcRequest, JsonRpcResponse, ListLinksResult, ListModelsResult, ListSessionsParams,
    ListSessionsResult, ModelOption, PluginNotification, ProviderManifest, RestartSessionParams,
    RestartSessionResult, ResumeSessionParams, ResumeSessionResult, SendMessageParams,
    SendMessageResult, SessionConversation, SessionLink, SessionSnapshot, SetModelParams,
    SetModelResult, SetTitleParams, SetTitleResult, ShutdownResult, StartSessionParams,
    StartSessionResult, error_codes, methods,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::fmt;
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex, OnceLock};

/// Failure reported by a [`PluginHandler`] method; sent to the dashboard as a JSON-RPC error.
///
/// ```
/// use panoptes_dash_protocol::error_codes;
/// use panoptes_dash_protocol::sdk::PluginError;
///
/// let err = PluginError::failed("transcript store is offline");
/// assert_eq!(err.code(), error_codes::SERVER_ERROR);
/// assert_eq!(err.to_string(), "transcript store is offline (JSON-RPC error -32000)");
///
/// let err = PluginError::invalid_params("unknown session 's-9'")
///     .with_data(serde_json::json!({ "session_id": "s-9" }));
/// assert_eq!(err.code(), error_codes::INVALID_PARAMS);
/// assert!(err.data().is_some());
/// ```
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message} (JSON-RPC error {code})")]
pub struct PluginError {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl PluginError {
    /// Creates an error with an explicit JSON-RPC `code`; see [`error_codes`].
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// A generic handler failure ([`error_codes::SERVER_ERROR`]).
    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(error_codes::SERVER_ERROR, message)
    }

    /// The request's parameters are unusable ([`error_codes::INVALID_PARAMS`]).
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(error_codes::INVALID_PARAMS, message)
    }

    /// The plugin does not implement `method` ([`error_codes::METHOD_NOT_FOUND`]).
    ///
    /// The dashboard reads this code as "feature not available", not as a failure.
    pub fn method_not_found(method: &str) -> Self {
        Self::new(
            error_codes::METHOD_NOT_FOUND,
            format!("Method not found: {method}"),
        )
    }

    /// The plugin failed internally ([`error_codes::INTERNAL_ERROR`]).
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(error_codes::INTERNAL_ERROR, message)
    }

    /// Attaches structured detail, sent as the JSON-RPC error's `data`.
    #[must_use]
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    /// JSON-RPC error code.
    pub fn code(&self) -> i64 {
        self.code
    }

    /// Human-readable description.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Structured detail, if any.
    pub fn data(&self) -> Option<&Value> {
        self.data.as_ref()
    }
}

impl From<PluginError> for JsonRpcError {
    fn from(err: PluginError) -> Self {
        Self {
            code: err.code,
            message: err.message,
            data: err.data,
        }
    }
}

/// Trait implemented by 3rd-party coding-agent plugins.
///
/// Only [`manifest`](Self::manifest) and [`list_sessions`](Self::list_sessions) are required.
/// See the [crate documentation](crate) for a complete example.
pub trait PluginHandler {
    /// Returns metadata identifying the coding agent provider (`agent.handshake`).
    fn manifest(&self) -> ProviderManifest;

    /// Returns current session snapshots for this coding agent (`agent.list_sessions`).
    fn list_sessions(
        &mut self,
        params: ListSessionsParams,
    ) -> Result<Vec<SessionSnapshot>, PluginError>;

    /// Returns observed communication links between sessions (`agent.list_links`).
    ///
    /// Defaults to no links.
    fn list_links(&mut self) -> Result<Vec<SessionLink>, PluginError> {
        Ok(Vec::new())
    }

    /// Returns the full transcript of a session (`agent.get_conversation`).
    ///
    /// Defaults to an empty transcript.
    fn get_conversation(
        &mut self,
        params: GetConversationParams,
    ) -> Result<SessionConversation, PluginError> {
        Ok(SessionConversation {
            agent_id: self.manifest().agent_id,
            session_id: params.session_id,
            messages: Vec::new(),
        })
    }

    /// Delivers a user message to a session (`agent.send_message`).
    ///
    /// Defaults to [`PluginError::method_not_found`]. Plugins that override it must also set
    /// [`ProviderManifest::supports_send_message`]; the dashboard never calls this otherwise.
    fn send_message(
        &mut self,
        _params: SendMessageParams,
    ) -> Result<SendMessageResult, PluginError> {
        Err(PluginError::method_not_found(methods::SEND_MESSAGE))
    }

    /// Starts a new coding-agent session (`agent.start_session`).
    ///
    /// Defaults to [`PluginError::method_not_found`]. Plugins that override it must also set
    /// [`ProviderManifest::supports_start_session`]; the dashboard never calls this otherwise.
    fn start_session(
        &mut self,
        _params: StartSessionParams,
    ) -> Result<StartSessionResult, PluginError> {
        Err(PluginError::method_not_found(methods::START_SESSION))
    }

    /// Reopens one of the plugin's closed sessions (`agent.resume_session`), for example by
    /// running the agent's own "resume conversation" command in a new terminal.
    ///
    /// The dashboard only asks for sessions the plugin itself last reported as closed.
    /// Defaults to [`PluginError::method_not_found`]. Plugins that override it must also set
    /// [`ProviderManifest::supports_resume_session`]; the dashboard never calls this otherwise.
    fn resume_session(
        &mut self,
        _params: ResumeSessionParams,
    ) -> Result<ResumeSessionResult, PluginError> {
        Err(PluginError::method_not_found(methods::RESUME_SESSION))
    }

    /// Restarts one of the plugin's sessions (`agent.restart_session`), stopping any running
    /// process and reopening the session (optionally with a new model).
    ///
    /// Defaults to [`PluginError::method_not_found`]. Plugins that override it must also set
    /// [`ProviderManifest::supports_restart_session`]; the dashboard never calls this otherwise.
    fn restart_session(
        &mut self,
        _params: RestartSessionParams,
    ) -> Result<RestartSessionResult, PluginError> {
        Err(PluginError::method_not_found(methods::RESTART_SESSION))
    }

    /// Lists available models for this provider (`agent.list_models`).
    ///
    /// Defaults to an empty list.
    fn list_models(&mut self) -> Result<Vec<ModelOption>, PluginError> {
        Ok(Vec::new())
    }

    /// Changes the model of a live session (`agent.set_model`).
    ///
    /// Defaults to [`PluginError::method_not_found`]. Plugins that override it must also set
    /// [`ProviderManifest::supports_model_selection`]; the dashboard never calls this otherwise.
    fn set_model(&mut self, _params: SetModelParams) -> Result<SetModelResult, PluginError> {
        Err(PluginError::method_not_found(methods::SET_MODEL))
    }

    /// Sets a concise functional title (at most 5 words) for a session (`agent.set_title`).
    ///
    /// Defaults to [`PluginError::method_not_found`]. Plugins that override it must also set
    /// [`ProviderManifest::supports_set_title`]; the dashboard never calls this otherwise.
    fn set_title(&mut self, _params: SetTitleParams) -> Result<SetTitleResult, PluginError> {
        Err(PluginError::method_not_found(methods::SET_TITLE))
    }

    /// Called on `agent.shutdown`, before the reply is sent and the loop returns.
    fn on_shutdown(&mut self) {}
}

/// Thread-safe handle to a plugin's output stream, used to push notifications.
///
/// Clones share one writer, and the request loop writes its replies through the same writer,
/// so messages from different threads never interleave.
#[derive(Clone)]
pub struct NotificationEmitter {
    sink: LineSink,
}

impl fmt::Debug for NotificationEmitter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotificationEmitter")
            .finish_non_exhaustive()
    }
}

impl NotificationEmitter {
    /// Creates an emitter writing NDJSON lines to `writer`.
    ///
    /// Plugins normally use [`stdout_emitter`]; this constructor serves tests and custom
    /// transports (see [`run_plugin`]).
    pub fn from_writer<W: Write + Send + 'static>(writer: W) -> Self {
        Self {
            sink: LineSink::new(writer),
        }
    }

    /// Sends `notification` as one JSON-RPC 2.0 notification line.
    pub fn emit(&self, notification: PluginNotification) -> io::Result<()> {
        self.write_message(&JsonRpcNotificationEnvelope::new(notification))
    }

    /// Sends `agent.session_upsert`: adds `session` or replaces the dashboard's copy.
    pub fn upsert_session(&self, session: SessionSnapshot) -> io::Result<()> {
        self.emit(PluginNotification::SessionUpsert { session })
    }

    /// Sends `agent.session_remove`: the dashboard forgets the session.
    pub fn remove_session(
        &self,
        agent_id: impl Into<String>,
        session_id: impl Into<String>,
    ) -> io::Result<()> {
        self.emit(PluginNotification::SessionRemove {
            agent_id: agent_id.into(),
            session_id: session_id.into(),
        })
    }

    /// Sends `agent.sessions_snapshot`: `sessions` replace every pushed session of the agent.
    pub fn snapshot(
        &self,
        agent_id: impl Into<String>,
        sessions: Vec<SessionSnapshot>,
    ) -> io::Result<()> {
        self.emit(PluginNotification::SessionsSnapshot {
            agent_id: agent_id.into(),
            sessions,
        })
    }

    /// Sends `agent.conversation_snapshot`: stores the session's full transcript.
    pub fn emit_conversation(&self, conversation: SessionConversation) -> io::Result<()> {
        self.emit(PluginNotification::ConversationSnapshot { conversation })
    }

    /// Sends `agent.links_snapshot`: `links` replace every pushed link of the agent.
    pub fn emit_links(
        &self,
        agent_id: impl Into<String>,
        links: Vec<SessionLink>,
    ) -> io::Result<()> {
        self.emit(PluginNotification::LinksSnapshot {
            agent_id: agent_id.into(),
            links,
        })
    }

    fn write_message<T: Serialize>(&self, message: &T) -> io::Result<()> {
        let mut line = serde_json::to_vec(message)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        line.push(b'\n');
        self.sink.write_line(&line)
    }
}

/// One writer shared by every clone of a [`NotificationEmitter`].
#[derive(Clone)]
struct LineSink(Arc<Mutex<Box<dyn Write + Send>>>);

impl LineSink {
    fn new<W: Write + Send + 'static>(writer: W) -> Self {
        Self(Arc::new(Mutex::new(Box::new(writer))))
    }

    /// The process-wide stdout sink: stdout is global, so it must have exactly one lock.
    fn stdout() -> Self {
        static STDOUT: OnceLock<LineSink> = OnceLock::new();
        STDOUT.get_or_init(|| Self::new(io::stdout())).clone()
    }

    /// Writes one complete line and flushes it while holding the lock.
    fn write_line(&self, line: &[u8]) -> io::Result<()> {
        let mut writer = self
            .0
            .lock()
            .map_err(|_| io::Error::other("plugin output lock poisoned"))?;
        writer.write_all(line)?;
        writer.flush()
    }
}

/// Returns an emitter that writes to stdout, for plugins that push from background threads.
///
/// Every call returns a handle to the same writer that [`run_stdio_plugin`] uses for replies.
pub fn stdout_emitter() -> NotificationEmitter {
    NotificationEmitter {
        sink: LineSink::stdout(),
    }
}

/// Serves `handler` over stdin and stdout until `agent.shutdown` or end of input.
///
/// Returns an error only if reading stdin or writing stdout fails.
pub fn run_stdio_plugin<H: PluginHandler>(handler: H) -> io::Result<()> {
    run_plugin(handler, io::stdin().lock(), &stdout_emitter())
}

/// Serves `handler` over any line-oriented transport until `agent.shutdown` or end of input.
///
/// [`run_stdio_plugin`] is this function applied to stdin and [`stdout_emitter`]. Replies are
/// written through `output`, so they share a lock with every clone of it.
///
/// ```
/// use panoptes_dash_protocol::sdk::{self, NotificationEmitter, PluginError, PluginHandler};
/// use panoptes_dash_protocol::{ListSessionsParams, ProviderManifest, SessionSnapshot};
///
/// struct Empty;
///
/// impl PluginHandler for Empty {
///     fn manifest(&self) -> ProviderManifest {
///         serde_json::from_str(r#"{"agent_id":"e","display_name":"E","protocol_version":"0.1.0"}"#)
///             .unwrap()
///     }
///
///     fn list_sessions(
///         &mut self,
///         _: ListSessionsParams,
///     ) -> Result<Vec<SessionSnapshot>, PluginError> {
///         Ok(Vec::new())
///     }
/// }
///
/// let input = concat!(
///     r#"{"jsonrpc":"2.0","id":1,"method":"agent.list_sessions"}"#,
///     "\n",
///     r#"{"jsonrpc":"2.0","id":2,"method":"agent.shutdown"}"#,
///     "\n",
/// );
/// sdk::run_plugin(Empty, input.as_bytes(), &NotificationEmitter::from_writer(std::io::sink()))
///     .unwrap();
/// ```
pub fn run_plugin<H: PluginHandler, R: BufRead>(
    mut handler: H,
    input: R,
    output: &NotificationEmitter,
) -> io::Result<()> {
    for line in input.split(b'\n') {
        match classify_line(&line?) {
            Incoming::Ignore => {}
            Incoming::Reject(response) => output.write_message(&response)?,
            Incoming::Request(request) => {
                let is_shutdown = request.method == methods::SHUTDOWN;
                output.write_message(&handle_request(&mut handler, request))?;
                if is_shutdown {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Dispatches one request to `handler` and builds the reply.
///
/// This is the dispatcher behind [`run_plugin`], exposed so plugin authors can unit-test their
/// handlers at the protocol level. `agent.shutdown` calls [`PluginHandler::on_shutdown`]; it is
/// up to the caller to stop reading afterwards.
pub fn handle_request<H: PluginHandler>(
    handler: &mut H,
    request: JsonRpcRequest,
) -> JsonRpcResponse {
    match dispatch(handler, &request.method, request.params) {
        Ok(result) => JsonRpcResponse::ok(request.id, result),
        Err(err) => JsonRpcResponse::from_error(Some(request.id), err.into()),
    }
}

fn dispatch<H: PluginHandler>(
    handler: &mut H,
    method: &str,
    params: Option<Value>,
) -> Result<Value, PluginError> {
    match method {
        methods::HANDSHAKE => encode_result(&handler.manifest()),
        methods::LIST_SESSIONS => {
            let sessions = handler.list_sessions(optional_params(params)?)?;
            encode_result(&ListSessionsResult { sessions })
        }
        methods::LIST_LINKS => encode_result(&ListLinksResult {
            links: handler.list_links()?,
        }),
        methods::GET_CONVERSATION => {
            let conversation = handler.get_conversation(required_params(params)?)?;
            encode_result(&GetConversationResult { conversation })
        }
        methods::SEND_MESSAGE => encode_result(&handler.send_message(required_params(params)?)?),
        methods::START_SESSION => encode_result(&handler.start_session(optional_params(params)?)?),
        methods::RESUME_SESSION => {
            encode_result(&handler.resume_session(required_params(params)?)?)
        }
        methods::RESTART_SESSION => {
            encode_result(&handler.restart_session(required_params(params)?)?)
        }
        methods::LIST_MODELS => encode_result(&ListModelsResult {
            models: handler.list_models()?,
        }),
        methods::SET_MODEL => encode_result(&handler.set_model(required_params(params)?)?),
        methods::SET_TITLE => encode_result(&handler.set_title(required_params(params)?)?),
        methods::SHUTDOWN => {
            handler.on_shutdown();
            encode_result(&ShutdownResult { ok: true })
        }
        other => Err(PluginError::method_not_found(other)),
    }
}

fn encode_result<T: Serialize>(result: &T) -> Result<Value, PluginError> {
    serde_json::to_value(result)
        .map_err(|err| PluginError::internal(format!("failed to encode result: {err}")))
}

fn required_params<T: DeserializeOwned>(params: Option<Value>) -> Result<T, PluginError> {
    let params = params.ok_or_else(|| PluginError::invalid_params("Invalid params: missing"))?;
    decode_params(params)
}

fn optional_params<T: DeserializeOwned + Default>(params: Option<Value>) -> Result<T, PluginError> {
    params.map_or_else(|| Ok(T::default()), decode_params)
}

fn decode_params<T: DeserializeOwned>(params: Value) -> Result<T, PluginError> {
    serde_json::from_value(params)
        .map_err(|err| PluginError::invalid_params(format!("Invalid params: {err}")))
}

/// What the request loop does with one input line.
#[derive(Debug)]
enum Incoming {
    /// A blank line or a JSON-RPC notification: nothing to answer.
    Ignore,
    /// A well-formed request to dispatch.
    Request(JsonRpcRequest),
    /// An unusable line, answered with this error reply.
    Reject(JsonRpcResponse),
}

fn classify_line(raw: &[u8]) -> Incoming {
    let Ok(line) = std::str::from_utf8(raw) else {
        return reject(
            None,
            error_codes::PARSE_ERROR,
            "Parse error: not valid UTF-8",
        );
    };
    let line = line.trim();
    if line.is_empty() {
        return Incoming::Ignore;
    }
    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(err) => {
            return reject(
                None,
                error_codes::PARSE_ERROR,
                format!("Parse error: {err}"),
            );
        }
    };
    let Some(object) = value.as_object() else {
        return invalid_request(None, "expected a JSON object");
    };
    let id = match object.get("id") {
        // A valid request without an id is a notification, which JSON-RPC never answers.
        None if object.get("method").is_some_and(Value::is_string) => return Incoming::Ignore,
        None => return invalid_request(None, "missing method"),
        Some(id) => match id.as_u64() {
            Some(id) => id,
            None => return invalid_request(None, "id must be an unsigned integer"),
        },
    };
    match serde_json::from_value::<JsonRpcRequest>(value) {
        Ok(request) if request.jsonrpc == "2.0" => Incoming::Request(request),
        Ok(_) => invalid_request(Some(id), "jsonrpc must be \"2.0\""),
        Err(err) => invalid_request(Some(id), &err.to_string()),
    }
}

fn invalid_request(id: Option<u64>, reason: &str) -> Incoming {
    reject(
        id,
        error_codes::INVALID_REQUEST,
        format!("Invalid Request: {reason}"),
    )
}

fn reject(id: Option<u64>, code: i64, message: impl Into<String>) -> Incoming {
    Incoming::Reject(JsonRpcResponse::from_error(
        id,
        JsonRpcError::new(code, message),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{conversation, link, message, session};
    use crate::{LinkDirection, MessageRole, PROTOCOL_VERSION, SessionStatus};
    use rstest::rstest;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A writer whose bytes, and the individual `write` calls, can be inspected afterwards.
    #[derive(Clone, Default)]
    struct Captured {
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.writes.lock().unwrap().push(buf.to_vec());
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Captured {
        fn emitter(&self) -> NotificationEmitter {
            NotificationEmitter::from_writer(self.clone())
        }

        fn write_calls(&self) -> Vec<Vec<u8>> {
            self.writes.lock().unwrap().clone()
        }

        fn text(&self) -> String {
            String::from_utf8(self.write_calls().concat()).unwrap()
        }

        fn lines<T: DeserializeOwned>(&self) -> Vec<T> {
            self.text()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }
    }

    /// A handler that answers every method, or fails every method with `failure`.
    #[derive(Default)]
    struct TestHandler {
        failure: Option<PluginError>,
        seen_recent_hours: Arc<Mutex<Vec<u64>>>,
        shutdown_called: Arc<AtomicBool>,
    }

    impl TestHandler {
        fn failing(failure: PluginError) -> Self {
            Self {
                failure: Some(failure),
                ..Self::default()
            }
        }

        fn check(&self) -> Result<(), PluginError> {
            self.failure.clone().map_or(Ok(()), Err)
        }
    }

    impl PluginHandler for TestHandler {
        fn manifest(&self) -> ProviderManifest {
            ProviderManifest {
                agent_id: "cfg-agent".into(),
                display_name: "Configurable Agent".into(),
                protocol_version: PROTOCOL_VERSION.into(),
                supports_poll: true,
                supports_push: true,
                supports_send_message: true,
                supports_start_session: true,
                supports_resume_session: true,
                supports_restart_session: true,
                supports_model_selection: true,
                supports_set_title: true,
                supports_subagent_block: false,
            }
        }

        fn list_sessions(
            &mut self,
            params: ListSessionsParams,
        ) -> Result<Vec<SessionSnapshot>, PluginError> {
            self.check()?;
            self.seen_recent_hours
                .lock()
                .unwrap()
                .push(params.recent_hours);
            Ok(vec![session("s1", SessionStatus::Working)])
        }

        fn list_links(&mut self) -> Result<Vec<SessionLink>, PluginError> {
            self.check()?;
            Ok(vec![link("s1", "s2", LinkDirection::Bidirectional)])
        }

        fn get_conversation(
            &mut self,
            params: GetConversationParams,
        ) -> Result<SessionConversation, PluginError> {
            self.check()?;
            Ok(conversation(
                &params.session_id,
                vec![message(MessageRole::User, "hi")],
            ))
        }

        fn send_message(
            &mut self,
            params: SendMessageParams,
        ) -> Result<SendMessageResult, PluginError> {
            self.check()?;
            Ok(SendMessageResult {
                ok: true,
                delivery: Some(format!("cfg:{}", params.session_id)),
            })
        }

        fn start_session(
            &mut self,
            params: StartSessionParams,
        ) -> Result<StartSessionResult, PluginError> {
            self.check()?;
            let cwd = params.cwd.unwrap_or_else(|| "default".into());
            Ok(StartSessionResult {
                ok: true,
                session_id: Some("new-1".into()),
                launch: Some(format!("cfg:{cwd}")),
            })
        }

        fn resume_session(
            &mut self,
            params: ResumeSessionParams,
        ) -> Result<ResumeSessionResult, PluginError> {
            self.check()?;
            Ok(ResumeSessionResult {
                ok: true,
                launch: Some(format!("cfg:resumed:{}", params.session_id)),
            })
        }

        fn restart_session(
            &mut self,
            params: RestartSessionParams,
        ) -> Result<RestartSessionResult, PluginError> {
            self.check()?;
            Ok(RestartSessionResult {
                ok: true,
                launch: Some(format!("cfg:restarted:{}", params.session_id)),
            })
        }

        fn list_models(&mut self) -> Result<Vec<ModelOption>, PluginError> {
            self.check()?;
            Ok(vec![ModelOption {
                id: "model-a".into(),
                display_name: Some("Model A".into()),
                effort_levels: Vec::new(),
            }])
        }

        fn set_model(&mut self, params: SetModelParams) -> Result<SetModelResult, PluginError> {
            self.check()?;
            Ok(SetModelResult {
                ok: true,
                detail: Some(format!("cfg:{}:{}", params.session_id, params.model)),
            })
        }

        fn set_title(&mut self, params: SetTitleParams) -> Result<SetTitleResult, PluginError> {
            self.check()?;
            Ok(SetTitleResult {
                ok: true,
                detail: Some(format!("title:{}:{}", params.session_id, params.title)),
            })
        }

        fn on_shutdown(&mut self) {
            self.shutdown_called.store(true, Ordering::SeqCst);
        }
    }

    /// A handler that keeps every default method.
    struct DefaultHandler;

    impl PluginHandler for DefaultHandler {
        fn manifest(&self) -> ProviderManifest {
            ProviderManifest {
                agent_id: "default-agent".into(),
                display_name: "Default Agent".into(),
                protocol_version: PROTOCOL_VERSION.into(),
                supports_poll: true,
                supports_push: false,
                supports_send_message: false,
                supports_start_session: false,
                supports_resume_session: false,
                supports_restart_session: false,
                supports_model_selection: false,
                supports_set_title: false,
                supports_subagent_block: false,
            }
        }

        fn list_sessions(
            &mut self,
            _params: ListSessionsParams,
        ) -> Result<Vec<SessionSnapshot>, PluginError> {
            Ok(Vec::new())
        }
    }

    fn request(id: u64, method: &str, params: Option<Value>) -> String {
        serde_json::to_string(&JsonRpcRequest::new(id, method, params)).unwrap()
    }

    /// Runs `handler` over `lines` and returns every reply.
    fn run_lines<H: PluginHandler>(handler: H, lines: &[String]) -> Vec<JsonRpcResponse> {
        let out = Captured::default();
        run_plugin(handler, lines.join("\n").as_bytes(), &out.emitter()).unwrap();
        out.lines()
    }

    /// Runs one request through a [`TestHandler`] and returns its result.
    fn result_of(method: &str, params: Option<Value>) -> Value {
        let response = handle_request(
            &mut TestHandler::default(),
            JsonRpcRequest::new(1, method, params),
        );
        assert_eq!(response.error, None);
        response.result.unwrap()
    }

    fn error_of(response: &JsonRpcResponse) -> &JsonRpcError {
        response.error.as_ref().expect("expected an error reply")
    }

    #[rstest]
    #[case(PluginError::failed("x"), error_codes::SERVER_ERROR)]
    #[case(PluginError::invalid_params("x"), error_codes::INVALID_PARAMS)]
    #[case(PluginError::method_not_found("x"), error_codes::METHOD_NOT_FOUND)]
    #[case(PluginError::internal("x"), error_codes::INTERNAL_ERROR)]
    #[case(PluginError::new(-32050, "x"), -32050)]
    fn plugin_error_constructors_set_their_code(#[case] err: PluginError, #[case] code: i64) {
        assert_eq!(err.code(), code);
    }

    #[test]
    fn plugin_error_method_not_found_names_the_method() {
        let err = PluginError::method_not_found("agent.fly");
        assert_eq!(err.message(), "Method not found: agent.fly");
    }

    #[test]
    fn plugin_error_converts_to_wire_error_with_data() {
        let err = PluginError::failed("busy").with_data(json!({ "retry": true }));
        let wire = JsonRpcError::from(err);
        assert_eq!(
            wire,
            JsonRpcError {
                code: error_codes::SERVER_ERROR,
                message: "busy".into(),
                data: Some(json!({ "retry": true })),
            }
        );
    }

    #[test]
    fn default_list_links_is_empty() {
        assert_eq!(DefaultHandler.list_links(), Ok(Vec::new()));
    }

    #[test]
    fn default_get_conversation_is_empty_for_the_requested_session() {
        let params = GetConversationParams {
            session_id: "abc".into(),
        };
        let conv = DefaultHandler.get_conversation(params).unwrap();
        assert_eq!(
            conv,
            SessionConversation {
                agent_id: "default-agent".into(),
                session_id: "abc".into(),
                messages: Vec::new(),
            }
        );
    }

    #[test]
    fn default_send_message_is_method_not_found() {
        let params = SendMessageParams {
            session_id: "abc".into(),
            message: "hello".into(),
            from: None,
        };
        let err = DefaultHandler.send_message(params).unwrap_err();
        assert_eq!(err.code(), error_codes::METHOD_NOT_FOUND);
    }

    #[test]
    fn default_start_session_is_method_not_found() {
        let err = DefaultHandler
            .start_session(StartSessionParams::default())
            .unwrap_err();
        assert_eq!(err.code(), error_codes::METHOD_NOT_FOUND);
    }

    #[test]
    fn default_resume_session_is_method_not_found() {
        let params = ResumeSessionParams {
            session_id: "abc".into(),
            model: None,
            effort: None,
            allow_subagents: None,
            context_files: Vec::new(),
        };
        let err = DefaultHandler.resume_session(params).unwrap_err();
        assert_eq!(err.code(), error_codes::METHOD_NOT_FOUND);
    }

    #[test]
    fn default_restart_session_and_set_model_are_method_not_found() {
        let restart_err = DefaultHandler
            .restart_session(RestartSessionParams {
                session_id: "abc".into(),
                model: None,
                effort: None,
                allow_subagents: None,
                context_files: Vec::new(),
            })
            .unwrap_err();
        assert_eq!(restart_err.code(), error_codes::METHOD_NOT_FOUND);
        assert_eq!(DefaultHandler.list_models(), Ok(Vec::new()));
        let model_err = DefaultHandler
            .set_model(SetModelParams {
                session_id: "abc".into(),
                model: "m1".into(),
                effort: None,
            })
            .unwrap_err();
        assert_eq!(model_err.code(), error_codes::METHOD_NOT_FOUND);
    }

    #[test]
    fn handshake_returns_the_manifest() {
        let manifest: ProviderManifest =
            serde_json::from_value(result_of(methods::HANDSHAKE, None)).unwrap();
        assert_eq!(manifest, TestHandler::default().manifest());
    }

    #[test]
    fn list_sessions_passes_recent_hours_to_the_handler() {
        let mut handler = TestHandler::default();
        let seen = Arc::clone(&handler.seen_recent_hours);
        let params = Some(json!({ "recent_hours": 12 }));
        handle_request(
            &mut handler,
            JsonRpcRequest::new(1, methods::LIST_SESSIONS, params),
        );
        assert_eq!(*seen.lock().unwrap(), [12]);
    }

    #[test]
    fn list_sessions_without_params_uses_defaults() {
        let mut handler = TestHandler::default();
        let seen = Arc::clone(&handler.seen_recent_hours);
        handle_request(
            &mut handler,
            JsonRpcRequest::new(1, methods::LIST_SESSIONS, None),
        );
        assert_eq!(*seen.lock().unwrap(), [0]);
    }

    #[test]
    fn list_sessions_returns_the_handler_sessions() {
        let result: ListSessionsResult =
            serde_json::from_value(result_of(methods::LIST_SESSIONS, None)).unwrap();
        assert_eq!(result.sessions, [session("s1", SessionStatus::Working)]);
    }

    #[test]
    fn list_links_returns_the_handler_links() {
        let result: ListLinksResult =
            serde_json::from_value(result_of(methods::LIST_LINKS, None)).unwrap();
        assert_eq!(
            result.links,
            [link("s1", "s2", LinkDirection::Bidirectional)]
        );
    }

    #[test]
    fn get_conversation_returns_the_requested_transcript() {
        let params = Some(json!({ "session_id": "s7" }));
        let result: GetConversationResult =
            serde_json::from_value(result_of(methods::GET_CONVERSATION, params)).unwrap();
        assert_eq!(result.conversation.session_id, "s7");
    }

    #[test]
    fn send_message_returns_the_handler_result() {
        let params = Some(json!({ "session_id": "s1", "message": "Add tests" }));
        let result: SendMessageResult =
            serde_json::from_value(result_of(methods::SEND_MESSAGE, params)).unwrap();
        assert_eq!(result.delivery.as_deref(), Some("cfg:s1"));
    }

    #[test]
    fn start_session_accepts_optional_and_explicit_params() {
        let default_res: StartSessionResult =
            serde_json::from_value(result_of(methods::START_SESSION, None)).unwrap();
        assert_eq!(default_res.session_id.as_deref(), Some("new-1"));
        assert_eq!(default_res.launch.as_deref(), Some("cfg:default"));

        let params = Some(json!({ "cwd": "/tmp/app", "prompt": "Start" }));
        let explicit_res: StartSessionResult =
            serde_json::from_value(result_of(methods::START_SESSION, params)).unwrap();
        assert_eq!(explicit_res.launch.as_deref(), Some("cfg:/tmp/app"));
    }

    #[test]
    fn resume_session_returns_the_handler_result() {
        let params = Some(json!({ "session_id": "s3" }));
        let result: ResumeSessionResult =
            serde_json::from_value(result_of(methods::RESUME_SESSION, params)).unwrap();
        assert_eq!(result.launch.as_deref(), Some("cfg:resumed:s3"));
    }

    #[test]
    fn shutdown_replies_ok() {
        let result: ShutdownResult =
            serde_json::from_value(result_of(methods::SHUTDOWN, None)).unwrap();
        assert!(result.ok);
    }

    #[test]
    fn shutdown_calls_on_shutdown() {
        let handler = TestHandler::default();
        let called = Arc::clone(&handler.shutdown_called);
        run_lines(handler, &[request(1, methods::SHUTDOWN, None)]);
        assert!(called.load(Ordering::SeqCst));
    }

    #[test]
    fn requests_after_shutdown_are_not_processed() {
        let replies = run_lines(
            TestHandler::default(),
            &[
                request(1, methods::SHUTDOWN, None),
                request(2, methods::HANDSHAKE, None),
            ],
        );
        let ids: Vec<_> = replies.iter().map(|reply| reply.id).collect();
        assert_eq!(ids, [Some(1)]);
    }

    #[test]
    fn replies_come_in_request_order() {
        let replies = run_lines(
            TestHandler::default(),
            &[
                request(5, methods::HANDSHAKE, None),
                request(3, methods::LIST_LINKS, None),
                request(9, methods::LIST_SESSIONS, None),
            ],
        );
        let ids: Vec<_> = replies.iter().map(|reply| reply.id).collect();
        assert_eq!(ids, [Some(5), Some(3), Some(9)]);
    }

    #[rstest]
    #[case::empty("")]
    #[case::whitespace("   \t")]
    #[case::crlf("\r")]
    #[case::notification(r#"{"jsonrpc":"2.0","method":"agent.handshake"}"#)]
    fn lines_that_need_no_reply_are_not_answered(#[case] line: &str) {
        assert!(run_lines(TestHandler::default(), &[line.to_string()]).is_empty());
    }

    #[rstest]
    #[case::not_json("not valid json", None, error_codes::PARSE_ERROR)]
    #[case::truncated_json(r#"{"jsonrpc":"2.0","id":1"#, None, error_codes::PARSE_ERROR)]
    #[case::not_an_object("42", None, error_codes::INVALID_REQUEST)]
    #[case::batch(
        r#"[{"jsonrpc":"2.0","id":1,"method":"agent.handshake"}]"#,
        None,
        error_codes::INVALID_REQUEST
    )]
    #[case::no_id_no_method(r#"{"jsonrpc":"2.0"}"#, None, error_codes::INVALID_REQUEST)]
    #[case::string_id(
        r#"{"jsonrpc":"2.0","id":"a","method":"agent.handshake"}"#,
        None,
        error_codes::INVALID_REQUEST
    )]
    #[case::null_id(
        r#"{"jsonrpc":"2.0","id":null,"method":"agent.handshake"}"#,
        None,
        error_codes::INVALID_REQUEST
    )]
    #[case::missing_method(r#"{"jsonrpc":"2.0","id":3}"#, Some(3), error_codes::INVALID_REQUEST)]
    #[case::method_not_a_string(
        r#"{"jsonrpc":"2.0","id":3,"method":7}"#,
        Some(3),
        error_codes::INVALID_REQUEST
    )]
    #[case::wrong_version(
        r#"{"jsonrpc":"1.0","id":4,"method":"agent.handshake"}"#,
        Some(4),
        error_codes::INVALID_REQUEST
    )]
    #[case::unknown_method(request(5, "agent.fly", None), Some(5), error_codes::METHOD_NOT_FOUND)]
    #[case::list_sessions_params_not_an_object(
        request(6, methods::LIST_SESSIONS, Some(json!("bad"))),
        Some(6),
        error_codes::INVALID_PARAMS
    )]
    #[case::list_sessions_wrong_field_type(
        request(6, methods::LIST_SESSIONS, Some(json!({ "recent_hours": "x" }))),
        Some(6),
        error_codes::INVALID_PARAMS
    )]
    #[case::get_conversation_missing_params(
        request(7, methods::GET_CONVERSATION, None),
        Some(7),
        error_codes::INVALID_PARAMS
    )]
    #[case::get_conversation_wrong_params(
        request(7, methods::GET_CONVERSATION, Some(json!({ "wrong": 1 }))),
        Some(7),
        error_codes::INVALID_PARAMS
    )]
    #[case::send_message_missing_params(
        request(8, methods::SEND_MESSAGE, None),
        Some(8),
        error_codes::INVALID_PARAMS
    )]
    #[case::send_message_without_message(
        request(8, methods::SEND_MESSAGE, Some(json!({ "session_id": "s1" }))),
        Some(8),
        error_codes::INVALID_PARAMS
    )]
    #[case::start_session_params_not_an_object(
        request(9, methods::START_SESSION, Some(json!("bad"))),
        Some(9),
        error_codes::INVALID_PARAMS
    )]
    #[case::start_session_wrong_field_type(
        request(9, methods::START_SESSION, Some(json!({ "cwd": 42 }))),
        Some(9),
        error_codes::INVALID_PARAMS
    )]
    #[case::resume_session_missing_params(
        request(10, methods::RESUME_SESSION, None),
        Some(10),
        error_codes::INVALID_PARAMS
    )]
    #[case::resume_session_without_session_id(
        request(10, methods::RESUME_SESSION, Some(json!({}))),
        Some(10),
        error_codes::INVALID_PARAMS
    )]
    fn bad_input_gets_the_json_rpc_error_code(
        #[case] line: String,
        #[case] id: Option<u64>,
        #[case] code: i64,
    ) {
        let replies = run_lines(TestHandler::default(), &[line]);
        assert_eq!(replies.len(), 1, "{replies:?}");
        assert_eq!(replies[0].id, id);
        assert_eq!(error_of(&replies[0]).code, code);
    }

    #[test]
    fn invalid_utf8_gets_a_parse_error() {
        let out = Captured::default();
        let input: &[u8] = b"\xff\xfe\n";
        run_plugin(TestHandler::default(), input, &out.emitter()).unwrap();
        let replies: Vec<JsonRpcResponse> = out.lines();
        assert_eq!(error_of(&replies[0]).code, error_codes::PARSE_ERROR);
    }

    #[test]
    fn the_loop_keeps_serving_after_a_bad_line() {
        let replies = run_lines(
            TestHandler::default(),
            &["garbage".to_string(), request(2, methods::HANDSHAKE, None)],
        );
        assert_eq!(replies.len(), 2);
        assert!(replies[1].result.is_some());
    }

    #[rstest]
    #[case::list_sessions(methods::LIST_SESSIONS, None)]
    #[case::list_links(methods::LIST_LINKS, None)]
    #[case::get_conversation(methods::GET_CONVERSATION, Some(json!({ "session_id": "s1" })))]
    #[case::send_message(
        methods::SEND_MESSAGE,
        Some(json!({ "session_id": "s1", "message": "hi" }))
    )]
    #[case::start_session(methods::START_SESSION, None)]
    fn handler_errors_are_sent_with_their_code_message_and_data(
        #[case] method: &str,
        #[case] params: Option<Value>,
    ) {
        let failure = PluginError::new(-32050, "store offline").with_data(json!({ "n": 1 }));
        let mut handler = TestHandler::failing(failure.clone());
        let response = handle_request(&mut handler, JsonRpcRequest::new(4, method, params));
        assert_eq!(response.id, Some(4));
        assert_eq!(response.result, None);
        assert_eq!(error_of(&response), &JsonRpcError::from(failure));
    }

    #[rstest]
    #[case::upsert(
        |e: &NotificationEmitter| e.upsert_session(session("s1", SessionStatus::Idle)),
        methods::SESSION_UPSERT
    )]
    #[case::remove(
        |e: &NotificationEmitter| e.remove_session("cfg-agent", "s1"),
        methods::SESSION_REMOVE
    )]
    #[case::snapshot(
        |e: &NotificationEmitter| e.snapshot("cfg-agent", Vec::new()),
        methods::SESSIONS_SNAPSHOT
    )]
    #[case::conversation(
        |e: &NotificationEmitter| e.emit_conversation(conversation("s1", Vec::new())),
        methods::CONVERSATION_SNAPSHOT
    )]
    #[case::links(
        |e: &NotificationEmitter| e.emit_links("cfg-agent", Vec::new()),
        methods::LINKS_SNAPSHOT
    )]
    fn emitter_helpers_send_one_notification_line(
        #[case] send: fn(&NotificationEmitter) -> io::Result<()>,
        #[case] method: &str,
    ) {
        let out = Captured::default();
        send(&out.emitter()).unwrap();
        let envelopes: Vec<JsonRpcNotificationEnvelope> = out.lines();
        assert_eq!(envelopes.len(), 1);
        assert_eq!(envelopes[0].jsonrpc, "2.0");
        assert_eq!(envelopes[0].notification.method(), method);
    }

    /// A session whose title makes its notification line larger than `BufWriter`'s 8 KiB.
    fn large_session(id: &str) -> SessionSnapshot {
        SessionSnapshot {
            title: "x".repeat(20 * 1024),
            ..session(id, SessionStatus::Working)
        }
    }

    #[test]
    fn a_large_message_is_written_in_a_single_call() {
        let out = Captured::default();
        out.emitter().upsert_session(large_session("big")).unwrap();
        let calls = out.write_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].last(), Some(&b'\n'));
    }

    #[test]
    fn concurrent_notifications_and_replies_never_interleave() {
        let out = Captured::default();
        let emitter = out.emitter();
        let pushers: Vec<_> = (0..4)
            .map(|thread| {
                let emitter = emitter.clone();
                std::thread::spawn(move || {
                    for n in 0..10 {
                        let id = format!("t{thread}-{n}");
                        emitter.upsert_session(large_session(&id)).unwrap();
                    }
                })
            })
            .collect();
        let requests: Vec<String> = (0..20)
            .map(|id| request(id, methods::HANDSHAKE, None))
            .collect();
        run_plugin(
            TestHandler::default(),
            requests.join("\n").as_bytes(),
            &emitter,
        )
        .unwrap();
        for pusher in pushers {
            pusher.join().unwrap();
        }

        let lines: Vec<Value> = out.lines();
        let notifications = lines.iter().filter(|l| l.get("method").is_some()).count();
        assert_eq!((lines.len(), notifications), (60, 40));
    }

    #[test]
    fn stdout_emitters_share_one_writer() {
        let first = stdout_emitter();
        let second = stdout_emitter();
        assert!(Arc::ptr_eq(&first.sink.0, &second.sink.0));
    }
}
