//! End-to-end: help, version and command-line errors.

mod common;

use common::Fixture;
use predicates::prelude::*;
use rstest::rstest;

#[test]
fn help_lists_subcommands_and_global_options() {
    let assert = Fixture::empty().cmd().arg("--help").assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
    for expected in [
        "Usage: panoptes [OPTIONS] [COMMAND]",
        "list ",
        "show ",
        "send ",
        "start ",
        "resume ",
        "--interval-ms <INTERVAL_MS>",
        "--recent-hours <RECENT_HOURS>",
        "--plugin <PLUGINS>",
        "--provider-dir <AGENT_ID=DIR>",
        "--no-quota",
        "--log-file <PATH>",
    ] {
        assert!(
            stdout.contains(expected),
            "missing {expected:?} in:\n{stdout}"
        );
    }
}

#[rstest]
#[case::list("list", "--active-only")]
#[case::show("show", "<SESSION_ID>")]
#[case::send("send", "<MESSAGE>...")]
#[case::start("start", "<AGENT_ID>")]
#[case::resume("resume", "<SESSION_ID>")]
#[case::list_log_file("list", "--log-file <PATH>")]
#[case::list_no_quota("list", "--no-quota")]
fn subcommand_help(#[case] subcommand: &str, #[case] expected: &str) {
    Fixture::empty()
        .cmd()
        .args([subcommand, "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains(expected));
}

#[test]
fn version_prints_the_package_version() {
    Fixture::empty()
        .cmd()
        .arg("--version")
        .assert()
        .success()
        .stdout(format!("panoptes {}\n", env!("CARGO_PKG_VERSION")));
}

#[rstest]
#[case::unknown_subcommand(&["frobnicate"], "unrecognized subcommand")]
#[case::show_without_id(&["show"], "<SESSION_ID>")]
#[case::resume_without_id(&["resume"], "<SESSION_ID>")]
#[case::send_without_message(&["send", "aaaa"], "<MESSAGE>...")]
#[case::removed_serve_subcommand(&["serve"], "unrecognized subcommand")]
#[case::removed_port_option(&["--port", "4747", "list"], "--port")]
#[case::removed_no_server_option(&["--no-server", "list"], "--no-server")]
#[case::invalid_provider_dir(&["--provider-dir", "missing-eq", "list"], "AGENT_ID=DIR")]
fn usage_errors_exit_with_code_2(#[case] args: &[&str], #[case] expected: &str) {
    Fixture::empty()
        .cmd()
        .args(args)
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(expected));
}
