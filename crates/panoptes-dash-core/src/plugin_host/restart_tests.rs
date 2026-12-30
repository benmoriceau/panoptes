//! Tests of what happens when a plugin stops by itself, against real plugin processes.
//!
//! When restarts are made, and how many, is tested in paused time in `supervisor.rs`.

use super::fake_plugin::{FakePlugin, received_methods, started_pids};
use super::tests::{
    Installed, assert_all_reaped, generous_timeouts, install, msg, push_only_manifest, session,
    session_json, via_sh,
};
use super::*;
use crate::engine::DashboardEngine;
use panoptes_dash_protocol::{DashboardState, SessionStatus, StartSessionParams};
use rstest::rstest;
use serde_json::{Value, json};
use std::path::Path;

/// Restarts within milliseconds.
const SOON: RestartPolicy = RestartPolicy {
    limit: 3,
    first_delay: Duration::from_millis(5),
    healthy_after: Duration::from_secs(3_600),
};

/// The first restart leaves time to look at the stopped plugin.
const AFTER_A_WHILE: RestartPolicy = RestartPolicy {
    first_delay: Duration::from_secs(1),
    ..SOON
};

/// The first restart does not come before a test is over.
const LATER: RestartPolicy = RestartPolicy {
    first_delay: Duration::from_secs(3_600),
    ..SOON
};

async fn start(
    plugin: &Installed,
    restarts: RestartPolicy,
) -> (StdioPluginAdapter, mpsc::Receiver<PluginNotification>) {
    let (events, received) = mpsc::channel(1_000);
    let timeouts = Timeouts {
        // Also how long a stopped plugin is waited for.
        shutdown: Duration::from_millis(500),
        ..generous_timeouts()
    };
    let registered = AdapterRegistry::new();
    let adapter =
        StdioPluginAdapter::start(via_sh(plugin), &registered, events, timeouts, restarts).await;
    (adapter.unwrap(), received)
}

/// A plugin with every capability, no sessions, and a poll that works.
fn working() -> FakePlugin {
    FakePlugin::capable("fake").on(
        methods::LIST_SESSIONS,
        json!({ "result": { "sessions": [] } }),
    )
}

/// The same, that stops when it is polled.
fn crashing() -> FakePlugin {
    FakePlugin::capable("fake").crashes_on(methods::LIST_SESSIONS)
}

async fn poll(adapter: &StdioPluginAdapter) -> Result<Vec<SessionSnapshot>, String> {
    let sessions = adapter.poll_sessions(&PollContext::default()).await;
    sessions.map_err(|err| error_chain(&err))
}

