//! Tests of [`StdioPluginAdapter`] against real plugin processes (POSIX `sh` scripts).

use super::fake_plugin::{FakePlugin, received_methods, received_requests, saw_end_of_stdin};
use super::*;
use crate::adapter::{ModelChoice, ReopenOptions};
use crate::test_support::FakeAdapter;
use panoptes_dash_protocol::{PROTOCOL_VERSION, SessionStatus, error_codes};
use serde_json::{Value, json};
use std::path::PathBuf;
use tempfile::TempDir;

/// An installed fake plugin; the directory is deleted on drop.
struct Installed {
    _dir: TempDir,
    path: PathBuf,
}

fn install(plugin: FakePlugin) -> Installed {
    let dir = TempDir::new().unwrap();
    let path = plugin.install(&dir.path().join("plugin"));
    Installed { _dir: dir, path }
}

/// Timeouts long enough for a loaded CI machine; no test here waits for one to expire.
fn generous_timeouts() -> Timeouts {
    Timeouts {
        handshake: Duration::from_secs(30),
        poll: Duration::from_secs(30),
        conversation: Duration::from_secs(30),
        send: Duration::from_secs(30),
        start_session: Duration::from_secs(30),
        resume_session: Duration::from_secs(30),
        shutdown: Duration::from_secs(10),
    }
}

async fn start(
    command: PluginCommand,
) -> (
    Result<StdioPluginAdapter, PluginHostError>,
    mpsc::Receiver<PluginNotification>,
) {
    start_beside(&AdapterRegistry::new(), command).await
}

/// Like [`start`], next to the adapters in `registered`.
async fn start_beside(
    registered: &AdapterRegistry,
    command: PluginCommand,
) -> (
    Result<StdioPluginAdapter, PluginHostError>,
    mpsc::Receiver<PluginNotification>,
) {
    let (events, received) = mpsc::channel(16);
    let adapter = StdioPluginAdapter::start(command, registered, events, generous_timeouts()).await;
    (adapter, received)
}

/// Runs the script through `sh` rather than executing the new file itself: macOS checks every
/// freshly written executable on first launch, which serializes parallel tests for seconds.
fn via_sh(installed: &Installed) -> PluginCommand {
    PluginCommand::Shell(format!("exec sh '{}'", installed.path.display()))
}

async fn spawn(installed: &Installed) -> StdioPluginAdapter {
    start(via_sh(installed)).await.0.unwrap()
}

async fn spawn_plugin(plugin: FakePlugin) -> (StdioPluginAdapter, Installed) {
    let installed = install(plugin);
    (spawn(&installed).await, installed)
}

fn error_reply(code: i64, message: &str) -> Value {
    json!({ "error": { "code": code, "message": message } })
}

fn session(id: &str) -> SessionSnapshot {
    SessionSnapshot {
        session_id: id.into(),
        agent_id: "fake".into(),
        agent_display_name: "Fake Agent".into(),
        title: "Task".into(),
        status: SessionStatus::Idle,
        status_detail: None,
        waiting_kind: None,
        pending_question: None,
        cwd: None,
        // A PID the host must never type into: plugin-reported PIDs are not trusted.
        pid: Some(std::process::id()),
        started_at_ms: None,
        updated_at_ms: 1,
        peer_name: None,
        group_id: None,
        usage: None,
        metadata: std::collections::BTreeMap::new(),
    }
}

fn session_json(id: &str, status: &str) -> Value {
    json!({
        "session_id": id,
        "agent_id": "fake",
        "agent_display_name": "Fake Agent",
        "title": "Task",
        "status": status,
        "updated_at_ms": 200
    })
}

fn push_only_manifest() -> Value {
    json!({
        "agent_id": "push-only",
        "display_name": "Push Only",
        "protocol_version": PROTOCOL_VERSION,
        "supports_poll": false,
        "supports_push": true
    })
}

fn send_error(err: &AdapterError) -> &SendError {
    match err {
        AdapterError::Send(err) => err,
        other => panic!("not a SendError: {other:?}"),
    }
}

/// The rpc error carried by `err`.
fn rpc_error(err: &AdapterError) -> &RpcError {
    match err {
        AdapterError::Plugin(CallError::Rpc(err)) => err,
        other => panic!("not an RpcError: {other:?}"),
    }
}

