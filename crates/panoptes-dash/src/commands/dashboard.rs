//! Default command: the interactive full-screen dashboard.

use super::print_error;
use crate::bootstrap::signals::{ExitSignal, ExitSignals};
use crate::bootstrap::{EngineTask, Runtime};
use crate::cli::GlobalArgs;
use crate::factories::FactoryStore;
use crate::group_summaries::GroupSummaryStore;
use crate::session_titles::SessionTitleStore;
use crate::tab_groups::TabGroupStore;
use crate::tui;
use anyhow::Result;
use panoptes_dash_core::terminal::cancel_commands;
use std::io::{self, Write};
use std::process::{self, ExitCode};
use std::thread;
use std::time::Duration;
use tracing::warn;

/// How long a forced exit may take to restore the terminal.
const FORCED_RESTORE_TIMEOUT: Duration = Duration::from_millis(300);

/// How long a forced exit leaves for the external commands to be killed and reaped.
const FORCED_KILL_GRACE: Duration = Duration::from_millis(50);

/// Loads the user's tile groups and runs the TUI until the user quits or a signal asks for it.
/// Group-store problems are shown in the TUI as startup warnings and logged; nothing is printed
/// while the TUI owns the terminal.
///
/// Quitting restores the terminal first, then lets the actions in progress finish, and only then
/// stops the external commands still running (a quota check, a poll) and the engine. The exit
/// status is that of the signal, if one was received.
///
/// # Errors
/// The terminal could not be driven, an action did not finish, or the engine task failed.
pub async fn run(mut runtime: Runtime, global: &GlobalArgs) -> Result<ExitCode> {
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
    let (factories, factory_warning) = FactoryStore::load_default();
    runtime
        .warnings
        .extend(factory_warning.map(|err| err.to_string()));
    for warning in &runtime.warnings {
        warn!("{warning}");
    }

    let state_rx = runtime.engine.state_receiver();
    let conversations = runtime.engine.conversation_service();
    let dismiss_tx = runtime.engine.dismiss_sender();
    let signals = ExitSignals::listen(force_exit);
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
            factories,
        },
        signals.exit_requested(),
    )
    .await;
    signals.dashboard_closed();

    let finished = pending.finish(print_wait_notice).await;
    cancel_commands();
    let stopped = engine.stop().await;
    let outcome = ui.and(finished).and(stopped);
    match signals.received() {
        Some(signal) => {
            // The signal decides the exit status. When it came with the terminal being closed,
            // the log is the only place left to report to.
            if let Err(err) = outcome {
                warn!("{err:#}");
                print_error(&err);
            }
            Ok(ExitCode::from(signal.exit_status()))
        }
        None => outcome.map(|()| ExitCode::SUCCESS),
    }
}

/// Ends the process without waiting for anything but the terminal, briefly.
fn force_exit(signal: ExitSignal) {
    warn!(?signal, "exiting without waiting");
    cancel_commands();
    tui::restore_within(FORCED_RESTORE_TIMEOUT);
    thread::sleep(FORCED_KILL_GRACE);
    process::exit(signal.exit_status().into());
}

/// Tells the user, whose dashboard is already closed, why the prompt is not back yet.
fn print_wait_notice() {
    // Nothing to do when stderr is closed.
    let _ = writeln!(
        io::stderr(),
        "Finishing the action in progress (Ctrl+C to quit without waiting)..."
    );
}