/// Polls until `wanted` accepts the outcome, and returns it.
async fn poll_until(
    adapter: &StdioPluginAdapter,
    wanted: impl Fn(&Result<Vec<SessionSnapshot>, String>) -> bool,
) -> Result<Vec<SessionSnapshot>, String> {
    let polling = async {
        loop {
            let outcome = poll(adapter).await;
            if wanted(&outcome) {
                return outcome;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), polling)
        .await
        .expect("no poll ended as expected")
}

/// Polls until the plugin is reported as stopped, and returns that error.
async fn poll_until_stopped(adapter: &StdioPluginAdapter) -> String {
    let stopped = |outcome: &Result<_, String>| matches!(outcome, Err(err) if err.contains("plugin stopped,") || err.contains("plugin stopped:"));
    poll_until(adapter, stopped).await.unwrap_err()
}

fn count(path: &Path, method: &str) -> usize {
    received_methods(path)
        .iter()
        .filter(|received| *received == method)
        .count()
}

#[tokio::test]
async fn a_plugin_that_exits_is_reaped_and_started_again() {
    let plugin = install(crashing());
    let (adapter, _received) = start(&plugin, SOON).await;
    working().replace(&plugin.path);

    assert_eq!(
        poll(&adapter).await.unwrap_err(),
        "plugin stopped before it answered `agent.list_sessions`"
    );
    assert_eq!(poll_until(&adapter, Result::is_ok).await, Ok(Vec::new()));

    adapter.shutdown().await;
    assert_all_reaped(&plugin, 2);
}

#[tokio::test]
async fn a_stopped_plugin_is_reaped_before_it_is_restarted() {
    let plugin = install(crashing());
    let (adapter, _received) = start(&plugin, LATER).await;
    let stopped = poll_until_stopped(&adapter).await;
    assert_eq!(
        stopped,
        "plugin stopped, restarting it (attempt 1 of 3): exit status: 3"
    );
    assert_all_reaped(&plugin, 1);
}

/// Performs the action behind `method`, and returns why that failed.
async fn act(adapter: &StdioPluginAdapter, method: &str) -> String {
    let (target, options) = (session("s1"), LaunchOptions::default());
    let failed = match method {
        methods::SEND_MESSAGE => adapter
            .send_message(&target, &msg("hi"), None)
            .await
            .map(drop),
        methods::START_SESSION => adapter
            .start_session(&StartSessionParams::default(), &options)
            .await
            .map(drop),
        methods::RESUME_SESSION => adapter
            .resume_session(&target, None, &options)
            .await
            .map(drop),
        methods::RESTART_SESSION => adapter
            .restart_session(&target, None, &options)
            .await
            .map(drop),
        methods::SET_MODEL => adapter.set_model(&target, "m").await.map(drop),
        methods::SET_TITLE => adapter.set_title(&target, "t").await.map(drop),
        other => panic!("no such action: {other}"),
    };
    error_chain(&failed.unwrap_err())
}

#[rstest]
#[case::send(methods::SEND_MESSAGE, "delivery failed")]
#[case::start(methods::START_SESSION, "launch failed")]
#[case::resume(methods::RESUME_SESSION, "resume failed")]
#[case::restart(methods::RESTART_SESSION, "restart launch failed")]
#[case::set_model(methods::SET_MODEL, "model change failed")]
#[case::set_title(methods::SET_TITLE, "title update failed")]
#[tokio::test]
async fn an_action_that_a_plugin_dies_of_fails_and_is_never_repeated(
    #[case] method: &str,
    #[case] failure: &str,
) {
    let ok = json!({ "result": { "ok": true } });
    let plugin = install(FakePlugin::capable("fake").crashes_on(method));
    let (adapter, _received) = start(&plugin, SOON).await;
    working().on(method, ok).replace(&plugin.path);

    assert_eq!(
        act(&adapter, method).await,
        format!("{failure}: plugin stopped before it answered `{method}`")
    );

    // The new process has answered two polls, so it would have received the action by now.
    for _ in 0..2 {
        poll_until(&adapter, Result::is_ok).await.unwrap();
    }
    assert_eq!(started_pids(&plugin.path).len(), 2);
    assert_eq!(count(&plugin.path, method), 1);
}

#[rstest]
#[case::send(methods::SEND_MESSAGE, "delivery failed")]
#[case::start(methods::START_SESSION, "launch failed")]
#[case::resume(methods::RESUME_SESSION, "resume failed")]
#[case::restart(methods::RESTART_SESSION, "restart launch failed")]
#[case::set_model(methods::SET_MODEL, "model change failed")]
#[case::set_title(methods::SET_TITLE, "title update failed")]
#[tokio::test]
async fn an_action_while_a_plugin_is_stopped_fails_at_once_and_is_not_kept(
    #[case] method: &str,
    #[case] failure: &str,
) {
    let plugin = install(crashing());
    let (adapter, _received) = start(&plugin, AFTER_A_WHILE).await;
    working().replace(&plugin.path);
    poll_until_stopped(&adapter).await;

    assert_eq!(
        act(&adapter, method).await,
        format!("{failure}: plugin stopped, restarting it (attempt 1 of 3): exit status: 3")
    );

    for _ in 0..2 {
        poll_until(&adapter, Result::is_ok).await.unwrap();
    }
    assert_eq!(count(&plugin.path, method), 0);
}

#[tokio::test]
async fn calls_fail_promptly_when_something_else_holds_the_stdout_of_a_dead_plugin() {
    let plugin = FakePlugin::capable("fake").crashes_holding_stdout_on(methods::SEND_MESSAGE);
    let plugin = install(plugin);
    let (adapter, _received) = start(&plugin, LATER).await;

    // The process that the plugin leaves behind keeps the pipe open for 10 s, and the call
    // itself would time out after 30 s.
    let failing =
        tokio::time::timeout(Duration::from_secs(8), act(&adapter, methods::SEND_MESSAGE));
    assert_eq!(
        failing.await.expect("the call hung"),
        "delivery failed: plugin stopped before it answered `agent.send_message`"
    );
    poll_until_stopped(&adapter).await;
    assert_all_reaped(&plugin, 1);
}

#[tokio::test]
async fn a_plugin_that_closes_its_stdout_but_does_not_exit_is_killed() {
    let plugin = install(FakePlugin::capable("fake").closes_stdout_on(methods::LIST_SESSIONS));
    let (adapter, _received) = start(&plugin, LATER).await;

    assert_eq!(
        poll_until_stopped(&adapter).await,
        "plugin stopped, restarting it (attempt 1 of 3): it closed its stdout"
    );
    assert_all_reaped(&plugin, 1);
}

fn upsert(agent_id: &str, session_id: &str) -> String {
    let mut session = session_json(session_id, "working");
    session["agent_id"] = agent_id.into();
    json!({
        "jsonrpc": "2.0",
        "method": "agent.session_upsert",
        "params": { "session": session }
    })
    .to_string()
}

/// What `received` holds: `+id` for each session pushed, `none` for a snapshot without any.
/// Snapshots in a row count as one: there is one more for each poll of a stopped plugin.
fn pushed(received: &mut mpsc::Receiver<PluginNotification>) -> Vec<String> {
    let mut pushed = Vec::new();
    while let Ok(notification) = received.try_recv() {
        pushed.push(match notification {
            PluginNotification::SessionUpsert { session } => {
                format!("+{}/{}", session.agent_id, session.session_id)
            }
            PluginNotification::SessionsSnapshot { agent_id, sessions } => {
                assert_eq!((agent_id.as_str(), sessions.len()), ("fake", 0));
                "none".to_string()
            }
            other => panic!("unexpected {other:?}"),
        });
    }
    pushed.dedup();
    pushed
}

#[tokio::test]
async fn sessions_are_closed_between_the_pushes_of_the_old_process_and_the_new_one() {
    let plugin = install(crashing().after_handshake(&upsert("fake", "old")));
    let (adapter, mut received) = start(&plugin, SOON).await;
    working()
        .before_handshake_reply(&upsert("fake", "early"))
        .after_handshake(&upsert("fake", "late"))
        .replace(&plugin.path);

    poll_until(&adapter, Result::is_err).await.unwrap_err();
    poll_until(&adapter, Result::is_ok).await.unwrap();

    adapter.shutdown().await;
    assert_eq!(
        pushed(&mut received),
        ["+fake/old", "none", "+fake/early", "+fake/late"]
    );
}

#[tokio::test]
async fn sessions_are_closed_as_soon_as_a_plugin_stops_without_waiting_for_a_poll() {
    let session = upsert("fake", "s1");
    let plugin = install(
        crashing()
            .after_handshake(&session)
            .crashes_after_handshake(),
    );
    let (_adapter, mut received) = start(&plugin, LATER).await;

    let next = async {
        let first = received.recv().await;
        (first, received.recv().await)
    };
    let (first, second) = tokio::time::timeout(Duration::from_secs(10), next)
        .await
        .expect("the sessions were not closed");
    assert!(
        matches!(first, Some(PluginNotification::SessionUpsert { .. })),
        "{first:?}"
    );
    assert!(
        matches!(&second, Some(PluginNotification::SessionsSnapshot { sessions, .. }) if sessions.is_empty()),
        "{second:?}"
    );
}

/// The answer to a poll can be applied after the plugin stopped, and open its sessions again.
#[tokio::test]
async fn every_poll_of_a_stopped_plugin_closes_its_sessions_again() {
    let plugin = install(crashing());
    let (adapter, mut received) = start(&plugin, LATER).await;
    poll_until_stopped(&adapter).await;
    pushed(&mut received);

    poll(&adapter).await.unwrap_err();
    assert_eq!(pushed(&mut received), ["none"]);
}

#[tokio::test]
async fn a_restarted_plugin_still_pushes_about_its_own_agent_only() {
    let plugin = install(crashing());
    let (adapter, mut received) = start(&plugin, SOON).await;
    working()
        .before_handshake_reply(&upsert("claude-code", "early"))
        .before_handshake_reply(&upsert("fake", "early"))
        .after_handshake(&upsert("claude-code", "late"))
        .after_handshake(&upsert("fake", "late"))
        .replace(&plugin.path);

    poll_until(&adapter, Result::is_ok).await.unwrap();

    adapter.shutdown().await;
    assert_eq!(pushed(&mut received), ["none", "+fake/early", "+fake/late"]);
}

#[tokio::test]
async fn a_plugin_that_comes_back_as_another_agent_is_shut_down_for_good() {
    let plugin = install(crashing());
    let (adapter, mut received) = start(&plugin, SOON).await;
    FakePlugin::capable("claude-code")
        .before_handshake_reply(&upsert("claude-code", "early"))
        .before_handshake_reply(&upsert("fake", "early"))
        .after_handshake(&upsert("fake", "late"))
        .replace(&plugin.path);

    let refused =
        |outcome: &Result<_, String>| matches!(outcome, Err(err) if err.contains("came back"));
    let err = poll_until(&adapter, refused).await.unwrap_err();

    assert!(err.starts_with("plugin stopped: plugin `"), "{err}");
    assert!(
        err.ends_with("came back as agent `claude-code` instead of `fake`"),
        "{err}"
    );
    assert_eq!(adapter.manifest().agent_id, "fake");
    assert_all_reaped(&plugin, 2);
    assert_eq!(
        received_methods(&plugin.path)[2..],
        [methods::HANDSHAKE, methods::SHUTDOWN]
    );
    assert_eq!(pushed(&mut received), ["none"]);
}

fn manifest(send: bool, start: bool) -> Value {
    json!({
        "agent_id": "fake",
        "display_name": if send { "Sender" } else { "Starter" },
        "protocol_version": "0.1.0",
        "supports_send_message": send,
        "supports_start_session": start
    })
}

/// The first process can send messages, the second one can start sessions instead.
#[tokio::test]
async fn a_restart_takes_capabilities_away_but_gives_no_new_ones() {
    let ok = json!({ "result": { "ok": true } });
    let plugin = install(FakePlugin::new(manifest(true, false)).crashes_on(methods::LIST_SESSIONS));
    let (adapter, _received) = start(&plugin, SOON).await;
    let accepted = adapter.manifest();
    assert!(accepted.supports_send_message && !accepted.supports_start_session);
    FakePlugin::new(manifest(false, true))
        .on(
            methods::LIST_SESSIONS,
            json!({ "result": { "sessions": [] } }),
        )
        .on(methods::SEND_MESSAGE, ok.clone())
        .on(methods::START_SESSION, ok)
        .replace(&plugin.path);

    poll_until(&adapter, Result::is_ok).await.unwrap();

    assert_eq!(
        adapter.manifest(),
        ProviderManifest {
            supports_send_message: false,
            ..accepted
        }
    );
    for (method, refusal) in [
        (methods::SEND_MESSAGE, "sending messages"),
        (methods::START_SESSION, "starting sessions"),
    ] {
        let err = act(&adapter, method).await;
        assert_eq!(err, format!("provider 'fake' does not support {refusal}"));
        assert_eq!(count(&plugin.path, method), 0);
    }
}

#[tokio::test]
async fn a_plugin_that_keeps_stopping_is_given_up_on() {
    let plugin = install(FakePlugin::capable("fake").crashes_after_handshake());
    let (adapter, _received) = start(&plugin, SOON).await;

    let given_up =
        |outcome: &Result<_, String>| matches!(outcome, Err(err) if err.contains("not restarted"));
    assert_eq!(
        poll_until(&adapter, given_up).await.unwrap_err(),
        "plugin stopped, not restarted after 3 attempts: exit status: 3"
    );
    assert_all_reaped(&plugin, 4);

    // Shutting it down has nothing left to do.
    adapter.shutdown().await;
    assert_all_reaped(&plugin, 4);
}

#[tokio::test]
async fn a_restart_whose_handshake_fails_is_reaped_and_counts_as_an_attempt() {
    let plugin = install(crashing());
    let (adapter, mut received) = start(&plugin, SOON).await;
    FakePlugin::new(json!({ "bad": 1 }))
        .before_handshake_reply(&upsert("fake", "early"))
        .after_handshake(&upsert("fake", "late"))
        .replace(&plugin.path);

    let given_up =
        |outcome: &Result<_, String>| matches!(outcome, Err(err) if err.contains("not restarted"));
    let err = poll_until(&adapter, given_up).await.unwrap_err();

    assert!(
        err.starts_with(
            "plugin stopped, not restarted after 3 attempts: invalid handshake manifest"
        ),
        "{err}"
    );
    assert_all_reaped(&plugin, 4);
    assert_eq!(pushed(&mut received), ["none"]);
}

#[tokio::test]
async fn a_push_only_plugin_that_stopped_is_reported_too() {
    let plugin = install(FakePlugin::new(push_only_manifest()).crashes_after_handshake());
    let (adapter, _received) = start(&plugin, LATER).await;
    assert_eq!(
        poll_until_stopped(&adapter).await,
        "plugin stopped, restarting it (attempt 1 of 3): exit status: 3"
    );
}

#[tokio::test]
async fn a_one_shot_caller_gets_its_answer_and_no_restart() {
    let plugin = install(crashing());
    let (adapter, _received) = start(&plugin, OnExit::StayStopped.into()).await;
    poll(&adapter).await.unwrap_err();
    assert_eq!(
        poll_until_stopped(&adapter).await,
        "plugin stopped: exit status: 3"
    );
    adapter.shutdown().await;
    assert_all_reaped(&plugin, 1);
}

#[tokio::test]
async fn a_plugin_that_is_shut_down_is_not_restarted() {
    let plugin = install(working());
    let (adapter, _received) = start(&plugin, SOON).await;
    adapter.shutdown().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_all_reaped(&plugin, 1);
}

#[tokio::test]
async fn a_shutdown_does_not_wait_for_the_next_restart() {
    let plugin = install(crashing());
    let (adapter, _received) = start(&plugin, LATER).await;
    poll_until_stopped(&adapter).await;
    tokio::time::timeout(Duration::from_secs(20), adapter.shutdown())
        .await
        .expect("the shutdown waited for the restart");
    assert_all_reaped(&plugin, 1);
}

#[tokio::test]
async fn no_process_is_started_after_a_shutdown_during_a_back_off() {
    let plugin = install(crashing());
    let restarts = RestartPolicy {
        first_delay: Duration::from_millis(300),
        ..SOON
    };
    let (adapter, _received) = start(&plugin, restarts).await;
    poll_until_stopped(&adapter).await;

    adapter.shutdown().await;

    let started = started_pids(&plugin.path).len();
    assert_all_reaped(&plugin, started);
    // Longer than any restart that was still planned would have taken.
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_all_reaped(&plugin, started);
}

#[tokio::test]
async fn a_shutdown_during_a_restart_ends_the_new_process_too() {
    let plugin = install(crashing());
    let (adapter, _received) = start(&plugin, SOON).await;
    working().ignores_the_handshake().replace(&plugin.path);
    poll(&adapter).await.unwrap_err();
    // The new process has read the handshake, which it never answers.
    let greeted = async {
        while count(&plugin.path, methods::HANDSHAKE) < 2 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), greeted)
        .await
        .expect("the plugin was not restarted");

    adapter.shutdown().await;
    assert_all_reaped(&plugin, 2);
}

