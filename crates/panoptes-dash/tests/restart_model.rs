//! End-to-end: `panoptes restart` and `panoptes model`, for one session and in bulk.
//!
//! Which sessions a command covers, what it prints and its exit status are tested with a scripted
//! plugin. What happens to a running agent is tested with the built-in Claude Code provider, a
//! simulated `claude` and a fake `tmux`. Besides the happy paths, this covers the refusals: closed
//! sessions, sessions waiting on a prompt, unknown and ambiguous ids, invalid model names,
//! providers that cannot do it, and provider failures.

#![cfg(unix)]

mod common;

use common::control::{
    ControlPlugin, FAILURE, OFFERED_MODEL, RESTARTED, SWITCHED, Sessions, UNNAMED_MODEL,
};
use common::plugin::{self, PLUGIN_AGENT, PLUGIN_SESSION};
use common::sim_claude::{SimClaudeOpts, SimRig};
use common::{Fixture, json_stdout};
use predicates::prelude::*;
use rstest::rstest;
use rustix::process::{Pid, test_kill_process};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

const AGENT: &str = "control-agent";
const IDLE: &str = "a0000001-0000-4000-8000-000000000001";
/// Shares its first letter with [`IDLE`].
const WORKING: &str = "a0000002-0000-4000-8000-000000000002";
const WAITING: &str = "b0000003-0000-4000-8000-000000000003";
const CLOSED: &str = "c0000004-0000-4000-8000-000000000004";

const EVERY_STATUS: Sessions<'static> = &[
    (IDLE, "idle"),
    (WORKING, "working"),
    (WAITING, "waiting for input"),
    (CLOSED, "close"),
];

/// One of the three ways to change running sessions, which choose their sessions alike.
#[derive(Debug, Clone, Copy)]
enum Way {
    /// `panoptes restart`
    Restart,
    /// `panoptes model --set opus`
    Switch,
    /// `panoptes model --set opus --restart`
    RestartWithModel,
}

impl Way {
    const ALL: [Self; 3] = [Self::Restart, Self::Switch, Self::RestartWithModel];

    /// The command line, up to the sessions to act on.
    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Restart => &["restart"],
            Self::Switch => &["model", "--set", "opus"],
            Self::RestartWithModel => &["model", "--set", "opus", "--restart"],
        }
    }

    /// The plugin method it ends up in.
    fn method(self) -> &'static str {
        match self {
            Self::Restart | Self::RestartWithModel => "agent.restart_session",
            Self::Switch => "agent.set_model",
        }
    }

    /// The parameters that method gets for `session_id`.
    fn params(self, session_id: &str) -> Value {
        match self {
            Self::Restart => json!({ "session_id": session_id }),
            Self::Switch | Self::RestartWithModel => {
                json!({ "session_id": session_id, "model": "opus" })
            }
        }
    }

    /// What the plugin answers when it did it.
    fn done(self) -> &'static str {
        match self {
            Self::Restart | Self::RestartWithModel => RESTARTED,
            Self::Switch => SWITCHED,
        }
    }

    /// The entry of `--all --json` for a session it was done to.
    fn success_entry(self, session_id: &str) -> Value {
        match self {
            Self::Restart => json!({
                "agent_id": AGENT, "session_id": session_id, "ok": true, "launch": RESTARTED,
            }),
            Self::Switch | Self::RestartWithModel => json!({
                "agent_id": AGENT, "session_id": session_id, "model": "opus", "ok": true,
                "detail": self.done(),
            }),
        }
    }
}

/// An isolated environment with one [`ControlPlugin`], and possibly another plugin.
struct Rig {
    fixture: Fixture,
    plugin: ControlPlugin,
    other_plugin: Option<PathBuf>,
}

impl Rig {
    fn new(sessions: Sessions<'_>, failing: &[&str]) -> Self {
        let fixture = Fixture::empty();
        let plugin = ControlPlugin::install(
            &fixture.home().join("plugin bin/control agent"),
            AGENT,
            sessions,
            failing,
        );
        Self {
            fixture,
            plugin,
            other_plugin: None,
        }
    }

