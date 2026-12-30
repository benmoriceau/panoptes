//! End-to-end interactive TUI tests driving the real `panoptes` binary in a pseudo-terminal
//! (`rustix::pty`) against zero-token simulated agents.

#![cfg(unix)]

mod common;

use common::claude::{self, CLAUDE_SESSION};
use common::pty::{Key, PtySession};
use common::screen::Screen;
use common::sim_claude::{SimClaudeOpts, SimRig};
use common::sim_plugin;
use std::time::Duration;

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

/// Ensures the Claude Code session tile is selected (rather than the trailing `+ New Session`
/// tile, which may be anchored on frame 0 before the first poll completes).
fn select_claude_tile(tui: &mut PtySession) {
    if tui.screen_text().contains("▶ New Session") {
        tui.send_key(Key::Left);
        tui.wait_for_text("▶ Claude Code", WAIT);
    }
}

#[test]
fn screen_buffer_handles_cursor_movement_erases_utf8_and_alt_screen() {
    let mut screen = Screen::new(20, 4);
    screen.feed(b"\x1b[?1049h");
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

    screen.feed(b"\x1b[?1049l");
    assert!(!screen.in_alt_screen());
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

    let mut tui = spawn_tui(&rig, &["--plugin", &sim_plugin::via_sh(&plugin)]);

    // Wait for both providers and all 3 sessions (1 Claude + 2 plugin) to load.
    tui.wait_for_predicate("both providers and 3 sessions loaded", WAIT, |screen| {
        screen.contains("Total: 3")
            && screen.contains("Claude Code")
            && screen.contains("Sim Plugin")
    });

    // Move selection to the top of the grid so both live tiles are scrolled into view even
    // when the hosting terminal reports a compact height.
    for _ in 0..3 {
        tui.send_key(Key::Up);
    }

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

    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Live transition tile", WAIT);
    select_claude_tile(&mut tui);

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
fn tui_detail_view_and_compose_message_delivers_to_simulated_claude_and_shows_reply() {
    let mut rig = SimRig::new();
    let _agent = rig.spawn_claude(SimClaudeOpts {
        session_id: Some("e2e20003-0000-4000-8000-000000000003"),
        prompt: Some("Compose detail task"),
        ..Default::default()
    });

    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Compose detail task", WAIT);
    select_claude_tile(&mut tui);

    // Open detail view on the selected tile.
    tui.send_key(Key::Enter);
    tui.wait_for_text("echo: Compose detail task", WAIT);

    // Open message composer (`i`), type a follow-up, and submit (`Enter`).
    tui.send_key(Key::Char('i'));
    tui.wait_for_text("Send", WAIT);
    tui.send_text("hello from tui e2e");
    tui.send_key(Key::Enter);

    // Simulated Claude receives via fake `tmux send-keys` and appends the echo reply.
    tui.wait_for_text("echo: hello from tui e2e", WAIT);

    // Close detail view (`Esc`) and quit (`q`). Wait for the grid's own footer in between: the
    // title is on screen in both views, and `Esc` directly followed by `q` reads as `Alt+q`.
    tui.send_key(Key::Esc);
    tui.wait_for_text("q: Quit", WAIT);
    tui.quit_and_wait();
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
    // appears on the grid on the next poll.
    tui.wait_for_text("Spawned from TUI dialog", WAIT);

    tui.quit_and_wait();
}

#[test]
fn tui_resume_closed_session_reopens_simulated_claude_tile() {
    let rig = SimRig::new();
    claude::write_transcript(rig.fixture(), rig.project_dir(), rig.project_dir());

    let mut tui = spawn_tui(&rig, &[]);

    // Closed tile appears on the dashboard; select it so it is scrolled fully into view.
    tui.wait_for_text("Fix the flaky resume test", WAIT);
    select_claude_tile(&mut tui);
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
fn tui_dismiss_removes_tile_from_dashboard() {
    let rig = SimRig::new();
    claude::write_transcript(rig.fixture(), rig.project_dir(), rig.project_dir());

    let mut tui = spawn_tui(&rig, &[]);
    tui.wait_for_text("Fix the flaky resume test", WAIT);
    select_claude_tile(&mut tui);

    // Press `d` to open delete confirmation, then `y` to confirm.
    tui.send_key(Key::Char('x'));
    tui.wait_for_text("Confirm", WAIT);
    tui.send_key(Key::Char('y'));

    tui.wait_for_text_absent("Fix the flaky resume test", WAIT);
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
        select_claude_tile(&mut tui);

        // Create tab group `Ops` (`n` -> type name -> Enter).
        tui.send_key(Key::Char('n'));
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

    // First run: create group `Backend`, switch to it, start a new session with `+`, verify
    // it auto-attaches to `Backend`, then delete `Backend` with `D` and verify tile moves to
    // `Ungrouped`.
    {
        let mut tui = spawn_tui(&rig, &[]);
        tui.wait_for_text("Start", WAIT);

        // Create group `Backend` (`n` -> "Backend" -> Enter).
        tui.send_key(Key::Char('n'));
        tui.wait_for_text("Create", WAIT);
        tui.send_text("Backend");
        tui.send_key(Key::Enter);
        tui.wait_for_text("Backend", WAIT);

        // Jump to `Backend` tab (`3`: All=1, Ungrouped=2, Backend=3).
        tui.send_key(Key::Char('3'));

        // Open Start New Session (`+`) and verify the dialog shows `Group:  Backend`.
        tui.send_key(Key::Char('+'));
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
    let plugin_arg = sim_plugin::via_sh(&plugin);

    let mut tui = spawn_tui(&rig, &["--plugin", &plugin_arg]);
    tui.wait_for_predicate("both providers and 3 sessions loaded", WAIT, |screen| {
        screen.contains("Total: 3")
            && screen.contains("Claude Code")
            && screen.contains("Sim Plugin")
    });

    // Send a cross-agent message via the panoptes protocol while the TUI is running.
    rig.panoptes_cmd()
        .args([
            "--plugin",
            &plugin_arg,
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
