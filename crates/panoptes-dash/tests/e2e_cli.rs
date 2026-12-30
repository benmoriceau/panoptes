//! End-to-end CLI tests against zero-token simulated agents (both the built-in Claude Code
//! provider backed by a live simulated `claude` process + interactive fake `tmux`, and a
//! stateful stdio JSON-RPC plugin).

#![cfg(unix)]

mod common;

use common::sim_claude::{SimClaudeOpts, SimRig};
use common::sim_plugin::{self, SIM_PLUGIN_AGENT, SIM_PLUGIN_CLOSED, SIM_PLUGIN_LIVE};
use rstest::rstest;
use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use serde_json::Value;
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

fn list_sessions(rig: &SimRig, extra_args: &[&str]) -> Value {
    let mut cmd = rig.panoptes_cmd();
    cmd.args(extra_args).args(["list", "--json"]);
    common::json_stdout(&mut cmd)
}

fn find_session<'a>(state: &'a Value, session_id: &str) -> Option<&'a Value> {
    state["sessions"]
        .as_array()?
        .iter()
        .find(|s| s["session_id"].as_str() == Some(session_id))
}

fn poll_until<T>(description: &str, timeout: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(val) = check() {
            return val;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout:?} waiting for {description}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn cli_simulated_claude_lifecycle_list_show_send_waiting_refusal_and_resume() {
    let mut rig = SimRig::new();
    let agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e11111-0000-4000-8000-000000000001"),
        prompt: Some("Initial CLI e2e task"),
        peer_name: Some("sim-cli"),
        ..Default::default()
    });
    let sid = agent.session_id().to_string();
    let prefix = &sid[..8];

    // 1. `list --json` reports the live idle session with realistic tokens and USD cost.
    let initial = poll_until(
        "simulated claude idle with usage",
        Duration::from_secs(5),
        || {
            let state = list_sessions(&rig, &[]);
            let s = find_session(&state, &sid)?;
            (s["status"] == "idle" && s["usage"]["total_tokens"].as_u64().unwrap_or(0) > 0)
                .then(|| s.clone())
        },
    );
    let initial_tokens = initial["usage"]["total_tokens"].as_u64().unwrap();
    let initial_cost = initial["usage"]["cost_usd"].as_f64().unwrap();
    assert!(initial_tokens > 0, "expected positive tokens: {initial}");
    assert!(initial_cost > 0.0, "expected positive cost: {initial}");
    assert_eq!(initial["agent_id"], "claude-code");

    // 2. `show --json` returns the initial user + assistant turn.
    let conv = common::json_stdout(rig.panoptes_cmd().args(["show", prefix, "--json"]));
    let msgs = conv["messages"].as_array().unwrap();
    assert!(
        msgs.iter()
            .any(|m| m["role"] == "assistant" && m["content"] == "echo: Initial CLI e2e task"),
        "expected initial echo reply in {conv}"
    );

    // 3. `send --json` delivers via fake `tmux send-keys` to the simulated agent's inbox.
    let send_res = common::json_stdout(
        rig.panoptes_cmd()
            .args(["send", prefix, "ping", "from", "cli", "--json"]),
    );
    assert_eq!(send_res["ok"], true, "{send_res}");

    // Simulated agent processes the inbox and writes the echo reply + additional usage.
    poll_until("echo reply in transcript", Duration::from_secs(5), || {
        let conv = common::json_stdout(rig.panoptes_cmd().args(["show", prefix, "--json"]));
        conv["messages"]
            .as_array()?
            .iter()
            .any(|m| m["role"] == "assistant" && m["content"] == "echo: ping from cli")
            .then_some(())
    });

    let after_send = list_sessions(&rig, &[]);
    let updated = find_session(&after_send, &sid).unwrap();
    assert!(
        updated["usage"]["total_tokens"].as_u64().unwrap() > initial_tokens,
        "token count should grow after a turn: {updated}"
    );
    assert!(
        updated["usage"]["cost_usd"].as_f64().unwrap() > initial_cost,
        "cost should grow after a turn: {updated}"
    );

    // 4. Sending magic prompt `WAIT_CONFIRM` moves the agent to `waiting for input`, and
    //    a follow-up `send` must be refused while waiting.
    let wait_res =
        common::json_stdout(
            rig.panoptes_cmd()
                .args(["send", prefix, "WAIT_CONFIRM", "--json"]),
        );
    assert_eq!(wait_res["ok"], true);

    poll_until("waiting for input status", Duration::from_secs(5), || {
        let state = list_sessions(&rig, &[]);
        let s = find_session(&state, &sid)?;
        (s["status"] == "waiting for input").then_some(())
    });

    rig.panoptes_cmd()
        .args(["send", prefix, "should be refused"])
        .assert()
        .code(1);

    // 5. Stop the simulated agent -> `list` shows `close` -> `resume` relaunches it via
    //    fake `tmux new-window` (`claude --resume=<id>`) -> session becomes `idle` again.
    agent.stop();
    poll_until("closed status after stop", Duration::from_secs(5), || {
        let state = list_sessions(&rig, &[]);
        let s = find_session(&state, &sid)?;
        (s["status"] == "close").then_some(())
    });

    let resume_res = common::json_stdout(rig.panoptes_cmd().args(["resume", prefix, "--json"]));
    assert_eq!(resume_res["ok"], true, "{resume_res}");

    poll_until(
        "resumed session back to idle",
        Duration::from_secs(5),
        || {
            let state = list_sessions(&rig, &[]);
            let s = find_session(&state, &sid)?;
            (s["status"] == "idle" && s["pid"].is_u64()).then_some(())
        },
    );
}

