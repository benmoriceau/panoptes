//! End-to-end: `panoptes list`.

mod common;

use common::claude::{self, HOSTILE_TITLE};
#[cfg(unix)]
use common::{ALPHA, BETA, DEAD, LIVE, json_stdout, live_pid, plugin::FIXTURE_AGENT};
use common::{Fixture, assert_no_control_chars};
#[cfg(unix)]
use predicates::prelude::*;
#[cfg(unix)]
use serde_json::Value;

fn stdout_of(cmd: &mut assert_cmd::Command) -> String {
    let assert = cmd.assert().success();
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

#[cfg(unix)]
fn session<'a>(state: &'a Value, id: &str) -> &'a Value {
    state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == id)
        .unwrap_or_else(|| panic!("no session {id} in {state:#}"))
}

#[cfg(unix)]
fn session_ids(state: &Value) -> Vec<&str> {
    state["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["session_id"].as_str().unwrap())
        .collect()
}

#[cfg(unix)]
#[test]
fn table_shows_every_session_with_status_and_summary() {
    let fixture = Fixture::with_live_session();
    let out = stdout_of(fixture.cmd().arg("list"));

    let summary = out.lines().next().unwrap();
    assert!(
        summary.starts_with(
            "Sessions: 4 total (waiting for input: 0, working: 0, idle: 1, close: 3)  |  Est Cost: $"
        ),
        "{summary}"
    );
    for expected in [
        "● [idle]  Fixture Agent (live-one)  |  Keep the live session running\n",
        &format!(
            "    ID: {LIVE}  |  Dir: /tmp/fixture/live  |  pid:{}\n",
            live_pid()
        ),
        "○ [close]  Fixture Agent  |  Alpha parser refactor\n",
        &format!("    ID: {ALPHA}  |  Dir: /tmp/fixture/alpha  |  pid:-\n"),
        "○ [close]  Fixture Agent  |  Write the beta release notes\n",
        "○ [close (process exited)]  Fixture Agent (dead-worker)  |  Benchmark the dead worker\n",
        &format!("    ID: {DEAD}  |  Dir: /tmp/fixture/dead  |  pid:-\n"),
        "    Usage: Ctx: ",
    ] {
        assert!(out.contains(expected), "missing {expected:?} in:\n{out}");
    }
}

#[cfg(unix)]
#[test]
fn table_lists_open_sessions_first() {
    let fixture = Fixture::with_live_session();
    let out = stdout_of(fixture.cmd().arg("list"));
    let first_session = out.lines().nth(2).unwrap();
    assert!(first_session.starts_with("● [idle]"), "{out}");
}

#[cfg(unix)]
#[test]
fn table_writes_nothing_to_stderr_without_warnings() {
    Fixture::closed_sessions()
        .cmd()
        .arg("list")
        .assert()
        .success()
        .stderr(predicate::str::is_empty());
}

#[test]
fn empty_environment_reports_no_sessions() {
    let out = stdout_of(Fixture::empty().cmd().arg("list"));
    assert!(
        out.starts_with(
            "Sessions: 0 total (waiting for input: 0, working: 0, idle: 0, close: 0)\n"
        ),
        "{out}"
    );
    assert!(out.ends_with("No sessions found.\n"), "{out}");
}

#[cfg(unix)]
#[test]
fn json_is_a_dashboard_state() {
    let fixture = Fixture::with_live_session();
    let state = json_stdout(fixture.cmd().args(["list", "--json"]));

    assert!(state["generated_at_ms"].as_u64().unwrap() > 0);
    assert_eq!(
        state["counts"],
        serde_json::json!({
            "total": 4, "waiting_for_input": 0, "working": 0, "waiting_on_command": 0, "idle": 1, "close": 3
        })
    );
    assert!(
        state["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["agent_id"] == FIXTURE_AGENT)
    );
    assert_eq!(state["links"], serde_json::json!([]));
    assert_eq!(state["groups"], serde_json::json!([]));
    assert!(
        state.get("errors").is_none(),
        "no errors expected: {state:#}"
    );

    let mut ids = session_ids(&state);
    ids.sort_unstable();
    assert_eq!(ids, [ALPHA, BETA, DEAD, LIVE]);
}

#[cfg(unix)]
#[test]
fn json_sessions_carry_status_pid_and_usage() {
    let fixture = Fixture::with_live_session();
    let state = json_stdout(fixture.cmd().args(["list", "--json"]));

    let live = session(&state, LIVE);
    assert_eq!(live["status"], "idle");
    assert_eq!(live["pid"], live_pid());
    assert_eq!(live["peer_name"], "live-one");

    let alpha = session(&state, ALPHA);
    assert_eq!(alpha["status"], "close");
    assert_eq!(alpha["title"], "Alpha parser refactor");
    assert_eq!(alpha["cwd"], "/tmp/fixture/alpha");
    assert!(alpha.get("pid").is_none());
    assert_eq!(alpha["usage"]["model"], "demo-model-fast");
    assert!(alpha["usage"]["cost_usd"].as_f64().unwrap() > 0.0);
    assert_eq!(alpha["metadata"]["git_branch"], "main");

    let dead = session(&state, DEAD);
    assert_eq!(dead["status"], "close");
    assert_eq!(dead["status_detail"], "process exited");
}

#[cfg(unix)]
#[test]
fn active_only_table_omits_closed_sessions() {
    let fixture = Fixture::with_live_session();
    let out = stdout_of(fixture.cmd().args(["list", "--active-only"]));
    assert!(
        out.starts_with("Sessions: 1 total (waiting for input: 0, working: 0, idle: 1, close: 0)"),
        "{out}"
    );
    assert!(out.contains(LIVE), "{out}");
    for closed in [ALPHA, BETA, DEAD] {
        assert!(!out.contains(closed), "{closed} listed:\n{out}");
    }
}

#[cfg(unix)]
#[test]
fn active_only_json_recounts() {
    let fixture = Fixture::with_live_session();
    let state = json_stdout(fixture.cmd().args(["list", "--json", "--active-only"]));
    assert_eq!(session_ids(&state), [LIVE]);
    assert_eq!(state["counts"]["total"], 1);
    assert_eq!(state["counts"]["close"], 0);
}

#[cfg(unix)]
#[test]
fn active_only_with_nothing_open_reports_no_sessions() {
    let out = stdout_of(
        Fixture::closed_sessions()
            .cmd()
            .args(["list", "--active-only"]),
    );
    assert!(out.ends_with("No sessions found.\n"), "{out}");
}

#[cfg(unix)]
#[test]
fn plugin_start_failure_is_a_warning_on_stderr() {
    let fixture = Fixture::closed_sessions();
    let missing = fixture.home().join("no-such-plugin");
    fixture
        .cmd()
        .arg("list")
        .arg("--plugin")
        .arg(&missing)
        .assert()
        .success()
        .stdout(predicate::str::starts_with("Sessions: 4 total"))
        .stderr(predicate::str::starts_with(format!(
            "warning: plugin `{}` failed to start",
            missing.display()
        )));
}

#[cfg(unix)]
#[test]
fn plugin_start_failure_is_reported_in_json_errors() {
    let fixture = Fixture::closed_sessions();
    let missing = fixture.home().join("no-such-plugin");
    let state = json_stdout(
        fixture
            .cmd()
            .args(["list", "--json", "--plugin"])
            .arg(&missing),
    );
    let errors = state["errors"].as_array().expect("errors present");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0]
            .as_str()
            .unwrap()
            .starts_with(&format!("plugin `{}` failed to start", missing.display()))
    );
}

#[test]
fn title_control_codes_never_reach_the_output() {
    let fixture = Fixture::empty();
    claude::write_hostile_transcript(&fixture, &fixture.home());

    let table = stdout_of(fixture.cmd().arg("list"));
    assert_no_control_chars(&table);
    assert!(table.contains(&format!("|  {HOSTILE_TITLE}\n")), "{table}");

    let json = stdout_of(fixture.cmd().args(["list", "--json"]));
    assert_no_control_chars(&json);
    assert!(
        json.contains(&format!("\"title\": \"{HOSTILE_TITLE}\"")),
        "{json}"
    );
}