#[tokio::test]
async fn dropping_the_adapter_ends_the_plugin() {
    let plugin = install(working());
    let (adapter, _received) = start(&plugin, SOON).await;
    poll(&adapter).await.unwrap();
    let pid = started_pids(&plugin.path)[0];
    drop(adapter);
    let ended = async {
        while crate::provider_support::process::is_process_alive(pid) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), ended)
        .await
        .expect("the plugin outlived its adapter");
    assert_all_reaped(&plugin, 1);
}

/// Polls `engine` until `wanted` accepts what it publishes.
async fn tick_until(
    engine: &mut DashboardEngine,
    wanted: impl Fn(&DashboardState) -> bool,
) -> DashboardState {
    let ticking = async {
        loop {
            let state = engine.tick_once().await;
            if wanted(&state) {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), ticking)
        .await
        .expect("the engine never published the expected state")
}

#[tokio::test]
async fn the_dashboard_shows_a_stopped_plugin_without_live_sessions_until_it_is_back() {
    let sessions = json!({ "result": { "sessions": [session_json("polled", "working")] } });
    let plugin = FakePlugin::capable("fake")
        .after_handshake(&upsert("fake", "pushed"))
        .on(methods::LIST_SESSIONS, sessions.clone())
        .crashes_on(methods::SEND_MESSAGE);
    let plugin = install(plugin);
    let (adapter, mut received) = start(&plugin, AFTER_A_WHILE).await;
    let adapter = Arc::new(adapter);
    let mut registry = AdapterRegistry::new();
    registry.register(Arc::clone(&adapter) as _);
    let mut engine = DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(1));
    let ingest = engine.ingest_sender();
    tokio::spawn(async move {
        while let Some(notification) = received.recv().await {
            ingest.send(notification).await.unwrap();
        }
    });
    let live = |state: &DashboardState| state.counts.working;
    let is_down =
        |state: &DashboardState| state.errors.iter().any(|err| err.contains("restarting"));

    let state = tick_until(&mut engine, |state| live(state) == 2).await;
    assert_eq!(state.errors, Vec::<String>::new());

    let service = engine.conversation_service();
    let target = SessionEndpoint {
        agent_id: "fake".into(),
        session_id: "polled".into(),
    };
    service.send_to(&target, "hi").await.unwrap_err();
    let state = tick_until(&mut engine, |state| is_down(state) && live(state) == 0).await;
    assert_eq!(
        state.errors,
        ["fake: plugin stopped, restarting it (attempt 1 of 3): exit status: 3"]
    );
    assert_eq!(state.sessions.len(), 2);
    for session in &state.sessions {
        assert_eq!((session.status, session.pid), (SessionStatus::Close, None));
    }
    assert_eq!(
        service.send_to(&target, "hi").await.unwrap_err(),
        SendError::Delivery(
            "plugin stopped, restarting it (attempt 1 of 3): exit status: 3".into()
        )
    );

    let state = tick_until(&mut engine, |state| live(state) == 2).await;
    assert_eq!(state.errors, Vec::<String>::new());
    adapter.shutdown().await;
    assert_eq!(count(&plugin.path, methods::SEND_MESSAGE), 1);
    assert_all_reaped(&plugin, 2);
}

