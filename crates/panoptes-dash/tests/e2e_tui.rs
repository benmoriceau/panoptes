//! End-to-end interactive TUI tests driving the real `panoptes` binary in a pseudo-terminal
//! (`rustix::pty`) against zero-token simulated agents.

#![cfg(unix)]

mod common;

use common::claude::{self, CLAUDE_SESSION};
use common::pty::{Key, PtySession};
use common::screen::{DEFAULT_COLS, DEFAULT_ROWS, Screen};
use common::sim_claude::{SimClaudeOpts, SimRig};
use common::{plugin, sim_plugin};
use rstest::rstest;
use rustix::process::{Pid, Signal, test_kill_process};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Generous, because a loaded machine (or macOS checking each new script on its first launch) can
/// be slow; a wait returns as soon as its condition holds.
const WAIT: Duration = Duration::from_secs(20);

fn spawn_tui(rig: &SimRig, extra_args: &[&str]) -> PtySession {
    let log_file = rig.fixture().home().join("panoptes-e2e.log");
    let mut cmd = rig.panoptes_std_cmd();
    cmd.args(["--interval-ms", "100"])
        .arg("--log-file")
        .arg(&log_file)
        .args(extra_args);
    PtySession::spawn(cmd).with_log_file(log_file)
}

/// Waits until the Claude Code session tile is selected, which takes no key: the dashboard moves
/// off the trailing `+ New Session` tile, alone on the frames before the first poll answers.
fn wait_for_selected_claude_tile(tui: &PtySession) {
    tui.wait_for_text("▶ Claude Code", WAIT);
}

#[test]
fn screen_buffer_handles_cursor_movement_erases_utf8_and_alt_screen() {
    let mut screen = Screen::new(20, 4);
    screen.feed(b"$ panoptes\r\n\x1b[?1049h\x1b[?25l");
    assert!(!screen.cursor_visible());
    assert!(screen.entered_alt_screen());
    assert!(screen.in_alt_screen());

    // Position cursor, write ASCII + split multi-byte UTF-8 ("●").
    screen.feed(b"\x1b[2;3H\x1b[32mHi \xe2");
    screen.feed(b"\x97\x8f!\x1b[0m");
    let text = screen.text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[1], "  Hi ●!");

    // Erase to end of line from column 6.
    screen.feed(b"\x1b[2;6H\x1b[K");
    assert_eq!(screen.text().lines().nth(1).unwrap(), "  Hi");

    // Leaving the alternate screen brings the normal one back, where output goes on.
    screen.feed(b"\x1b[?1049l\x1b[?25hbye");
    assert!(!screen.in_alt_screen());
    assert!(screen.cursor_visible());
    assert_eq!(screen.text().trim_end(), "$ panoptes\nbye");
}

#[test]
fn tui_startup_renders_simulated_claude_and_plugin_sessions_with_usage_and_cost() {
    let mut rig = SimRig::new();
    let _claude = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e20001-0000-4000-8000-000000000001"),
        prompt: Some("Claude startup tile"),
        peer_name: Some("claude-sim"),
        ..Default::default()
    });
    let plugin = sim_plugin::install(
        &rig.fixture().home().join("sim-plugin/agent.sh"),
        &rig.fixture().home().join("sim-plugin/state"),
    );

    let tui = spawn_tui(&rig, &["--plugin", plugin.to_str().unwrap()]);

    // Wait for both providers and all 3 sessions (1 Claude + 2 plugin) to load.
    tui.wait_for_predicate("both providers and 3 sessions loaded", WAIT, |screen| {
        screen.contains("Total: 3")
            && screen.contains("Claude Code")
            && screen.contains("Sim Plugin")
    });

    // Although the first frame had no session, one is selected now, and the grid is at its top, so
    // that the tiles are in view even when the hosting terminal reports a compact height.
    tui.wait_for_text_absent("▶ New Session", WAIT);
    tui.wait_for_text("Claude startup tile", WAIT);
    tui.wait_for_text("Sim plugin live task", WAIT);
    // Both tiles show formatted token counts and `$` cost.
    tui.wait_for_text("$0.42", WAIT);
    tui.wait_for_predicate("formatted Claude cost and tokens", WAIT, |screen| {
        screen.contains("Tok:") && screen.contains("$0.0")
    });

    tui.quit_and_wait();
}