/// `send` refuses what the session would run. `model` types such a command itself, so that rule
/// must not stop it.
#[test]
fn a_command_is_refused_by_send_and_typed_by_model() {
    let mut rig = SimRig::new();
    let agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e13333-0000-4000-8000-000000000003"),
        prompt: Some("Command task"),
        ..Default::default()
    });
    let sid = agent.session_id().to_string();
    let replies = || {
        let conv = common::json_stdout(rig.panoptes_cmd().args(["show", &sid, "--json"]));
        let messages = conv["messages"].as_array().cloned().unwrap_or_default();
        messages
            .iter()
            .filter(|m| m["role"] == "assistant")
            .map(|m| m["content"].as_str().unwrap_or_default().to_string())
            .collect::<Vec<_>>()
    };
    poll_until("first reply", Duration::from_secs(5), || {
        (replies() == ["echo: Command task"]).then_some(())
    });

    rig.panoptes_cmd()
        .args(["send", &sid, "!touch owned"])
        .assert()
        .code(1);
    rig.panoptes_cmd()
        .args(["model", &sid, "--set", "opus"])
        .assert()
        .success();

    let expected = ["echo: Command task", "echo: /model opus"];
    poll_until("reply to the typed command", Duration::from_secs(5), || {
        (replies() == expected).then_some(())
    });
}

#[test]
fn cli_simulated_claude_start_spawns_live_session() {
    let rig = SimRig::new();
    let start_res = common::json_stdout(rig.panoptes_cmd().args([
        "start",
        "claude-code",
        "--cwd",
        rig.project_dir().to_str().unwrap(),
        "--prompt",
        "Started from CLI e2e",
        "--json",
    ]));
    assert_eq!(start_res["ok"], true, "{start_res}");
    assert!(
        start_res["launch"]
            .as_str()
            .is_some_and(|l| l.contains("tmux")),
        "expected tmux launch receipt: {start_res}"
    );

    let spawned = poll_until(
        "started claude session to appear",
        Duration::from_secs(5),
        || {
            let state = list_sessions(&rig, &[]);
            state["sessions"]
                .as_array()?
                .iter()
                .find(|s| {
                    s["agent_id"] == "claude-code"
                        && s["status"] == "idle"
                        && s["title"]
                            .as_str()
                            .is_some_and(|t| t.contains("Started from CLI e2e"))
                })
                .cloned()
        },
    );
    assert!(spawned["usage"]["total_tokens"].as_u64().unwrap_or(0) > 0);
    assert!(spawned["usage"]["cost_usd"].as_f64().unwrap_or(0.0) > 0.0);
}

