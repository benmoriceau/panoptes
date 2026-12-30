//! End-to-end: plugin discovery and `--plugin`.
//!
//! The plugin directory of the isolated environment contains a space on every platform
//! (`Library/Application Support` on macOS, an `XDG_CONFIG_HOME` with a space elsewhere), which
//! used to make every discovered plugin fail to start.

#![cfg(unix)]

mod common;

use common::plugin::{self, PLUGIN_AGENT, PLUGIN_SESSION};
use common::{Fixture, json_stdout};
use predicates::prelude::*;
use serde_json::{Value, json};

fn ok_reply() -> Value {
    json!({ "result": { "ok": true } })
}

/// `errors` is omitted from the JSON when empty.
fn assert_no_errors(state: &Value) {
    assert!(
        state["errors"].as_array().is_none_or(Vec::is_empty),
        "{state:#}"
    );
}

fn plugin_sessions(state: &Value) -> Vec<&Value> {
    state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["agent_id"] == PLUGIN_AGENT)
        .collect()
}

#[test]
fn discovered_plugin_in_a_directory_with_spaces_is_started() {
    let fixture = Fixture::empty();
    let dir = fixture.plugin_dir();
    assert!(dir.to_string_lossy().contains(' '), "{}", dir.display());
    let script = plugin::install(&dir.join("fake agent"), &ok_reply());

    let state = json_stdout(fixture.cmd().args(["list", "--json"]));

    assert_no_errors(&state);
    let sessions = plugin_sessions(&state);
    assert_eq!(sessions.len(), 1, "{state:#}");
    assert_eq!(sessions[0]["session_id"], PLUGIN_SESSION);
    let methods: Vec<Value> = plugin::received_requests(&script)
        .into_iter()
        .map(|request| request["method"].clone())
        .collect();
    assert_eq!(methods.first(), Some(&json!("agent.handshake")));
}

#[test]
fn explicit_plugin_path_with_spaces_is_started() {
    let fixture = Fixture::empty();
    let script = plugin::install(&fixture.home().join("my plugins/fake agent"), &ok_reply());

    let state = json_stdout(
        fixture
            .cmd()
            .arg("--plugin")
            .arg(&script)
            .args(["list", "--json"]),
    );

    assert_no_errors(&state);
    assert_eq!(plugin_sessions(&state).len(), 1, "{state:#}");
}

#[test]
fn plugins_given_before_and_after_the_command_are_all_started() {
    let fixture = Fixture::empty();
    let before = plugin::install(&fixture.home().join("before"), &ok_reply());
    let after = plugin::install_fixture(&fixture.home().join("after"), false);

    let mut list = fixture.cmd();
    list.arg("--plugin").arg(&before).args(["list", "--json"]);
    let state = json_stdout(list.arg("--plugin").arg(&after));

    assert_no_errors(&state);
    assert_eq!(plugin_sessions(&state).len(), 1, "{state:#}");
    assert_eq!(plugin::handshakes(&before), 1);
    assert_eq!(plugin::handshakes(&after), 1);
}

#[test]
fn plugin_that_fails_to_start_is_reported_without_failing_the_command() {
    let fixture = Fixture::empty();
    let missing = fixture.home().join("no such plugin");

    let state = json_stdout(
        fixture
            .cmd()
            .arg("--plugin")
            .arg(&missing)
            .args(["list", "--json"]),
    );

    let errors = state["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{state:#}");
    let error = errors[0].as_str().unwrap();
    assert!(
        error.starts_with(&format!("plugin `{}` failed to start", missing.display())),
        "{error}"
    );
}

#[test]
fn list_names_a_provider_that_did_not_answer_and_still_succeeds() {
    let fixture = Fixture::empty();
    let script = plugin::install_failing_poll(&fixture.home().join("failing-agent"));

    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::ends_with(format!(
            "No sessions found, but the list is incomplete: no answer from {PLUGIN_AGENT}.\n"
        )))
        .stderr(predicate::str::starts_with(format!(
            "warning: {PLUGIN_AGENT}: "
        )));

    let state = json_stdout(
        fixture
            .cmd()
            .arg("--plugin")
            .arg(&script)
            .args(["list", "--json"]),
    );
    assert_eq!(state["errors"].as_array().unwrap().len(), 1, "{state:#}");
}

#[test]
fn a_command_that_cannot_find_a_session_tells_which_provider_did_not_answer() {
    let fixture = Fixture::empty();
    let script = plugin::install_failing_poll(&fixture.home().join("failing-agent"));

    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["show", PLUGIN_SESSION])
        .assert()
        .failure()
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::starts_with(format!("warning: {PLUGIN_AGENT}: ")).and(
                predicate::str::ends_with(format!(
                    "\nError: no session found matching `{PLUGIN_SESSION}`\n"
                )),
            ),
        );
}

#[test]
fn a_command_does_not_wait_for_a_plugin_that_stopped_to_be_restarted() {
    let fixture = Fixture::empty();
    let script = plugin::install(&fixture.home().join("crashing-agent"), &ok_reply());
    plugin::crash_on(&script, "agent.list_sessions");

    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::ends_with(format!(
            "No sessions found, but the list is incomplete: no answer from {PLUGIN_AGENT}.\n"
        )))
        .stderr(
            predicate::str::contains(format!(
                "warning: {PLUGIN_AGENT}: plugin stopped before it answered `agent.list_sessions`\n"
            ))
            .and(predicate::str::contains("restarting").not()),
        );

    assert_eq!(plugin::handshakes(&script), 1);
}