#[test]
fn tui_reflects_live_status_transitions_without_restarting() {
    let mut rig = SimRig::new();
    let agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e20002-0000-4000-8000-000000000002"),
        prompt: Some("Live transition tile"),
        start_busy: true,
        ..Default::default()
    });

    let tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Live transition tile", WAIT);
    wait_for_selected_claude_tile(&tui);

    // 1. Starts in `working` (mapped from `busy` in pid json).
    tui.wait_for_predicate("working status on tile", WAIT, |screen| {
        screen.contains("Live transition tile") && screen.contains("⚙ working: 1")
    });

    // 2. Transitions live to `idle` without restarting the TUI.
    agent.set_status("idle");
    tui.wait_for_predicate("idle status on tile", WAIT, |screen| {
        screen.contains("Live transition tile") && screen.contains("● idle: 1")
    });

    // 3. Transitions live to `waiting for input` with detail.
    agent.set_status("waiting:Approve simulated command");
    tui.wait_for_predicate("waiting status on tile", WAIT, |screen| {
        screen.contains("Live transition tile") && screen.contains("◆ waiting for input: 1")
    });

    tui.quit_and_wait();
}

#[test]
fn tui_closes_the_sessions_of_a_crashed_plugin_and_restarts_it() {
    let rig = SimRig::new();
    let ok = serde_json::json!({ "result": { "ok": true } });
    let script = plugin::install(&rig.fixture().home().join("fake-plugin.sh"), &ok);
    let tui = spawn_tui(&rig, &["--plugin", script.to_str().unwrap()]);
    tui.wait_for_text("● idle: 1", WAIT);

    plugin::crash_on(&script, "agent.list_sessions");
    tui.wait_for_predicate("a closed session and the reason", WAIT, |screen| {
        screen.contains("fake-agent: plugin stopped, restarting")
            && screen.contains("● idle: 0")
            && screen.contains("○ close: 1")
    });

    tui.wait_for_predicate("the session open again", WAIT, |screen| {
        !screen.contains("plugin stopped") && screen.contains("● idle: 1")
    });
    assert_eq!(plugin::handshakes(&script), 2);
    tui.quit_and_wait();
}

#[test]
fn tui_does_not_resume_the_session_of_a_plugin_that_is_not_running() {
    let rig = SimRig::new();
    let ok = serde_json::json!({ "result": { "ok": true } });
    let script = plugin::install_resumable(&rig.fixture().home().join("fake-plugin.sh"), &ok);
    let mut tui = spawn_tui(&rig, &["--plugin", script.to_str().unwrap()]);
    tui.wait_for_text("● idle: 1", WAIT);

    // Without its file it cannot be started again.
    std::fs::remove_file(&script).unwrap();
    plugin::crash_on(&script, "agent.list_sessions");
    tui.wait_for_text("○ close: 2", WAIT);
    tui.send_key(Key::Char('s'));

    // The footer may have no room for the rest: "resumed: plugin stopped, restarting it…".
    tui.wait_for_text("Resume failed: session cannot be", WAIT);
    let requests = plugin::received_requests(&script);
    assert!(
        requests
            .iter()
            .all(|request| request["method"] != "agent.resume_session"),
        "{requests:?}"
    );
    tui.quit_and_wait();
}

#[test]
fn tui_detail_view_and_compose_message_delivers_to_simulated_claude_and_shows_reply() {
    let mut rig = SimRig::new();
    let _agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e20003-0000-4000-8000-000000000003"),
        prompt: Some("Compose detail task"),
        ..Default::default()
    });

    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Compose detail task", WAIT);
    wait_for_selected_claude_tile(&tui);

    // Open detail view on the selected tile.
    tui.send_key(Key::Enter);
    tui.wait_for_text("echo: Compose detail task", WAIT);

    // Open message composer (`i`), type a follow-up, and submit (`Enter`). A person types here, so
    // a command of the agent is sent like any other text.
    for message in ["/compact from tui e2e", "hello from tui e2e"] {
        tui.send_key(Key::Char('i'));
        tui.wait_for_text("Send", WAIT);
        tui.send_text(message);
        tui.send_key(Key::Enter);

        // Simulated Claude receives via fake `tmux send-keys` and appends the echo reply.
        tui.wait_for_text(&format!("echo: {message}"), WAIT);
    }

    // Close detail view (`Esc`) and quit (`q`), but not before the conversation is off the screen:
    // `Esc` directly followed by `q` reads as `Alt+q`. The footer of the grid tells nothing, as it
    // stays visible under the detail view.
    tui.send_key(Key::Esc);
    tui.wait_for_predicate("the detail view to close", WAIT, |screen| {
        !screen.contains("echo: hello from tui e2e")
    });
    tui.quit_and_wait();
}

