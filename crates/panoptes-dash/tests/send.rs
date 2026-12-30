//! End-to-end: `panoptes send`.
//!
//! Delivery is exercised through scripted stdio plugins so nothing can ever be typed into a
//! real terminal.

#![cfg(unix)]

mod common;

use common::plugin::{self, PLUGIN_SESSION};
use common::{ALPHA, DEAD, Fixture, LIVE};
use predicates::prelude::*;
use rstest::rstest;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[rstest]
#[case::closed_session(ALPHA)]
#[case::exited_process(DEAD)]
#[case::by_prefix("bbbb")]
#[case::closed_live_fixture(LIVE)]
fn closed_session_is_refused(#[case] target: &str) {
    Fixture::closed_sessions()
        .cmd()
        .args(["send", target, "please", "continue"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr("Error: session is closed\n");
}

#[test]
fn closed_session_is_refused_in_json_mode_too() {
    Fixture::closed_sessions()
        .cmd()
        .args(["send", ALPHA, "hello", "--json"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("session is closed"));
}

#[test]
fn blank_message_is_refused() {
    Fixture::closed_sessions()
        .cmd()
        .args(["send", ALPHA, "   "])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("message cannot be empty"));
}

#[test]
fn unknown_session_is_refused() {
    Fixture::closed_sessions()
        .cmd()
        .args(["send", "zzzz", "hello"])
        .assert()
        .code(1)
        .stderr("Error: no session found matching `zzzz`\n");
}

#[test]
fn ambiguous_prefix_is_refused() {
    Fixture::closed_sessions()
        .cmd()
        .args(["send", "aaaa", "hello"])
        .assert()
        .code(1)
        .stderr(predicate::str::starts_with(
            "Error: ambiguous session prefix `aaaa` matches: ",
        ));
}

/// A fixture plus a scripted plugin answering `agent.send_message` with `send_reply`.
fn with_plugin(send_reply: &Value) -> (Fixture, PathBuf) {
    let fixture = Fixture::closed_sessions();
    let script = plugin::install(&fixture.home().join("plugin bin/fake agent"), send_reply);
    (fixture, script)
}

fn send_via_plugin(
    fixture: &Fixture,
    script: &PathBuf,
    extra: &[&str],
) -> assert_cmd::assert::Assert {
    fixture
        .cmd()
        .arg("--plugin")
        .arg(script)
        .args(["send", "feed", "hello", "there"])
        .args(extra)
        .assert()
}

#[test]
fn delivered_message_prints_a_receipt() {
    let (fixture, script) =
        with_plugin(&json!({ "result": { "ok": true, "delivery": "fake pane" } }));

    send_via_plugin(&fixture, &script, &[])
        .success()
        .stdout(format!(
            "Sent message to {PLUGIN_SESSION} ({PLUGIN_SESSION}) via fake pane\n"
        ))
        .stderr(predicate::str::is_empty());

    let sends: Vec<Value> = plugin::received_requests(&script)
        .into_iter()
        .filter(|request| request["method"] == "agent.send_message")
        .collect();
    assert_eq!(sends.len(), 1, "{sends:?}");
    assert_eq!(
        sends[0]["params"],
        json!({ "session_id": PLUGIN_SESSION, "message": "hello there" })
    );
}

/// The messages that `agent.send_message` requests to the plugin carried.
fn delivered_messages(script: &Path) -> Vec<String> {
    plugin::received_requests(script)
        .into_iter()
        .filter(|request| request["method"] == "agent.send_message")
        .map(|request| request["params"]["message"].as_str().unwrap().to_string())
        .collect()
}

#[rstest]
#[case::shell_command(&["!touch", "owned"], '!')]
#[case::slash_command(&["/clear"], '/')]
#[case::leading_whitespace(&[" \n!touch owned"], '!')]
#[case::hidden_behind_an_invisible_character(&["\u{200B}!touch owned"], '!')]
#[case::json(&["!touch owned", "--json"], '!')]
fn a_message_the_session_would_run_is_refused(#[case] message: &[&str], #[case] marker: char) {
    let (fixture, script) = with_plugin(&json!({ "result": { "ok": true } }));
    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["send", PLUGIN_SESSION])
        .args(message)
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(format!(
            "Error: the message starts with `{marker}`, so the session could run it as a command \
             instead of reading it. Reword it, or pass --allow-command if the user asked for this \
             exact command\n"
        ));
    assert_eq!(delivered_messages(&script), Vec::<String>::new());
}

#[test]
fn allow_command_sends_a_command_as_it_is() {
    let (fixture, script) = with_plugin(&json!({ "result": { "ok": true } }));
    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["send", "--allow-command", PLUGIN_SESSION, "/compact"])
        .assert()
        .success();
    assert_eq!(delivered_messages(&script), ["/compact"]);
}

/// With a known sender the envelope comes first, so the session reads the message as text.
#[test]
fn a_command_from_a_known_sender_needs_no_flag() {
    let (fixture, script) = with_plugin(&json!({ "result": { "ok": true } }));
    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["send", "--from", ALPHA, PLUGIN_SESSION, "!ls"])
        .assert()
        .success();
    let agent = common::plugin::FIXTURE_AGENT;
    assert_eq!(
        delivered_messages(&script),
        [format!("[Panoptes Peer from {agent}/{ALPHA}] !ls")]
    );
}

