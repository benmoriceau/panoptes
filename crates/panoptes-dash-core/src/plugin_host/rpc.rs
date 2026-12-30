//! JSON-RPC 2.0 client over a plugin's stdin and stdout.
//!
//! [`RpcClient`] writes one request per line and matches replies to waiting calls by id. A
//! background task reads the plugin's stdout: replies go to their callers, notifications go to
//! the event channel, and anything else is logged and skipped (see [`parse_inbound`]), as is a
//! line longer than [`MAX_LINE_BYTES`].
//!
//! Another background task owns the plugin's stdin (see [`write_loop`]). Calls hand it complete
//! lines over a bounded queue, and a call's timeout covers queueing, writing and waiting for the
//! reply, so a plugin that stops reading can delay a call but never block it. A line that has
//! been started is always finished, whatever happens to its caller; a line whose caller has
//! stopped waiting before its first byte was written is never sent.
//!
//! The event channel is bounded. When it is full the reader waits for room before reading
//! the next line, which pushes back on the plugin through its stdout pipe; replies queued
//! behind the notification wait too, until the engine (which keeps consuming the channel while
//! it waits on adapters) makes room or stops.

use super::error::PluginStopped;
use super::lines::{BoundedLines, Line, MAX_LINE_BYTES};
use super::push_gate::PushGate;
use crate::display_text::{clean_line, clean_text};
use panoptes_dash_protocol::{
    JsonRpcError, JsonRpcNotificationEnvelope, JsonRpcRequest, JsonRpcResponse, PluginNotification,
    error_codes, methods,
};
use serde::Deserializer as _;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::AbortHandle;
use tracing::{debug, warn};

/// How many request lines can wait for the plugin to read the ones before them. Further calls
/// wait for room, within their own timeout.
const OUTBOX_CAPACITY: usize = 16;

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
    /// The plugin exited, or closed its stdout, before the reply arrived. Whether it acted on
    /// the call is not known; the host never repeats it.
    #[error("plugin stopped before it answered `{method}`")]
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
    /// The reply was longer than the host accepts, so it was skipped. Only reported when the
    /// reply starts with its `id`; otherwise the call ends with [`Self::TimedOut`].
    #[error("plugin reply to `{method}` is longer than {limit} bytes")]
    ReplyTooLong {
        /// The method that was called.
        method: String,
        /// The longest line the host accepts, in bytes.
        limit: usize,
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
    /// The plugin was not running, so it was not called.
    #[error(transparent)]
    Stopped(#[from] PluginStopped),
}

impl CallError {
    /// Whether the plugin answered that it does not implement the method (`-32601`).
    pub fn is_method_not_found(&self) -> bool {
        matches!(self, Self::Rpc(err) if err.is_method_not_found())
    }
}

/// What the reader found in answer to a call.
#[derive(Debug)]
enum Reply {
    Response(JsonRpcResponse),
    /// The reply was longer than this many bytes and was skipped.
    TooLong(usize),
}

type ReplySender = oneshot::Sender<Reply>;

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
    fn register(&self, id: u64) -> Option<PendingCall<'_>> {
        let (sender, reply) = oneshot::channel();
        self.lock().as_mut()?.insert(id, sender);
        Some(PendingCall {
            pending: self,
            id,
            reply,
        })
    }

    fn forget(&self, id: u64) {
        if let Some(calls) = self.lock().as_mut() {
            calls.remove(&id);
        }
    }

    fn take(&self, id: u64) -> Option<ReplySender> {
        self.lock().as_mut()?.remove(&id)
    }

    fn is_closed(&self) -> bool {
        self.lock().is_none()
    }

    /// Drops every waiting call (their callers see [`TransportError::Closed`]) and refuses
    /// new ones.
    fn close(&self) {
        self.lock().take();
    }
}

/// A call registered in [`Pending`]. Dropping it forgets the call, so nothing is left behind
/// when a call ends or its caller is cancelled.
struct PendingCall<'a> {
    pending: &'a Pending,
    id: u64,
    reply: oneshot::Receiver<Reply>,
}

impl Drop for PendingCall<'_> {
    fn drop(&mut self) {
        self.pending.forget(self.id);
    }
}

/// A request line on its way to the plugin's stdin.
struct Outgoing {
    id: u64,
    line: Vec<u8>,
    /// Receives the outcome of the write, and is dropped unused if the line is never written.
    /// It closes when the caller stops waiting.
    outcome: oneshot::Sender<io::Result<()>>,
}

