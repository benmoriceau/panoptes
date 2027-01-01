//! End-to-end: `panoptes start`.
//!
//! Launches are exercised through a scripted stdio plugin (so no real terminal or agent CLI is
//! spawned), plus refusal paths for unknown providers and nonexistent working directories.

mod common;

use common::Fixture;
use common::plugin::{self, PLUGIN_AGENT};
use predicates::prelude::*;
use serde_json::{Value, json};
use std::path::PathBuf;

#[test]
fn unknown_provider_is_refused() {
    Fixture::empty()
        .cmd()
        .args(["start", "nonexistent-agent"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr("Error: provider 'nonexistent-agent' does not support starting sessions\n");
}

#[test]
fn nonexistent_cwd_is_refused_for_builtin_providers() {
    let fixture = Fixture::empty();
    let state = common::json_stdout(fixture.cmd().args(["list", "--json"]));
    let launchable: Vec<&str> = state["providers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["supports_start_session"] == true)
        .filter_map(|p| p["agent_id"].as_str())
        .collect();
    assert!(
        !launchable.is_empty(),
        "expected at least one launchable built-in provider"
    );
    let missing = fixture.home().join("does-not-exist");
    for agent in launchable {
        fixture
            .cmd()
            .args(["start", agent, "--cwd"])
            .arg(&missing)
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains("invalid working directory"));
    }
}

#[cfg(unix)]
fn with_start_plugin(start_reply: &Value) -> (Fixture, PathBuf) {
    let fixture = Fixture::empty();
    let script = plugin::install_with_start(
        &fixture.home().join("plugin bin/start agent"),
        &json!({ "result": { "ok": true } }),
        Some(start_reply),
    );
    (fixture, script)
}

#[cfg(unix)]
#[test]
fn started_session_prints_a_receipt_and_forwards_params() {
    let (fixture, script) = with_start_plugin(&json!({
        "result": { "ok": true, "session_id": "new-42", "launch": "plugin-rpc" }
    }));

    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args([
            "start",
            PLUGIN_AGENT,
            "--cwd",
            "/tmp/repo",
            "--prompt",
            "Run tests",
            "--model",
            "m1",
            "--effort",
            "deep",
        ])
        .assert()
        .success()
        .stdout(format!(
            "Started {PLUGIN_AGENT} session (new-42) via plugin-rpc\n"
        ))
        .stderr(predicate::str::is_empty());

    let starts: Vec<Value> = plugin::received_requests(&script)
        .into_iter()
        .filter(|request| request["method"] == "agent.start_session")
        .collect();
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert_eq!(
        starts[0]["params"],
        json!({ "cwd": "/tmp/repo", "prompt": "Run tests", "model": "m1", "effort": "deep" })
    );
}

#[cfg(unix)]
#[test]
fn started_session_prints_json_when_requested() {
    let (fixture, script) = with_start_plugin(&json!({
        "result": { "ok": true, "session_id": "new-99", "launch": "tmux dev:1" }
    }));

    let output = fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["start", PLUGIN_AGENT, "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let result: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(
        result,
        json!({ "ok": true, "session_id": "new-99", "launch": "tmux dev:1" })
    );
}

#[cfg(unix)]
#[test]
fn failed_launch_exits_with_error_and_empty_stdout() {
    let (fixture, script) = with_start_plugin(&json!({
        "result": { "ok": false, "launch": "terminal unavailable" }
    }));

    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["start", PLUGIN_AGENT, "--json"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr("Error: launch failed: terminal unavailable\n");
}
