//! End-to-end tests for `panoptes summary` persistence and refusal paths.

mod common;

use common::{Fixture, json_stdout};
use predicates::str::contains;
use std::fs;
use std::path::PathBuf;

fn groups_file(fixture: &Fixture) -> PathBuf {
    let base = if cfg!(target_os = "macos") {
        fixture.home().join("Library/Application Support/panoptes")
    } else {
        fixture.config_home().join("panoptes")
    };
    fs::create_dir_all(&base).unwrap();
    base.join("groups.json")
}

fn seed_groups(fixture: &Fixture) {
    let path = groups_file(fixture);
    let json = serde_json::json!({
        "version": 1,
        "groups": ["Backend", "Solo"],
        "assignments": [
            { "agent_id": "claude-code", "session_id": "cp-backend-1", "group": "Backend" }
        ],
        "control_planes": [
            { "group": "Backend", "agent_id": "claude-code", "session_id": "cp-backend-1" }
        ]
    });
    fs::write(path, serde_json::to_string_pretty(&json).unwrap()).unwrap();
}

#[test]
fn summary_set_persists_across_invocations_and_can_be_cleared() {
    let fixture = Fixture::empty();
    seed_groups(&fixture);

    let set_json = json_stdout(fixture.cmd().args([
        "summary",
        "set",
        "backend",
        "--action",
        "worker-a1: implementing auth",
        "--action",
        "worker-b2: running tests",
        "--idle",
        "worker-c3",
        "--json",
    ]));
    assert_eq!(set_json["group"], "Backend");
    assert_eq!(
        set_json["summary"],
        "• worker-a1: implementing auth\n• worker-b2: running tests\n• Idle: worker-c3"
    );
    assert_eq!(set_json["control_plane"]["session_id"], "cp-backend-1");

    // A fresh process reads the persisted summary from disk.
    let get_json = json_stdout(fixture.cmd().args(["summary", "get", "Backend", "--json"]));
    assert_eq!(get_json["group"], "Backend");
    assert_eq!(get_json["has_control_plane"], true);
    assert_eq!(
        get_json["summary"]["summary"],
        "• worker-a1: implementing auth\n• worker-b2: running tests\n• Idle: worker-c3"
    );

    // Listing all summaries includes Backend and all bullet lines.
    fixture
        .cmd()
        .args(["summary", "get"])
        .assert()
        .success()
        .stdout(contains("• worker-a1: implementing auth"))
        .stdout(contains("• Idle: worker-c3"));

    // Updating with 0 ongoing actions (idle-only) replaces the summary cleanly.
    let idle_json = json_stdout(fixture.cmd().args([
        "summary",
        "set",
        "Backend",
        "--idle",
        "worker-a1, worker-b2, worker-c3",
        "--json",
    ]));
    assert_eq!(
        idle_json["summary"],
        "• Idle: worker-a1, worker-b2, worker-c3"
    );

    // Clearing removes it from disk.
    let clear_json = json_stdout(
        fixture
            .cmd()
            .args(["summary", "clear", "Backend", "--json"]),
    );
    assert_eq!(clear_json["group"], "Backend");
    assert_eq!(clear_json["cleared"], true);

    let after_clear = json_stdout(fixture.cmd().args(["summary", "get", "Backend", "--json"]));
    assert_eq!(after_clear["has_control_plane"], true);
    assert!(after_clear["summary"].is_null());
}

#[test]
fn summary_refuses_unknown_group_and_group_without_orchestrator() {
    let fixture = Fixture::empty();
    seed_groups(&fixture);

    fixture
        .cmd()
        .args(["summary", "set", "Unknown", "--idle", "none"])
        .assert()
        .failure()
        .stderr(contains("does not exist"));

    fixture
        .cmd()
        .args(["summary", "set", "Solo", "--idle", "none"])
        .assert()
        .failure()
        .stderr(contains("no control plane orchestrator"));

    fixture
        .cmd()
        .args(["summary", "get", "Solo"])
        .assert()
        .success()
        .stdout(contains(
            "This feature is not available because no orchestrator is present.",
        ));
}

#[test]
fn summary_set_refuses_overlong_line() {
    let fixture = Fixture::empty();
    seed_groups(&fixture);
    let too_long = "x".repeat(141);

    fixture
        .cmd()
        .args(["summary", "set", "Backend", "--action", &too_long])
        .assert()
        .failure()
        .stderr(contains("140 characters or fewer"));
}