/// JSON-RPC 2.0 client for one plugin process. Dropping it ends its background tasks.
pub(super) struct RpcClient {
    outbox: mpsc::Sender<Outgoing>,
    /// Tells the writer to close the plugin's stdin.
    close_stdin: Arc<Notify>,
    pending: Arc<Pending>,
    /// Tells the reader whose pushes to forward; `None` once it has.
    accept_pushes: std::sync::Mutex<Option<oneshot::Sender<String>>>,
    next_id: AtomicU64,
    writer: AbortHandle,
    reader: AbortHandle,
    /// Closes when the reader has ended.
    reading: watch::Receiver<()>,
}

impl RpcClient {
    /// Starts a client writing requests to `writer` and routing the lines read from `reader`:
    /// replies to waiting calls, notifications to `events` once [`Self::accept_pushes`] allows
    /// it. `label` names the plugin in logs.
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
        Self::start_with_line_limit(writer, reader, events, label, MAX_LINE_BYTES)
    }

    /// [`Self::start`], skipping lines of more than `max_line_bytes`.
    fn start_with_line_limit<W, R>(
        writer: W,
        reader: R,
        events: mpsc::Sender<PluginNotification>,
        label: String,
        max_line_bytes: usize,
    ) -> Self
    where
        W: AsyncWrite + Send + Unpin + 'static,
        R: AsyncRead + Send + Unpin + 'static,
    {
        let pending = Arc::new(Pending::open());
        let close_stdin = Arc::new(Notify::new());
        let (outbox, requests) = mpsc::channel(OUTBOX_CAPACITY);
        let writer = write_loop(writer, requests, Arc::clone(&close_stdin), label.clone());
        let lines = BoundedLines::new(reader, max_line_bytes);
        let (accept_pushes, accepted) = oneshot::channel();
        let pushes = Pushes {
            gate: PushGate::new(label.clone()),
            accepted: Some(accepted),
            events,
        };
        let reader = read_loop(lines, Arc::clone(&pending), pushes, label);
        let (still_reading, reading) = watch::channel(());
        let reader = async move {
            reader.await;
            drop(still_reading);
        };
        Self {
            outbox,
            close_stdin,
            pending,
            accept_pushes: std::sync::Mutex::new(Some(accept_pushes)),
            next_id: AtomicU64::new(1),
            writer: tokio::spawn(writer).abort_handle(),
            reader: tokio::spawn(reader).abort_handle(),
            reading,
        }
    }

    /// Forwards the plugin's notifications about `agent_id` from now on, starting with those
    /// already received. Until then none are forwarded, and those about another agent never are
    /// (see [`PushGate`]).
    pub(super) fn accept_pushes(&self, agent_id: String) {
        let accept = self
            .accept_pushes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(accept) = accept {
            // The reader is gone only when it failed, and has nothing to forward then.
            let _ = accept.send(agent_id);
        }
    }

    /// Calls `method` and waits up to `timeout` for its result, including the time it takes the
    /// plugin to read the request.
    ///
    /// Once this returns or is cancelled, the request is not sent if the plugin had not started
    /// to receive it.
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
        let mut waiting = self.pending.register(id).ok_or_else(closed)?;
        let exchange = async {
            tokio::select! {
                biased;
                reply = &mut waiting.reply => reply.map_err(|_| closed()),
                source = self.write_failure(id, line) => Err(TransportError::Write {
                    method: method.to_string(),
                    source,
                }),
            }
        };
        let reply = tokio::time::timeout(timeout, exchange)
            .await
            .unwrap_or_else(|_| {
                Err(TransportError::TimedOut {
                    method: method.to_string(),
                    timeout,
                })
            })?;
        match reply {
            Reply::Response(response) => into_result(method, response),
            Reply::TooLong(limit) => Err(TransportError::ReplyTooLong {
                method: method.to_string(),
                limit,
            }
            .into()),
        }
    }

    /// Hands `line` to the writer task. Resolves only if the line cannot be written, so that a
    /// call can race it against the reply.
    async fn write_failure(&self, id: u64, line: Vec<u8>) -> io::Error {
        let stdin_closed =
            || io::Error::new(io::ErrorKind::BrokenPipe, "the plugin's stdin is closed");
        let (outcome, written) = oneshot::channel();
        let request = Outgoing { id, line, outcome };
        if self.outbox.send(request).await.is_err() {
            return stdin_closed();
        }
        match written.await {
            Ok(Ok(())) => std::future::pending().await,
            Ok(Err(source)) => source,
            Err(_) => stdin_closed(),
        }
    }

    /// Sends `agent.shutdown`, waits up to `timeout` for the reply, then closes the plugin's
    /// stdin. Requests that are still queued fail without being sent.
    ///
    /// A plugin that stopped reading halfway through a line keeps its stdin open until it
    /// exits or [`Self::disconnect`] is called.
    pub(super) async fn shutdown(&self, timeout: Duration) -> Result<(), CallError> {
        let reply = self.call(methods::SHUTDOWN, None, timeout).await;
        self.close_stdin();
        reply.map(drop)
    }

    /// Ends both background tasks, even in the middle of a line, and fails every waiting call.
    /// For a plugin that has exited: a process it left behind may still hold its pipes open.
    pub(super) fn disconnect(&self) {
        self.writer.abort();
        self.reader.abort();
        self.pending.close();
    }

    /// Closes the plugin's stdin once the line being written is finished. Requests that are
    /// still queued fail without being sent.
    pub(super) fn close_stdin(&self) {
        self.close_stdin.notify_one();
    }

    /// Whether every call fails, because the plugin's stdout has closed.
    pub(super) fn is_closed(&self) -> bool {
        self.pending.is_closed()
    }

    /// Waits until the plugin's stdout has closed and everything read from it has been passed on,
    /// or [`Self::disconnect`] has taken effect. No notification is forwarded after that. Cancel
    /// safe.
    pub(super) async fn stdout_closed(&self) {
        // Nothing is ever sent: this returns when the reader drops its end.
        let _ = self.reading.clone().changed().await;
    }

    /// Whether both background tasks have ended.
    #[cfg(test)]
    pub(super) fn has_ended(&self) -> bool {
        self.writer.is_finished() && self.reader.is_finished()
    }
}