#[test]
fn tui_reads_pastes_and_enhanced_key_reports_from_the_terminal() {
    let rig = SimRig::new();
    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Start", WAIT);

    // The release of `q`, as the kitty keyboard protocol reports it, quits nothing.
    tui.send_bytes(b"\x1b[113;1:3u");
    tui.send_key(Key::Char('+'));
    tui.wait_for_text("Start New Session", WAIT);
    tui.send_key(Key::Tab);
    tui.send_key(Key::Tab);

    // The line break and the tab of a bracketed paste are text, not `Enter` and `Tab` keys.
    tui.send_bytes(b"\x1b[200~pasted\r\tprompt \xe6\x97\xa5\xe6\x9c\xac\x1b[201~");
    tui.wait_for_predicate("the pasted prompt", WAIT, |screen| {
        screen.contains("Start New Session")
            && screen.contains("pasted")
            && screen.contains("prompt 日本")
    });

    // `Ctrl+C` in the encoding of the kitty protocol quits from anywhere.
    tui.send_bytes(b"\x1b[99;5u");
    let (status, _) = tui.wait_closed(WAIT);
    assert!(status.success(), "{status}");
}

#[test]
fn tui_start_new_session_launches_simulated_claude_and_appears_on_grid() {
    let rig = SimRig::new();
    let mut tui = spawn_tui(&rig, &[]);

    // Wait for initial dashboard chrome to render.
    tui.wait_for_text("Start", WAIT);

    // Open the "Start New Session" dialog (`+`).
    tui.send_key(Key::Char('+'));
    tui.wait_for_text("Claude Code", WAIT);

    // Tab twice: Agent -> Directory -> Prompt, type a prompt, and press Enter.
    tui.send_key(Key::Tab);
    tui.send_key(Key::Tab);
    tui.send_text("Spawned from TUI dialog");
    tui.send_key(Key::Enter);

    // Fake `tmux new-window` launches simulated `claude` in the background, and its tile
    // appears on the grid on the next poll (its title alone is already in the dialog).
    tui.wait_for_predicate("the new session's tile", WAIT, |screen| {
        screen.contains("Spawned from TUI dialog") && screen.contains("● idle: 1")
    });

    tui.quit_and_wait();
}

#[test]
fn tui_session_started_beside_a_control_plane_opens_in_its_tmux_session() {
    let mut rig = SimRig::new();
    let control_plane = "e2e20015-0000-4000-8000-000000000015";
    let _agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some(control_plane),
        prompt: Some("Control plane tile"),
        ..Default::default()
    });
    let member = serde_json::json!({
        "agent_id": "claude-code", "session_id": control_plane, "group": "Ops"
    });
    let config_dir = rig.fixture().plugin_dir().parent().unwrap().to_path_buf();
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("groups.json"),
        serde_json::json!({
            "version": 1, "groups": ["Ops"], "assignments": [member], "control_planes": [member]
        })
        .to_string(),
    )
    .unwrap();

    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Control plane tile", WAIT);
    // `3` jumps to the group's tab: All=1, Ungrouped=2, Ops=3.
    tui.send_key(Key::Char('3'));
    tui.send_key(Key::Char('+'));
    tui.wait_for_text("Group:  Ops", WAIT);
    tui.send_key(Key::Tab);
    tui.send_key(Key::Tab);
    tui.send_text("Worker task");
    tui.send_key(Key::Enter);
    tui.wait_for_text("● idle: 2", WAIT);
    tui.quit_and_wait();

    let calls = rig.terminal().tmux_calls();
    let launches: Vec<_> = calls.iter().filter(|c| c[0] == "new-window").collect();
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert_eq!(launches[0][1..3], ["-t", "$0:"], "{launches:?}");
}

#[test]
fn tui_resume_closed_session_reopens_simulated_claude_tile() {
    let rig = SimRig::new();
    claude::write_transcript(rig.fixture(), rig.project_dir(), rig.project_dir());

    let mut tui = spawn_tui(&rig, &[]);

    // Closed tile appears on the dashboard, selected and so scrolled fully into view.
    tui.wait_for_text("Fix the flaky resume test", WAIT);
    wait_for_selected_claude_tile(&tui);
    tui.wait_for_predicate("closed claude tile", WAIT, |screen| {
        screen.contains("Fix the flaky resume test") && screen.contains("○ close")
    });

    // Press `s` to resume the selected closed tile.
    tui.send_key(Key::Char('s'));

    // Fake `tmux new-window` launches `claude --resume=<id>`, which writes its pid file and
    // transitions the tile from `close` to `idle`.
    tui.wait_for_predicate("resumed claude tile becomes idle", WAIT, |screen| {
        screen.contains("Fix the flaky resume test") && screen.contains("● idle: 1")
    });

    let resume_flag = format!("--resume={CLAUDE_SESSION}");
    assert!(
        rig.terminal()
            .tmux_calls()
            .iter()
            .any(|call| call.iter().any(|arg| arg == &resume_flag)),
        "expected tmux new-window with {resume_flag}: {:?}",
        rig.terminal().tmux_calls()
    );

    tui.quit_and_wait();
}