#[test]
fn cli_stateful_plugin_lifecycle_list_show_send_start_and_resume() {
    let rig = SimRig::new();
    let plugin = sim_plugin::install(
        &rig.fixture().home().join("sim-plugin/agent.sh"),
        &rig.fixture().home().join("sim-plugin/state"),
    );
    let plugin_str = plugin.to_str().unwrap();

    // 1. `list --json` sees both seeded sessions with usage and cost.
    let state = list_sessions(&rig, &["--plugin", plugin_str]);
    let live = find_session(&state, SIM_PLUGIN_LIVE).expect("live plugin session");
    assert_eq!(live["status"], "idle");
    assert_eq!(live["usage"]["total_tokens"], 24000);
    assert!((live["usage"]["cost_usd"].as_f64().unwrap() - 0.42).abs() < 1e-6);

    let closed = find_session(&state, SIM_PLUGIN_CLOSED).expect("closed plugin session");
    assert_eq!(closed["status"], "close");

    // 2. `show --json` returns initial conversation.
    let conv = common::json_stdout(rig.panoptes_cmd().args([
        "--plugin",
        plugin_str,
        "show",
        SIM_PLUGIN_LIVE,
        "--json",
    ]));
    assert_eq!(conv["messages"].as_array().unwrap().len(), 2);

    // 3. `send --json` mutates conversation and usage on disk.
    let send_res = common::json_stdout(rig.panoptes_cmd().args([
        "--plugin",
        plugin_str,
        "send",
        SIM_PLUGIN_LIVE,
        "hello",
        "plugin",
        "--json",
    ]));
    assert_eq!(send_res["ok"], true, "{send_res}");

    let conv_after = common::json_stdout(rig.panoptes_cmd().args([
        "--plugin",
        plugin_str,
        "show",
        SIM_PLUGIN_LIVE,
        "--json",
    ]));
    assert!(
        conv_after["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "assistant" && m["content"] == "echo: hello plugin"),
        "expected echo reply in {conv_after}"
    );

    let state_after_send = list_sessions(&rig, &["--plugin", plugin_str]);
    let live_after = find_session(&state_after_send, SIM_PLUGIN_LIVE).unwrap();
    assert_eq!(live_after["usage"]["total_tokens"], 29000);

    // 4. `start --json` creates a new session persisted in plugin state.
    let start_res = common::json_stdout(rig.panoptes_cmd().args([
        "--plugin",
        plugin_str,
        "start",
        SIM_PLUGIN_AGENT,
        "--cwd",
        rig.project_dir().to_str().unwrap(),
        "--prompt",
        "Plugin started task",
        "--json",
    ]));
    assert_eq!(start_res["ok"], true, "{start_res}");
    let new_id = start_res["session_id"]
        .as_str()
        .expect("plugin returns new session_id");

    let state_after_start = list_sessions(&rig, &["--plugin", plugin_str]);
    let created = find_session(&state_after_start, new_id).expect("new plugin session listed");
    assert_eq!(created["status"], "idle");
    assert_eq!(created["title"], "Plugin started task");

    // 5. `resume --json` reopens the closed plugin session.
    let resume_res = common::json_stdout(rig.panoptes_cmd().args([
        "--plugin",
        plugin_str,
        "resume",
        SIM_PLUGIN_CLOSED,
        "--json",
    ]));
    assert_eq!(resume_res["ok"], true, "{resume_res}");

    let state_after_resume = list_sessions(&rig, &["--plugin", plugin_str]);
    let reopened = find_session(&state_after_resume, SIM_PLUGIN_CLOSED).unwrap();
    assert_eq!(reopened["status"], "idle");
}

#[test]
fn cli_simulated_claude_subagent_tokens_and_cost_are_folded_into_parent() {
    let mut rig = SimRig::new();
    let agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e11112-0000-4000-8000-000000000002"),
        prompt: Some("Parent task with subagent"),
        ..Default::default()
    });
    let sid = agent.session_id().to_string();

    let before = poll_until(
        "initial parent session usage",
        Duration::from_secs(5),
        || {
            let state = list_sessions(&rig, &[]);
            let s = find_session(&state, &sid)?;
            (s["status"] == "idle" && s["usage"]["total_tokens"].as_u64().unwrap_or(0) > 0)
                .then(|| s.clone())
        },
    );
    let before_tokens = before["usage"]["total_tokens"].as_u64().unwrap();
    let before_cost = before["usage"]["cost_usd"].as_f64().unwrap();
    let before_context = before["usage"]["context_tokens"].as_u64().unwrap();

    // Write a Haiku 4.5 subagent transcript: 1M input ($1.00) + 100k output ($0.50) = $1.50.
    agent.write_subagent_transcript(
        "sub1",
        "claude-haiku-4-5-20251001",
        1_000_000,
        100_000,
        0,
        0,
    );

    let state = list_sessions(&rig, &[]);
    let sessions = state["sessions"].as_array().unwrap();
    assert_eq!(
        sessions.len(),
        1,
        "subagent must not appear as a separate top-level session: {state}"
    );
    let after = &sessions[0];
    assert_eq!(
        after["usage"]["total_tokens"].as_u64().unwrap(),
        before_tokens + 1_100_000,
        "subagent tokens must be folded into parent total_tokens: {after}"
    );
    let delta_cost = after["usage"]["cost_usd"].as_f64().unwrap() - before_cost;
    assert!(
        (delta_cost - 1.50).abs() < 1e-6,
        "expected Haiku subagent cost delta of $1.50, got {delta_cost}: {after}"
    );
    assert_eq!(
        after["usage"]["context_tokens"].as_u64().unwrap(),
        before_context,
        "subagent must not pollute parent context_tokens: {after}"
    );
    assert_eq!(after["metadata"]["subagent_count"], 1);
    assert!(
        (after["metadata"]["subagent_cost_usd"].as_f64().unwrap() - 1.50).abs() < 1e-6,
        "expected subagent_cost_usd == 1.50: {after}"
    );
}

