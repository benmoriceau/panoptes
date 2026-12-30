//! End-to-end: `panoptes title set`, `get` and `clear`.
#![cfg(unix)]

mod common;

use common::plugin::{FIXTURE_AGENT, PLUGIN_SESSION, install_titled, received_requests};
use common::{ALPHA, Fixture, json_stdout};
use predicates::prelude::*;
use predicates::str::{contains, is_empty};
use rstest::rstest;
use serde_json::{Value, json};
use std::path::PathBuf;

/// What the provider itself calls [`ALPHA`].
const OWN_TITLE: &str = "Alpha parser refactor";

/// Installs a plugin that titles its sessions itself, and answers `reply` when asked to.
fn install_titling_plugin(fixture: &Fixture, reply: &Value) -> PathBuf {
    install_titled(&fixture.plugin_dir().join("titling-agent"), reply)
}

/// The title that `panoptes list` shows for `session_id`.
fn listed_title(fixture: &Fixture, session_id: &str) -> String {
    let state = json_stdout(fixture.cmd().args(["list", "--json"]));
    let sessions = state["sessions"].as_array().unwrap();
    let session = sessions.iter().find(|s| s["session_id"] == session_id);
    session.unwrap()["title"].as_str().unwrap().to_string()
}

#[test]
fn a_title_lasts_until_it_is_cleared() {
    let fixture = Fixture::closed_sessions();
    let title = |args: &[&str]| fixture.cmd().arg("title").args(args).assert().success();

    title(&["get", ALPHA]).stdout(format!("{OWN_TITLE}\n"));
    title(&["set", ALPHA, "Fix", "login"]).stdout(format!(
        "Set title for {ALPHA} ({FIXTURE_AGENT}): Fix login\n"
    ));
    title(&["get", ALPHA]).stdout("Fix login\n");
    assert_eq!(listed_title(&fixture, ALPHA), "Fix login");

    title(&["clear", ALPHA]).stdout(format!("Cleared title override for {ALPHA}\n"));
    title(&["get", ALPHA]).stdout(format!("{OWN_TITLE}\n"));
    assert_eq!(listed_title(&fixture, ALPHA), OWN_TITLE);
}

#[test]
fn every_action_reports_as_json() {
    let fixture = Fixture::closed_sessions();
    let title = |args: &[&str]| json_stdout(fixture.cmd().arg("title").args(args).arg("--json"));
    let shown =
        |title: &str| json!({ "agent_id": FIXTURE_AGENT, "session_id": ALPHA, "title": title });
    let cleared = |cleared: bool| {
        json!({
            "ok": true,
            "cleared": cleared,
            "agent_id": FIXTURE_AGENT,
            "session_id": ALPHA,
        })
    };

    assert_eq!(
        title(&["set", ALPHA, "Fix login"]),
        json!({ "ok": true, "detail": "persisted in panoptes title store" })
    );
    assert_eq!(title(&["get", ALPHA]), shown("Fix login"));
    assert_eq!(title(&["clear", ALPHA]), cleared(true));
    assert_eq!(title(&["clear", ALPHA]), cleared(false));
    assert_eq!(title(&["get", ALPHA]), shown(OWN_TITLE));
}

#[test]
fn there_must_be_a_title_to_clear() {
    Fixture::closed_sessions()
        .cmd()
        .args(["title", "clear", ALPHA])
        .assert()
        .failure()
        .stdout(is_empty())
        .stderr(contains(format!("no title override stored for {ALPHA}")));
}

#[rstest]
#[case::too_many_words("one two three four five six")]
#[case::blank("  ")]
fn an_invalid_title_is_refused_before_the_provider_is_asked(#[case] title: &str) {
    let fixture = Fixture::empty();
    let plugin = install_titling_plugin(&fixture, &json!({ "result": { "ok": true } }));

    fixture
        .cmd()
        .args(["title", "set", PLUGIN_SESSION, title])
        .assert()
        .failure()
        .stdout(is_empty())
        .stderr(contains("invalid title: "));

    let asked = |r: &Value| r["method"] == "agent.set_title";
    assert!(!received_requests(&plugin).iter().any(asked));
}

#[rstest]
#[case::set(&["set", "nope", "Fix login"])]
#[case::get(&["get", "nope"])]
#[case::clear(&["clear", "nope"])]
fn an_unknown_session_is_refused(#[case] args: &[&str]) {
    Fixture::closed_sessions()
        .cmd()
        .arg("title")
        .args(args)
        .assert()
        .failure()
        .stdout(is_empty())
        .stderr(contains("nope"));
}

#[test]
fn a_provider_that_titles_its_sessions_is_asked_to() {
    let fixture = Fixture::empty();
    let reply = json!({ "result": { "ok": true, "detail": "renamed" } });
    let plugin = install_titling_plugin(&fixture, &reply);

    let set = ["title", "set", PLUGIN_SESSION, "Fix login", "--json"];
    assert_eq!(json_stdout(fixture.cmd().args(set)), reply["result"]);

    let params: Vec<Value> = received_requests(&plugin)
        .into_iter()
        .filter(|request| request["method"] == "agent.set_title")
        .map(|request| request["params"].clone())
        .collect();
    assert_eq!(
        params,
        [json!({ "session_id": PLUGIN_SESSION, "title": "Fix login" })]
    );
    assert_eq!(listed_title(&fixture, PLUGIN_SESSION), "Fix login");
}

#[test]
fn a_title_the_provider_refuses_is_not_kept() {
    let fixture = Fixture::empty();
    let error = json!({ "error": { "code": -32000, "message": "the session is locked" } });
    install_titling_plugin(&fixture, &error);

    fixture
        .cmd()
        .args(["title", "set", PLUGIN_SESSION, "Fix login"])
        .assert()
        .failure()
        .stdout(is_empty())
        .stderr(contains(PLUGIN_SESSION).and(contains("the session is locked")));

    assert_eq!(listed_title(&fixture, PLUGIN_SESSION), "scripted session");
}

/// The sessions of a plugin that did not start are missing. The warning says why.
#[rstest]
#[case::found(&["get", ALPHA], true)]
#[case::found_as_json(&["get", ALPHA, "--json"], true)]
#[case::missing(&["get", PLUGIN_SESSION], false)]
#[case::missing_to_set(&["set", PLUGIN_SESSION, "Fix login", "--json"], false)]
#[case::missing_to_clear(&["clear", PLUGIN_SESSION, "--json"], false)]
fn startup_warnings_are_always_printed(#[case] args: &[&str], #[case] succeeds: bool) {
    let output = Fixture::closed_sessions()
        .cmd()
        .args(["--plugin", "/nonexistent/plugin", "title"])
        .args(args)
        .assert()
        .stderr(contains("/nonexistent/plugin"));
    assert_eq!(output.get_output().status.success(), succeeds);
}