#[test]
fn tui_hide_removes_tile_from_dashboard() {
    let rig = SimRig::new();
    claude::write_transcript(rig.fixture(), rig.project_dir(), rig.project_dir());

    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Fix the flaky resume test", WAIT);
    wait_for_selected_claude_tile(&tui);

    // Press `x` to ask to hide the session, then `y` to confirm.
    tui.send_key(Key::Char('x'));
    tui.wait_for_text("Confirm", WAIT);
    tui.send_key(Key::Char('y'));

    tui.wait_for_text_absent("Fix the flaky resume test", WAIT);
    tui.quit_and_wait();
}

#[test]
fn tui_help_and_search_open_and_close_with_real_keys() {
    let rig = SimRig::new();
    claude::write_transcript(rig.fixture(), rig.project_dir(), rig.project_dir());

    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Fix the flaky resume test", WAIT);
    wait_for_selected_claude_tile(&tui);

    tui.send_key(Key::Char('?'));
    tui.wait_for_text("Keyboard Shortcuts", WAIT);
    tui.send_key(Key::Esc);
    tui.wait_for_text_absent("Keyboard Shortcuts", WAIT);

    tui.send_text("/FLAKY");
    tui.wait_for_text("1 of 1 sessions", WAIT);
    tui.send_text(" nowhere");
    tui.wait_for_text("0 of 1 sessions", WAIT);
    tui.wait_for_text_absent("Fix the flaky resume test", WAIT);
    tui.send_key(Key::Esc);
    tui.wait_for_text("Fix the flaky resume test", WAIT);
    tui.quit_and_wait();
}

#[test]
fn tui_tab_group_creation_assignment_and_persistence_across_restarts() {
    let mut rig = SimRig::new();
    let _agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e20007-0000-4000-8000-000000000007"),
        prompt: Some("Grouped session tile"),
        ..Default::default()
    });

    // First TUI run: create tab group `Ops`, assign the tile to it, and quit cleanly.
    {
        let mut tui = spawn_tui(&rig, &[]);
        tui.wait_for_text("Grouped session tile", WAIT);
        wait_for_selected_claude_tile(&tui);

        // Create tab group `Ops` (`N` -> type name -> Enter).
        tui.send_key(Key::Char('N'));
        tui.wait_for_text("Create", WAIT);
        tui.send_text("Ops");
        tui.send_key(Key::Enter);
        tui.wait_for_text("Ops", WAIT);

        // Assign selected tile to group 1 (`g` -> `1`).
        tui.send_key(Key::Char('g'));
        tui.wait_for_text("Apply", WAIT);
        tui.send_key(Key::Char('1'));
        tui.wait_for_text_absent("Apply", WAIT);

        // Verify the tile appears inside the `Ops` tab (`3` jumps to tab 3: All=1, Ungrouped=2, Ops=3).
        tui.send_key(Key::Char('3'));
        tui.wait_for_text("Grouped session tile", WAIT);
        // And it is no longer on `Ungrouped` (`2`).
        tui.send_key(Key::Char('2'));
        tui.wait_for_text_absent("Grouped session tile", WAIT);

        tui.quit_and_wait();
    }

    // Second TUI run against the exact same fixture: `Ops` tab and assignment must persist.
    {
        let mut tui = spawn_tui(&rig, &[]);
        tui.wait_for_predicate("persisted Ops tab and tile", WAIT, |screen| {
            screen.contains("Ops") && screen.contains("Grouped session tile")
        });

        // Jump to tab `3` (`Ops`) and confirm the tile is still assigned to it.
        tui.send_key(Key::Char('3'));
        tui.wait_for_text("Grouped session tile", WAIT);

        tui.quit_and_wait();
    }
}

fn find_text_pos(screen: &str, needle: &str) -> Option<(usize, usize)> {
    screen
        .lines()
        .enumerate()
        .find_map(|(row, line)| line.find(needle).map(|col| (row, col)))
}