impl Drop for RpcClient {
    fn drop(&mut self) {
        self.disconnect();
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

/// Writes queued lines to the plugin's stdin, one at a time and always whole, until
/// `close_stdin` is notified or a write fails.
///
/// Returning closes the plugin's stdin and drops the lines still queued, which fails their
/// calls.
async fn write_loop<W: AsyncWrite + Unpin>(
    mut writer: W,
    mut requests: mpsc::Receiver<Outgoing>,
    close_stdin: Arc<Notify>,
    label: String,
) {
    loop {
        let next = tokio::select! {
            biased;
            () = close_stdin.notified() => None,
            next = requests.recv() => next,
        };
        let Some(mut request) = next else { break };
        // The plugin has seen nothing of this line yet, so it can still be withdrawn. `write`
        // guarantees that it wrote nothing if another branch completes first.
        let started = tokio::select! {
            biased;
            () = close_stdin.notified() => break,
            () = request.outcome.closed() => {
                debug!(plugin = %label, id = request.id, "dropping a request nobody waits for");
                continue;
            }
            started = writer.write(&request.line) => started,
        };
        // From here on the line must be finished, or the next one would be appended to it.
        let written = match started {
            Ok(sent) => write_rest(&mut writer, &request.line[sent..]).await,
            Err(err) => Err(err),
        };
        let failed = written.is_err();
        if let Err(err) = &written {
            let id = request.id;
            debug!(plugin = %label, id, error = %err, "failed to write to plugin stdin");
        }
        // The caller may have stopped waiting; its line was sent all the same.
        let _ = request.outcome.send(written);
        if failed {
            break;
        }
    }
    debug!(plugin = %label, "plugin stdin closed");
}

async fn write_rest<W: AsyncWrite + Unpin>(writer: &mut W, rest: &[u8]) -> io::Result<()> {
    writer.write_all(rest).await?;
    writer.flush().await
}

/// The way from the reader to the engine for the plugin's notifications.
struct Pushes {
    gate: PushGate,
    /// Receives the `agent_id` the plugin may push about, once its manifest is accepted; `None`
    /// after that.
    accepted: Option<oneshot::Receiver<String>>,
    events: mpsc::Sender<PluginNotification>,
}

impl Pushes {
    /// Waits until the plugin's manifest is accepted and returns its `agent_id`, once. `None`
    /// if that can no longer happen. Losing nothing when dropped, it can be called again.
    async fn accepted(&mut self) -> Option<String> {
        let agent_id = self.accepted.as_mut()?.await.ok();
        self.accepted = None;
        agent_id
    }

    /// Forwards what was held until now, and pushes about `agent_id` from now on.
    async fn open(&mut self, agent_id: String) {
        for notification in self.gate.open(agent_id) {
            self.send(notification).await;
        }
    }

    /// Forwards `notification`, which took `bytes` of JSON, as far as the gate lets it through.
    async fn push(&mut self, notification: PluginNotification, bytes: usize) {
        if let Some(notification) = self.gate.admit(notification, bytes) {
            self.send(notification).await;
        }
    }

    /// Waits for room in the event channel.
    async fn send(&self, notification: PluginNotification) {
        let method = notification.method();
        if self.events.send(notification).await.is_err() {
            debug!(method, "no receiver for plugin notification");
        }
    }
}

async fn read_loop<R: AsyncRead + Unpin>(
    mut lines: BoundedLines<R>,
    pending: Arc<Pending>,
    mut pushes: Pushes,
    label: String,
) {
    loop {
        let line = tokio::select! {
            biased;
            Some(agent_id) = pushes.accepted() => {
                pushes.open(agent_id).await;
                continue;
            }
            line = lines.next_line() => line,
        };
        match line {
            Ok(Some(Line::Whole(line))) => route_line(&line, &pending, &mut pushes, &label).await,
            Ok(Some(Line::TooLong(start))) => {
                skip_long_line(&start, lines.max_bytes(), &pending, &label);
            }
            Ok(None) => break,
            Err(err) => {
                warn!(plugin = %label, error = %err, "failed to read plugin stdout");
                break;
            }
        }
    }
    debug!(plugin = %label, "plugin stdout closed");
    pending.close();
    // A plugin can push and exit before its manifest was looked at.
    if let Some(agent_id) = pushes.accepted().await {
        pushes.open(agent_id).await;
    }
}

/// Logs a line that is too long to read, and fails the call it answers if `start` tells which
/// one that is.
///
/// Replies usually put `id` before `result`, where it can be read without looking at the rest.
/// Finding it anywhere else would mean parsing the whole line, so the call times out instead.
fn skip_long_line(start: &[u8], limit: usize, pending: &Pending, label: &str) {
    let id = leading_id(start);
    warn!(plugin = %label, id, limit, "skipping a line from plugin stdout that is too long");
    if let Some(reply) = id.and_then(|id| pending.take(id)) {
        // The caller may have just stopped waiting.
        let _ = reply.send(Reply::TooLong(limit));
    }
}

/// The `id` of the JSON-RPC message that `start` is the beginning of, if it is there whole.
fn leading_id(start: &[u8]) -> Option<u64> {
    struct FindId<'a>(&'a mut Option<u64>);

    impl<'de> Visitor<'de> for FindId<'_> {
        type Value = ();

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a JSON-RPC message")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<(), A::Error> {
            while let Some(name) = fields.next_key::<String>()? {
                if name == "id" {
                    let id = fields.next_value()?;
                    // The cut can fall inside the number, which then reads as a shorter one.
                    // Once the next field starts, it is known to be complete.
                    fields.next_key::<IgnoredAny>()?;
                    *self.0 = Some(id);
                    return Ok(());
                }
                fields.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }

    let mut id = None;
    // Always an error, because the message is cut: only what was found before it counts.
    let _ = serde_json::Deserializer::from_slice(start).deserialize_map(FindId(&mut id));
    id
}

/// Routes one line: a reply to its caller, a notification to `pushes` (waiting for room).
async fn route_line(line: &[u8], pending: &Pending, pushes: &mut Pushes, label: &str) {
    match parse_inbound(line) {
        Ok(None) => {}
        Ok(Some(Inbound::Response(response))) => deliver_reply(response, pending, label),
        Ok(Some(Inbound::Notification(notification))) => {
            pushes.push(*notification, line.len()).await;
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
            if reply.send(Reply::Response(response)).is_err() {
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
    use tokio::io::{AsyncBufReadExt, BufReader, DuplexStream, Lines};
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
        connect_with(64 * 1024, capacity)
    }

    /// Like [`connect`], with a stdin pipe that is full after `bytes` unread bytes.
    fn connect_with_stdin_buffer(
        bytes: usize,
    ) -> (RpcClient, FakePeer, mpsc::Receiver<PluginNotification>) {
        connect_with(bytes, 64)
    }

    /// Like [`connect`], skipping lines of more than `bytes`.
    fn connect_with_line_limit(
        bytes: usize,
    ) -> (RpcClient, FakePeer, mpsc::Receiver<PluginNotification>) {
        connect_to(64 * 1024, 64, bytes, true)
    }

    /// Like [`connect_with_capacity`], before the plugin's manifest is accepted.
    fn connect_unaccepted(
        capacity: usize,
    ) -> (RpcClient, FakePeer, mpsc::Receiver<PluginNotification>) {
        connect_to(64 * 1024, capacity, MAX_LINE_BYTES, false)
    }

    fn connect_with(
        stdin_buffer: usize,
        event_capacity: usize,
    ) -> (RpcClient, FakePeer, mpsc::Receiver<PluginNotification>) {
        connect_to(stdin_buffer, event_capacity, MAX_LINE_BYTES, true)
    }

    fn connect_to(
        stdin_buffer: usize,
        event_capacity: usize,
        max_line_bytes: usize,
        accept_pushes: bool,
    ) -> (RpcClient, FakePeer, mpsc::Receiver<PluginNotification>) {
        let (host_writer, peer_reader) = tokio::io::duplex(stdin_buffer);
        let (peer_writer, host_reader) = tokio::io::duplex(64 * 1024);
        let (events_tx, events_rx) = mpsc::channel(event_capacity);
        let client = RpcClient::start_with_line_limit(
            host_writer,
            host_reader,
            events_tx,
            "fake".into(),
            max_line_bytes,
        );
        if accept_pushes {
            client.accept_pushes("a".into());
        }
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

    /// A line limit that every message of these tests fits in, except the deliberately long ones.
    const SMALL_LIMIT: usize = 10_000;

    #[tokio::test(start_paused = true)]
    async fn a_reply_that_is_too_long_fails_its_call_at_once_even_if_it_never_ends() {
        let (client, mut peer, _events) = connect_with_line_limit(SMALL_LIMIT);
        let started = Instant::now();
        let call = client.call("agent.get_conversation", None, TIMEOUT);
        let answer = async {
            let (id, _) = peer.next_request().await;
            let start = format!(r#"{{"jsonrpc":"2.0","id":{id},"result":""#);
            peer.send_raw(&start).await;
            peer.send_raw(&"x".repeat(SMALL_LIMIT)).await;
        };
        let (result, ()) = tokio::join!(call, answer);
        assert!(
            matches!(
                result,
                Err(CallError::Transport(TransportError::ReplyTooLong { ref method, limit }))
                    if method == "agent.get_conversation" && limit == SMALL_LIMIT
            ),
            "{result:?}"
        );
        assert_eq!(started.elapsed(), Duration::ZERO);

        // Once the long line ends, later lines are read as usual.
        let call = client.call("agent.list_sessions", None, TIMEOUT);
        let answer = async {
            let (id, _) = peer.next_request().await;
            peer.send_raw(&"x".repeat(10 * SMALL_LIMIT)).await;
            peer.send_raw("\"}\n").await;
            peer.send(&result_reply(id, json!("sessions"))).await;
        };
        let (result, ()) = tokio::join!(call, answer);
        assert_eq!(result.unwrap(), json!("sessions"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_reply_that_does_not_start_with_its_id_ends_in_a_timeout() {
        let (client, mut peer, _events) = connect_with_line_limit(SMALL_LIMIT);
        let call = client.call("agent.get_conversation", None, TIMEOUT);
        let answer = async {
            let (id, _) = peer.next_request().await;
            let filler = "x".repeat(SMALL_LIMIT);
            let line = format!("{{\"result\":\"{filler}\",\"jsonrpc\":\"2.0\",\"id\":{id}}}\n");
            peer.send_raw(&line).await;
        };
        let (result, ()) = tokio::join!(call, answer);
        assert!(is_timeout(&result), "{result:?}");
    }

    #[tokio::test]
    async fn a_long_notification_is_skipped_and_the_next_one_forwarded() {
        let (_client, mut peer, mut events) = connect_with_line_limit(SMALL_LIMIT);
        peer.send(&remove(&"x".repeat(SMALL_LIMIT))).await;
        peer.send(&remove("next")).await;
        assert_eq!(events.recv().await, Some(removed("next")));
    }

    #[tokio::test]
    async fn a_transcript_of_tens_of_megabytes_is_accepted() {
        let (client, mut peer, _events) = connect();
        let transcript = "x".repeat(40 * 1024 * 1024);
        let call = client.call("agent.get_conversation", None, TIMEOUT * 12);
        let answer = async {
            let (id, _) = peer.next_request().await;
            peer.send(&result_reply(id, json!(transcript))).await;
        };
        let (result, ()) = tokio::join!(call, answer);
        assert!(result.unwrap().as_str() == Some(transcript.as_str()));
    }

    #[rstest]
    #[case::before_the_result(r#"{"jsonrpc":"2.0","id":42,"result":{"a"#, Some(42))]
    #[case::before_the_error(r#"{"id":7,"error":{"code":1,"mess"#, Some(7))]
    #[case::after_a_nested_value(r#"{"meta":{"id":1,"x":[2]},"id":3,"result":"#, Some(3))]
    #[case::after_the_result(r#"{"jsonrpc":"2.0","result":{"id":5,"a":"#, None)]
    #[case::cut_inside_the_number(r#"{"jsonrpc":"2.0","id":4"#, None)]
    #[case::null(r#"{"jsonrpc":"2.0","id":null,"error":{"#, None)]
    #[case::notification(r#"{"jsonrpc":"2.0","method":"agent.x","params":{"id":3"#, None)]
    #[case::not_json("xxxxxxxxx", None)]
    #[case::not_an_object(r#"["id",3,"#, None)]
    #[case::empty("", None)]
    fn the_id_of_a_cut_reply_is_read_only_from_its_start(
        #[case] start: &str,
        #[case] expected: Option<u64>,
    ) {
        assert_eq!(leading_id(start.as_bytes()), expected);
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

    #[tokio::test]
    async fn notifications_are_held_until_the_manifest_is_accepted() {
        // Room for one at a time: the others wait for it while more lines arrive.
        let (client, mut peer, mut events) = connect_unaccepted(1);
        let early = ["s1", "s2", "s3"];
        for id in early {
            peer.send(&remove(id)).await;
        }
        let (result, ()) = tokio::join!(client.call("m", None, TIMEOUT), async {
            let (id, _) = peer.next_request().await;
            peer.send(&result_reply(id, json!(1))).await;
        });
        // The reply came after the notifications, so all of them have been read.
        assert_eq!(result.unwrap(), json!(1));
        assert!(events.try_recv().is_err());

        client.accept_pushes("a".into());
        peer.send(&remove("s4")).await;
        for id in early.into_iter().chain(["s4"]) {
            assert_eq!(events.recv().await, Some(removed(id)));
        }
    }

    #[tokio::test]
    async fn notifications_held_when_the_plugin_exits_are_still_forwarded() {
        let (client, mut peer, mut events) = connect_unaccepted(4);
        peer.send(&remove("s1")).await;
        drop(peer);
        let ended = client.call("m", None, TIMEOUT).await;
        assert!(ended.is_err(), "{ended:?}");
        client.accept_pushes("a".into());
        assert_eq!(events.recv().await, Some(removed("s1")));
        assert_eq!(events.recv().await, None);
    }

    #[tokio::test]
    async fn notifications_of_a_refused_plugin_are_never_forwarded() {
        let (client, mut peer, mut events) = connect_unaccepted(4);
        peer.send(&remove("s1")).await;
        drop(client);
        assert_eq!(events.recv().await, None);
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

    /// Fails the test, rather than hanging it, when `future` never finishes (in paused time).
    async fn finishes<F: Future>(future: F) -> F::Output {
        tokio::time::timeout(Duration::from_secs(3600), future)
            .await
            .expect("still pending after an hour")
    }

    fn is_timeout(result: &Result<Value, CallError>) -> bool {
        matches!(
            result,
            Err(CallError::Transport(TransportError::TimedOut { .. }))
        )
    }

    fn is_write_error(result: &Result<Value, CallError>) -> bool {
        matches!(
            result,
            Err(CallError::Transport(TransportError::Write { .. }))
        )
    }

    /// The length of the line that asks for `method` without params, as request `id`.
    fn line_len(id: u64, method: &str) -> usize {
        serde_json::to_vec(&JsonRpcRequest::new(id, method, None))
            .unwrap()
            .len()
            + 1
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_times_out_when_the_plugin_never_reads_its_request() {
        let (client, _peer, _events) = connect_with_stdin_buffer(64);
        let timeout = Duration::from_secs(3);
        let params = json!({ "message": "x".repeat(500) });
        let started = Instant::now();
        let result = finishes(client.call("agent.send_message", Some(params), timeout)).await;
        assert!(is_timeout(&result), "{result:?}");
        assert_eq!(started.elapsed(), timeout);
    }

    #[tokio::test(start_paused = true)]
    async fn calls_beyond_the_queue_time_out_when_the_plugin_never_reads() {
        let (client, _peer, _events) = connect_with_stdin_buffer(16);
        let client = Arc::new(client);
        let timeout = Duration::from_secs(3);
        let started = Instant::now();
        let calls: Vec<_> = (0..200)
            .map(|_| {
                let client = Arc::clone(&client);
                tokio::spawn(async move { client.call("agent.list_links", None, timeout).await })
            })
            .collect();
        for call in calls {
            let result = finishes(call).await.unwrap();
            assert!(is_timeout(&result), "{result:?}");
        }
        assert_eq!(started.elapsed(), timeout);
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_call_does_not_cut_its_line_short() {
        let (client, mut peer, _events) = connect_with_stdin_buffer(40);
        let cancelled = client.call("agent.list_sessions", None, TIMEOUT);
        let outer = tokio::time::timeout(Duration::from_millis(20), cancelled).await;
        assert!(outer.is_err());

        let call = client.call("agent.list_links", None, TIMEOUT);
        let answer = async {
            assert_eq!(peer.next_request().await.1, "agent.list_sessions");
            let (id, method) = peer.next_request().await;
            assert_eq!(method, "agent.list_links");
            peer.send(&result_reply(id, json!("links"))).await;
        };
        let (result, ()) = finishes(async { tokio::join!(call, answer) }).await;
        assert_eq!(result.unwrap(), json!("links"));
    }

    /// The first request fills the pipe, so the second is stuck either behind it in the queue
    /// or at the front of it, with no byte written yet.
    #[rstest]
    #[case::behind_a_half_written_line(40)]
    #[case::waiting_to_write_its_first_byte(line_len(1, "agent.list_sessions"))]
    #[tokio::test(start_paused = true)]
    async fn a_request_is_never_written_once_its_caller_has_timed_out(#[case] buffer: usize) {
        let (client, mut peer, _events) = connect_with_stdin_buffer(buffer);
        let short = Duration::from_millis(800);
        let poll = finishes(client.call("agent.list_sessions", None, short)).await;
        assert!(is_timeout(&poll), "{poll:?}");
        let params = json!({ "session_id": "s1", "message": "deploy" });
        let send = finishes(client.call("agent.send_message", Some(params), short)).await;
        assert!(is_timeout(&send), "{send:?}");

        // The plugin recovers: it sees the line that was already on its way, then live calls.
        let call = client.call("agent.list_links", None, TIMEOUT);
        let answer = async {
            assert_eq!(peer.next_request().await.1, "agent.list_sessions");
            let (id, method) = peer.next_request().await;
            assert_eq!(method, "agent.list_links");
            peer.send(&result_reply(id, json!("links"))).await;
        };
        let (result, ()) = finishes(async { tokio::join!(call, answer) }).await;
        assert_eq!(result.unwrap(), json!("links"));
    }

    #[tokio::test(start_paused = true)]
    async fn calls_fail_at_once_with_a_write_error_when_the_plugin_closes_stdin() {
        let (client, peer, _events) = connect_with_stdin_buffer(16);
        let FakePeer { requests, replies } = peer;
        let started = Instant::now();
        let writing = client.call("agent.list_sessions", None, TIMEOUT);
        let queued = client.call("agent.list_links", None, TIMEOUT);
        let close = async {
            tokio::task::yield_now().await;
            drop(requests);
        };
        let (writing, queued, ()) = tokio::join!(writing, queued, close);
        let later = client.call("agent.list_links", None, TIMEOUT).await;
        for result in [writing, queued, later] {
            assert!(is_write_error(&result), "{result:?}");
        }
        assert_eq!(started.elapsed(), Duration::ZERO);
        drop(replies);
    }

    #[tokio::test(start_paused = true)]
    async fn a_blocked_call_fails_at_once_when_stdout_ends() {
        let (client, peer, _events) = connect_with_stdin_buffer(16);
        let FakePeer { requests, replies } = peer;
        let started = Instant::now();
        let call = client.call("agent.list_sessions", None, TIMEOUT);
        let close = async {
            tokio::task::yield_now().await;
            drop(replies);
        };
        let (result, ()) = finishes(async { tokio::join!(call, close) }).await;
        assert!(
            matches!(
                result,
                Err(CallError::Transport(TransportError::Closed { .. }))
            ),
            "{result:?}"
        );
        assert_eq!(started.elapsed(), Duration::ZERO);
        drop(requests);
    }

    /// How many calls the client still remembers.
    fn waiting_calls(client: &RpcClient) -> usize {
        client.pending.lock().as_ref().map_or(0, HashMap::len)
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_calls_are_forgotten() {
        let (client, _peer, _events) = connect();
        for _ in 0..100 {
            let call = client.call("agent.list_sessions", None, TIMEOUT);
            let outer = tokio::time::timeout(Duration::from_millis(1), call).await;
            assert!(outer.is_err());
        }
        assert_eq!(waiting_calls(&client), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn finished_calls_are_forgotten_however_they_end() {
        let (client, mut peer, _events) = connect();
        let answered = client.call("answered", None, TIMEOUT);
        let answer = async {
            assert_eq!(waiting_calls(&client), 1);
            let (id, _) = peer.next_request().await;
            peer.send(&result_reply(id, json!("ok"))).await;
        };
        assert!(tokio::join!(answered, answer).0.is_ok());
        assert_eq!(waiting_calls(&client), 0);

        let timed_out = client.call("unanswered", None, TIMEOUT).await;
        assert!(is_timeout(&timed_out), "{timed_out:?}");
        assert_eq!(waiting_calls(&client), 0);

        drop(peer.requests);
        let unsent = client.call("unsent", None, TIMEOUT).await;
        assert!(is_write_error(&unsent), "{unsent:?}");
        assert_eq!(waiting_calls(&client), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_to_a_cancelled_call_does_not_disturb_the_next_call() {
        let (client, mut peer, _events) = connect();
        let cancelled = client.call("cancelled", None, TIMEOUT);
        let outer = tokio::time::timeout(Duration::from_millis(1), cancelled).await;
        assert!(outer.is_err());
        let (late_id, _) = peer.next_request().await;

        let call = client.call("next", None, TIMEOUT);
        let answer = async {
            peer.send(&result_reply(late_id, json!("late"))).await;
            let (id, _) = peer.next_request().await;
            peer.send(&result_reply(id, json!("next"))).await;
        };
        let (result, ()) = finishes(async { tokio::join!(call, answer) }).await;
        assert_eq!(result.unwrap(), json!("next"));
    }

    /// Reads what is left of the plugin's stdin and returns the methods requested.
    async fn remaining_methods(mut peer: FakePeer) -> Vec<String> {
        let mut methods = Vec::new();
        while let Some(line) = peer.requests.next_line().await.unwrap() {
            let request: JsonRpcRequest = serde_json::from_str(&line).unwrap();
            methods.push(request.method);
        }
        methods
    }

    async fn ends(task: &AbortHandle) {
        finishes(async {
            while !task.is_finished() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_sends_the_request_and_then_closes_stdin() {
        let (client, mut peer, _events) = connect();
        let answer = async {
            let (id, method) = peer.next_request().await;
            assert_eq!(method, methods::SHUTDOWN);
            peer.send(&result_reply(id, json!({ "ok": true }))).await;
            remaining_methods(peer).await
        };
        let (reply, rest) =
            finishes(async { tokio::join!(client.shutdown(TIMEOUT), answer) }).await;
        reply.unwrap();
        assert!(rest.is_empty(), "{rest:?}");
        ends(&client.writer).await;
    }

    #[tokio::test(start_paused = true)]
    async fn calls_after_shutdown_fail_at_once() {
        let (client, _peer, _events) = connect();
        let short = Duration::from_millis(250);
        assert!(client.shutdown(short).await.is_err());
        let started = Instant::now();
        let result = client.call("agent.list_sessions", None, TIMEOUT).await;
        assert!(is_write_error(&result), "{result:?}");
        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    /// Whether stuck in the middle of a line or before the first byte of one.
    #[rstest]
    #[case::halfway_through_a_line(40)]
    #[case::between_two_lines(line_len(1, "agent.list_sessions"))]
    #[tokio::test(start_paused = true)]
    async fn shutdown_of_a_stuck_plugin_returns_within_its_timeout(#[case] buffer: usize) {
        let (client, peer, _events) = connect_with_stdin_buffer(buffer);
        let short = Duration::from_millis(250);
        let poll = client.call("agent.list_sessions", None, short).await;
        assert!(is_timeout(&poll), "{poll:?}");

        let started = Instant::now();
        let reply = finishes(client.shutdown(short)).await;
        assert!(
            matches!(
                reply,
                Err(CallError::Transport(TransportError::TimedOut { .. }))
            ),
            "{reply:?}"
        );
        assert_eq!(started.elapsed(), short);

        // Given another chance to read, the plugin gets a whole line and then the end of stdin.
        assert_eq!(
            finishes(remaining_methods(peer)).await,
            ["agent.list_sessions"]
        );
        ends(&client.writer).await;
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_fails_the_calls_still_queued_behind_a_stuck_one() {
        let (client, _peer, _events) = connect_with_stdin_buffer(line_len(1, "first"));
        let short = Duration::from_millis(250);
        assert!(is_timeout(&client.call("first", None, short).await));

        let started = Instant::now();
        let queued = client.call("agent.get_conversation", None, TIMEOUT);
        let (queued, reply) =
            finishes(async { tokio::join!(queued, client.shutdown(short)) }).await;
        assert!(reply.is_err());
        assert!(is_write_error(&queued), "{queued:?}");
        assert_eq!(started.elapsed(), short);
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_client_ends_its_tasks_even_halfway_through_a_line() {
        let (client, _peer, _events) = connect_with_stdin_buffer(16);
        let short = Duration::from_millis(250);
        assert!(is_timeout(&client.call("first", None, short).await));
        let tasks = [client.writer.clone(), client.reader.clone()];
        assert!(tasks.iter().all(|task| !task.is_finished()));
        drop(client);
        for task in &tasks {
            ends(task).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn many_concurrent_calls_through_a_small_pipe_get_their_own_replies() {
        let (client, mut peer, _events) = connect_with_stdin_buffer(16);
        let client = Arc::new(client);
        let calls: Vec<_> = (0..100)
            .map(|n| {
                let client = Arc::clone(&client);
                let method = format!("method-{n}");
                tokio::spawn(async move {
                    let result = client.call(&method, None, TIMEOUT).await;
                    (method, result)
                })
            })
            .collect();
        let mut requests = Vec::new();
        for _ in 0..calls.len() {
            requests.push(finishes(peer.next_request()).await);
        }
        for (id, method) in requests.into_iter().rev() {
            peer.send(&result_reply(id, json!(method))).await;
        }
        for call in calls {
            let (method, result) = finishes(call).await.unwrap();
            assert_eq!(result.unwrap(), json!(method));
        }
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