    /// `panoptes` with the plugins and `args`.
    fn cmd(&self, args: &[&str]) -> assert_cmd::Command {
        let mut cmd = self.fixture.cmd();
        for script in [Some(self.plugin.script()), self.other_plugin.as_deref()]
            .into_iter()
            .flatten()
        {
            cmd.arg("--plugin").arg(script);
        }
        cmd.args(args);
        cmd
    }

    /// The `agent_id` of every provider, as an error lists them.
    fn providers(&self) -> String {
        let state = json_stdout(&mut self.cmd(&["list", "--json"]));
        let providers = state["providers"].as_array().unwrap().iter();
        let ids: Vec<&str> = providers.map(|p| p["agent_id"].as_str().unwrap()).collect();
        assert!(ids.contains(&AGENT), "{ids:?}");
        ids.join(", ")
    }

    /// Runs `way` with `args`, asserts that it fails with status 1 and prints nothing but
    /// `Error: <error>`, and that the plugin was not asked to do anything.
    fn assert_refused(&self, way: Way, args: &[&str], error: &str) {
        self.cmd(way.args())
            .args(args)
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(format!("Error: {error}\n"));
        assert!(!self.plugin.was_asked_to_act());
    }
}

/// Installs a plugin with one open session, [`PLUGIN_SESSION`], that it can only send messages to.
fn install_send_only(fixture: &Fixture) -> PathBuf {
    plugin::install(
        &fixture.home().join("plugin bin/send only"),
        &json!({ "result": { "ok": true } }),
    )
}

/// The entries of an `--all --json` output, sorted by session id.
fn sorted_entries(stdout: &[u8]) -> Vec<Value> {
    let mut entries: Vec<Value> = serde_json::from_slice(stdout).expect("stdout is a JSON array");
    entries.sort_by_key(|entry| entry["session_id"].to_string());
    entries
}

/// Files `sessions` of [`AGENT`] in tab groups, as `(session id, group)`.
fn write_groups(fixture: &Fixture, sessions: &[(&str, &str)]) {
    let mut groups: Vec<&str> = sessions.iter().map(|(_, group)| *group).collect();
    groups.dedup();
    let assignments: Vec<Value> = sessions
        .iter()
        .map(|(id, group)| json!({ "agent_id": AGENT, "session_id": id, "group": group }))
        .collect();
    let file = json!({ "version": 1, "groups": groups, "assignments": assignments });
    let plugin_dir = fixture.plugin_dir();
    let config = plugin_dir.parent().unwrap();
    fs::create_dir_all(config).unwrap();
    fs::write(config.join("groups.json"), file.to_string()).unwrap();
}

// --- one session ---

#[rstest]
#[case::restart(Way::Restart, format!("Restarted {IDLE} ({IDLE}) via {RESTARTED}\n"))]
#[case::switch(Way::Switch, format!("Switched model of {IDLE} ({IDLE}) to opus via {SWITCHED}\n"))]
#[case::restart_with_model(
    Way::RestartWithModel,
    format!("Restarted {IDLE} ({IDLE}) to opus via {RESTARTED}\n")
)]
fn one_session_is_chosen_by_prefix(#[case] way: Way, #[case] receipt: String) {
    let rig = Rig::new(EVERY_STATUS, &[]);

    rig.cmd(way.args())
        .arg(&IDLE[..8])
        .assert()
        .success()
        .stdout(receipt)
        .stderr(predicate::str::is_empty());

    assert_eq!(rig.plugin.requests(way.method()), [way.params(IDLE)]);
}

#[rstest]
#[case::restart(Way::Restart, json!({ "ok": true, "launch": RESTARTED }))]
#[case::switch(Way::Switch, json!({ "ok": true, "detail": SWITCHED }))]
#[case::restart_with_model(Way::RestartWithModel, json!({ "ok": true, "detail": RESTARTED }))]
fn one_session_as_json(#[case] way: Way, #[case] result: Value) {
    let rig = Rig::new(EVERY_STATUS, &[]);

    let printed = json_stdout(rig.cmd(way.args()).args([WORKING, "--json"]));

    assert_eq!(printed, result);
}