#[test]
fn tui_layout_positions_stay_identical_when_no_new_session_is_created() {
    let mut rig = SimRig::new();
    let alpha = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e20008-0000-4000-8000-000000000001"),
        prompt: Some("Alpha stable tile"),
        ..Default::default()
    });
    let beta = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e20008-0000-4000-8000-000000000002"),
        prompt: Some("Beta stable tile"),
        ..Default::default()
    });

    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("● idle: 2", WAIT);
    // Scroll to the top of the grid so both tiles are in view even on a compact terminal.
    for _ in 0..3 {
        tui.send_key(Key::Up);
    }
    tui.wait_for_predicate("both tiles visible and idle", WAIT, |screen| {
        screen.contains("Alpha stable tile")
            && screen.contains("Beta stable tile")
            && screen.contains("● idle: 2")
    });

    let initial_screen = tui.screen_text();
    let alpha_pos = find_text_pos(&initial_screen, "Alpha stable tile").unwrap();
    let beta_pos = find_text_pos(&initial_screen, "Beta stable tile").unwrap();
    assert_ne!(alpha_pos, beta_pos);

    // Mutate statuses (busy -> waiting -> idle) and close Beta without creating any new session.
    alpha.set_status("busy");
    tui.wait_for_text("⚙ working: 1", WAIT);
    alpha.set_status("waiting:Confirm action");
    tui.wait_for_text("◆ waiting for input: 1", WAIT);
    beta.stop();
    tui.wait_for_text("○ close", WAIT);

    let after_screen = tui.screen_text();
    assert_eq!(
        find_text_pos(&after_screen, "Alpha stable tile"),
        Some(alpha_pos),
        "Alpha tile moved!\nBefore:\n{initial_screen}\nAfter:\n{after_screen}"
    );
    assert_eq!(
        find_text_pos(&after_screen, "Beta stable tile"),
        Some(beta_pos),
        "Beta tile moved when closing!\nBefore:\n{initial_screen}\nAfter:\n{after_screen}"
    );

    tui.quit_and_wait();
}

#[test]
fn tui_new_session_from_group_tab_attaches_automatically_and_delete_group_moves_to_ungrouped() {
    let rig = SimRig::new();

    // First run: create group `Backend`, switch to it, start a new session with `n`, verify
    // it auto-attaches to `Backend`, then delete `Backend` with `D` and verify tile moves to
    // `Ungrouped`.
    {
        let mut tui = spawn_tui(&rig, &[]);
        tui.wait_for_text("Start", WAIT);

        // Create group `Backend` (`N` -> "Backend" -> Enter).
        tui.send_key(Key::Char('N'));
        tui.wait_for_text("Create", WAIT);
        tui.send_text("Backend");
        tui.send_key(Key::Enter);
        tui.wait_for_text("Backend", WAIT);

        // Jump to `Backend` tab (`3`: All=1, Ungrouped=2, Backend=3).
        tui.send_key(Key::Char('3'));

        // Open Start New Session (`n`) and verify the dialog shows `Group:  Backend`.
        tui.send_key(Key::Char('n'));
        tui.wait_for_text("Group:  Backend", WAIT);

        // Tab to Prompt, enter prompt, submit.
        tui.send_key(Key::Tab);
        tui.send_key(Key::Tab);
        tui.send_text("Auto attached backend task");
        tui.send_key(Key::Enter);

        // New tile must appear automatically inside the `Backend` tab without switching tabs.
        tui.wait_for_text("Auto attached backend task", WAIT);

        // Confirm it is NOT in `Ungrouped` (`2`).
        tui.send_key(Key::Char('2'));
        tui.wait_for_text_absent("Auto attached backend task", WAIT);

        // Jump back to `Backend` (`3`) and delete the group (`D` -> `y`).
        tui.send_key(Key::Char('3'));
        tui.wait_for_text("Auto attached backend task", WAIT);
        tui.send_key(Key::Char('D'));
        tui.wait_for_text("Delete Group?", WAIT);
        tui.send_key(Key::Char('y'));

        // Group disappears, active tab switches to `Ungrouped`, and the tile is now there!
        tui.wait_for_text_absent("Backend", WAIT);
        tui.wait_for_text("Auto attached backend task", WAIT);

        tui.quit_and_wait();
    }

    // Relaunch TUI: `Backend` remains deleted and the tile remains in `Ungrouped` (`2`).
    {
        let mut tui = spawn_tui(&rig, &[]);
        tui.wait_for_text("Auto attached backend task", WAIT);
        assert!(
            !tui.screen_text().contains("Backend"),
            "deleted group reappeared after restart:\n{}",
            tui.screen_text()
        );
        tui.send_key(Key::Char('2'));
        tui.wait_for_text("Auto attached backend task", WAIT);
        tui.quit_and_wait();
    }
}