/// The engine keeps the sessions as the plugin last reported them, and that is out of date once
/// it has stopped: refusing because of it would be wrong, and acting on it even more so.
#[tokio::test]
async fn actions_on_the_sessions_of_a_stopped_plugin_fail_because_it_stopped() {
    let mut asking = session_json("asking", "waiting for input");
    asking["status_detail"] = "permission prompt".into();
    let sessions = json!({ "sessions": [session_json("open", "working"), asking] });
    let plugin = install(
        FakePlugin::capable("fake")
            .on(methods::LIST_SESSIONS, json!({ "result": sessions }))
            .crashes_on(methods::GET_CONVERSATION),
    );
    let (adapter, _received) = start(&plugin, LATER).await;
    let adapter = Arc::new(adapter);
    let mut registry = AdapterRegistry::new();
    registry.register(Arc::clone(&adapter) as _);
    let mut engine = DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(1));
    engine.tick_once().await;
    let service = engine.conversation_service();
    let id = |session_id: &str| SessionEndpoint {
        agent_id: "fake".into(),
        session_id: session_id.into(),
    };
    let (open, asking) = (id("open"), id("asking"));
    let failures = async || {
        let resume = async |target| {
            let resumed = service.resume_session(target, None, None).await;
            resumed.unwrap_err().to_string()
        };
        [
            resume(&open).await,
            resume(&asking).await,
            service
                .restart_session(&asking, None, None)
                .await
                .unwrap_err()
                .to_string(),
            service
                .send_to(&asking, "hi")
                .await
                .unwrap_err()
                .to_string(),
            service
                .set_model(&asking, "m")
                .await
                .unwrap_err()
                .to_string(),
        ]
    };

    let waiting = "session is waiting for input (permission prompt); switch to its terminal first";
    let open_error = "session is still running";
    assert_eq!(
        failures().await,
        [open_error, open_error, waiting, waiting, waiting]
    );

    adapter.get_conversation("open").await.unwrap_err();
    poll_until_stopped(&adapter).await;
    let stopped = "plugin stopped, restarting it (attempt 1 of 3): exit status: 3";
    assert_eq!(
        failures().await,
        [
            format!("session cannot be resumed: {stopped}"),
            format!("session cannot be resumed: {stopped}"),
            format!("session cannot be restarted: {stopped}"),
            format!("delivery failed: {stopped}"),
            format!("model change failed: {stopped}"),
        ]
    );
    for action in [
        methods::RESUME_SESSION,
        methods::RESTART_SESSION,
        methods::SEND_MESSAGE,
        methods::SET_MODEL,
    ] {
        assert_eq!(count(&plugin.path, action), 0, "{action}");
    }
}
