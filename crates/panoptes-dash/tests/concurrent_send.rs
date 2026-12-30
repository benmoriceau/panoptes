//! End-to-end: several `panoptes send` processes typing into one terminal at the same moment.
//!
//! In a file of its own because it starts many processes at once, which would slow down the
//! time-limited plugin and agent start-ups of tests running beside it.

#![cfg(unix)]

mod common;

use common::sim_claude::{SimClaudeOpts, SimRig};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

fn is_idle(rig: &SimRig, session_id: &str) -> bool {
    let state = common::json_stdout(rig.panoptes_cmd().args(["list", "--json"]));
    let sessions = state["sessions"].as_array().unwrap();
    sessions
        .iter()
        .any(|s| s["session_id"] == session_id && s["status"] == "idle")
}

#[test]
fn messages_sent_at_once_by_separate_processes_are_not_mixed() {
    let mut rig = SimRig::new();
    let agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e44444-0000-4000-8000-000000000004"),
        prompt: Some("Control plane"),
        ..Default::default()
    });
    let sid = agent.session_id().to_string();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !is_idle(&rig, &sid) {
        assert!(
            Instant::now() < deadline,
            "the simulated claude is not idle"
        );
        thread::sleep(Duration::from_millis(50));
    }

    // Several lines each, so that one delivery takes many `tmux` calls.
    let message = |sender: usize| -> Vec<String> {
        (0..6)
            .map(|line| format!("sender-{sender}-line-{line}"))
            .collect()
    };
    let senders: Vec<_> = (0..3)
        .map(|sender| {
            rig.panoptes_std_cmd()
                .args(["send", &sid, &message(sender).join("\n")])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut sender in senders {
        assert!(sender.wait().unwrap().success());
    }

    // Everything typed, split at each Enter.
    let mut typed = vec![Vec::new()];
    for call in rig.terminal().tmux_calls() {
        if call.first().is_none_or(|command| command != "send-keys") {
            continue;
        }
        match call.last().unwrap().as_str() {
            "Enter" => typed.push(Vec::new()),
            "C-j" => {}
            text => typed.last_mut().unwrap().push(text.to_string()),
        }
    }
    assert_eq!(typed.pop(), Some(Vec::new()));
    typed.sort();
    assert_eq!(typed, (0..3).map(message).collect::<Vec<_>>());
}
