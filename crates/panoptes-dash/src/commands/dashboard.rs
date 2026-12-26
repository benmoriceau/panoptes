//! Default command: the interactive full-screen dashboard.

use crate::bootstrap::{EngineTask, Runtime};
use crate::cli::GlobalArgs;
use crate::group_summaries::GroupSummaryStore;
use crate::session_titles::SessionTitleStore;
use crate::tab_groups::TabGroupStore;
use crate::tui;
use anyhow::Result;
use tracing::warn;

/// Loads the user's tile groups and runs the TUI until the user quits. Group-store problems
/// are shown in the TUI as startup warnings and logged; nothing is printed, because the TUI
/// owns the terminal.
///
/// # Errors
/// The terminal could not be driven, or the engine task failed.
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

    let ui = tui::run_tui(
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

    let stopped = engine.stop().await;
    ui.and(stopped)
}
