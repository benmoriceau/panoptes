//! CLI entrypoint for `panoptes`: parse the command line, install logging and dispatch.

mod bootstrap;
mod changes;
mod cli;
mod commands;
mod control_plane;
mod factories;
mod factory_choice;
mod factory_prompts;
mod format;
mod group_summaries;
mod pending;
mod session_titles;
mod tab_groups;
#[cfg(test)]
mod test_support;
mod text;
mod tui;

use bootstrap::Runtime;
use bootstrap::async_runtime::AsyncRuntime;
use bootstrap::logging::{self, LogSink};
use clap::Parser;
use cli::{Cli, Command};
use std::process::ExitCode;

fn main() -> ExitCode {
    let runtime = match AsyncRuntime::start() {
        Ok(runtime) => runtime,
        Err(err) => {
            commands::print_error(&err);
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run()) {
        Ok(code) => code,
        Err(err) => {
            commands::print_error(&err);
            ExitCode::FAILURE
        }
    }
}

async fn run() -> anyhow::Result<ExitCode> {
    let Cli { command, global } = Cli::parse();

    let dashboard = command.is_none();
    let sink = LogSink::choose(global.log_file.as_deref(), dashboard);
    let log_warnings = logging::init(&sink, logging::directives_from_env().as_deref());
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        command = command.as_ref().map_or("dashboard", Command::name),
        "panoptes starting"
    );

    if let Some(Command::Summary(args)) = &command {
        commands::print_warnings(&log_warnings);
        return commands::summary::run(args).map(|()| ExitCode::SUCCESS);
    }
    if let Some(Command::Factory(args)) = &command
        && !matches!(
            args.action,
            cli::FactoryAction::Start(_)
                | cli::FactoryAction::StartMissing(_)
                | cli::FactoryAction::Ask(_)
                | cli::FactoryAction::Whoami(_)
        )
    {
        commands::print_warnings(&log_warnings);
        return commands::factory::run_offline(args).map(|()| ExitCode::SUCCESS);
    }

    let mut runtime = Runtime::start(&global).await;
    if dashboard {
        // The TUI shows (and logs) its startup warnings; stderr is not visible behind it.
        runtime.warnings.extend(log_warnings);
    } else {
        commands::print_warnings(&log_warnings);
    }

    match command {
        Some(Command::List(args)) => commands::list::run(runtime, &args).await,
        Some(Command::Show(args)) => commands::show::run(runtime, &args).await,
        Some(Command::Send(args)) => commands::send::run(runtime, &args).await,
        Some(Command::Start(args)) => commands::start::run(runtime, &args).await,
        Some(Command::Resume(args)) => commands::resume::run(runtime, &args).await,
        Some(Command::Restart(args)) => commands::restart::run(runtime, &args).await,
        Some(Command::Model(args)) => commands::model::run(runtime, &args).await,
        Some(Command::Summary(_)) => unreachable!("handled before Runtime::start"),
        Some(Command::Title(args)) => commands::title::run(runtime, &args).await,
        Some(Command::Factory(args)) => commands::factory::run_online(runtime, &args).await,
        None => return commands::dashboard::run(runtime, &global).await,
    }
    .map(|()| ExitCode::SUCCESS)
}