#[test]
fn restart_can_change_the_model() {
    let rig = Rig::new(EVERY_STATUS, &[]);

    rig.cmd(&["restart", IDLE, "--model", "sonnet"])
        .assert()
        .success();

    assert_eq!(
        rig.plugin.requests("agent.restart_session"),
        [json!({ "session_id": IDLE, "model": "sonnet" })]
    );
}

#[rstest]
fn restarting_one_closed_session_reopens_it(
    #[values(Way::Restart, Way::RestartWithModel)] way: Way,
) {
    let rig = Rig::new(EVERY_STATUS, &[]);

    rig.cmd(way.args()).arg(CLOSED).assert().success();

    assert_eq!(rig.plugin.requests(way.method()), [way.params(CLOSED)]);
}

#[test]
fn a_closed_session_cannot_be_switched_live() {
    Rig::new(EVERY_STATUS, &[]).assert_refused(Way::Switch, &[CLOSED], "session is closed");
}

#[test]
fn a_session_waiting_on_a_prompt_is_refused() {
    let rig = Rig::new(EVERY_STATUS, &[]);
    for way in Way::ALL {
        rig.assert_refused(
            way,
            &[WAITING],
            "session is waiting for input (interactive confirmation); \
             switch to its terminal first",
        );
    }
}

#[test]
fn an_unknown_or_ambiguous_session_is_refused() {
    let rig = Rig::new(EVERY_STATUS, &[]);
    for way in Way::ALL {
        rig.assert_refused(way, &["ffff"], "no session found matching `ffff`");
        // Sessions are listed in dashboard order: the provider's own, here.
        rig.assert_refused(
            way,
            &["a000"],
            &format!("ambiguous session prefix `a000` matches: {IDLE}, {WORKING}"),
        );
    }
}

#[test]
fn an_invalid_model_name_is_refused() {
    const FLAG: &str = "invalid model: model name must not start with '-'";
    const SPACE: &str =
        "invalid model: model name must not contain whitespace, control or invisible characters";
    let rig = Rig::new(EVERY_STATUS, &[]);

    rig.assert_refused(Way::Restart, &[IDLE, "--model=--print"], FLAG);
    rig.assert_refused(Way::Restart, &[IDLE, "--model=opus --print"], SPACE);
    for args in [&["model", IDLE][..], &["model", IDLE, "--restart"]] {
        for (model, error) in [("--set=--print", FLAG), ("--set=opus 4", SPACE)] {
            rig.cmd(args)
                .arg(model)
                .assert()
                .code(1)
                .stdout(predicate::str::is_empty())
                .stderr(format!("Error: {error}\n"));
        }
    }
    assert!(!rig.plugin.was_asked_to_act());
}

#[rstest]
#[case::restart(Way::Restart, "restarting sessions")]
#[case::switch(Way::Switch, "selecting models")]
#[case::restart_with_model(Way::RestartWithModel, "restarting sessions")]
fn a_provider_that_cannot_do_it_is_not_asked(#[case] way: Way, #[case] action: &str) {
    let fixture = Fixture::empty();
    let script = install_send_only(&fixture);

    fixture
        .cmd()
        .arg("--plugin")
        .arg(&script)
        .args(way.args())
        .arg(PLUGIN_SESSION)
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(format!(
            "Error: provider '{PLUGIN_AGENT}' does not support {action}\n"
        ));
    assert!(
        plugin::received_requests(&script)
            .iter()
            .all(|request| request["method"] != way.method())
    );
}