#[test]
fn tui_displays_folded_claude_subagent_cost_on_parent_tile() {
    let mut rig = SimRig::new();
    let agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e20009-0000-4000-8000-000000000009"),
        prompt: Some("Parent subagent cost tile"),
        ..Default::default()
    });

    let tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Parent subagent cost tile", WAIT);

    // Add a Haiku 4.5 subagent transcript costing $1.50 (total becomes ~$1.57).
    agent.write_subagent_transcript(
        "sub1",
        "claude-haiku-4-5-20251001",
        1_000_000,
        100_000,
        0,
        0,
    );

    tui.wait_for_predicate("folded subagent cost and single session", WAIT, |screen| {
        screen.contains("Total: 1") && screen.contains("$1.57")
    });

    tui.quit_and_wait();
}

#[test]
fn tui_app_only_mode_toggles_and_shows_only_sessions_started_through_app() {
    let mut rig = SimRig::new();
    let _external = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e20010-0000-4000-8000-000000000010"),
        prompt: Some("External pre-existing tile"),
        ..Default::default()
    });

    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("External pre-existing tile", WAIT);

    // Press `a` to enable app-only mode: the pre-existing session disappears.
    tui.send_key(Key::Char('a'));
    tui.wait_for_predicate("app-only mode hides external session", WAIT, |screen| {
        screen.contains("[app-only]")
            && screen.contains("1: All (0)")
            && !screen.contains("External pre-existing tile")
            && screen.contains("New Session")
    });

    // Launch a new session from inside the app (`+` dialog).
    tui.send_key(Key::Char('+'));
    tui.wait_for_text("Claude Code", WAIT);
    tui.send_key(Key::Tab);
    tui.send_key(Key::Tab);
    tui.send_text("Created inside TUI");
    tui.send_key(Key::Enter);

    // The newly launched session appears in app-only mode while the external one stays hidden.
    tui.wait_for_predicate("app-created tile appears alone", WAIT, |screen| {
        screen.contains("[app-only]")
            && screen.contains("1: All (1)")
            && screen.contains("Created inside TUI")
            && !screen.contains("External pre-existing tile")
    });

    // Press `a` again to disable app-only mode: both sessions are visible (scroll up in
    // case the 80x24 PTY only fits one session tile plus the `+ New Session` tile at once).
    tui.send_key(Key::Char('a'));
    tui.wait_for_predicate("app-only mode turned off", WAIT, |screen| {
        !screen.contains("[app-only]") && screen.contains("1: All (2)")
    });
    tui.wait_for_text("External pre-existing tile", WAIT);
    for _ in 0..3 {
        tui.send_key(Key::Up);
    }
    tui.wait_for_text("Created inside TUI", WAIT);

    // Press `a` once more: back to only the app-created session.
    tui.send_key(Key::Char('a'));
    tui.wait_for_predicate("app-only mode restored", WAIT, |screen| {
        screen.contains("[app-only]")
            && screen.contains("1: All (1)")
            && screen.contains("Created inside TUI")
            && !screen.contains("External pre-existing tile")
    });

    tui.quit_and_wait();
}

#[test]
fn tui_displays_live_panoptes_peer_connection_cluster() {
    let mut rig = SimRig::new();
    let claude = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e20011-0000-4000-8000-000000000011"),
        prompt: Some("Cluster sender tile"),
        peer_name: Some("cc-coord"),
        ..Default::default()
    });
    let claude_id = claude.session_id().to_string();
    let plugin = sim_plugin::install(
        &rig.fixture().home().join("sim-plugin/agent.sh"),
        &rig.fixture().home().join("sim-plugin/state"),
    );
    let plugin_arg = plugin.to_str().unwrap();

    let mut tui = spawn_tui(&rig, &["--plugin", plugin_arg]);
    tui.wait_for_predicate("both providers and 3 sessions loaded", WAIT, |screen| {
        screen.contains("Total: 3")
            && screen.contains("Claude Code")
            && screen.contains("Sim Plugin")
    });

    // Send a cross-agent message via the panoptes protocol while the TUI is running.
    rig.panoptes_cmd()
        .args([
            "--plugin",
            plugin_arg,
            "send",
            "--from",
            &claude_id,
            sim_plugin::SIM_PLUGIN_LIVE,
            "Sync API contract",
        ])
        .assert()
        .success();

    // TUI reloads persisted links.json and renders the connected cluster live.
    tui.wait_for_text("1 linked grp", WAIT);
    for _ in 0..3 {
        tui.send_key(Key::Up);
    }
    tui.wait_for_predicate("live cluster frame header and node #1", WAIT, |screen| {
        screen.contains("Linked Group #1")
            && screen.contains("2 sessions")
            && screen.contains("1 msgs")
            && screen.contains("#1")
    });
    tui.send_key(Key::Down);
    tui.wait_for_predicate("live cluster node #2 and wire label", WAIT, |screen| {
        screen.contains("#2") && screen.contains("1m")
    });

    tui.quit_and_wait();
}

