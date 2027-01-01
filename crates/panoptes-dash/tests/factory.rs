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

    let updated = json_stdout(rig.panoptes_cmd().args([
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
    ]));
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
    json_stdout(rig.panoptes_cmd().args(add).args(["Same", "--json"]));
    let updated = json_stdout(
        rig.panoptes_cmd()
            .args(add)
            .args(["Own", "--model", "opus", "--json"]),
    );
    assert_eq!(updated["units"][0].get("agent_id"), None);
    assert_eq!(updated["units"][1]["agent_id"], "claude-code");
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
    let agy = ["--agent", "antigravity", "--json"];

    let created = run(&[&["create", "Agy"], &agy[..]].concat())
        .success()
        .stderr(contains(WARNING).and(contains("(Factory Manager)")));
    serde_json::from_slice::<serde_json::Value>(&created.get_output().stdout).unwrap();
    let unit = ["add-unit", "Claude", "--role", "r", "--title"];
    run(&["create", "Claude"]).success().stderr("");
    run(&[&unit[..], &["Own"]].concat()).success().stderr("");
    run(&[&unit[..], &["Agy"], &agy[..]].concat())
        .success()
        .stderr(contains(WARNING).and(contains("(Agy)")));
    run(&[&unit[..], &["Free", "--sub-unit"], &agy[..]].concat())
        .success()
        .stderr("");
    run(&[&unit[..], &["Plugin", "--agent", "other"]].concat())
        .success()
        .stderr(contains("is checked at start (Plugin)"));
    run(&["show", "Claude"]).success().stdout(
        contains("sub-units: disabled\n")
            .and(contains("sub-units: disabled (prompt rule only)"))
            .and(contains("sub-units: disabled (checked at start)")),
    );
    run(&["add-unit", "Agy", "--title", "Unit", "--role", "r"]).success();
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
        "add-unit", "Web", "--title", "A", "--role", "r", "--agent", "nope",
    ])
    .success();
    run(&["start", "Web"])
        .failure()
        .stderr(contains("provider 'nope' is not available"));
    assert!(!rig.terminal().state_dir().join("spawned.pids").exists());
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
    assert!(
        !args_list
            .iter()
            .flatten()
            .any(|arg| arg.starts_with("--model") || arg.starts_with("--effort"))
    );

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
fn cli_factory_start_binds_its_sessions_so_a_second_start_launches_nothing() {
    let rig = SimRig::new();
    let cwd = rig.project_dir().display().to_string();
    let factory = |args: &[&str]| rig.panoptes_cmd().arg("factory").args(args).assert();
    let model = ["--model", "opus", "--effort", "high"];
    factory(&[&["create", "Acme", "--cwd", &cwd][..], &model].concat()).success();
    factory(&["add-unit", "Acme", "--title", "API", "--role", "Builds"]).success();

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

    let second = json_stdout(
        rig.panoptes_cmd()
            .args(["factory", "start", "Acme", "--json"]),
    );
    assert_eq!(second["launched"], serde_json::json!([]));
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
    factory(&["add-unit", "Acme", "--title", "API", "--role", "Builds"]).success();
    let start = || -> Vec<String> {
        let started = json_stdout(
            rig.panoptes_cmd()
                .args(["factory", "start", "Acme", "--json"]),
        );
        let launched = started["launched"].as_array().unwrap();
        let id = |launch: &serde_json::Value| {
            launch["result"]["session_id"].as_str().map(str::to_string)
        };
        launched.iter().map(|launch| id(launch).unwrap()).collect()
    };
    let replaced = start();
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
    assert_eq!(start().len(), 2);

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
    for args in [
        &["create", "Acme"][..],
        &["add-unit", "Acme", "--title", "QA", "--role", "Tests"],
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
