//! End-to-end: `panoptes show`.

#![cfg(unix)]

mod common;

use common::claude::{self, CLAUDE_SESSION, HOSTILE_REPLY, HOSTILE_TITLE};
use common::plugin::FIXTURE_AGENT;
use common::{ALPHA, BETA, Fixture, assert_no_control_chars, json_stdout};
use predicates::prelude::*;
use rstest::rstest;

const ALPHA_TRANSCRIPT: &str = "\
\n[You]
Refactor the alpha parser

[Fixture Agent]
Looking at the parser now.
  * [Bash] cargo test
  * [error] 2 tests failed

[Fixture Agent]
Fixed both failing tests.

";

#[rstest]
#[case::unique_prefix("aaaa1")]
#[case::full_id(ALPHA)]
fn prints_header_and_transcript(#[case] query: &str) {
    let assert = Fixture::closed_sessions()
        .cmd()
        .args(["show", query])
        .assert()
        .success()
        .stderr(predicate::str::is_empty());
    let out = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    let header = format!(
        "Fixture Agent | {ALPHA} | status: close\nTitle: Alpha parser refactor\nDir:   /tmp/fixture/alpha\nUsage: Ctx: "
    );
    assert!(out.starts_with(&header), "{out}");
    let (_, body) = out
        .split_once(&format!("{}\n", "=".repeat(96)))
        .expect("header rule");
    assert_eq!(body, ALPHA_TRANSCRIPT);
}

#[test]
fn json_is_a_session_conversation() {
    let conversation = json_stdout(
        Fixture::closed_sessions()
            .cmd()
            .args(["show", "aaaa1", "--json"]),
    );

    assert_eq!(conversation["agent_id"], FIXTURE_AGENT);
    assert_eq!(conversation["session_id"], ALPHA);
    let messages = conversation["messages"].as_array().unwrap();
    let roles: Vec<&str> = messages
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["user", "assistant", "tool", "tool", "assistant"]);
    assert_eq!(messages[0]["content"], "Refactor the alpha parser");
    assert_eq!(messages[2]["label"], "Bash");
    assert_eq!(messages[2]["content"], "cargo test");
    assert_eq!(messages[3]["label"], "error");
    assert!(messages[0]["timestamp_ms"].as_u64().is_some());
}

#[test]
fn unknown_prefix_fails() {
    Fixture::closed_sessions()
        .cmd()
        .args(["show", "zzzz"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr("Error: no session found matching `zzzz`\n");
}

#[test]
fn ambiguous_prefix_fails_and_lists_candidates() {
    Fixture::closed_sessions()
        .cmd()
        .args(["show", "aaaa"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::starts_with("Error: ambiguous session prefix `aaaa` matches: ")
                .and(predicate::str::contains(ALPHA))
                .and(predicate::str::contains(BETA)),
        );
}

#[test]
fn startup_warnings_go_to_stderr() {
    let fixture = Fixture::closed_sessions();
    let missing = fixture.home().join("no-such-plugin");
    fixture
        .cmd()
        .args(["show", "aaaa1", "--plugin"])
        .arg(&missing)
        .assert()
        .success()
        .stdout(predicate::str::contains("Alpha parser refactor"))
        .stderr(predicate::str::starts_with("warning: plugin `"));
}

#[rstest]
#[case::text(&["show", CLAUDE_SESSION])]
#[case::json(&["show", CLAUDE_SESSION, "--json"])]
fn transcript_control_codes_never_reach_the_output(#[case] args: &[&str]) {
    let fixture = Fixture::empty();
    claude::write_hostile_transcript(&fixture, &fixture.home());
    let assert = fixture.cmd().args(args).assert().success();
    let out = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert_no_control_chars(&out);
    if args.contains(&"--json") {
        let conversation: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(conversation["messages"][1]["content"], HOSTILE_REPLY);
    } else {
        assert!(out.contains(&format!("Title: {HOSTILE_TITLE}\n")), "{out}");
        assert!(out.contains(&format!("]\n{HOSTILE_REPLY}\n")), "{out}");
    }
}