#[test]
fn cli_cross_session_panoptes_protocol_links_and_transcript() {
    let mut rig = SimRig::new();
    let claude = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e11113-0000-4000-8000-000000000003"),
        prompt: Some("Cross-agent coordinator"),
        peer_name: Some("coord-cc"),
        ..Default::default()
    });
    let claude_id = claude.session_id().to_string();
    let plugin = sim_plugin::install(
        &rig.fixture().home().join("sim-plugin/agent.sh"),
        &rig.fixture().home().join("sim-plugin/state"),
    );
    let plugin_str = plugin.to_str().unwrap();

    poll_until(
        "both claude and plugin sessions visible",
        Duration::from_secs(5),
        || {
            let state = list_sessions(&rig, &["--plugin", plugin_str]);
            (find_session(&state, &claude_id).is_some_and(|s| s["status"] == "idle")
                && find_session(&state, SIM_PLUGIN_LIVE).is_some())
            .then_some(())
        },
    );

    // 1. Claude -> Plugin via panoptes protocol.
    let res1 = common::json_stdout(rig.panoptes_cmd().args([
        "--plugin",
        plugin_str,
        "send",
        "--from",
        &claude_id,
        SIM_PLUGIN_LIVE,
        "Check",
        "schema",
        "--json",
    ]));
    assert_eq!(res1["ok"], true, "{res1}");

    // 2. Plugin -> Claude reply via panoptes protocol.
    let res2 = common::json_stdout(rig.panoptes_cmd().args([
        "--plugin",
        plugin_str,
        "send",
        "--from",
        SIM_PLUGIN_LIVE,
        &claude_id,
        "Schema",
        "verified",
        "--json",
    ]));
    assert_eq!(res2["ok"], true, "{res2}");

    // Simulated Claude records the received `[Panoptes Peer from ...]` envelope.
    poll_until(
        "peer message in claude transcript",
        Duration::from_secs(5),
        || {
            let conv = common::json_stdout(
                rig.panoptes_cmd()
                    .args(["--plugin", plugin_str, "show", &claude_id, "--json"]),
            );
            conv["messages"]
                .as_array()?
                .iter()
                .any(|m| {
                    m["role"] == "peer"
                        && m["label"].as_str().is_some_and(|l| l.starts_with("from "))
                        && m["content"] == "Schema verified"
                })
                .then_some(())
        },
    );

    // 3. `list --json` reports a single bidirectional cross-agent link & cluster.
    let state = list_sessions(&rig, &["--plugin", plugin_str]);
    let links = state["links"].as_array().unwrap();
    assert_eq!(links.len(), 1, "{state}");
    assert_eq!(links[0]["direction"], "bidirectional");
    assert_eq!(links[0]["message_count"], 2);
    let groups = state["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{state}");
    assert_eq!(groups[0]["members"].as_array().unwrap().len(), 2);

    let agents: Vec<&str> = [
        links[0]["source"]["agent_id"].as_str().unwrap(),
        links[0]["target"]["agent_id"].as_str().unwrap(),
    ]
    .into_iter()
    .collect();
    assert!(agents.contains(&"claude-code"), "{agents:?}");
    assert!(agents.contains(&SIM_PLUGIN_AGENT), "{agents:?}");

    // 4. Plain-text `panoptes list` renders the group and bidirectional peer arrow.
    let table = String::from_utf8(
        rig.panoptes_cmd()
            .args(["--plugin", plugin_str, "list"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap();
    assert!(table.contains("Communication Groups: 1"), "{table}");
    assert!(table.contains("↔"), "{table}");
    assert!(table.contains("(2)"), "{table}");

    // 5. Sending `--from` to a waiting-for-input session is refused and does not increment count.
    claude.set_status("waiting:Approve deployment");
    poll_until("claude waiting for input", Duration::from_secs(5), || {
        let state = list_sessions(&rig, &["--plugin", plugin_str]);
        find_session(&state, &claude_id)
            .is_some_and(|s| s["status"] == "waiting for input")
            .then_some(())
    });
    rig.panoptes_cmd()
        .args([
            "--plugin",
            plugin_str,
            "send",
            "--from",
            SIM_PLUGIN_LIVE,
            &claude_id,
            "Should be refused",
        ])
        .assert()
        .code(1);
    let after_refusal = list_sessions(&rig, &["--plugin", plugin_str]);
    assert_eq!(after_refusal["links"][0]["message_count"], 2);
}

/// `Ctrl+C` in a terminal reaches the process group of `panoptes`, but not its external commands,
/// which have groups of their own.
#[rstest]
#[case::ctrl_c(Signal::INT)]
#[case::kill(Signal::TERM)]
fn an_interrupted_subcommand_takes_its_external_commands_along(#[case] signal: Signal) {
    let rig = SimRig::new();
    let pid_file = rig.terminal().state_dir().join("slow-tmux.pids");
    // Hangs like a command waiting for a permission prompt, with a helper of its own.
    common::write_executable(
        &rig.terminal().bin_dir().join("tmux"),
        &format!(
            "#!/bin/sh\n\
             sleep 60 &\n\
             printf '%s\\n' \"$$\" \"$!\" > {pids}.tmp && mv {pids}.tmp {pids}\n\
             wait\n",
            pids = common::sh_quote(pid_file.to_str().expect("fixture paths are UTF-8")),
        ),
    );
    let mut panoptes = rig
        .panoptes_std_cmd()
        .args(["start", "claude-code", "--prompt", "hi"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let commands = poll_until("the slow command to start", Duration::from_secs(20), || {
        fs::read_to_string(&pid_file).ok()
    });

    kill_process(Pid::from_child(&panoptes), signal).unwrap();
    let status = poll_until("panoptes to end", Duration::from_secs(5), || {
        panoptes.try_wait().unwrap()
    });

    // A shell stops the loop around an interrupted command only if the signal ended it.
    assert_eq!(status.signal(), Some(signal.as_raw()), "{status}");
    for pid in commands.lines() {
        let pid = Pid::from_raw(pid.parse().unwrap()).unwrap();
        // Its new parent reaps it, a moment after it dies.
        poll_until(
            "the slow command to be gone",
            Duration::from_secs(5),
            || test_kill_process(pid).is_err().then_some(()),
        );
    }
}
