//! Default command: the interactive full-screen dashboard.

use crate::bootstrap::{EngineTask, Runtime};
use crate::cli::GlobalArgs;
use crate::group_summaries::GroupSummaryStore;
use crate::session_titles::SessionTitleStore;
use crate::tab_groups::TabGroupStore;
use crate::tui;
use anyhow::Result;
use panoptes_dash_core::terminal::cancel_commands;
use std::io::{self, Write};
use tracing::warn;

/// Loads the user's tile groups and runs the TUI until the user quits. Group-store problems
/// are shown in the TUI as startup warnings and logged; nothing is printed while the TUI owns
/// the terminal.
///
/// Quitting restores the terminal first, then lets the actions in progress finish, and only then
/// stops the external commands still running (a quota check, a poll) and the engine.
///
/// # Errors
/// The terminal could not be driven, an action did not finish, or the engine task failed.
pub async fn run(mut runtime: Runtime, global: &GlobalArgs) -> Result<()> {
    let (groups, group_warning) = TabGroupStore::load_default();
    runtime
        .warnings
        .extend(group_warning.map(|err| err.to_string()));
    let (group_summaries, summary_warnings) = GroupSummaryStore::load_default();
    runtime
        .warnings
        .extend(summary_warnings.into_iter().map(|err| err.to_string()));
    let (session_titles, title_warning) = SessionTitleStore::load_default();
    runtime
        .warnings
        .extend(title_warning.map(|err| err.to_string()));
    for warning in &runtime.warnings {
        warn!("{warning}");
    }

    let state_rx = runtime.engine.state_receiver();
    let conversations = runtime.engine.conversation_service();
    let dismiss_tx = runtime.engine.dismiss_sender();
    let engine = EngineTask::spawn(runtime.engine);

    let (ui, pending) = tui::run_tui(
        state_rx,
        conversations,
        dismiss_tx,
        global.effective_interval_ms(),
        runtime.warnings,
        tui::DashboardStores {
            tab_groups: groups,
            group_summaries,
            session_titles,
        },
    )
    .await;

    let finished = pending.finish(print_wait_notice).await;
    cancel_commands();
    let stopped = engine.stop().await;
    ui.and(finished).and(stopped)
}

/// Tells the user, whose dashboard is already closed, why the prompt is not back yet.
fn print_wait_notice() {
    // Nothing to do when stderr is closed.
    let _ = writeln!(
        io::stderr(),
        "Finishing the action in progress (Ctrl+C to quit without waiting)..."
    );
}