/// How long the fake quota tools below would run if nothing stopped them.
const SLOW_TOOL_SECS: u64 = 60;

/// Longer than any orderly exit takes, even on a loaded machine, and far shorter than
/// [`SLOW_TOOL_SECS`]: exiting within it proves that the dashboard did not wait for them.
const EXIT_LIMIT: Duration = Duration::from_secs(5);

/// Installs `name` on the rig's `PATH` as a tool that writes its PID to the returned file, then
/// runs for [`SLOW_TOOL_SECS`].
fn install_slow_tool(rig: &SimRig, name: &str) -> PathBuf {
    let pid_file = rig.terminal().state_dir().join(format!("{name}.pid"));
    let tool = rig.terminal().bin_dir().join(name);
    common::write_executable(
        &tool,
        &format!(
            "#!/bin/sh\n\
             [ \"$1\" = --warm-up ] && exit 0\n\
             printf '%s\\n' \"$$\" > {pid}.tmp && mv {pid}.tmp {pid}\n\
             exec sleep {SLOW_TOOL_SECS}\n",
            pid = common::sh_quote(pid_file.to_str().expect("fixture paths are UTF-8")),
        ),
    );
    // macOS checks a new executable on its first launch, which can take seconds.
    let warmed_up = Command::new(&tool)
        .arg("--warm-up")
        .env("PATH", rig.terminal().path_env())
        .status()
        .unwrap();
    assert!(warmed_up.success(), "{name} --warm-up: {warmed_up}");
    pid_file
}