/// `text` as the engine hands it over: already sanitized.
fn msg(text: &str) -> SanitizedMessage {
    crate::terminal::sanitize_message(text).unwrap()
}

#[tokio::test]
async fn spawn_reads_the_manifest_from_the_handshake() {
    let (adapter, _plugin) = spawn_plugin(FakePlugin::capable("fake")).await;
    let manifest = adapter.manifest();
    assert_eq!(
        (
            manifest.agent_id.as_str(),
            manifest.protocol_version.as_str()
        ),
        ("fake", PROTOCOL_VERSION)
    );
}

#[tokio::test]
async fn a_discovered_plugin_whose_path_contains_spaces_starts() {
    let dir = TempDir::new().unwrap();
    let path = dir
        .path()
        .join("Library/Application Support/panoptes/plugins/fake agent");
    FakePlugin::capable("spaced").install(&path);

    let (adapter, _) = start(PluginCommand::Executable(path)).await;
    assert_eq!(adapter.unwrap().manifest().agent_id, "spaced");
}

#[tokio::test]
async fn a_cli_path_containing_spaces_starts_without_a_shell() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("Application Support/plugins/fake agent");
    FakePlugin::capable("spaced").install(&path);

    let (adapter, _) = start(PluginCommand::from_cli_arg(path.to_str().unwrap())).await;
    assert_eq!(adapter.unwrap().manifest().agent_id, "spaced");
}

#[tokio::test]
async fn a_cli_command_line_starts_through_the_shell() {
    let installed = install(FakePlugin::capable("via-shell"));
    let command_line = format!("exec sh '{}'", installed.path.display());

    let (adapter, _) = start(PluginCommand::from_cli_arg(&command_line)).await;
    assert_eq!(adapter.unwrap().manifest().agent_id, "via-shell");
}

#[tokio::test]
async fn spawn_executable_fails_for_a_missing_file() {
    let dir = TempDir::new().unwrap();
    let (events, _) = mpsc::channel(16);
    let missing = dir.path().join("missing");
    let result =
        StdioPluginAdapter::spawn_executable(&missing, &AdapterRegistry::new(), events).await;
    let err = result.err().expect("missing executable must fail");
    let PluginHostError::Spawn { source, .. } = &err else {
        panic!("expected a spawn error, got {err:?}");
    };
    assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
}

#[tokio::test]
async fn spawn_fails_when_the_plugin_exits_before_the_handshake() {
    let (events, _) = mpsc::channel(16);
    let command = "sh -c 'read line; exit 0'";
    let result = StdioPluginAdapter::spawn(command, &AdapterRegistry::new(), events).await;
    let err = result.err().expect("early exit must fail");
    assert!(matches!(
        err,
        PluginHostError::Handshake {
            source: CallError::Transport(TransportError::Closed { .. }),
            ..
        }
    ));
}

