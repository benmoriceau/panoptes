//! End-to-end tests for `panoptes factory` CLI workflows against simulated `claude` + `tmux`.

#![cfg(unix)]

mod common;

use common::json_stdout;
use common::sim_claude::{SimClaudeOpts, SimRig};
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

/// What a unit that is added needs besides its title and role.
const ON_CLAUDE: [&str; 4] = ["--agent", "claude-code", "--model", "sonnet"];

fn config_dir(rig: &SimRig) -> PathBuf {
    if cfg!(target_os = "macos") {
        rig.fixture()
            .home()
            .join("Library/Application Support/panoptes")
    } else {
        rig.fixture().config_home().join("panoptes")
    }
}

fn wait_for_spawned_count(rig: &SimRig, expected: usize, timeout: Duration) -> Vec<u32> {
    let pids_file = rig.terminal().state_dir().join("spawned.pids");
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(contents) = fs::read_to_string(&pids_file) {
            let pids: Vec<u32> = contents
                .lines()
                .filter_map(|line| line.trim().parse::<u32>().ok())
                .collect();
            if pids.len() >= expected {
                return pids;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {expected} spawned claude processes"
        );
        thread::sleep(Duration::from_millis(25));
    }
}

fn wait_for_args_logs(rig: &SimRig, pids: &[u32], timeout: Duration) -> Vec<Vec<String>> {
    let deadline = Instant::now() + timeout;
    loop {
        let mut all = Vec::with_capacity(pids.len());
        let mut ready = true;
        for pid in pids {
            let path = rig.terminal().state_dir().join(format!("args_{pid}"));
            match fs::read_to_string(&path) {
                Ok(text) if !text.is_empty() => {
                    all.push(text.lines().map(str::to_string).collect());
                }
                _ => {
                    ready = false;
                    break;
                }
            }
        }
        if ready {
            return all;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for args logs for {pids:?}"
        );
        thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn cli_factory_blueprint_crud_and_refusals() {
    let rig = SimRig::new();
    let cwd = rig.project_dir().display().to_string();

    let created = json_stdout(
        rig.panoptes_cmd()
            .args(["factory", "create", "Acme", "--cwd", &cwd, "--json"]),
    );
    assert_eq!(created["name"], "Acme");
    assert_eq!(created["agent_id"], "claude-code");

    // Starting an empty blueprint is refused.
    rig.panoptes_cmd()
        .args(["factory", "start", "Acme"])
        .assert()
        .failure()
        .stderr(contains("no units"));

    let updated = json_stdout(
        rig.panoptes_cmd()
            .args([
                "factory",
                "add-unit",
                "Acme",
                "--title",
                "Backend API",
                "--role",
                "Builds HTTP routes",
                "--doc",
                "/docs/api.md",
                "--sub-unit",
                "--json",
            ])
            .args(ON_CLAUDE),
    );
    assert_eq!(updated["units"].as_array().unwrap().len(), 1);
    assert_eq!(updated["units"][0]["work_in_sub_unit"], true);

    rig.panoptes_cmd()
        .args(["factory", "list"])
        .assert()
        .success()
        .stdout(contains("Acme (1 unit)"));

    rig.panoptes_cmd()
        .args(["factory", "show", "Acme"])
        .assert()
        .success()
        .stdout(contains("Backend API"))
        .stdout(contains("sub-units: enabled"))
        .stdout(contains("/docs/api.md"));

    let multiline = "First responsibility.\n\nSecond responsibility.";
    json_stdout(
        rig.panoptes_cmd()
            .args([
                "factory", "add-unit", "Acme", "--title", "Reviewer", "--role", multiline, "--json",
            ])
            .args(ON_CLAUDE),
    );
    rig.panoptes_cmd()
        .args(["factory", "show", "Acme"])
        .assert()
        .success()
        .stdout(contains(
            "      role:\n        First responsibility.\n\n        Second responsibility.\n",
        ));
    let shown = json_stdout(
        rig.panoptes_cmd()
            .args(["factory", "show", "Acme", "--json"]),
    );
    assert_eq!(shown["blueprint"]["units"][1]["role"], multiline);

    rig.panoptes_cmd()
        .args(["factory", "remove-unit", "Acme", "Backend API"])
        .assert()
        .success();

    rig.panoptes_cmd()
        .args(["factory", "delete", "Acme"])
        .assert()
        .success();

    rig.panoptes_cmd()
        .args(["factory", "list"])
        .assert()
        .success()
        .stdout(contains("No saved factory blueprints."));
}

#[test]
fn cli_factory_start_passes_each_sessions_model_and_effort() {
    let rig = SimRig::new();
    let cwd = rig.project_dir().display().to_string();
    let add = ["factory", "add-unit", "Web", "--role", "Works", "--title"];
    json_stdout(rig.panoptes_cmd().args([
        "factory", "create", "Web", "--cwd", &cwd, "--model", "sonnet", "--effort", "medium",
        "--json",
    ]));
    json_stdout(
        rig.panoptes_cmd()
            .args(add)
            .args(["Same", "--effort", "medium", "--json"])
            .args(ON_CLAUDE),
    );
    let own = ["Own", "--agent", "claude-code", "--model", "opus", "--json"];
    let updated = json_stdout(rig.panoptes_cmd().args(add).args(own));
    for (unit, model) in [(0, "sonnet"), (1, "opus")] {
        assert_eq!(updated["units"][unit]["agent_id"], "claude-code");
        assert_eq!(updated["units"][unit]["model"], model);
    }
    rig.panoptes_cmd()
        .args(["factory", "show", "Web"])
        .assert()
        .success()
        .stdout(contains("on claude-code · sonnet · medium"))
        .stdout(contains("runs on: claude-code · opus\n"));

    json_stdout(
        rig.panoptes_cmd()
            .args(["factory", "start", "Web", "--json"]),
    );
    let pids = wait_for_spawned_count(&rig, 3, Duration::from_secs(15));
    let args_list = wait_for_args_logs(&rig, &pids, Duration::from_secs(15));
    for (title, model, effort) in [
        ("Factory Manager", "--model=sonnet", Some("--effort=medium")),
        ("Same", "--model=sonnet", Some("--effort=medium")),
        ("Own", "--model=opus", None),
    ] {
        let name = format!("--name=Web: {title}");
        let args = args_list.iter().find(|args| args.contains(&name)).unwrap();
        assert!(args.iter().any(|arg| arg == model), "{args:?}");
        let given = args.iter().find(|arg| arg.starts_with("--effort="));
        assert_eq!(given.map(String::as_str), effort);
    }
}

#[test]
fn cli_factory_warns_when_an_agent_cannot_block_subagents() {
    const WARNING: &str = "warning: Antigravity can't block sub-agents";
    let rig = SimRig::new();
    let run = |args: &[&str]| rig.panoptes_cmd().arg("factory").args(args).assert();
    let agy = [
        "--agent",
        "antigravity",
        "--model",
        "gemini-4-neon",
        "--json",
    ];

    let created = run(&[&["create", "Agy"], &agy[..]].concat())
        .success()
        .stderr(contains(WARNING).and(contains("(Factory Manager)")));
    serde_json::from_slice::<serde_json::Value>(&created.get_output().stdout).unwrap();
    let unit = ["add-unit", "Claude", "--role", "r", "--title"];
    run(&["create", "Claude"]).success().stderr("");
    run(&[&unit[..], &["Own"], &ON_CLAUDE].concat())
        .success()
        .stderr("");
    run(&[&unit[..], &["Agy"], &agy[..]].concat())
        .success()
        .stderr(contains(WARNING).and(contains("(Agy)")));
    run(&[&unit[..], &["Free", "--sub-unit"], &agy[..]].concat())
        .success()
        .stderr("");
    run(&[&unit[..], &["Plugin", "--agent", "other", "--model", "m"]].concat())
        .success()
        .stderr(contains("is checked at start (Plugin)"));
    run(&["show", "Claude"]).success().stdout(
        contains("sub-units: disabled\n")
            .and(contains("sub-units: disabled (prompt rule only)"))
            .and(contains("sub-units: disabled (checked at start)")),
    );
    let add = ["add-unit", "Agy", "--title", "Unit", "--role", "r"];
    run(&[&add[..], &ON_CLAUDE].concat()).success();
    // The simulated machine has no `agy`, so the command would wait for its sessions in vain.
    let mut start = rig
        .panoptes_std_cmd()
        .args(["factory", "start", "Agy", "--json"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(start.stderr.take().unwrap()).lines();
    let warned = lines.any(|line| line.unwrap().contains(WARNING));
    start.kill().unwrap();
    start.wait().unwrap();
    assert!(warned);
}

#[test]
fn cli_factory_refuses_bad_choices_and_starts_nothing_with_an_unknown_agent() {
    let rig = SimRig::new();
    let run = |args: &[&str]| rig.panoptes_cmd().arg("factory").args(args).assert();
    run(&["create", "Bad", "--effort", "high"]).failure();
    run(&["create", "Bad", "--model", "a b"])
        .failure()
        .stderr(contains("Invalid model"));

    run(&["create", "Web"]).success();
    run(&[
        "add-unit", "Web", "--title", "A", "--role", "r", "--agent", "nope", "--model", "m",
    ])
    .success();
    run(&["start", "Web"])
        .failure()
        .stderr(contains("provider 'nope' is not available"));
    assert!(!rig.terminal().state_dir().join("spawned.pids").exists());
}

#[test]
fn cli_factory_add_unit_needs_an_agent_and_a_model() {
    let rig = SimRig::new();
    // Its unit "API" comes from an earlier version: it has no agent and no model.
    write_factory_named_unlike_its_blueprint(&rig);
    let file = config_dir(&rig).join("factories.json");
    let before = fs::read(&file).unwrap();
    let add = |args: &[&str]| {
        let unit = ["add-unit", "Panoptes", "--title", "QA", "--role", "Tests"];
        let mut cmd = rig.panoptes_cmd();
        cmd.arg("factory").args(unit).args(args).assert()
    };
    for (args, missing) in [
        (&["--model", "sonnet"][..], "--agent <AGENT>"),
        (&["--agent", "claude-code"], "--model <MODEL>"),
        (&[], "--agent <AGENT>\n  --model <MODEL>"),
    ] {
        let listed = format!("were not provided:\n  {missing}\n\n");
        add(args).code(2).stderr(contains(listed));
    }
    for (agent, model) in [("", "sonnet"), ("claude-code", " ")] {
        add(&["--agent", agent, "--model", model])
            .code(1)
            .stderr(contains("agent"));
    }
    assert_eq!(fs::read(&file).unwrap(), before);

    add(&ON_CLAUDE).success();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let units = saved["blueprints"][0]["units"].as_array().unwrap();
    assert_eq!(units.len(), 2);
    assert_eq!(units[0].get("agent_id"), None);
    assert_eq!(units[1]["model"], "sonnet");
}

#[test]
fn cli_factory_start_launches_manager_and_units_with_expected_claude_flags() {
    let rig = SimRig::new();
    let cwd = rig.project_dir().display().to_string();
    let docs_dir = rig.fixture().home().join("external-docs");
    fs::create_dir_all(&docs_dir).unwrap();
    let spec_file = docs_dir.join("spec.md");
    fs::write(&spec_file, "# Spec\n").unwrap();

    rig.panoptes_cmd()
        .args(["factory", "create", "Web", "--cwd", &cwd])
        .assert()
        .success();
    rig.panoptes_cmd()
        .args([
            "factory",
            "add-unit",
            "Web",
            "--title",
            "Direct Unit",
            "--role",
            "Builds frontend directly",
            "--doc",
            &spec_file.display().to_string(),
        ])
        .args(ON_CLAUDE)
        .assert()
        .success();
    rig.panoptes_cmd()
        .args([
            "factory",
            "add-unit",
            "Web",
            "--title",
            "SubAgent Unit",
            "--role",
            "Researches using sub-units",
            "--sub-unit",
        ])
        .args(ON_CLAUDE)
        .assert()
        .success();

    let started = json_stdout(
        rig.panoptes_cmd()
            .args(["factory", "start", "Web", "--json"]),
    );
    assert_eq!(started["factory"], "Web");
    assert_eq!(started["launched"].as_array().unwrap().len(), 3);

    let pids = wait_for_spawned_count(&rig, 3, Duration::from_secs(15));
    let args_list = wait_for_args_logs(&rig, &pids, Duration::from_secs(15));

    // Without a choice, the agent keeps its own defaults.
    for args in &args_list {
        let is_manager = args.iter().any(|a| a == "--name=Web: Factory Manager");
        let model = args.iter().find(|arg| arg.starts_with("--model"));
        let expected = (!is_manager).then_some("--model=sonnet");
        assert_eq!(model.map(String::as_str), expected, "{args:?}");
        assert!(!args.iter().any(|arg| arg.starts_with("--effort")));
    }

    let mgr_args = args_list
        .iter()
        .find(|args| args.iter().any(|a| a == "--name=Web: Factory Manager"))
        .expect("manager launch args");
    assert!(
        mgr_args
            .iter()
            .any(|a| a == "--disallowed-tools=Agent,Task")
    );
    assert!(
        mgr_args
            .iter()
            .any(|a| a.contains("this factory is not able to perform it"))
    );

    let direct_args = args_list
        .iter()
        .find(|args| args.iter().any(|a| a == "--name=Web: Direct Unit"))
        .expect("direct unit launch args");
    assert!(
        direct_args
            .iter()
            .any(|a| a == "--disallowed-tools=Agent,Task")
    );
    assert!(
        direct_args
            .iter()
            .any(|a| a == &format!("--add-dir={}", docs_dir.display()))
    );

    let sub_args = args_list
        .iter()
        .find(|args| args.iter().any(|a| a == "--name=Web: SubAgent Unit"))
        .expect("sub-unit launch args");
    assert!(
        !sub_args
            .iter()
            .any(|a| a.starts_with("--disallowed-tools="))
    );
}

#[test]
fn cli_factory_ask_delivers_message_to_factory_manager() {
    let mut rig = SimRig::new();
    let mgr = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("facmgr00-0000-4000-8000-000000000001"),
        prompt: Some("Factory manager standing by"),
        peer_name: Some("Factory Manager"),
        ..Default::default()
    });

    let cfg = config_dir(&rig);
    fs::create_dir_all(&cfg).unwrap();
    fs::write(
        cfg.join("groups.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "version": 1,
            "groups": ["Acme"],
            "assignments": [
                { "agent_id": "claude-code", "session_id": mgr.session_id(), "group": "Acme" }
            ],
            "control_planes": [
                { "group": "Acme", "agent_id": "claude-code", "session_id": mgr.session_id() }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        cfg.join("factories.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "version": 1,
            "blueprints": [],
            "instances": [
                {
                    "group": "Acme",
                    "blueprint_name": "Acme",
                    "agent_id": "claude-code",
                    "units": [],
                    "started": true,
                    "unit_sessions": []
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let res = json_stdout(rig.panoptes_cmd().args([
        "factory", "ask", "Acme", "Add", "health", "endpoint", "--json",
    ]));
    assert_eq!(res["ok"], true);
    mgr.stop();
}

#[test]
fn cli_factory_commands_reach_a_manager_that_was_moved_to_another_tab() {
    const MANAGER: &str = "facmgr00-0000-4000-8000-000000000008";
    const UNIT: &str = "facunit0-0000-4000-8000-000000000009";
    let mut rig = SimRig::new();
    let mut spawn = |id| {
        rig.spawn_claude(SimClaudeOpts {
            session_id: Some(id),
            prompt: Some("Standing by"),
            ..Default::default()
        })
    };
    let running = [spawn(MANAGER), spawn(UNIT)];
    write_running_factory(&rig, MANAGER, UNIT, Path::new("/docs/spec.md"));
    // As the dashboard leaves the files when the user moves the Manager.
    let change = |file: &str, change: &dyn Fn(&mut serde_json::Value)| {
        let path = config_dir(&rig).join(file);
        let mut saved = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        change(&mut saved);
        fs::write(path, saved.to_string()).unwrap();
    };
    change("groups.json", &|saved| {
        saved["groups"] = serde_json::json!(["Acme", "Plain"]);
        saved["assignments"][0]["group"] = "Plain".into();
        saved["control_planes"] = serde_json::json!([]);
    });
    change("factories.json", &|saved| {
        saved["instances"][0]["manager_sessions"] =
            serde_json::json!([{ "agent_id": "claude-code", "session_id": MANAGER }]);
    });
    wait_for_status(&rig, MANAGER, "idle");
    wait_for_status(&rig, UNIT, "idle");
    let launches = || fs::read_to_string(rig.terminal().state_dir().join("spawned.pids"));
    let before = launches().unwrap_or_default();

    let started =
        json_stdout(
            rig.panoptes_cmd()
                .args(["factory", "start-missing", "Acme", "--json"]),
        );
    assert_eq!(started["launched"], serde_json::json!([]));
    assert_eq!(launches().unwrap_or_default(), before);
    let asked = ["factory", "ask", "Acme", "Go on", "--json"];
    assert_eq!(json_stdout(rig.panoptes_cmd().args(asked))["ok"], true);
    wait_for_reply(&rig, MANAGER, "echo: Go on");
    let set = ["summary", "set", "Acme", "Building", "--json"];
    let summary = json_stdout(rig.panoptes_cmd().args(set));
    assert_eq!(summary["control_plane"]["session_id"], MANAGER);
    let get = ["summary", "get", "Acme", "--json"];
    let summary = json_stdout(rig.panoptes_cmd().args(get));
    assert_eq!(summary["has_control_plane"], true);
    running.into_iter().for_each(|session| session.stop());
}

/// Waits until `session_id` is listed with `status`.
fn wait_for_status(rig: &SimRig, session_id: &str, status: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let state = json_stdout(rig.panoptes_cmd().args(["list", "--json"]));
        let sessions = state["sessions"].as_array().unwrap();
        if sessions
            .iter()
            .any(|s| s["session_id"] == session_id && s["status"] == status)
        {
            return;
        }
        assert!(Instant::now() < deadline, "{state}");
        thread::sleep(Duration::from_millis(50));
    }
}

/// Waits until the conversation of `session_id` has the `reply`.
fn wait_for_reply(rig: &SimRig, session_id: &str, reply: &str) {
    let projects = rig.fixture().home().join(".claude/projects");
    let project = fs::read_dir(projects).unwrap().next().unwrap().unwrap();
    let transcript = project.path().join(format!("{session_id}.jsonl"));
    let deadline = Instant::now() + Duration::from_secs(15);
    while !fs::read_to_string(&transcript).is_ok_and(|text| text.contains(reply)) {
        assert!(Instant::now() < deadline, "{}", transcript.display());
        thread::sleep(Duration::from_millis(50));
    }
}

/// Saves a started factory "Acme" on `model: opus, effort: high`, whose Manager is `manager` and
/// whose unit "API" is `unit`.
fn write_running_factory(rig: &SimRig, manager: &str, unit: &str, document: &Path) {
    let member = |id: &str| serde_json::json!({ "agent_id": "claude-code", "session_id": id, "group": "Acme" });
    let groups = serde_json::json!({
        "version": 1,
        "groups": ["Acme"],
        "assignments": [member(manager), member(unit)],
        "control_planes": [member(manager)]
    });
    let launched = |id: &str| {
        serde_json::json!({
            "agent_id": "claude-code", "session_id": id, "model": "opus", "effort": "high"
        })
    };
    let factories = serde_json::json!({
        "version": 1,
        "blueprints": [],
        "instances": [{
            "group": "Acme",
            "blueprint_name": "Acme",
            "agent_id": "claude-code",
            "model": "opus",
            "effort": "high",
            "units": [{
                "title": "API",
                "role": "Builds",
                "work_in_sub_unit": false,
                "attached_documents": [document]
            }],
            "started": true,
            "unit_sessions": [
                { "unit_title": "API", "agent_id": "claude-code", "session_id": unit }
            ],
            "launched_models": [launched(manager), launched(unit)]
        }]
    });
    let dir = config_dir(rig);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("groups.json"), groups.to_string()).unwrap();
    fs::write(dir.join("factories.json"), factories.to_string()).unwrap();
}

#[test]
fn cli_restart_and_resume_keep_what_the_factory_set() {
    const MANAGER: &str = "facmgr00-0000-4000-8000-000000000002";
    const UNIT: &str = "facunit0-0000-4000-8000-000000000003";
    const BLOCK: &str = "--disallowed-tools=Agent,Task";
    const OUTSIDE: &str = "outside0-0000-4000-8000-000000000004";
    let mut rig = SimRig::new();
    for session_id in [MANAGER, UNIT, OUTSIDE] {
        rig.spawn_claude(SimClaudeOpts {
            session_id: Some(session_id),
            prompt: Some("Standing by"),
            ..Default::default()
        })
        .stop();
    }
    let docs = rig.fixture().home().join("docs");
    fs::create_dir(&docs).unwrap();
    fs::write(docs.join("spec.md"), "").unwrap();
    write_running_factory(&rig, MANAGER, UNIT, &docs.join("spec.md"));
    let add_dir = format!("--add-dir={}", docs.display());

    // The simulated terminal records a pid before it returns, and the agent once more.
    let mut known: HashSet<u32> = wait_for_spawned_count(&rig, 3, Duration::from_secs(15))
        .into_iter()
        .collect();
    for (command, session_id, extra, expected) in [
        ("resume", MANAGER, &[][..], &["--effort=high", BLOCK][..]),
        ("restart", UNIT, &[], &["--effort=high", BLOCK, &add_dir]),
        (
            "restart",
            UNIT,
            &["--model=sonnet"],
            &["--model=sonnet", BLOCK, &add_dir],
        ),
        // The effort was for the model before.
        ("restart", UNIT, &[], &[BLOCK, &add_dir]),
        ("resume", OUTSIDE, &[], &[]),
    ] {
        let run = rig
            .panoptes_cmd()
            .args([command, session_id])
            .args(extra)
            .assert();
        run.success();
        let mut pids = wait_for_spawned_count(&rig, 1, Duration::from_secs(15));
        pids.retain(|pid| known.insert(*pid));
        let args = wait_for_args_logs(&rig, &pids, Duration::from_secs(15));
        assert_eq!(args.len(), 1);
        let mut wanted = vec![format!("--resume={session_id}")];
        wanted.extend(expected.iter().map(|arg| arg.to_string()));
        assert_eq!(args[0], wanted, "{command} {extra:?}");
        wait_for_status(&rig, session_id, "idle");
    }
}

#[test]
fn cli_factory_start_binds_its_sessions_so_start_missing_launches_nothing() {
    let rig = SimRig::new();
    let cwd = rig.project_dir().display().to_string();
    let factory = |args: &[&str]| rig.panoptes_cmd().arg("factory").args(args).assert();
    let model = ["--model", "opus", "--effort", "high"];
    factory(&[&["create", "Acme", "--cwd", &cwd][..], &model].concat()).success();
    let unit = ["add-unit", "Acme", "--title", "API", "--role", "Builds"];
    factory(&[&unit[..], &["--agent", "claude-code"], &model].concat()).success();

    let first = json_stdout(
        rig.panoptes_cmd()
            .args(["factory", "start", "Acme", "--json"]),
    );
    let id = |index: usize| first["launched"][index]["result"]["session_id"].clone();
    assert!(id(0).is_string() && id(1).is_string(), "{first}");
    assert_ne!(id(0), id(1));
    let saved = |file: &str| -> serde_json::Value {
        serde_json::from_slice(&fs::read(config_dir(&rig).join(file)).unwrap()).unwrap()
    };
    assert_eq!(
        saved("groups.json")["control_planes"][0]["session_id"],
        id(0)
    );
    let managers = &saved("factories.json")["instances"][0]["manager_sessions"];
    assert_eq!(managers[0]["session_id"], id(0));
    let unit = &saved("factories.json")["instances"][0]["unit_sessions"][0];
    assert_eq!(unit["session_id"], id(1));
    assert_eq!(unit["unit_title"], "API");
    let models = &saved("factories.json")["instances"][0]["launched_models"];
    for index in [0, 1] {
        assert!(
            models.as_array().unwrap().iter().any(|known| {
                known["session_id"] == id(index)
                    && known["model"] == "opus"
                    && known["effort"] == "high"
            }),
            "{models}"
        );
    }

    let second =
        json_stdout(
            rig.panoptes_cmd()
                .args(["factory", "start-missing", "acme", "--json"]),
        );
    assert_eq!(
        second,
        serde_json::json!({ "factory": "Acme", "blueprint": "Acme", "launched": [] })
    );
}

#[test]
fn cli_of_two_starts_at_once_only_one_gets_the_name() {
    let rig = SimRig::new();
    let cwd = rig.project_dir().display().to_string();
    let run = |args: &[&str]| rig.panoptes_cmd().arg("factory").args(args).assert();
    run(&["create", "Web", "--cwd", &cwd]).success();
    let unit = ["add-unit", "Web", "--title", "API", "--role", "r"];
    run(&[&unit[..], &ON_CLAUDE].concat()).success();
    let start = || {
        rig.panoptes_std_cmd()
            .args(["factory", "start", "Web", "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let starts = [start(), start()].map(|start| start.wait_with_output().unwrap());
    let (done, refused): (Vec<_>, Vec<_>) = starts.iter().partition(|out| out.status.success());
    assert_eq!((done.len(), refused.len()), (1, 1), "{starts:?}");
    let error = String::from_utf8_lossy(&refused[0].stderr);
    assert!(error.contains("--name <factory>"), "{error}");
    let receipt: serde_json::Value = serde_json::from_slice(&done[0].stdout).unwrap();
    assert_eq!(receipt["launched"].as_array().unwrap().len(), 2);
    let pids = fs::read_to_string(rig.terminal().state_dir().join("spawned.pids")).unwrap();
    assert_eq!(pids.lines().collect::<HashSet<_>>().len(), 2);
}

#[test]
fn cli_two_factories_from_one_blueprint_have_their_own_sessions() {
    let rig = SimRig::new();
    let cwd = rig.project_dir().display().to_string();
    let factory = |args: &[&str]| rig.panoptes_cmd().arg("factory").args(args).assert();
    let json = |args: &[&str]| json_stdout(rig.panoptes_cmd().arg("factory").args(args));
    // An earlier tab "Acme" has left its summary.
    write_running_factory(&rig, "mgr", "unit", Path::new("/docs/spec.md"));
    let set = ["summary", "set", "Acme", "Old work"];
    rig.panoptes_cmd().args(set).assert().success();
    for file in ["groups.json", "factories.json"] {
        fs::remove_file(config_dir(&rig).join(file)).unwrap();
    }
    let summaries = || {
        let dir = config_dir(&rig).join("summaries");
        fs::read_dir(dir).unwrap().count()
    };
    assert_eq!(summaries(), 1);
    factory(&["create", "Acme", "--cwd", &cwd]).success();
    let unit = ["add-unit", "Acme", "--title", "API", "--role", "Builds"];
    factory(&[&unit[..], &ON_CLAUDE].concat()).success();
    factory(&["start-missing", "Acme"])
        .failure()
        .stderr(contains("is a blueprint without a factory"));

    let first = json(&["start", "Acme", "--json"]);
    assert_eq!(summaries(), 0);
    // Neither a blueprint that has a factory nor a name that is taken launches anything.
    factory(&["start", "acme"])
        .failure()
        .stderr(contains("has a factory already (Acme)"))
        .stderr(contains("--name <factory>"))
        .stderr(contains("start-missing"));
    factory(&["start", "Acme", "--name", "ACME"])
        .failure()
        .stderr(contains("already exists"))
        .stderr(contains("--name <factory>"));
    let other = rig.fixture().home().join("other");
    fs::create_dir(&other).unwrap();
    let other = other.display().to_string();
    let second = json(&[
        "start", "Acme", "--name", "Acme 2", "--cwd", &other, "--json",
    ]);

    assert_eq!(second["factory"], "Acme 2");
    assert_eq!(second["blueprint"], "Acme");
    let id = |receipt: &serde_json::Value, index: usize| {
        let id = &receipt["launched"][index]["result"]["session_id"];
        id.as_str().unwrap().to_string()
    };
    let ids: HashSet<_> = [id(&first, 0), id(&first, 1), id(&second, 0), id(&second, 1)].into();
    assert_eq!(ids.len(), 4);

    // Both the simulated terminal and the agent in it record the pid.
    let mut pids = wait_for_spawned_count(&rig, 4, Duration::from_secs(15));
    pids.sort_unstable();
    pids.dedup();
    assert_eq!(pids.len(), 4);
    let args = wait_for_args_logs(&rig, &pids, Duration::from_secs(15));
    for name in [
        "Acme: Factory Manager",
        "Acme: API",
        "Acme 2: Factory Manager",
        "Acme 2: API",
    ] {
        let named = format!("--name={name}");
        let launches = args.iter().filter(|args| args.contains(&named)).count();
        assert_eq!(launches, 1, "{name}");
    }

    let saved = |file: &str| -> serde_json::Value {
        serde_json::from_slice(&fs::read(config_dir(&rig).join(file)).unwrap()).unwrap()
    };
    let groups = saved("groups.json");
    assert_eq!(groups["groups"], serde_json::json!(["Acme", "Acme 2"]));
    let managers = groups["control_planes"].as_array().unwrap();
    for (factory, receipt) in [("Acme", &first), ("Acme 2", &second)] {
        let manager = managers.iter().find(|m| m["group"] == factory).unwrap();
        assert_eq!(manager["session_id"], id(receipt, 0));
    }

    assert_eq!(
        json(&["list", "--json"])[0]["factories"],
        serde_json::json!(["Acme", "Acme 2"])
    );
    let shown = json(&["show", "Acme", "--json"]);
    assert_eq!(shown["factories"][1]["group"], "Acme 2");
    assert_eq!(shown["factories"][1]["cwd"], other);
    assert!(shown.get("instance").is_none());
    factory(&["list"])
        .success()
        .stdout("❖ Acme (1 unit)\n    Acme [running]\n    Acme 2 [running]\n");
    factory(&["show", "Acme"])
        .success()
        .stdout(contains("Factories: Acme, Acme 2"));
}

/// Runs the factory "Panoptes 2" from the blueprint "Panoptes", without any session.
fn write_factory_named_unlike_its_blueprint(rig: &SimRig) {
    let unit = |role: &str| serde_json::json!({ "title": "API", "role": role });
    let dir = config_dir(rig);
    fs::create_dir_all(&dir).unwrap();
    let groups = serde_json::json!({ "version": 1, "groups": ["Panoptes 2"], "assignments": [] });
    fs::write(dir.join("groups.json"), groups.to_string()).unwrap();
    let factories = serde_json::json!({
        "version": 1,
        "blueprints": [{
            "name": "Panoptes", "agent_id": "claude-code", "units": [unit("Old role")]
        }],
        "instances": [{
            "group": "Panoptes 2",
            "blueprint_name": "Panoptes",
            "cwd": rig.project_dir(),
            "agent_id": "claude-code",
            "model": "opus",
            "effort": "high",
            "units": [unit("Old role")],
            "started": true
        }]
    });
    fs::write(dir.join("factories.json"), factories.to_string()).unwrap();
}

#[test]
fn cli_start_missing_uses_the_definition_the_factory_started_with() {
    let rig = SimRig::new();
    write_factory_named_unlike_its_blueprint(&rig);
    let factory = |args: &[&str]| rig.panoptes_cmd().arg("factory").args(args).assert();
    let kept = "Its factories keep the version they started with: Panoptes 2";
    let unit = ["add-unit", "Panoptes", "--title", "QA", "--role", "Tests"];
    factory(&[&unit[..], &ON_CLAUDE].concat())
        .success()
        .stderr(contains(kept));
    factory(&["remove-unit", "Panoptes", "API"])
        .success()
        .stderr(contains(kept));
    factory(&["start-missing", "Panoptes 2"])
        .success()
        .stdout(contains(
            "Started factory 'Panoptes 2' from blueprint 'Panoptes' (2 session(s))",
        ))
        .stdout(contains("API"));
    let pids = wait_for_spawned_count(&rig, 2, Duration::from_secs(15));
    let args = wait_for_args_logs(&rig, &pids, Duration::from_secs(15));
    assert!(args.iter().flatten().any(|arg| arg.contains("Old role")));
    // Its unit has no agent of its own, so it runs on what the factory runs on.
    let api = args
        .iter()
        .find(|args| args.contains(&"--name=Panoptes 2: API".into()));
    for given in ["--model=opus", "--effort=high"] {
        assert!(api.unwrap().iter().any(|arg| arg == given), "{args:?}");
    }
    assert!(!args.iter().flatten().any(|arg| arg.contains("QA")));
}

#[test]
fn cli_start_refuses_a_blueprint_whose_units_have_no_model() {
    let rig = SimRig::new();
    write_factory_named_unlike_its_blueprint(&rig);
    let files = ["groups.json", "factories.json"].map(|file| config_dir(&rig).join(file));
    let before = files.each_ref().map(|file| fs::read(file).unwrap());
    rig.panoptes_cmd()
        .args(["factory", "start", "Panoptes", "--name", "Next"])
        .assert()
        .code(1)
        .stderr(contains(
            "Units without a model: API. Every unit of 'Panoptes' needs",
        ))
        .stderr(contains("remove-unit"));
    assert_eq!(files.each_ref().map(|file| fs::read(file).unwrap()), before);
    assert!(!rig.terminal().state_dir().join("spawned.pids").exists());

    rig.panoptes_cmd()
        .args(["factory", "show", "Panoptes"])
        .assert()
        .success()
        .stdout(contains("runs on: (choose an agent and a model)\n"))
        .stdout(contains("      sub-units: disabled\n"));
}

#[test]
fn cli_factory_commands_tell_a_blueprint_from_its_factories() {
    let rig = SimRig::new();
    write_factory_named_unlike_its_blueprint(&rig);
    let factory = |args: &[&str]| rig.panoptes_cmd().arg("factory").args(args).assert();
    let listed = "'Panoptes' is a blueprint, not a factory; its factories: Panoptes 2";
    factory(&["ask", "panoptes", "Hi"])
        .failure()
        .stderr(contains(listed));
    factory(&["start-missing", "Panoptes"])
        .failure()
        .stderr(contains(listed));
    factory(&["ask", "Nobody", "Hi"])
        .failure()
        .stderr(contains("Factory 'Nobody' does not exist"));
    factory(&["start", "Nobody"])
        .failure()
        .stderr(contains("Factory blueprint 'Nobody' does not exist"));
    factory(&["delete", "Panoptes"]).success();
    factory(&["start", "Panoptes 2"])
        .failure()
        .stderr(contains("start-missing"));
    factory(&["list"])
        .success()
        .stdout(contains("Panoptes 2 [running, blueprint deleted]"));
    assert!(!rig.terminal().state_dir().join("spawned.pids").exists());
}

#[test]
fn cli_factory_help_names_a_model_list_command_that_works() {
    let rig = SimRig::new();
    for action in ["create", "add-unit"] {
        rig.panoptes_cmd()
            .args(["factory", action, "--help"])
            .assert()
            .success()
            .stdout(contains("`panoptes model --list <AGENT_ID>`"));
    }
}

#[test]
fn cli_resume_keeps_the_block_of_sessions_that_a_later_start_replaced() {
    let rig = SimRig::new();
    let cwd = rig.project_dir().display().to_string();
    let factory = |args: &[&str]| rig.panoptes_cmd().arg("factory").args(args).assert();
    factory(&["create", "Acme", "--cwd", &cwd]).success();
    let unit = ["add-unit", "Acme", "--title", "API", "--role", "Builds"];
    factory(&[&unit[..], &ON_CLAUDE].concat()).success();
    let start = |command: &str| -> Vec<String> {
        let started = json_stdout(
            rig.panoptes_cmd()
                .args(["factory", command, "Acme", "--json"]),
        );
        let launched = started["launched"].as_array().unwrap();
        let id = |launch: &serde_json::Value| {
            launch["result"]["session_id"].as_str().map(str::to_string)
        };
        launched.iter().map(|launch| id(launch).unwrap()).collect()
    };
    let replaced = start("start");
    assert_eq!(replaced.len(), 2);
    for session_id in &replaced {
        wait_for_status(&rig, session_id, "idle");
        // Without a message of its own, a Unit's session is not listed once it is closed.
        rig.panoptes_cmd()
            .args(["send", session_id, "hello"])
            .assert()
            .success();
        wait_for_reply(&rig, session_id, "echo: hello");
    }
    for pid in wait_for_spawned_count(&rig, 2, Duration::from_secs(15)) {
        fs::write(rig.terminal().state_dir().join(format!("stop_{pid}")), "").unwrap();
    }
    for session_id in &replaced {
        wait_for_status(&rig, session_id, "close");
    }
    assert_eq!(start("start-missing").len(), 2);

    let mut known: HashSet<u32> = wait_for_spawned_count(&rig, 4, Duration::from_secs(15))
        .into_iter()
        .collect();
    for session_id in &replaced {
        rig.panoptes_cmd()
            .args(["resume", session_id])
            .assert()
            .success();
        let mut pids = wait_for_spawned_count(&rig, 1, Duration::from_secs(15));
        pids.retain(|pid| known.insert(*pid));
        let args = wait_for_args_logs(&rig, &pids, Duration::from_secs(15));
        let wanted = [
            format!("--resume={session_id}"),
            "--disallowed-tools=Agent,Task".into(),
        ];
        assert_eq!(args, [wanted]);
    }
}

#[test]
fn cli_blueprint_commands_leave_a_running_factory_as_it_is() {
    let rig = SimRig::new();
    write_running_factory(&rig, "mgr", "unit", Path::new("/docs/spec.md"));
    let instances = || -> serde_json::Value {
        let text = fs::read(config_dir(&rig).join("factories.json")).unwrap();
        serde_json::from_slice::<serde_json::Value>(&text).unwrap()["instances"].clone()
    };
    let before = instances();
    let unit = ["add-unit", "Acme", "--title", "QA", "--role", "Tests"];
    for args in [
        &["create", "Acme"][..],
        &[&unit[..], &ON_CLAUDE].concat(),
        &["remove-unit", "Acme", "QA"],
        &["delete", "Acme"],
    ] {
        rig.panoptes_cmd()
            .arg("factory")
            .args(args)
            .assert()
            .success();
        assert_eq!(instances(), before, "{args:?}");
    }
}

#[test]
fn cli_factory_whoami_tells_a_session_its_unit_and_its_manager() {
    const MANAGER: &str = "facmgr00-0000-4000-8000-000000000005";
    const UNIT: &str = "facunit0-0000-4000-8000-000000000006";
    const OTHER: &str = "othermgr-0000-4000-8000-000000000007";
    let mut rig = SimRig::new();
    // Nobody is bound yet, and another factory's Manager runs in the same folder.
    write_running_factory(&rig, "none", "none", Path::new("/docs/spec.md"));
    let mut spawn = |id, name| {
        rig.spawn_claude(SimClaudeOpts {
            session_id: Some(id),
            prompt: Some("Standing by"),
            peer_name: Some(name),
            ..Default::default()
        })
    };
    let running = [
        spawn(OTHER, "Acme 2: Factory Manager"),
        spawn(UNIT, "Acme: API"),
        spawn(MANAGER, "Acme: Factory Manager"),
    ];
    let whoami = |var: &str, id: &str, factory: &str| {
        let mut cmd = rig.panoptes_cmd();
        cmd.env(var, id)
            .args(["factory", "whoami", factory, "--json"]);
        cmd
    };
    for var in ["CLAUDE_CODE_SESSION_ID", "PANOPTES_SESSION_ID"] {
        let out = json_stdout(&mut whoami(var, UNIT, "acme"));
        assert_eq!(out["factory"], "Acme");
        assert_eq!(out["session"]["session_id"], UNIT);
        assert_eq!(
            (&out["role"], &out["unit"]),
            (&"unit".into(), &"API".into())
        );
        assert_eq!(out["manager"]["session_id"], MANAGER);
        assert_eq!(out["units"][0]["session"]["session_id"], UNIT);
    }
    for (var, id, factory, error) in [
        (
            "CLAUDE_CODE_SESSION_ID",
            "gone",
            "Acme",
            "cannot tell which session",
        ),
        ("PANOPTES_SESSION_ID", "gone", "Acme", "gone"),
        (
            "PANOPTES_SESSION_ID",
            UNIT,
            "Acme 3",
            "Factory 'Acme 3' does not exist",
        ),
    ] {
        let run = whoami(var, id, factory).assert().code(1).stdout("");
        run.stderr(contains(error));
    }
    running.into_iter().for_each(|session| session.stop());
}

#[test]
fn cli_factory_export_delete_and_import_preserves_blueprint() {
    let rig = SimRig::new();
    let cwd = rig.project_dir().display().to_string();
    let export_dir = rig.fixture().home().join("exports");
    fs::create_dir(&export_dir).unwrap();
    let export_arg = export_dir.display().to_string();

    json_stdout(rig.panoptes_cmd().args([
        "factory", "create", "Acme", "--cwd", &cwd, "--model", "opus", "--effort", "high", "--json",
    ]));
    json_stdout(
        rig.panoptes_cmd()
            .args([
                "factory",
                "add-unit",
                "Acme",
                "--title",
                "Implementor",
                "--role",
                "Implement features.\n\tKeep tests green.",
                "--doc",
                "/docs/spec.md",
                "--sub-unit",
                "--effort",
                "medium",
                "--json",
            ])
            .args(ON_CLAUDE),
    );
    json_stdout(
        rig.panoptes_cmd()
            .args([
                "factory",
                "add-unit",
                "Acme",
                "--title",
                "Reviewer",
                "--role",
                "Review diffs.",
                "--json",
            ])
            .args(ON_CLAUDE),
    );

    let before = json_stdout(
        rig.panoptes_cmd()
            .args(["factory", "show", "Acme", "--json"]),
    );

    // Export succeeds and reports the written path.
    let exported =
        json_stdout(
            rig.panoptes_cmd()
                .args(["factory", "export", "Acme", &export_arg, "--json"]),
        );
    let file_path = exported["path"].as_str().unwrap().to_string();
    assert_eq!(exported["blueprint"], "Acme");
    assert!(std::path::Path::new(&file_path).is_file());

    // Second export without --force fails with the --force hint; with --force succeeds.
    rig.panoptes_cmd()
        .args(["factory", "export", "Acme", &export_arg])
        .assert()
        .code(1)
        .stderr(contains("already exists"))
        .stderr(contains("pass --force to overwrite"));
    rig.panoptes_cmd()
        .args(["factory", "export", "Acme", &export_arg, "--force"])
        .assert()
        .success()
        .stdout(contains(&file_path));

    // Importing while the name is taken fails; --name succeeds.
    rig.panoptes_cmd()
        .args(["factory", "import", &file_path])
        .assert()
        .code(1)
        .stderr(contains("already exists"));
    let renamed = json_stdout(rig.panoptes_cmd().args([
        "factory",
        "import",
        &file_path,
        "--name",
        "Acme Copy",
        "--json",
    ]));
    assert_eq!(renamed["name"], "Acme Copy");

    // Delete original, confirm show fails, import it back, and verify identical blueprint.
    rig.panoptes_cmd()
        .args(["factory", "delete", "Acme"])
        .assert()
        .success();
    rig.panoptes_cmd()
        .args(["factory", "show", "Acme"])
        .assert()
        .code(1);

    rig.panoptes_cmd()
        .args(["factory", "import", &file_path])
        .assert()
        .success()
        .stdout(contains("Imported factory blueprint 'Acme'"));
    let after = json_stdout(
        rig.panoptes_cmd()
            .args(["factory", "show", "Acme", "--json"]),
    );
    assert_eq!(after["blueprint"], before["blueprint"]);
}