#[test]
fn delivered_message_prints_the_result_as_json() {
    let (fixture, script) =
        with_plugin(&json!({ "result": { "ok": true, "delivery": "fake pane" } }));

    let output = send_via_plugin(&fixture, &script, &["--json"])
        .success()
        .get_output()
        .stdout
        .clone();

    let result: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(result, json!({ "ok": true, "delivery": "fake pane" }));
}

#[rstest]
#[case::text(&[])]
#[case::json(&["--json"])]
fn delivery_reported_as_failed_exits_with_an_error(#[case] extra: &[&str]) {
    let (fixture, script) =
        with_plugin(&json!({ "result": { "ok": false, "delivery": "pane is gone" } }));

    send_via_plugin(&fixture, &script, extra)
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr("Error: delivery failed: pane is gone\n");
}

#[test]
fn plugin_error_reply_exits_with_an_error() {
    let (fixture, script) = with_plugin(&json!({
        "error": { "code": -32000, "message": "terminal unreachable" }
    }));

    send_via_plugin(&fixture, &script, &[])
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::starts_with("Error: delivery failed")
                .and(predicate::str::contains("terminal unreachable")),
        );
}

#[test]
fn send_with_from_wraps_message_sends_from_and_persists_cross_agent_link() {
    let (fixture, script) =
        with_plugin(&json!({ "result": { "ok": true, "delivery": "fake pane" } }));

    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["send", "--from", ALPHA, PLUGIN_SESSION, "Check", "schema"])
        .assert()
        .success();

    let sends: Vec<Value> = plugin::received_requests(&script)
        .into_iter()
        .filter(|request| request["method"] == "agent.send_message")
        .collect();
    assert_eq!(sends.len(), 1, "{sends:?}");
    assert_eq!(
        sends[0]["params"],
        json!({
            "session_id": PLUGIN_SESSION,
            "message": format!("[Panoptes Peer from {}/{ALPHA}] Check schema", common::plugin::FIXTURE_AGENT),
            "from": {
                "agent_id": common::plugin::FIXTURE_AGENT,
                "session_id": ALPHA
            }
        })
    );

    let state = common::json_stdout(
        fixture
            .cmd()
            .arg("--plugin")
            .arg(&script)
            .args(["list", "--json"]),
    );
    let links = state["links"].as_array().unwrap();
    assert_eq!(links.len(), 1, "{state}");
    assert_eq!(links[0]["source"]["session_id"], ALPHA);
    assert_eq!(links[0]["target"]["session_id"], PLUGIN_SESSION);
    assert_eq!(links[0]["message_count"], 1);
    assert_eq!(state["groups"].as_array().unwrap().len(), 1);
}

#[test]
fn panoptes_session_id_env_var_records_peer_link() {
    let (fixture, script) =
        with_plugin(&json!({ "result": { "ok": true, "delivery": "fake pane" } }));

    fixture
        .cmd()
        .env("PANOPTES_SESSION_ID", ALPHA)
        .arg("--plugin")
        .arg(&script)
        .args(["send", PLUGIN_SESSION, "Ping", "via", "env"])
        .assert()
        .success();

    let state = common::json_stdout(
        fixture
            .cmd()
            .arg("--plugin")
            .arg(&script)
            .args(["list", "--json"]),
    );
    assert_eq!(state["links"].as_array().unwrap().len(), 1, "{state}");
    assert_eq!(state["links"][0]["source"]["session_id"], ALPHA);
}

#[test]
fn send_with_from_rejects_self_unknown_ambiguous_and_failed_delivery_without_link() {
    let (fixture, script) =
        with_plugin(&json!({ "result": { "ok": false, "delivery": "pane gone" } }));

    // Self-send
    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["send", "--from", PLUGIN_SESSION, PLUGIN_SESSION, "hi"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "cannot send a peer message to the same session",
        ));

    // Unknown --from
    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["send", "--from", "zzzz", PLUGIN_SESSION, "hi"])
        .assert()
        .code(1)
        .stderr("Error: no session found matching `zzzz`\n");

    // Ambiguous --from
    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["send", "--from", "aaaa", PLUGIN_SESSION, "hi"])
        .assert()
        .code(1)
        .stderr(predicate::str::starts_with(
            "Error: ambiguous session prefix `aaaa` matches: ",
        ));

    // Failed delivery (ok: false)
    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["send", "--from", ALPHA, PLUGIN_SESSION, "hi"])
        .assert()
        .code(1)
        .stderr("Error: delivery failed: pane gone\n");

    let state = common::json_stdout(
        fixture
            .cmd()
            .arg("--plugin")
            .arg(&script)
            .args(["list", "--json"]),
    );
    assert!(state["links"].as_array().unwrap().is_empty(), "{state}");
    assert!(state["groups"].as_array().unwrap().is_empty(), "{state}");
}
