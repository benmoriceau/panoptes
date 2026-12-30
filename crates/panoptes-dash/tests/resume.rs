//! End-to-end: `panoptes resume`.
//!
//! Resumes go through a scripted stdio plugin, or through the built-in Claude Code provider
//! reading a fixture `~/.claude` with only a fake terminal host on `PATH`, so no real terminal
//! or agent CLI is spawned. Besides the happy paths, this covers the refusals: open sessions,
//! providers that cannot resume, unknown sessions, deleted workspaces, and provider failures.

mod common;

use common::Fixture;
use common::claude::{self, CLAUDE_SESSION};
use common::plugin::{self, FIXTURE_AGENT, PLUGIN_CLOSED_SESSION, PLUGIN_SESSION};
use common::terminal::{FakeTerminal, TMUX_WINDOW};
use predicates::prelude::*;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(unix)]
fn with_resume_plugin(resume_reply: &Value) -> (Fixture, PathBuf) {
    let fixture = Fixture::empty();
    let script = plugin::install_resumable(
        &fixture.home().join("plugin bin/resume agent"),
        resume_reply,
    );
    (fixture, script)
}

#[cfg(unix)]
fn resume_requests(script: &Path) -> Vec<Value> {
    plugin::received_requests(script)
        .into_iter()
        .filter(|request| request["method"] == "agent.resume_session")
        .collect()
}

#[cfg(unix)]
#[test]
fn closed_session_is_resumed_by_prefix_and_prints_a_receipt() {
    let (fixture, script) =
        with_resume_plugin(&json!({ "result": { "ok": true, "launch": "plugin-rpc" } }));

    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["resume", &PLUGIN_CLOSED_SESSION[..8]])
        .assert()
        .success()
        .stdout(format!(
            "Resumed night-shift ({PLUGIN_CLOSED_SESSION}) via plugin-rpc\n"
        ))
        .stderr(predicate::str::is_empty());

    let resumes = resume_requests(&script);
    assert_eq!(resumes.len(), 1, "{resumes:?}");
    assert_eq!(
        resumes[0]["params"],
        json!({ "session_id": PLUGIN_CLOSED_SESSION })
    );
}

#[cfg(unix)]
#[test]
fn resumed_session_prints_json_when_requested() {
    let (fixture, script) =
        with_resume_plugin(&json!({ "result": { "ok": true, "launch": "tmux dev:2" } }));

    let output = fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["resume", PLUGIN_CLOSED_SESSION, "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let result: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(result, json!({ "ok": true, "launch": "tmux dev:2" }));
}

#[cfg(unix)]
#[test]
fn open_session_is_refused_without_calling_the_plugin() {
    let (fixture, script) = with_resume_plugin(&json!({ "result": { "ok": true } }));

    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["resume", PLUGIN_SESSION])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr("Error: session is still running\n");
    assert!(resume_requests(&script).is_empty());
}

/// The plugin reports an open session and then stops: nothing is known about the session since.
#[cfg(unix)]
#[test]
fn open_session_of_a_plugin_that_stopped_is_refused_for_that_reason() {
    let (fixture, script) = with_resume_plugin(&json!({ "result": { "ok": true } }));
    plugin::crash_on(&script, "agent.list_links");

    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["resume", PLUGIN_SESSION])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::contains("Error: session cannot be resumed: plugin stopped")
                .and(predicate::str::contains("still running").not()),
        );
    assert!(resume_requests(&script).is_empty());
}

#[cfg(unix)]
#[test]
fn provider_failures_exit_non_zero() {
    for (reply, expected) in [
        (
            json!({ "result": { "ok": false, "launch": "no terminal available" } }),
            "Error: resume failed: no terminal available\n",
        ),
        (
            json!({ "error": { "code": -32000, "message": "conversation was deleted" } }),
            "conversation was deleted",
        ),
    ] {
        let (fixture, script) = with_resume_plugin(&reply);
        fixture
            .cmd()
            .arg("--plugin")
            .arg(&script)
            .args(["resume", PLUGIN_CLOSED_SESSION])
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(
                predicate::str::contains(expected)
                    .and(predicate::str::starts_with("Error: resume failed: ")),
            );
    }
}

#[cfg(unix)]
#[test]
fn provider_without_resume_support_is_refused() {
    let fixture = Fixture::empty();
    let script = plugin::install_fixture(&fixture.home().join("fixture plugin"), false);

    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(["resume", common::DEAD])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(format!(
            "Error: provider '{FIXTURE_AGENT}' does not support resuming sessions\n"
        ));
    assert!(
        plugin::received_requests(&script)
            .iter()
            .all(|request| request["method"] != "agent.resume_session")
    );
}

#[test]
fn unknown_session_is_refused() {
    Fixture::empty()
        .cmd()
        .args(["resume", "ffff9999"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::starts_with("Error: "));
}

/// A fixture with a Claude Code project at `~/work/my_app.v2` (created when `exists`) and a
/// fake terminal host to launch in.
#[cfg(unix)]
fn with_claude_project(exists: bool) -> (Fixture, PathBuf, FakeTerminal) {
    let fixture = Fixture::empty();
    // Not only letters and digits, so its Claude Code project directory name is lossy.
    let project = fixture.home().join("work/my_app.v2");
    if exists {
        fs::create_dir_all(project.join("crates/core")).unwrap();
    }
    let terminal = FakeTerminal::install(&fixture.home().join("fake bin"));
    (fixture, project, terminal)
}

#[cfg(unix)]
#[test]
fn closed_claude_code_session_is_resumed_in_its_project_directory() {
    let (fixture, project, terminal) = with_claude_project(true);
    // Claude Code was last working in a subdirectory, but files the session under the
    // directory it started in, and only finds it again from there.
    claude::write_transcript(&fixture, &project, &project.join("crates/core"));

    fixture
        .cmd()
        .env("PATH", terminal.path_env())
        .args(["resume", &CLAUDE_SESSION[..8]])
        .assert()
        .success()
        .stdout(format!(
            "Resumed {CLAUDE_SESSION} ({CLAUDE_SESSION}) via tmux {TMUX_WINDOW}\n"
        ))
        .stderr(predicate::str::is_empty());

    let resume_flag = format!("--resume={CLAUDE_SESSION}");
    assert_eq!(
        terminal.tmux_calls(),
        [[
            "new-window",
            "-c",
            project.to_str().unwrap(),
            "-P",
            "-F",
            "#{session_name}:#{window_index}",
            "--",
            "claude",
            &resume_flag,
        ]]
    );
}

#[cfg(unix)]
#[test]
fn running_claude_code_session_is_not_resumed() {
    let (fixture, project, terminal) = with_claude_project(true);
    claude::write_transcript(&fixture, &project, &project);
    claude::write_pid_file(&fixture, common::live_pid(), &project);

    fixture
        .cmd()
        .env("PATH", terminal.path_env())
        .args(["resume", CLAUDE_SESSION])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr("Error: session is still running\n");
    assert!(terminal.tmux_calls().is_empty());
}

#[cfg(unix)]
#[test]
fn claude_code_session_whose_project_was_deleted_is_not_resumed() {
    let (fixture, project, terminal) = with_claude_project(false);
    claude::write_transcript(&fixture, &project, &project);

    fixture
        .cmd()
        .env("PATH", terminal.path_env())
        .args(["resume", CLAUDE_SESSION])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::starts_with(
            "Error: session cannot be resumed: invalid working directory",
        ));
    assert!(terminal.tmux_calls().is_empty());
}