/// Waits for the tool behind `pid_file` to start.
fn wait_for_pid(pid_file: &Path) -> Pid {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Ok(raw) = fs::read_to_string(pid_file) {
            let pid = raw.trim().parse().expect("the tool wrote its PID");
            return Pid::from_raw(pid).expect("a PID is not zero");
        }
        assert!(
            Instant::now() < deadline,
            "{} was never written",
            pid_file.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn quitting_during_a_slow_quota_check_is_prompt_and_stops_its_commands() {
    let rig = SimRig::new();
    // Without `security` on the `PATH`, the token can only come from this file, and the only
    // `curl` that can receive it is the fake one.
    let claude_dir = rig.fixture().home().join(".claude");
    fs::create_dir_all(&claude_dir).unwrap();
    fs::write(
        claude_dir.join(".credentials.json"),
        r#"{"accessToken":"simulated-token"}"#,
    )
    .unwrap();
    let agy_pid_file = install_slow_tool(&rig, "agy");
    let curl_pid_file = install_slow_tool(&rig, "curl");

    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Start", WAIT);
    let tools = [wait_for_pid(&agy_pid_file), wait_for_pid(&curl_pid_file)];

    tui.send_key(Key::Char('q'));
    let (status, _) = tui.wait_closed(EXIT_LIMIT);

    assert!(status.success(), "{status}");
    for pid in tools {
        assert!(
            test_kill_process(pid).is_err(),
            "process {pid:?} outlived the dashboard"
        );
    }
}

#[test]
fn quitting_during_a_restart_still_reopens_the_session() {
    let rig = SimRig::new();
    let mut tui = spawn_tui(&rig, &["--no-quota"]);
    tui.wait_for_text("Start", WAIT);

    // Started from the dashboard, the session is not a child of this test, which would have to
    // reap it before the restart sees that it has exited.
    tui.send_key(Key::Char('+'));
    tui.wait_for_text("Claude Code", WAIT);
    tui.send_key(Key::Tab);
    tui.send_key(Key::Tab);
    tui.send_text("Restarted while quitting");
    tui.send_key(Key::Enter);
    tui.wait_for_predicate("the new session to be idle", WAIT, |screen| {
        screen.contains("Restarted while quitting") && screen.contains("● idle: 1")
    });
    wait_for_selected_claude_tile(&tui);

    // Confirm the restart and quit at once: checking and stopping the session and opening a new
    // terminal window take several commands, so the restart has hardly begun when `q` is read.
    tui.send_key(Key::Char('R'));
    tui.wait_for_text("Restart Session", WAIT);
    tui.send_text("\rq");
    let (status, _) = tui.wait_closed(Duration::from_secs(60));

    assert!(status.success(), "{status}");
    let calls = rig.terminal().tmux_calls();
    assert!(
        calls
            .iter()
            .any(|call| call[0] == "new-window"
                && call.iter().any(|arg| arg.starts_with("--resume="))),
        "the session was never reopened: {calls:?}\n{}",
        dashboard_log(&rig)
    );
}

/// The contents of the log that [`spawn_tui`] makes the dashboard write.
fn dashboard_log(rig: &SimRig) -> String {
    fs::read_to_string(rig.fixture().home().join("panoptes-e2e.log")).unwrap_or_default()
}

#[rstest]
#[case::sigterm(Signal::TERM, 143)]
#[case::sighup(Signal::HUP, 129)]
#[case::sigint(Signal::INT, 130)]
fn a_signal_restores_the_terminal_and_shuts_the_plugins_down(
    #[case] signal: Signal,
    #[case] expected_status: i32,
) {
    let rig = SimRig::new();
    let script = plugin::install_fixture(&rig.fixture().home().join("fixture-plugin.sh"), false);
    let tui = spawn_tui(&rig, &["--plugin", script.to_str().unwrap()]);
    tui.wait_for_text("Alpha parser refactor", WAIT);
    assert!(!tui.cursor_visible());

    tui.signal(signal);
    let (status, screen) = tui.wait_closed(EXIT_LIMIT);

    assert_eq!(status.code(), Some(expected_status), "{status}");
    assert!(screen.cursor_visible());
    let requests = plugin::received_requests(&script);
    assert_eq!(
        requests.last().map(|request| &request["method"]),
        Some(&serde_json::json!("agent.shutdown")),
    );
}

#[test]
fn closing_the_terminal_window_ends_the_dashboard_cleanly() {
    let rig = SimRig::new();
    let tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Start", WAIT);

    let status = tui.hang_up(EXIT_LIMIT);

    // Status 1 is the write error of a dashboard that was done before the signal reached it.
    // Printing to the closed terminal must not have made it panic (101).
    assert!(
        matches!(status.code(), Some(129 | 1)),
        "{status}\n{}",
        dashboard_log(&rig)
    );
}

#[test]
fn a_signal_ends_a_dashboard_whose_terminal_takes_no_more_output() {
    let rig = SimRig::new();
    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Start", WAIT);

    // Redraw the screen until the output that nobody reads has filled the terminal's buffer
    // (at most 64 KiB; a screen takes several).
    tui.stop_reading();
    for step in 0..60 {
        tui.resize(DEFAULT_COLS - step % 2, DEFAULT_ROWS);
        tui.send_key(Key::Tab);
        std::thread::sleep(Duration::from_millis(25));
    }
    tui.signal(Signal::TERM);
    let status = tui.wait_exit(WAIT);

    let log = dashboard_log(&rig);
    assert_eq!(status.code(), Some(143), "{status}\n{log}");
    assert!(log.contains("exiting without waiting"), "{log}");
}

#[test]
fn a_signal_while_an_action_is_finished_exits_at_once() {
    let mut rig = SimRig::new();
    // This test does not reap the session, so the restart waits 5 s for it to disappear.
    let _agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e20012-0000-4000-8000-000000000012"),
        prompt: Some("Slow to stop"),
        ..Default::default()
    });
    let mut tui = spawn_tui(&rig, &["--no-quota"]);
    tui.wait_for_text("Slow to stop", WAIT);
    tui.wait_for_text("● idle: 1", WAIT);
    wait_for_selected_claude_tile(&tui);
    tui.send_key(Key::Char('R'));
    tui.wait_for_text("Restart Session", WAIT);
    tui.send_text("\rq");

    // The terminal is given back before the wait, which the user can then interrupt.
    tui.wait_for_text("Finishing the action in progress", WAIT);
    assert!(tui.cursor_visible());
    tui.signal(Signal::INT);
    let (status, _) = tui.wait_closed(EXIT_LIMIT);

    assert_eq!(status.code(), Some(130), "{status}");
    let log = dashboard_log(&rig);
    assert!(log.contains("exiting without waiting"), "{log}");
}
