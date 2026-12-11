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
use std::path::PathBuf;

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
