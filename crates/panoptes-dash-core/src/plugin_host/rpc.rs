//! JSON-RPC 2.0 client over a plugin's stdin and stdout.
//!
//! [`RpcClient`] writes one request per line and matches replies to waiting calls by id. A
//! background task reads the plugin's stdout: replies go to their callers, notifications go to
//! the event channel, and anything else is logged and skipped (see [`parse_inbound`]).
//!
//! The event channel is bounded. When it is full the reader waits for room before reading
//! the next line, which pushes back on the plugin through its stdout pipe; replies queued
//! behind the notification wait too, until the engine (which keeps consuming the channel while
//! it waits on adapters) makes room or stops.

use crate::display_text::{clean_line, clean_text};
use panoptes_dash_protocol::{
    JsonRpcError, JsonRpcNotificationEnvelope, JsonRpcRequest, JsonRpcResponse, PluginNotification,
    error_codes,
};
use serde_json::Value;
use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, warn};

/// A JSON-RPC error object returned by a plugin.
#[derive(Debug, Clone, PartialEq, Error)]
#[error("plugin RPC error {code}: {message}")]
pub struct RpcError {
    /// JSON-RPC error code; see [`panoptes_dash_protocol::error_codes`].
    pub code: i64,
    /// Description supplied by the plugin, without terminal control codes.
    pub message: String,
    /// Structured detail supplied by the plugin.
    pub data: Option<Value>,
}

impl RpcError {
    /// Whether the plugin does not implement the method (`-32601`).
    pub fn is_method_not_found(&self) -> bool {
        self.code == error_codes::METHOD_NOT_FOUND
    }
}

impl From<JsonRpcError> for RpcError {
    fn from(error: JsonRpcError) -> Self {
        Self {
            code: error.code,
            message: clean_text(&error.message).into_owned(),
            data: error.data,
        }
    }
}

/// A call to a plugin that failed without a JSON-RPC error reply.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum TransportError {
    /// The plugin's stdout closed (usually: it exited) before the reply arrived.
    #[error("plugin closed stdout before responding to `{method}`")]
    Closed {
        /// The method that was called.
        method: String,
    },
    /// No reply arrived in time.
    #[error("plugin RPC `{method}` timed out after {timeout:?}")]
    TimedOut {
        /// The method that was called.
        method: String,
        /// How long the host waited.
        timeout: Duration,
    },
    /// The reply had neither `result` nor `error`.
    #[error("plugin RPC `{method}` returned neither result nor error")]
    EmptyResponse {
        /// The method that was called.
        method: String,
    },
    /// The request could not be written to the plugin's stdin.
    #[error("failed to send `{method}` to the plugin")]
    Write {
        /// The method that was called.
        method: String,
        /// The underlying I/O failure.
        #[source]
        source: io::Error,
    },
    /// The request could not be encoded as JSON.
    #[error("failed to encode the `{method}` request")]
    Encode {
        /// The method that was called.
        method: String,
        /// The underlying JSON error.
        #[source]
        source: serde_json::Error,
    },
}