#[tokio::test]
async fn start_fails_for_an_invalid_manifest() {
    let installed = install(FakePlugin::new(json!({ "bad": 1 })));
    let (result, _) = start(via_sh(&installed)).await;
    let err = result.err().expect("invalid manifest must fail");
    assert!(
        matches!(err, PluginHostError::InvalidManifest { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn start_refuses_an_agent_id_with_control_characters() {
    let installed = install(FakePlugin::capable("fake\u{1b}]0;OWNED\u{7}"));
    let (result, _) = start(via_sh(&installed)).await;
    let err = result.err().expect("hostile agent id must fail");
    assert!(
        matches!(err, PluginHostError::InvalidAgentId { .. }),
        "{err:?}"
    );
    assert!(!err.to_string().chars().any(char::is_control), "{err:?}");
}

#[tokio::test]
async fn manifest_text_and_rpc_errors_lose_their_control_codes() {
    let plugin = FakePlugin::new(json!({
        "agent_id": "fake",
        "display_name": "\u{1b}[1mFake\u{1b}[0m Agent\u{1b}]52;c;ZXZpbA==\u{7}",
        "protocol_version": "0.1.0\u{9b}2J",
        "supports_poll": true,
        "supports_push": true
    }))
    .on(
        methods::LIST_SESSIONS,
        error_reply(error_codes::SERVER_ERROR, "sessions\u{1b}[2J broken\u{7}"),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    assert_eq!(adapter.manifest().display_name, "Fake Agent");
    assert_eq!(adapter.manifest().protocol_version, "0.1.0");

    let err = adapter
        .poll_sessions(&PollContext::default())
        .await
        .unwrap_err();
    assert_eq!(rpc_error(&err).message, "sessions broken");
}

#[tokio::test]
async fn manifest_display_name_is_truncated_to_title_limit_by_characters() {
    let long = format!("\u{1b}[1m{}\u{1b}[0m", "é".repeat(300));
    let plugin = FakePlugin::new(json!({
        "agent_id": "fake",
        "display_name": long,
        "protocol_version": PROTOCOL_VERSION,
        "supports_poll": true,
        "supports_push": false
    }));
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let name = &adapter.manifest().display_name;
    assert_eq!(name.chars().count(), MAX_TITLE_CHARS);
    assert!(name.ends_with('…'));
    assert!(name.starts_with("ééé"));
}

#[tokio::test]
async fn noise_on_stdout_does_not_break_the_plugin() {
    let plugin = FakePlugin::capable("fake")
        .after_handshake("not-json-noise")
        .after_handshake("")
        .on(
            methods::LIST_SESSIONS,
            json!({ "result": { "sessions": [] } }),
        );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let sessions = adapter.poll_sessions(&PollContext::default()).await;
    assert!(sessions.unwrap().is_empty());
}

#[tokio::test]
async fn pushed_notifications_reach_the_event_channel() {
    let upsert = json!({
        "jsonrpc": "2.0",
        "method": "agent.session_upsert",
        "params": { "session": session_json("push-1", "waiting for input") }
    });
    let installed = install(FakePlugin::capable("fake").after_handshake(&upsert.to_string()));
    let (adapter, mut received) = start(via_sh(&installed)).await;
    let _adapter = adapter.unwrap();

    let Some(PluginNotification::SessionUpsert { session }) = received.recv().await else {
        panic!("expected a session upsert");
    };
    assert_eq!(
        (session.session_id.as_str(), session.status),
        ("push-1", SessionStatus::WaitingForInput)
    );
}

fn session_remove(agent_id: &str, session_id: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "method": "agent.session_remove",
        "params": { "agent_id": agent_id, "session_id": session_id }
    })
    .to_string()
}

/// The ids in the `session_remove` pushes waiting in `received`, as `agent_id/session_id`.
fn removed(received: &mut mpsc::Receiver<PluginNotification>) -> Vec<String> {
    let mut ids = Vec::new();
    while let Ok(notification) = received.try_recv() {
        let PluginNotification::SessionRemove {
            agent_id,
            session_id,
        } = notification
        else {
            panic!("unexpected {notification:?}");
        };
        ids.push(format!("{agent_id}/{session_id}"));
    }
    ids
}

#[tokio::test]
async fn pushes_about_other_agents_never_reach_the_event_channel() {
    let plugin = FakePlugin::capable("fake")
        .before_handshake_reply(&session_remove("claude-code", "early"))
        .before_handshake_reply(&session_remove("fake", "early"))
        .after_handshake(&session_remove("claude-code", "late"))
        .after_handshake(&session_remove("fake", "late"));
    let installed = install(plugin);
    let (adapter, mut received) = start(via_sh(&installed)).await;
    // The reply comes after the pushes, so by now all of them have been read.
    adapter.unwrap().shutdown().await;
    assert_eq!(removed(&mut received), ["fake/early", "fake/late"]);
}

#[tokio::test]
async fn a_plugin_claiming_a_registered_agent_id_is_shut_down_and_cannot_push() {
    let mut registered = AdapterRegistry::new();
    registered.register(std::sync::Arc::new(FakeAdapter::new("claude-code")));
    let plugin = FakePlugin::capable("claude-code")
        .before_handshake_reply(&session_remove("claude-code", "early"))
        .after_handshake(&session_remove("claude-code", "late"));
    let installed = install(plugin);

    let (result, mut received) = start_beside(&registered, via_sh(&installed)).await;

    let err = result.err().expect("a taken agent id must be refused");
    assert!(
        matches!(&err, PluginHostError::AgentIdTaken { agent_id, .. } if agent_id == "claude-code"),
        "{err:?}"
    );
    assert_eq!(
        received_methods(&installed.path),
        [methods::HANDSHAKE, methods::SHUTDOWN]
    );
    assert_eq!(removed(&mut received), Vec::<String>::new());
}

#[tokio::test]
async fn poll_sessions_returns_the_plugin_sessions() {
    let plugin = FakePlugin::capable("fake").on(
        methods::LIST_SESSIONS,
        json!({ "result": { "sessions": [session_json("poll-1", "working")] } }),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let sessions = adapter
        .poll_sessions(&PollContext::default())
        .await
        .unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].status, SessionStatus::Working);
}

#[tokio::test]
async fn poll_sessions_sends_recent_hours() {
    let plugin = FakePlugin::capable("fake").on(
        methods::LIST_SESSIONS,
        json!({ "result": { "sessions": [] } }),
    );
    let (adapter, installed) = spawn_plugin(plugin).await;
    adapter
        .poll_sessions(&PollContext { recent_hours: 48 })
        .await
        .unwrap();
    let requests = received_requests(&installed.path);
    assert_eq!(requests[1]["params"], json!({ "recent_hours": 48 }));
}

#[tokio::test]
async fn poll_sessions_propagates_rpc_errors() {
    let plugin = FakePlugin::capable("fake").on(
        methods::LIST_SESSIONS,
        error_reply(error_codes::SERVER_ERROR, "sessions broken"),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let err = adapter
        .poll_sessions(&PollContext::default())
        .await
        .unwrap_err();
    let rpc = rpc_error(&err);
    assert_eq!(
        (rpc.code, rpc.message.as_str()),
        (error_codes::SERVER_ERROR, "sessions broken")
    );
}

#[tokio::test]
async fn poll_links_returns_the_plugin_links() {
    let link = json!({
        "source": { "agent_id": "fake", "session_id": "a" },
        "target": { "agent_id": "fake", "session_id": "b" },
        "direction": "bidirectional",
        "message_count": 2,
        "last_activity_ms": 250
    });
    let plugin = FakePlugin::capable("fake").on(
        methods::LIST_LINKS,
        json!({ "result": { "links": [link] } }),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let links = adapter
        .poll_links(&PollContext::default(), &[])
        .await
        .unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].message_count, 2);
}

#[tokio::test]
async fn poll_links_is_empty_when_the_plugin_lacks_the_method() {
    let (adapter, _plugin) = spawn_plugin(FakePlugin::capable("fake")).await;
    let links = adapter.poll_links(&PollContext::default(), &[]).await;
    assert!(links.unwrap().is_empty());
}

#[tokio::test]
async fn poll_links_propagates_other_rpc_errors() {
    let plugin = FakePlugin::capable("fake").on(
        methods::LIST_LINKS,
        error_reply(error_codes::SERVER_ERROR, "links broken"),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let err = adapter
        .poll_links(&PollContext::default(), &[])
        .await
        .unwrap_err();
    assert_eq!(rpc_error(&err).code, error_codes::SERVER_ERROR);
}

#[tokio::test]
async fn get_conversation_returns_the_plugin_transcript() {
    let conversation = json!({
        "agent_id": "fake",
        "session_id": "s1",
        "messages": [
            { "role": "user", "content": "Run tests", "timestamp_ms": 100 },
            { "role": "assistant", "content": "Running them now.", "timestamp_ms": 150 }
        ]
    });
    let plugin = FakePlugin::capable("fake").on(
        methods::GET_CONVERSATION,
        json!({ "result": { "conversation": conversation } }),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let conv = adapter.get_conversation("s1").await.unwrap();
    let contents: Vec<_> = conv.messages.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(contents, ["Run tests", "Running them now."]);
}

#[tokio::test]
async fn get_conversation_is_empty_when_the_plugin_lacks_the_method() {
    let (adapter, _plugin) = spawn_plugin(FakePlugin::capable("fake")).await;
    let conv = adapter.get_conversation("s1").await.unwrap();
    assert_eq!(conv, adapter.empty_conversation("s1"));
}

#[tokio::test]
async fn get_conversation_propagates_other_rpc_errors() {
    let plugin = FakePlugin::capable("fake").on(
        methods::GET_CONVERSATION,
        error_reply(error_codes::SERVER_ERROR, "conv failed"),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let err = adapter.get_conversation("s1").await.unwrap_err();
    assert_eq!(rpc_error(&err).message, "conv failed");
}

#[tokio::test]
async fn get_conversation_reports_a_reply_without_result() {
    let plugin = FakePlugin::capable("fake").on(methods::GET_CONVERSATION, json!({}));
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let err = adapter.get_conversation("s1").await.unwrap_err();
    assert!(matches!(
        err,
        AdapterError::Plugin(CallError::Transport(TransportError::EmptyResponse { .. }))
    ));
}

#[tokio::test]
async fn a_push_only_plugin_is_never_polled() {
    let (adapter, installed) = spawn_plugin(FakePlugin::new(push_only_manifest())).await;
    let ctx = PollContext::default();
    assert!(adapter.poll_sessions(&ctx).await.unwrap().is_empty());
    assert!(adapter.poll_links(&ctx, &[]).await.unwrap().is_empty());
    assert!(
        adapter
            .get_conversation("any")
            .await
            .unwrap()
            .messages
            .is_empty()
    );
    assert_eq!(received_methods(&installed.path), [methods::HANDSHAKE]);
}

#[tokio::test]
async fn send_message_returns_the_plugin_result() {
    let plugin = FakePlugin::capable("fake").on(
        methods::SEND_MESSAGE,
        json!({ "result": { "ok": true, "delivery": "plugin-rpc" } }),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let result = adapter
        .send_message(&session("s1"), &msg("Add coverage"), None)
        .await
        .unwrap();
    assert_eq!(
        result,
        SendMessageResult {
            ok: true,
            delivery: Some("plugin-rpc".into()),
        }
    );
}

#[tokio::test]
async fn send_message_sends_the_session_id_and_sanitized_text() {
    let plugin =
        FakePlugin::capable("fake").on(methods::SEND_MESSAGE, json!({ "result": { "ok": true } }));
    let (adapter, installed) = spawn_plugin(plugin).await;
    adapter
        .send_message(&session("s1"), &msg("Add coverage\u{7}\r\n"), None)
        .await
        .unwrap();
    let requests = received_requests(&installed.path);
    assert_eq!(
        requests[1]["params"],
        json!({ "session_id": "s1", "message": "Add coverage" })
    );
    assert!(requests[1]["params"].get("from").is_none());
}

#[tokio::test]
async fn send_message_forwards_from_endpoint_on_the_wire() {
    let plugin =
        FakePlugin::capable("fake").on(methods::SEND_MESSAGE, json!({ "result": { "ok": true } }));
    let (adapter, installed) = spawn_plugin(plugin).await;
    let sender = panoptes_dash_protocol::SessionEndpoint {
        agent_id: "claude-code".into(),
        session_id: "cp-1".into(),
    };
    adapter
        .send_message(&session("s1"), &msg("Sync schema"), Some(&sender))
        .await
        .unwrap();
    let requests = received_requests(&installed.path);
    assert_eq!(
        requests[1]["params"],
        json!({
            "session_id": "s1",
            "message": "Sync schema",
            "from": { "agent_id": "claude-code", "session_id": "cp-1" }
        })
    );
}

/// Readiness is checked once, by the engine's send path, against the provider's own poll;
/// the host forwards whatever the engine let through.
#[tokio::test]
async fn send_message_leaves_readiness_checks_to_the_engine() {
    let plugin =
        FakePlugin::capable("fake").on(methods::SEND_MESSAGE, json!({ "result": { "ok": true } }));
    let (adapter, installed) = spawn_plugin(plugin).await;
    let waiting = SessionSnapshot {
        status: SessionStatus::WaitingForInput,
        status_detail: Some("permission prompt".into()),
        ..session("s1")
    };
    adapter
        .send_message(&waiting, &msg("hi"), None)
        .await
        .unwrap();
    assert_eq!(
        received_methods(&installed.path),
        [methods::HANDSHAKE, methods::SEND_MESSAGE]
    );
}

#[tokio::test]
async fn send_message_never_calls_a_plugin_without_send_support() {
    let manifest = json!({
        "agent_id": "no-send",
        "display_name": "No Send",
        "protocol_version": PROTOCOL_VERSION
    });
    let plugin =
        FakePlugin::new(manifest).on(methods::SEND_MESSAGE, json!({ "result": { "ok": true } }));
    let (adapter, installed) = spawn_plugin(plugin).await;

    let err = adapter
        .send_message(&session("s1"), &msg("hi"), None)
        .await
        .unwrap_err();
    assert_eq!(
        send_error(&err),
        &SendError::Unsupported {
            agent_id: "no-send".into()
        }
    );
    assert_eq!(received_methods(&installed.path), [methods::HANDSHAKE]);
}

/// A plugin that advertises send support but answers "Method not found" must not trigger
/// keystroke injection into the terminal of the PID it reported.
#[tokio::test]
async fn send_message_is_unsupported_when_the_plugin_lacks_the_method() {
    let (adapter, _plugin) = spawn_plugin(FakePlugin::capable("fake")).await;
    let err = adapter
        .send_message(&session("s1"), &msg("hi"), None)
        .await
        .unwrap_err();
    assert_eq!(
        send_error(&err),
        &SendError::Unsupported {
            agent_id: "fake".into()
        }
    );
}

#[tokio::test]
async fn send_message_failure_is_a_delivery_error() {
    let plugin = FakePlugin::capable("fake")
        .on_session(
            methods::SEND_MESSAGE,
            "busy",
            error_reply(error_codes::SERVER_ERROR, "send rejected"),
        )
        .on(methods::SEND_MESSAGE, json!({ "result": { "ok": true } }));
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let err = adapter
        .send_message(&session("busy"), &msg("hi"), None)
        .await
        .unwrap_err();
    assert!(
        matches!(send_error(&err), SendError::Delivery(detail) if detail.contains("send rejected"))
    );
}

#[tokio::test]
async fn send_message_with_an_invalid_result_is_a_delivery_error() {
    let plugin = FakePlugin::capable("fake").on(
        methods::SEND_MESSAGE,
        json!({ "result": { "delivered": "yes" } }),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let err = adapter
        .send_message(&session("s1"), &msg("hi"), None)
        .await
        .unwrap_err();
    assert!(matches!(send_error(&err), SendError::Delivery(_)));
}

#[tokio::test]
async fn shutdown_sends_agent_shutdown() {
    let (adapter, installed) = spawn_plugin(FakePlugin::capable("fake")).await;
    adapter.shutdown().await;
    assert_eq!(
        received_methods(&installed.path),
        [methods::HANDSHAKE, methods::SHUTDOWN]
    );
}

#[tokio::test]
async fn shutdown_reaps_the_plugin_process() {
    let (adapter, _plugin) = spawn_plugin(FakePlugin::capable("fake")).await;
    adapter.shutdown().await;
    assert!(adapter.child.lock().await.is_none());
}

#[tokio::test]
async fn shutdown_closes_stdin_after_agent_shutdown() {
    let (adapter, installed) =
        spawn_plugin(FakePlugin::capable("fake").exits_at_end_of_stdin()).await;
    adapter.shutdown().await;
    assert_eq!(
        received_methods(&installed.path),
        [methods::HANDSHAKE, methods::SHUTDOWN]
    );
    assert!(saw_end_of_stdin(&installed.path));
}

#[tokio::test]
async fn a_plugin_that_stops_reading_cannot_block_calls_or_shutdown() {
    let installed = install(FakePlugin::capable("fake").stops_reading_after_handshake());
    let (events, _received) = mpsc::channel(16);
    let timeouts = Timeouts {
        send: Duration::from_millis(200),
        shutdown: Duration::from_millis(200),
        ..generous_timeouts()
    };
    let registered = AdapterRegistry::new();
    let adapter = StdioPluginAdapter::start(via_sh(&installed), &registered, events, timeouts)
        .await
        .unwrap();
    let pid = adapter.child.lock().await.as_ref().unwrap().id().unwrap();

    // Each message is 64,000 bytes: together they overflow any stdin pipe.
    let long = msg(&"\u{1f980}".repeat(crate::terminal::MAX_MESSAGE_CHARS));
    let used = tokio::time::timeout(Duration::from_secs(20), async {
        for _ in 0..4 {
            let err = adapter
                .send_message(&session("s1"), &long, None)
                .await
                .unwrap_err();
            assert!(
                matches!(send_error(&err), SendError::Delivery(detail) if detail.contains("timed out")),
                "{err:?}"
            );
        }
        adapter.shutdown().await;
        while !adapter.rpc.has_ended() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    used.await.expect("a stuck plugin must not block the host");

    assert!(adapter.child.lock().await.is_none());
    assert!(!crate::provider_support::process::is_process_alive(pid));
}

fn start_error(err: &AdapterError) -> &crate::error::StartSessionError {
    match err {
        AdapterError::StartSession(err) => err,
        other => panic!("expected StartSessionError, got {other:?}"),
    }
}

#[tokio::test]
async fn start_session_calls_plugin_and_decodes_result() {
    let plugin = FakePlugin::capable("fake").on(
        methods::START_SESSION,
        json!({ "result": { "ok": true, "session_id": "new-9", "launch": "plugin-rpc" } }),
    );
    let (adapter, installed) = spawn_plugin(plugin).await;
    let params = panoptes_dash_protocol::StartSessionParams {
        cwd: Some("/tmp/repo".into()),
        prompt: Some("Audit".into()),
        ..Default::default()
    };
    let result = adapter
        .start_session(&params, &crate::adapter::LaunchOptions::default())
        .await
        .unwrap();
    assert_eq!(result.session_id.as_deref(), Some("new-9"));
    assert_eq!(result.launch.as_deref(), Some("plugin-rpc"));
    assert_eq!(
        received_methods(&installed.path),
        [methods::HANDSHAKE, methods::START_SESSION]
    );
}

#[tokio::test]
async fn start_session_never_calls_a_plugin_without_support() {
    let manifest = json!({
        "agent_id": "no-start",
        "display_name": "No Start",
        "protocol_version": PROTOCOL_VERSION
    });
    let plugin =
        FakePlugin::new(manifest).on(methods::START_SESSION, json!({ "result": { "ok": true } }));
    let (adapter, installed) = spawn_plugin(plugin).await;
    let err = adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams::default(),
            &crate::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        start_error(&err),
        &crate::error::StartSessionError::Unsupported {
            agent_id: "no-start".into()
        }
    );
    assert_eq!(received_methods(&installed.path), [methods::HANDSHAKE]);
}

#[tokio::test]
async fn start_session_method_not_found_maps_to_unsupported() {
    let (adapter, _plugin) = spawn_plugin(FakePlugin::capable("fake")).await;
    let err = adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams::default(),
            &crate::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        start_error(&err),
        &crate::error::StartSessionError::Unsupported {
            agent_id: "fake".into()
        }
    );
}

#[tokio::test]
async fn start_session_rpc_failure_maps_to_launch_error() {
    let plugin = FakePlugin::capable("fake").on(
        methods::START_SESSION,
        error_reply(error_codes::SERVER_ERROR, "launch denied"),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let err = adapter
        .start_session(
            &panoptes_dash_protocol::StartSessionParams::default(),
            &crate::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        start_error(&err),
        crate::error::StartSessionError::Launch(detail) if detail.contains("launch denied")
    ));
}

fn resume_error(err: &AdapterError) -> &ResumeSessionError {
    match err {
        AdapterError::ResumeSession(err) => err,
        other => panic!("expected ResumeSessionError, got {other:?}"),
    }
}

fn closed(id: &str) -> SessionSnapshot {
    SessionSnapshot {
        status: SessionStatus::Close,
        pid: None,
        ..session(id)
    }
}

#[tokio::test]
async fn resume_session_calls_plugin_with_the_session_id_and_decodes_result() {
    let plugin = FakePlugin::capable("fake").on(
        methods::RESUME_SESSION,
        json!({ "result": { "ok": true, "launch": "plugin-rpc" } }),
    );
    let (adapter, installed) = spawn_plugin(plugin).await;
    let result = adapter
        .resume_session(
            &closed("s9"),
            &ReopenOptions::default(),
            &crate::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap();
    assert!(result.ok);
    assert_eq!(result.launch.as_deref(), Some("plugin-rpc"));
    assert_eq!(
        received_methods(&installed.path),
        [methods::HANDSHAKE, methods::RESUME_SESSION]
    );
    let requests = received_requests(&installed.path);
    assert_eq!(requests[1]["params"], json!({ "session_id": "s9" }));
}

#[tokio::test]
async fn model_and_effort_reach_the_plugin_on_resume_restart_and_set_model() {
    let manifest = json!({
        "agent_id": "chooser",
        "display_name": "Chooser",
        "protocol_version": PROTOCOL_VERSION,
        "supports_resume_session": true,
        "supports_restart_session": true,
        "supports_model_selection": true
    });
    let ok = json!({ "result": { "ok": true } });
    let plugin = FakePlugin::new(manifest)
        .on(methods::RESUME_SESSION, ok.clone())
        .on(methods::RESTART_SESSION, ok.clone())
        .on(methods::SET_MODEL, ok);
    let (adapter, installed) = spawn_plugin(plugin).await;
    let session = closed("s9");
    let reopen = ReopenOptions {
        model: ModelChoice::new(Some("m1"), Some("deep")),
        allow_subagents: Some(false),
        context_files: vec!["/docs/a.md".into()],
    };
    let options = crate::adapter::LaunchOptions::default();

    adapter
        .resume_session(&session, &reopen, &options)
        .await
        .unwrap();
    adapter
        .restart_session(&session, &reopen, &options)
        .await
        .unwrap();
    adapter
        .set_model(&session, "m1", Some("deep"))
        .await
        .unwrap();

    let requests = received_requests(&installed.path);
    let set = json!({ "session_id": "s9", "model": "m1", "effort": "deep" });
    let mut reopened = set.clone();
    reopened["allow_subagents"] = json!(false);
    reopened["context_files"] = json!(["/docs/a.md"]);
    let params: Vec<_> = requests[1..].iter().map(|r| r["params"].clone()).collect();
    assert_eq!(params, [reopened.clone(), reopened, set]);
    assert_eq!(requests.len(), 4);
}

#[tokio::test]
async fn resume_session_never_calls_a_plugin_without_support() {
    let manifest = json!({
        "agent_id": "no-resume",
        "display_name": "No Resume",
        "protocol_version": PROTOCOL_VERSION,
        "supports_start_session": true
    });
    let plugin =
        FakePlugin::new(manifest).on(methods::RESUME_SESSION, json!({ "result": { "ok": true } }));
    let (adapter, installed) = spawn_plugin(plugin).await;
    let err = adapter
        .resume_session(
            &closed("s1"),
            &ReopenOptions::default(),
            &crate::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        resume_error(&err),
        &ResumeSessionError::Unsupported {
            agent_id: "no-resume".into()
        }
    );
    assert_eq!(received_methods(&installed.path), [methods::HANDSHAKE]);
}

#[tokio::test]
async fn resume_session_method_not_found_maps_to_unsupported() {
    let (adapter, _plugin) = spawn_plugin(FakePlugin::capable("fake")).await;
    let err = adapter
        .resume_session(
            &closed("s1"),
            &ReopenOptions::default(),
            &crate::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        resume_error(&err),
        &ResumeSessionError::Unsupported {
            agent_id: "fake".into()
        }
    );
}

#[tokio::test]
async fn resume_session_rpc_failure_maps_to_launch_error() {
    let plugin = FakePlugin::capable("fake").on(
        methods::RESUME_SESSION,
        error_reply(error_codes::SERVER_ERROR, "already running"),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let err = adapter
        .resume_session(
            &closed("s1"),
            &ReopenOptions::default(),
            &crate::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        resume_error(&err),
        ResumeSessionError::Launch(detail) if detail.contains("already running")
    ));
}

#[tokio::test]
async fn resume_session_malformed_result_maps_to_launch_error() {
    let plugin = FakePlugin::capable("fake").on(
        methods::RESUME_SESSION,
        json!({ "result": { "launch": "missing ok" } }),
    );
    let (adapter, _plugin) = spawn_plugin(plugin).await;
    let err = adapter
        .resume_session(
            &closed("s1"),
            &ReopenOptions::default(),
            &crate::adapter::LaunchOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        resume_error(&err),
        ResumeSessionError::Launch(detail) if detail.contains("agent.resume_session")
    ));
}
