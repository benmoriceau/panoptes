//! End-to-end: log destination and level.

mod common;

use common::Fixture;
use predicates::prelude::*;

#[test]
fn subcommands_log_nothing_by_default() {
    Fixture::empty()
        .cmd()
        .arg("list")
        .assert()
        .success()
        .stderr(predicate::str::is_empty());
}

#[test]
fn panoptes_log_raises_the_stderr_level() {
    Fixture::empty()
        .cmd()
        .env("PANOPTES_LOG", "info")
        .arg("list")
        .assert()
        .success()
        .stderr(
            predicate::str::contains("panoptes starting")
                .and(predicate::str::contains("command=\"list\"")),
        );
}

#[test]
fn rust_log_is_the_fallback_level() {
    Fixture::empty()
        .cmd()
        .env("RUST_LOG", "info")
        .arg("list")
        .assert()
        .success()
        .stderr(predicate::str::contains("panoptes starting"));
}

#[test]
fn panoptes_log_takes_precedence_over_rust_log() {
    Fixture::empty()
        .cmd()
        .env("PANOPTES_LOG", "error")
        .env("RUST_LOG", "info")
        .arg("list")
        .assert()
        .success()
        .stderr(predicate::str::is_empty());
}

#[test]
fn log_file_receives_the_logs_instead_of_stderr() {
    let fixture = Fixture::empty();
    let log = fixture.home().join("logs dir/panoptes.log");

    fixture
        .cmd()
        .env("PANOPTES_LOG", "info")
        .arg("--log-file")
        .arg(&log)
        .arg("list")
        .assert()
        .success()
        .stderr(predicate::str::is_empty());

    let contents = std::fs::read_to_string(&log).unwrap();
    assert!(contents.contains("panoptes starting"), "{contents}");
    assert!(
        !contents.contains('\u{1b}'),
        "no ANSI escapes in files: {contents:?}"
    );
}

#[test]
fn invalid_filter_is_reported_and_the_default_level_used() {
    Fixture::empty()
        .cmd()
        .env("PANOPTES_LOG", "=[bogus")
        .arg("list")
        .assert()
        .success()
        .stderr(predicate::str::starts_with(
            "warning: ignoring invalid log filter \"=[bogus\"",
        ));
}

#[test]
fn unwritable_log_file_is_reported() {
    let fixture = Fixture::empty();
    let not_a_dir = fixture.home().join("file");
    std::fs::write(&not_a_dir, "").unwrap();

    fixture
        .cmd()
        .arg("--log-file")
        .arg(not_a_dir.join("panoptes.log"))
        .arg("list")
        .assert()
        .success()
        .stderr(predicate::str::starts_with(
            "warning: logging disabled: cannot open log file ",
        ));
}

/// Delivers through the scripted plugin so the whole send path runs at `trace` level.
#[cfg(unix)]
#[test]
fn send_message_text_is_not_logged() {
    let fixture = Fixture::closed_sessions();
    let script = common::plugin::install(
        &fixture.home().join("plugin/fake"),
        &serde_json::json!({ "result": { "ok": true, "delivery": "fake pane" } }),
    );
    let log = fixture.home().join("panoptes.log");

    fixture
        .cmd()
        .env("PANOPTES_LOG", "trace")
        .arg("--log-file")
        .arg(&log)
        .arg("--plugin")
        .arg(&script)
        .args(["send", "feed", "top-secret-instruction"])
        .assert()
        .success();

    let contents = std::fs::read_to_string(&log).unwrap();
    assert!(contents.contains("command=\"send\""), "{contents}");
    assert!(!contents.contains("top-secret-instruction"), "{contents}");
}