/// Why a JSON-RPC call to a plugin failed.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CallError {
    /// The plugin answered with a JSON-RPC error.
    #[error(transparent)]
    Rpc(#[from] RpcError),
    /// No usable answer arrived.
    #[error(transparent)]
    Transport(#[from] TransportError),
}

impl CallError {
    /// Whether the plugin answered that it does not implement the method (`-32601`).
    pub fn is_method_not_found(&self) -> bool {
        matches!(self, Self::Rpc(err) if err.is_method_not_found())
    }
}

type ReplySender = oneshot::Sender<JsonRpcResponse>;

/// Calls awaiting a reply, by request id; `None` once the plugin's stdout has closed.
struct Pending(std::sync::Mutex<Option<HashMap<u64, ReplySender>>>);

impl Pending {
    fn open() -> Self {
        Self(std::sync::Mutex::new(Some(HashMap::new())))
    }

    fn lock(&self) -> MutexGuard<'_, Option<HashMap<u64, ReplySender>>> {
        // Every critical section is a single map operation, so a panic elsewhere cannot leave
        // the map half-updated: recovering from poisoning is safe.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers a call; `None` if the plugin's stdout has already closed.
    fn register(&self, id: u64) -> Option<oneshot::Receiver<JsonRpcResponse>> {
        let mut guard = self.lock();
        let calls = guard.as_mut()?;
        let (tx, rx) = oneshot::channel();
        calls.insert(id, tx);
        Some(rx)
    }

    fn forget(&self, id: u64) {
        if let Some(calls) = self.lock().as_mut() {
            calls.remove(&id);
        }
    }

    fn take(&self, id: u64) -> Option<ReplySender> {
        self.lock().as_mut()?.remove(&id)
    }

    /// Drops every waiting call (their callers see [`TransportError::Closed`]) and refuses
    /// new ones.
    fn close(&self) {
        self.lock().take();
    }
}

/// JSON-RPC 2.0 client for one plugin process.
pub(super) struct RpcClient {
    writer: tokio::sync::Mutex<Box<dyn AsyncWrite + Send + Unpin>>,
    pending: Arc<Pending>,
    next_id: AtomicU64,
}

impl RpcClient {
    /// Starts a client writing requests to `writer` and routing the lines read from `reader`:
    /// replies to waiting calls, notifications to `events`. `label` names the plugin in logs.
    pub(super) fn start<W, R>(
        writer: W,
        reader: R,
        events: mpsc::Sender<PluginNotification>,
        label: String,
    ) -> Self
    where
        W: AsyncWrite + Send + Unpin + 'static,
        R: AsyncRead + Send + Unpin + 'static,
    {
        let pending = Arc::new(Pending::open());
        tokio::spawn(read_loop(reader, Arc::clone(&pending), events, label));
        Self {
            writer: tokio::sync::Mutex::new(Box::new(writer)),
            pending,
            next_id: AtomicU64::new(1),
        }
    }

    /// Calls `method` and waits up to `timeout` for its result.
    ///
    /// Fails with an [`RpcError`] when the plugin answers with an error, and with a
    /// [`TransportError`] when no usable reply arrives.
    pub(super) async fn call(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, CallError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut line =
            serde_json::to_vec(&JsonRpcRequest::new(id, method, params)).map_err(|source| {
                TransportError::Encode {
                    method: method.to_string(),
                    source,
                }
            })?;
        line.push(b'\n');

        let closed = || TransportError::Closed {
            method: method.to_string(),
        };
        let reply = self.pending.register(id).ok_or_else(closed)?;
        if let Err(source) = self.write_line(&line).await {
            self.pending.forget(id);
            return Err(TransportError::Write {
                method: method.to_string(),
                source,
            }
            .into());
        }

        let response = match tokio::time::timeout(timeout, reply).await {
            Ok(Ok(response)) => response,
            Ok(Err(_)) => return Err(closed().into()),
            Err(_) => {
                self.pending.forget(id);
                return Err(TransportError::TimedOut {
                    method: method.to_string(),
                    timeout,
                }
                .into());
            }
        };
        into_result(method, response)
    }

    async fn write_line(&self, line: &[u8]) -> io::Result<()> {
        let mut writer = self.writer.lock().await;
        writer.write_all(line).await?;
        writer.flush().await
    }
}

fn into_result(method: &str, response: JsonRpcResponse) -> Result<Value, CallError> {
    match (response.result, response.error) {
        (_, Some(error)) => Err(RpcError::from(error).into()),
        (Some(result), None) => Ok(result),
        (None, None) => Err(TransportError::EmptyResponse {
            method: method.to_string(),
        }
        .into()),
    }
}

async fn read_loop<R: AsyncRead + Unpin>(
    reader: R,
    pending: Arc<Pending>,
    events: mpsc::Sender<PluginNotification>,
    label: String,
) {
    let mut lines = BufReader::new(reader).split(b'\n');
    loop {
        match lines.next_segment().await {
            Ok(Some(line)) => route_line(&line, &pending, &events, &label).await,
            Ok(None) => break,
            Err(err) => {
                warn!(plugin = %label, error = %err, "failed to read plugin stdout");
                break;
            }
        }
    }
    debug!(plugin = %label, "plugin stdout closed");
    pending.close();
}

/// Routes one line: a reply to its caller, a notification to `events` (waiting for room).
async fn route_line(
    line: &[u8],
    pending: &Pending,
    events: &mpsc::Sender<PluginNotification>,
    label: &str,
) {
    match parse_inbound(line) {
        Ok(None) => {}
        Ok(Some(Inbound::Response(response))) => deliver_reply(response, pending, label),
        Ok(Some(Inbound::Notification(notification))) => {
            let method = notification.method();
            if events.send(*notification).await.is_err() {
                debug!(plugin = %label, method, "no receiver for plugin notification");
            }
        }
        Err(reason) => {
            warn!(plugin = %label, %reason, "skipping malformed line from plugin stdout");
        }
    }
}

fn deliver_reply(response: JsonRpcResponse, pending: &Pending, label: &str) {
    let Some(id) = response.id else {
        // The plugin could not read one of our requests; that call will time out.
        let error = response.error.map(|e| format!("{}: {}", e.code, e.message));
        warn!(plugin = %label, ?error, "plugin rejected a request it could not read");
        return;
    };
    match pending.take(id) {
        Some(reply) => {
            if reply.send(response).is_err() {
                debug!(plugin = %label, id, "caller stopped waiting for plugin reply");
            }
        }
        None => debug!(plugin = %label, id, "dropping reply to an unknown or timed-out call"),
    }
}

/// A well-formed message read from a plugin's stdout.
#[derive(Debug, PartialEq)]
pub(super) enum Inbound {
    /// A reply to one of the host's calls.
    Response(JsonRpcResponse),
    /// A push notification.
    Notification(Box<PluginNotification>),
}

/// Why a line from a plugin's stdout was skipped.
#[derive(Debug, PartialEq, Eq, Error)]
pub(super) enum MalformedLine {
    #[error("not valid UTF-8")]
    NotUtf8,
    #[error("not valid JSON: {0}")]
    NotJson(String),
    #[error("invalid reply: {0}")]
    BadResponse(String),
    #[error("invalid notification: {0}")]
    BadNotification(String),
    #[error("neither a reply (no `id`) nor a notification (no `method`)")]
    Unrecognized,
}

/// Classifies one line of a plugin's stdout.
///
/// Blank lines yield `Ok(None)`. Lines that are not JSON-RPC messages yield an error; the
/// reader logs and skips them, so a plugin that prints stray output keeps working.
pub(super) fn parse_inbound(raw: &[u8]) -> Result<Option<Inbound>, MalformedLine> {
    let line = std::str::from_utf8(raw)
        .map_err(|_| MalformedLine::NotUtf8)?
        .trim();
    if line.is_empty() {
        return Ok(None);
    }
    let value: Value =
        serde_json::from_str(line).map_err(|err| MalformedLine::NotJson(describe(&err)))?;
    if value.get("id").is_some() {
        let response = serde_json::from_value(value)
            .map_err(|err| MalformedLine::BadResponse(describe(&err)))?;
        Ok(Some(Inbound::Response(response)))
    } else if value.get("method").is_some() {
        let envelope: JsonRpcNotificationEnvelope = serde_json::from_value(value)
            .map_err(|err| MalformedLine::BadNotification(describe(&err)))?;
        Ok(Some(Inbound::Notification(Box::new(envelope.notification))))
    } else {
        Err(MalformedLine::Unrecognized)
    }
}

/// `err` without control codes: it can quote the plugin's line, and it is logged.
fn describe(err: &serde_json::Error) -> String {
    clean_line(&err.to_string()).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, DuplexStream, Lines};
    use tokio::time::Instant;

    const TIMEOUT: Duration = Duration::from_secs(5);

    /// The plugin side of an in-memory connection.
    struct FakePeer {
        requests: Lines<BufReader<DuplexStream>>,
        replies: DuplexStream,
    }

    impl FakePeer {
        /// Reads the next request and returns its id and method.
        async fn next_request(&mut self) -> (u64, String) {
            let line = self.requests.next_line().await.unwrap().unwrap();
            let request: JsonRpcRequest = serde_json::from_str(&line).unwrap();
            (request.id, request.method)
        }

        async fn send(&mut self, message: &Value) {
            let mut line = serde_json::to_vec(message).unwrap();
            line.push(b'\n');
            self.replies.write_all(&line).await.unwrap();
        }

        async fn send_raw(&mut self, line: &str) {
            self.replies.write_all(line.as_bytes()).await.unwrap();
        }
    }

    fn connect() -> (RpcClient, FakePeer, mpsc::Receiver<PluginNotification>) {
        connect_with_capacity(64)
    }

    /// Like [`connect`], with an event channel holding at most `capacity` notifications.
    fn connect_with_capacity(
        capacity: usize,
    ) -> (RpcClient, FakePeer, mpsc::Receiver<PluginNotification>) {
        let (host_writer, peer_reader) = tokio::io::duplex(64 * 1024);
        let (peer_writer, host_reader) = tokio::io::duplex(64 * 1024);
        let (events_tx, events_rx) = mpsc::channel(capacity);
        let client = RpcClient::start(host_writer, host_reader, events_tx, "fake".into());
        let peer = FakePeer {
            requests: BufReader::new(peer_reader).lines(),
            replies: peer_writer,
        };
        (client, peer, events_rx)
    }

    fn result_reply(id: u64, result: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "result": result })
    }

    #[tokio::test]
    async fn call_returns_the_result_of_its_reply() {
        let (client, mut peer, _events) = connect();
        let call = client.call("agent.handshake", None, TIMEOUT);
        let answer = async {
            let (id, method) = peer.next_request().await;
            assert_eq!(method, "agent.handshake");
            peer.send(&result_reply(id, json!({ "ok": true }))).await;
        };
        let (result, ()) = tokio::join!(call, answer);
        assert_eq!(result.unwrap(), json!({ "ok": true }));
    }

    #[tokio::test]
    async fn replies_are_matched_to_calls_by_id() {
        let (client, mut peer, _events) = connect();
        let first = client.call("a", None, TIMEOUT);
        let second = client.call("b", None, TIMEOUT);
        let answer = async {
            let (first_id, _) = peer.next_request().await;
            let (second_id, _) = peer.next_request().await;
            peer.send(&result_reply(second_id, json!("b"))).await;
            peer.send(&result_reply(first_id, json!("a"))).await;
        };
        let (first, second, ()) = tokio::join!(first, second, answer);
        assert_eq!((first.unwrap(), second.unwrap()), (json!("a"), json!("b")));
    }

    #[tokio::test]
    async fn error_reply_becomes_a_typed_rpc_error() {
        let (client, mut peer, _events) = connect();
        let call = client.call("agent.list_links", None, TIMEOUT);
        let answer = async {
            let (id, _) = peer.next_request().await;
            let error = json!({ "code": -32601, "message": "Method not found" });
            peer.send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }))
                .await;
        };
        let (result, ()) = tokio::join!(call, answer);
        let err = result.unwrap_err();
        assert!(err.is_method_not_found());
    }

    #[tokio::test]
    async fn reply_without_result_or_error_is_an_empty_response() {
        let (client, mut peer, _events) = connect();
        let call = client.call("agent.get_conversation", None, TIMEOUT);
        let answer = async {
            let (id, _) = peer.next_request().await;
            peer.send(&json!({ "jsonrpc": "2.0", "id": id })).await;
        };
        let (result, ()) = tokio::join!(call, answer);
        let err = result.unwrap_err();
        assert!(matches!(
            err,
            CallError::Transport(TransportError::EmptyResponse { .. })
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn call_times_out_when_no_reply_arrives() {
        let (client, _peer, _events) = connect();
        let err = client
            .call("agent.list_sessions", None, Duration::from_millis(800))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            CallError::Transport(TransportError::TimedOut { timeout, .. })
                if timeout == Duration::from_millis(800)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_reply_does_not_disturb_the_next_call() {
        let (client, mut peer, _events) = connect();
        let short = Duration::from_millis(10);
        assert!(client.call("slow", None, short).await.is_err());
        let (late_id, _) = peer.next_request().await;

        let call = client.call("next", None, TIMEOUT);
        let answer = async {
            peer.send(&result_reply(late_id, json!("late"))).await;
            let (id, _) = peer.next_request().await;
            peer.send(&result_reply(id, json!("next"))).await;
        };
        let (result, ()) = tokio::join!(call, answer);
        assert_eq!(result.unwrap(), json!("next"));
    }

    #[tokio::test]
    async fn waiting_calls_fail_with_closed_when_stdout_ends() {
        let (client, mut peer, _events) = connect();
        let call = client.call("agent.handshake", None, TIMEOUT);
        let hang_up = async {
            peer.next_request().await;
            drop(peer);
        };
        let (result, ()) = tokio::join!(call, hang_up);
        let err = result.unwrap_err();
        assert!(matches!(
            err,
            CallError::Transport(TransportError::Closed { .. })
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn calls_after_stdout_closed_fail_immediately() {
        let (client, mut peer, _events) = connect();
        let call = client.call("first", None, TIMEOUT);
        let hang_up = async {
            peer.next_request().await;
            drop(peer);
        };
        let (first, ()) = tokio::join!(call, hang_up);
        assert!(first.is_err());

        let started = Instant::now();
        let err = client.call("second", None, TIMEOUT).await.unwrap_err();
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert!(matches!(
            err,
            CallError::Transport(TransportError::Closed { .. })
        ));
    }

    #[tokio::test]
    async fn malformed_lines_are_skipped_without_failing_the_call() {
        let (client, mut peer, _events) = connect();
        let call = client.call("agent.handshake", None, TIMEOUT);
        let answer = async {
            let (id, _) = peer.next_request().await;
            peer.send_raw("starting up...\n{\"half\":\n\n").await;
            peer.send(&result_reply(id, json!("ok"))).await;
        };
        let (result, ()) = tokio::join!(call, answer);
        assert_eq!(result.unwrap(), json!("ok"));
    }

    #[tokio::test]
    async fn notifications_are_forwarded_to_the_event_channel() {
        let (_client, mut peer, mut events) = connect();
        peer.send(&json!({
            "jsonrpc": "2.0",
            "method": "agent.session_remove",
            "params": { "agent_id": "a", "session_id": "s" }
        }))
        .await;
        let notification = events.recv().await.unwrap();
        assert_eq!(
            notification,
            PluginNotification::SessionRemove {
                agent_id: "a".into(),
                session_id: "s".into(),
            }
        );
    }

    fn remove(session_id: &str) -> Value {
        json!({
            "jsonrpc": "2.0",
            "method": "agent.session_remove",
            "params": { "agent_id": "a", "session_id": session_id }
        })
    }

    fn removed(session_id: &str) -> PluginNotification {
        PluginNotification::SessionRemove {
            agent_id: "a".into(),
            session_id: session_id.into(),
        }
    }

    #[tokio::test]
    async fn a_full_event_channel_delays_notifications_without_dropping_them() {
        let (_client, mut peer, mut events) = connect_with_capacity(1);
        for id in ["1", "2", "3"] {
            peer.send(&remove(id)).await;
        }
        for id in ["1", "2", "3"] {
            assert_eq!(events.recv().await, Some(removed(id)));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_behind_a_full_event_channel_arrives_once_there_is_room() {
        let (client, mut peer, mut events) = connect_with_capacity(1);
        let call = client.call("agent.list_sessions", None, TIMEOUT);
        tokio::pin!(call);
        let (id, _) = tokio::select! {
            _ = &mut call => panic!("the call cannot finish before its reply"),
            request = peer.next_request() => request,
        };
        // The first notification fills the channel; the reader waits on the second, with the
        // reply queued behind it.
        peer.send(&remove("1")).await;
        peer.send(&remove("2")).await;
        peer.send(&result_reply(id, json!("sessions"))).await;
        let short = Duration::from_millis(100);
        assert!(tokio::time::timeout(short, &mut call).await.is_err());

        assert_eq!(events.recv().await, Some(removed("1")));
        assert_eq!(call.await.unwrap(), json!("sessions"));
        assert_eq!(events.recv().await, Some(removed("2")));
    }

    #[tokio::test]
    async fn a_closed_event_channel_does_not_stop_replies() {
        let (client, mut peer, events) = connect_with_capacity(1);
        drop(events);
        let call = client.call("agent.handshake", None, TIMEOUT);
        let answer = async {
            let (id, _) = peer.next_request().await;
            peer.send(&remove("1")).await;
            peer.send(&remove("2")).await;
            peer.send(&result_reply(id, json!("ok"))).await;
        };
        let (result, ()) = tokio::join!(call, answer);
        assert_eq!(result.unwrap(), json!("ok"));
    }

    #[rstest]
    #[case::empty(b"".as_slice())]
    #[case::whitespace(b"  \r".as_slice())]
    fn blank_lines_are_ignored(#[case] line: &[u8]) {
        assert_eq!(parse_inbound(line), Ok(None));
    }

    #[test]
    fn a_reply_line_parses_as_a_response() {
        let parsed = parse_inbound(br#"{"jsonrpc":"2.0","id":3,"result":{"ok":true}}"#);
        assert_eq!(
            parsed,
            Ok(Some(Inbound::Response(JsonRpcResponse::ok(
                3,
                json!({ "ok": true })
            ))))
        );
    }

    #[test]
    fn a_null_id_error_reply_parses_as_a_response_without_id() {
        let line = br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse"}}"#;
        let Ok(Some(Inbound::Response(response))) = parse_inbound(line) else {
            panic!("expected a response");
        };
        assert_eq!(response.id, None);
    }

    #[test]
    fn a_notification_line_parses_as_a_notification() {
        let line = json!({
            "jsonrpc": "2.0",
            "method": "agent.session_remove",
            "params": { "agent_id": "a", "session_id": "s" }
        })
        .to_string();
        let Ok(Some(Inbound::Notification(notification))) = parse_inbound(line.as_bytes()) else {
            panic!("expected a notification");
        };
        assert!(matches!(
            *notification,
            PluginNotification::SessionRemove { .. }
        ));
    }

    #[rstest]
    #[case::not_utf8(b"\xff\xfe".as_slice(), MalformedLine::NotUtf8)]
    #[case::not_json(b"starting up...".as_slice(), MalformedLine::NotJson(String::new()))]
    #[case::bad_reply(
        br#"{"jsonrpc":"2.0","id":"x","result":1}"#.as_slice(),
        MalformedLine::BadResponse(String::new())
    )]
    #[case::unknown_notification(
        br#"{"jsonrpc":"2.0","method":"agent.fly","params":{}}"#.as_slice(),
        MalformedLine::BadNotification(String::new())
    )]
    #[case::neither(br#"{"jsonrpc":"2.0"}"#.as_slice(), MalformedLine::Unrecognized)]
    fn malformed_lines_are_rejected_with_their_kind(
        #[case] line: &[u8],
        #[case] expected: MalformedLine,
    ) {
        let err = parse_inbound(line).unwrap_err();
        assert_eq!(
            std::mem::discriminant(&err),
            std::mem::discriminant(&expected),
            "{err}"
        );
    }

    #[test]
    fn a_malformed_line_is_described_without_its_control_codes() {
        let line = br#"{"jsonrpc":"2.0","method":"agent.fly\u001b]0;OWNED\u0007","params":{}}"#;
        let reason = parse_inbound(line).unwrap_err().to_string();
        assert!(reason.contains("`agent.fly`"), "{reason:?}");
        assert!(!reason.chars().any(char::is_control), "{reason:?}");
    }
}