#[rstest]
#[case::restart(Way::Restart, "restart launch failed: ")]
#[case::switch(Way::Switch, "model change failed: ")]
#[case::restart_with_model(Way::RestartWithModel, "restart launch failed: ")]
fn a_provider_failure_exits_non_zero(#[case] way: Way, #[case] error: &str) {
    let rig = Rig::new(EVERY_STATUS, &[IDLE]);

    rig.cmd(way.args())
        .args([IDLE, "--json"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::starts_with(format!("Error: {error}"))
                .and(predicate::str::contains(FAILURE)),
        );
}

// --- every session ---

#[rstest]
fn all_covers_every_open_session_that_its_provider_can_act_on(
    #[values(Way::Restart, Way::Switch, Way::RestartWithModel)] way: Way,
) {
    let mut rig = Rig::new(
        &[(IDLE, "idle"), (WORKING, "working"), (CLOSED, "close")],
        &[],
    );
    // Its open session is left out, as this provider can neither restart it nor switch its model.
    rig.other_plugin = Some(install_send_only(&rig.fixture));

    let output = rig
        .cmd(way.args())
        .args(["--all", "--json"])
        .assert()
        .success()
        .stderr(predicate::str::is_empty());

    assert_eq!(
        sorted_entries(&output.get_output().stdout),
        [way.success_entry(IDLE), way.success_entry(WORKING)]
    );
    assert_eq!(
        rig.plugin.requests(way.method()),
        [way.params(IDLE), way.params(WORKING)]
    );
}

#[rstest]
fn agent_limits_all_to_one_provider(
    #[values(Way::Restart, Way::Switch, Way::RestartWithModel)] way: Way,
) {
    let mut rig = Rig::new(&[(IDLE, "idle")], &[]);
    let other = ControlPlugin::install(
        &rig.fixture.home().join("plugin bin/other agent"),
        "other-agent",
        &[(WORKING, "working")],
        &[],
    );
    rig.other_plugin = Some(other.script().to_path_buf());

    let output = rig
        .cmd(way.args())
        .args(["--all", "--agent", AGENT, "--json"])
        .assert()
        .success();

    assert_eq!(
        sorted_entries(&output.get_output().stdout),
        [way.success_entry(IDLE)]
    );
    assert!(!other.was_asked_to_act());
}

#[rstest]
fn group_limits_all_to_one_tab_group(
    #[values(Way::Restart, Way::Switch, Way::RestartWithModel)] way: Way,
) {
    const UNGROUPED: &str = "d0000005-0000-4000-8000-000000000005";
    let rig = Rig::new(
        &[
            (IDLE, "idle"),
            (WORKING, "working"),
            (CLOSED, "close"),
            (UNGROUPED, "idle"),
        ],
        &[],
    );
    write_groups(
        &rig.fixture,
        &[(IDLE, "Backend"), (CLOSED, "Backend"), (WORKING, "Web")],
    );

    let output = rig
        .cmd(way.args())
        .args(["--all", "--group", "Backend", "--json"])
        .assert()
        .success()
        .stderr(predicate::str::is_empty());

    assert_eq!(
        sorted_entries(&output.get_output().stdout),
        [way.success_entry(IDLE)]
    );
    assert_eq!(rig.plugin.requests(way.method()), [way.params(IDLE)]);
}

#[rstest]
fn a_group_is_found_whatever_its_case(
    #[values(Way::Restart, Way::Switch, Way::RestartWithModel)] way: Way,
) {
    let rig = Rig::new(&[(IDLE, "idle"), (WORKING, "working")], &[]);
    write_groups(&rig.fixture, &[(IDLE, "Backend"), (WORKING, "Web")]);

    rig.cmd(way.args())
        .args(["--all", "--group", "backend"])
        .assert()
        .success();

    assert_eq!(rig.plugin.requests(way.method()), [way.params(IDLE)]);
}

/// A mistyped group must not look like a group without open sessions.
#[test]
fn an_unknown_group_is_refused() {
    let rig = Rig::new(&[(IDLE, "idle")], &[]);
    write_groups(&rig.fixture, &[(IDLE, "Backend")]);
    for way in Way::ALL {
        rig.assert_refused(
            way,
            &["--all", "--group", "Backand"],
            "Group 'Backand' does not exist",
        );
    }
}

/// A mistyped agent must not look like an agent without open sessions.
#[test]
fn an_unknown_agent_is_refused() {
    let rig = Rig::new(&[(IDLE, "idle")], &[]);
    let error = format!(
        "Provider 'controll' does not exist (available: {})",
        rig.providers()
    );
    for way in Way::ALL {
        rig.assert_refused(way, &["--all", "--agent", "controll"], &error);
    }
    rig.cmd(&["model", "--list", "controll", "--json"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(format!("Error: {error}\n"));
}

/// One session fails, another waits on a prompt: the others are still acted on, every outcome is
/// reported, and the exit status says that something went wrong.
#[rstest]
#[case::restart(Way::Restart, "session restarts")]
#[case::switch(Way::Switch, "model updates")]
#[case::restart_with_model(Way::RestartWithModel, "model updates")]
fn a_failure_does_not_stop_the_other_sessions(#[case] way: Way, #[case] what: &str) {
    let rig = Rig::new(EVERY_STATUS, &[IDLE]);

    let output = rig
        .cmd(way.args())
        .args(["--all", "--json"])
        .assert()
        .code(1)
        .stderr(format!("Error: 2 of 3 {what} failed\n"));

    let entries = sorted_entries(&output.get_output().stdout);
    assert_eq!(entries.len(), 3, "{entries:?}");
    for (entry, session_id, reason) in [
        (&entries[0], IDLE, FAILURE),
        (&entries[2], WAITING, "session is waiting for input"),
    ] {
        assert_eq!(entry["session_id"], session_id);
        assert_eq!(entry["ok"], false);
        let error = entry["error"].as_str().unwrap();
        assert!(error.contains(reason), "{error}");
    }
    assert_eq!(entries[1], way.success_entry(WORKING));
    assert_eq!(
        rig.plugin.requests(way.method()),
        [way.params(IDLE), way.params(WORKING)],
        "the session waiting on a prompt must not reach the provider"
    );
}

#[rstest]
#[case::restart(Way::Restart, "")]
#[case::switch(Way::Switch, " -> opus")]
#[case::restart_with_model(Way::RestartWithModel, " -> opus")]
fn all_prints_one_line_per_session(#[case] way: Way, #[case] model: &str) {
    let rig = Rig::new(EVERY_STATUS, &[]);

    let output = rig.cmd(way.args()).arg("--all").assert().code(1);

    let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    let mut lines: Vec<&str> = stdout.lines().collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            format!(
                "FAIL  {AGENT}/{WAITING}: session is waiting for input \
                 (interactive confirmation); switch to its terminal first"
            ),
            format!("OK    {AGENT}/{IDLE}{model} via {}", way.done()),
            format!("OK    {AGENT}/{WORKING}{model} via {}", way.done()),
        ]
    );
}

#[rstest]
#[case::restart(Way::Restart, "No matching open sessions to restart.\n")]
#[case::switch(Way::Switch, "No matching open sessions to update.\n")]
#[case::restart_with_model(Way::RestartWithModel, "No matching open sessions to update.\n")]
fn all_succeeds_when_there_is_nothing_to_act_on(#[case] way: Way, #[case] message: &str) {
    let rig = Rig::new(&[(CLOSED, "close")], &[]);

    rig.cmd(way.args())
        .arg("--all")
        .assert()
        .success()
        .stdout(message.to_string())
        .stderr(predicate::str::is_empty());
    let entries = json_stdout(rig.cmd(way.args()).args(["--all", "--json"]));

    assert_eq!(entries, json!([]));
    assert!(!rig.plugin.was_asked_to_act());
}

#[test]
fn all_reports_an_invalid_model_name_for_every_session() {
    let rig = Rig::new(&[(IDLE, "idle"), (WORKING, "working")], &[]);

    rig.cmd(&["model", "--all", "--set=-opus"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains("invalid model: ").count(2))
        .stderr("Error: 2 of 2 model updates failed\n");
    assert!(!rig.plugin.was_asked_to_act());
}

// --- the model catalog ---

#[test]
fn list_prints_the_models_of_a_provider() {
    let rig = Rig::new(&[], &[]);

    rig.cmd(&["model", "--list", AGENT])
        .assert()
        .success()
        .stdout(format!(
            "{OFFERED_MODEL}\tDemo Model Pro\n{UNNAMED_MODEL}\n"
        ))
        .stderr(predicate::str::is_empty());
    let models = json_stdout(&mut rig.cmd(&["model", "--list", AGENT, "--json"]));

    assert_eq!(
        models,
        json!([
            { "id": OFFERED_MODEL, "display_name": "Demo Model Pro" },
            { "id": UNNAMED_MODEL },
        ])
    );
}

#[test]
fn list_says_when_a_provider_offers_no_model() {
    let fixture = Fixture::empty();
    let script = install_send_only(&fixture);
    let list = |args: &[&str]| {
        let mut cmd = fixture.cmd();
        cmd.arg("--plugin")
            .arg(&script)
            .args(["model", "--list", PLUGIN_AGENT])
            .args(args);
        cmd
    };

    list(&[]).assert().success().stdout(format!(
        "No models advertised by provider '{PLUGIN_AGENT}'.\n"
    ));
    assert_eq!(json_stdout(&mut list(&["--json"])), json!([]));
}

// --- usage errors ---

#[rstest]
#[case::restart_nothing(&["restart"])]
#[case::restart_one_and_all(&["restart", IDLE, "--all"])]
#[case::restart_agent_without_all(&["restart", IDLE, "--agent", AGENT])]
#[case::restart_group_without_all(&["restart", IDLE, "--group", "Backend"])]
#[case::model_nothing(&["model"])]
#[case::model_without_target(&["model", "--set", "opus"])]
#[case::model_without_model(&["model", IDLE])]
#[case::model_all_without_model(&["model", "--all"])]
#[case::model_one_and_all(&["model", IDLE, "--all", "--set", "opus"])]
#[case::model_agent_without_all(&["model", IDLE, "--agent", AGENT, "--set", "opus"])]
#[case::model_group_without_all(&["model", IDLE, "--group", "Backend", "--set", "opus"])]
#[case::list_and_agent(&["model", "--list", AGENT, "--agent", AGENT])]
#[case::list_and_group(&["model", "--list", AGENT, "--group", "Backend"])]
#[case::list_and_set(&["model", "--list", AGENT, "--set", "opus"])]
#[case::list_and_all(&["model", "--list", AGENT, "--all"])]
fn a_wrong_command_line_exits_with_status_2(#[case] args: &[&str]) {
    Fixture::empty()
        .cmd()
        .args(args)
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("Usage: panoptes"));
}

// --- a running Claude Code ---

/// Polls until `check` accepts the Claude Code session `session_id`, which it returns.
fn wait_for_session(rig: &SimRig, session_id: &str, check: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state = json_stdout(rig.panoptes_cmd().args(["list", "--json"]));
        let session = state["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|session| session["session_id"] == session_id);
        if let Some(session) = session.filter(|session| check(session)) {
            return session.clone();
        }
        assert!(
            Instant::now() < deadline,
            "{session_id} did not get there: {state}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// Starts a simulated Claude Code session with `panoptes start`, and returns its pid once it is
/// idle. It is not a child of this test, which would have to reap it before a restart sees that
/// it has exited.
fn start_claude(rig: &SimRig, session_id: &str) -> u64 {
    rig.panoptes_cmd()
        .env("SIM_SESSION_ID", session_id)
        .args([
            "start",
            "claude-code",
            "--prompt",
            "Simulated task",
            "--cwd",
        ])
        .arg(rig.project_dir())
        .assert()
        .success();
    let session = wait_for_session(rig, session_id, |session| session["status"] == "idle");
    session["pid"].as_u64().unwrap()
}

fn is_running(pid: u64) -> bool {
    let pid = Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    test_kill_process(pid).is_ok()
}

/// The commands that the fake `tmux` was asked to open a window for.
fn launched(rig: &SimRig) -> Vec<Vec<String>> {
    rig.terminal()
        .tmux_calls()
        .into_iter()
        .filter(|call| call[0] == "new-window")
        .map(|call| call.into_iter().skip_while(|arg| arg != "--").collect())
        .collect()
}

#[rstest]
#[case::restart(&["restart", "--model", "opus"])]
#[case::restart_with_model(&["model", "--restart", "--set", "opus"])]
fn restarting_claude_code_replaces_its_process(#[case] args: &[&str]) {
    const SESSION: &str = "e2e55555-0000-4000-8000-000000000001";
    let rig = SimRig::new();
    let pid = start_claude(&rig, SESSION);

    rig.panoptes_cmd()
        .args(args)
        .arg(&SESSION[..8])
        .assert()
        .success()
        .stdout(
            predicate::str::starts_with(format!("Restarted {SESSION} ({SESSION})"))
                .and(predicate::str::contains(" via tmux ")),
        )
        .stderr(predicate::str::is_empty());

    assert!(!is_running(pid), "the old process still runs");
    let reopened = wait_for_session(&rig, SESSION, |session| session["status"] == "idle");
    assert_ne!(reopened["pid"], pid);
    let resume = format!("--resume={SESSION}");
    assert_eq!(
        launched(&rig).last().unwrap(),
        &["--", "claude", &resume, "--model=opus"]
    );
}

#[test]
fn restarting_all_leaves_a_closed_claude_code_session_closed() {
    const OPEN: &str = "e2e55555-0000-4000-8000-000000000002";
    const ENDED: &str = "e2e55555-0000-4000-8000-000000000003";
    let mut rig = SimRig::new();
    let ended = rig.spawn_claude(SimClaudeOpts {
        session_id: Some(ENDED),
        ..Default::default()
    });
    wait_for_session(&rig, ENDED, |session| session["status"] == "idle");
    ended.stop();
    wait_for_session(&rig, ENDED, |session| session["status"] == "close");
    let pid = start_claude(&rig, OPEN);

    let entries = json_stdout(rig.panoptes_cmd().args(["restart", "--all", "--json"]));

    let ids: Vec<&Value> = entries
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry["session_id"])
        .collect();
    assert_eq!(ids, [OPEN], "{entries}");
    assert!(!is_running(pid), "the old process still runs");
    wait_for_session(&rig, OPEN, |session| session["status"] == "idle");
    wait_for_session(&rig, ENDED, |session| session["status"] == "close");
}

#[test]
fn switching_the_model_types_the_command_into_the_running_claude_code() {
    const SESSION: &str = "e2e55555-0000-4000-8000-000000000004";
    let rig = SimRig::new();
    let pid = start_claude(&rig, SESSION);
    let launches = launched(&rig).len();

    let result = json_stdout(
        rig.panoptes_cmd()
            .args(["model", SESSION, "--set", "opus", "--json"]),
    );

    assert_eq!(result["ok"], true, "{result}");
    let typed: Vec<String> = rig
        .terminal()
        .tmux_calls()
        .into_iter()
        .filter(|call| call[0] == "send-keys" && call.iter().any(|arg| arg == "-l"))
        .filter_map(|mut call| call.pop())
        .collect();
    assert_eq!(typed, ["/model opus"]);
    assert_eq!(launched(&rig).len(), launches, "nothing is restarted");
    assert!(is_running(pid));
}

#[rstest]
#[case::restart(&["restart"])]
#[case::switch(&["model", "--set", "opus"])]
#[case::restart_with_model(&["model", "--set", "opus", "--restart"])]
fn claude_code_waiting_on_a_prompt_keeps_running(#[case] args: &[&str]) {
    const SESSION: &str = "e2e55555-0000-4000-8000-000000000005";
    let mut rig = SimRig::new();
    let agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some(SESSION),
        ..Default::default()
    });
    agent.set_status("waiting:permission prompt");
    wait_for_session(&rig, SESSION, |session| {
        session["status"] == "waiting for input"
    });

    rig.panoptes_cmd()
        .args(args)
        .arg(SESSION)
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(
            "Error: session is waiting for input (permission prompt); \
             switch to its terminal first\n",
        );

    assert!(is_running(agent.pid().into()));
    let touched: Vec<_> = rig
        .terminal()
        .tmux_calls()
        .into_iter()
        .filter(|call| call[0] == "send-keys" || call[0] == "new-window")
        .collect();
    assert!(touched.is_empty(), "{touched:?}");
}

#[test]
fn claude_code_offers_its_aliases_and_the_models_of_its_catalog() {
    let rig = SimRig::new();
    let cache = rig.fixture().home().join(".claude/cache/model-catalog");
    fs::create_dir_all(&cache).unwrap();
    let models = json!([
        { "id": "demo-claude-1", "runtime": { "max_input_tokens": 200_000 } }
    ]);
    let catalog = json!({ "catalog": { "config": { "models": models } } });
    fs::write(cache.join("demo-cc.json"), catalog.to_string()).unwrap();

    let models = json_stdout(
        rig.panoptes_cmd()
            .args(["model", "--list", "claude-code", "--json"]),
    );

    let ids: Vec<&str> = models
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["opus", "sonnet", "haiku", "demo-claude-1"]);
}
