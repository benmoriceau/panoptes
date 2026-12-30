//! Command-line interface definition (clap derive).
//!
//! The flags and subcommands are documented in the bundled `panoptes` agent skill, so their
//! names, defaults and help texts are part of the user-facing contract.

use clap::{Args, CommandFactory, Parser, Subcommand};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;
use thiserror::Error;

/// Lowest refresh interval accepted from `--interval-ms`; smaller values are raised to it.
pub const MIN_INTERVAL_MS: u64 = 100;

/// Parsed command line.
#[derive(Debug, Parser)]
#[command(
    name = "panoptes",
    version,
    about = "Real-time CLI monitoring dashboard for multi-agent coding sessions"
)]
pub struct Cli {
    /// Subcommand to run; `None` opens the interactive dashboard.
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Options accepted by every subcommand.
    #[command(flatten)]
    pub global: GlobalArgs,
}

impl Cli {
    /// Parses the command line of this process. Prints the help, the version or the usage error
    /// and exits when there is nothing to run.
    pub fn from_env() -> Self {
        Self::try_from_args(std::env::args_os()).unwrap_or_else(|err| err.exit())
    }

    /// Parses `args`, the program's name first.
    ///
    /// [`Parser::try_parse_from`] alone keeps the values of a repeatable global option from the
    /// innermost subcommand it was given to, and drops those given before it.
    fn try_from_args<T: Into<OsString>>(
        args: impl IntoIterator<Item = T>,
    ) -> Result<Self, clap::Error> {
        let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
        let mut cli = Self::try_parse_from(&args)?;
        let (plugins, provider_dirs) = globals_before_subcommands(args)?
            .into_iter()
            .map(|level| (level.plugins, level.provider_dirs))
            .unzip();
        cli.global.plugins = joined(plugins, cli.global.plugins);
        cli.global.provider_dirs = joined(provider_dirs, cli.global.provider_dirs);
        Ok(cli)
    }
}

/// A command line up to the next subcommand.
#[derive(Debug, Parser)]
struct Level {
    #[command(flatten)]
    global: GlobalArgs,

    #[command(subcommand)]
    rest: Option<Rest>,
}

/// The name of a subcommand and what follows it, not parsed.
#[derive(Debug, Subcommand)]
enum Rest {
    #[command(external_subcommand)]
    Args(Vec<OsString>),
}

/// The global options of a valid command line `args` given before each of its subcommands,
/// outermost first.
fn globals_before_subcommands(mut args: Vec<OsString>) -> Result<Vec<GlobalArgs>, clap::Error> {
    let root = Cli::command();
    let mut command = Some(&root);
    let mut levels = Vec::new();
    while command.is_some_and(clap::Command::has_subcommands) {
        let level = Level::try_parse_from(&args)?;
        levels.push(level.global);
        args = level.rest.map_or_else(Vec::new, |Rest::Args(rest)| rest);
        command = command
            .zip(args.first())
            .and_then(|(command, name)| command.find_subcommand(name));
    }
    Ok(levels)
}

/// The values of an option given at each of `levels`, then the `innermost` ones, which can be
/// those of the last level that has some.
fn joined<T: PartialEq>(mut levels: Vec<Vec<T>>, innermost: Vec<T>) -> Vec<T> {
    levels.retain(|values| !values.is_empty());
    if levels.last() != Some(&innermost) {
        levels.push(innermost);
    }
    levels.into_iter().flatten().collect()
}

/// Options shared by the dashboard and every subcommand (`global = true`).
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct GlobalArgs {
    /// Dashboard refresh interval in milliseconds (default: 1000ms / 1s)
    #[arg(long, global = true, default_value_t = 1000)]
    pub interval_ms: u64,

    /// Include recently closed sessions modified within N hours (0 disables history scan)
    #[arg(long, global = true, default_value_t = 24)]
    pub recent_hours: u64,

    /// Attach a 3rd-party stdio JSON-RPC 2.0 plugin executable/command (repeatable)
    #[arg(long = "plugin", global = true)]
    pub plugins: Vec<String>,

    /// Override a built-in provider's state directory as AGENT_ID=DIR (repeatable)
    #[arg(
        long = "provider-dir",
        global = true,
        value_name = "AGENT_ID=DIR",
        value_parser = parse_provider_dir
    )]
    pub provider_dirs: Vec<(String, PathBuf)>,

    /// Don't check remaining account quotas (the dashboard otherwise asks each provider's usage service at launch, then every 30s)
    #[arg(long, global = true)]
    pub no_quota: bool,

    /// Append logs to this file (default: panoptes.log in the per-user state directory for the dashboard, stderr for subcommands)
    #[arg(long, global = true, value_name = "PATH")]
    pub log_file: Option<PathBuf>,
}

impl GlobalArgs {
    /// `--interval-ms`, raised to [`MIN_INTERVAL_MS`].
    pub fn effective_interval_ms(&self) -> u64 {
        self.interval_ms.max(MIN_INTERVAL_MS)
    }

    /// Poll interval handed to the dashboard engine.
    pub fn poll_interval(&self) -> Duration {
        Duration::from_millis(self.effective_interval_ms())
    }

    /// Provider state-directory overrides keyed by `agent_id`. Later entries win on duplicate keys.
    pub fn provider_dir_map(&self) -> BTreeMap<String, PathBuf> {
        self.provider_dirs.iter().cloned().collect()
    }
}

/// An invalid `--provider-dir` value.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("expected AGENT_ID=DIR with a non-empty agent id and directory path")]
pub struct InvalidProviderDir;

fn parse_provider_dir(raw: &str) -> Result<(String, PathBuf), InvalidProviderDir> {
    let Some((agent_id, dir)) = raw.split_once('=') else {
        return Err(InvalidProviderDir);
    };
    let agent_id = agent_id.trim();
    if agent_id.is_empty() || dir.is_empty() || agent_id.chars().any(char::is_whitespace) {
        return Err(InvalidProviderDir);
    }
    Ok((agent_id.to_string(), PathBuf::from(dir)))
}

/// Subcommands. Their doc comments are the `--help` summaries.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// Print current sessions once and exit
    List(ListArgs),
    /// Print the full conversation transcript for a session (accepts full ID or unique prefix)
    Show(ShowArgs),
    /// Send a message or follow-up instruction to an active session (accepts full ID or unique prefix)
    Send(SendArgs),
    /// Start a new session for a coding-agent provider
    Start(StartArgs),
    /// Reopen a closed session with its agent's resume command (accepts full ID or unique prefix)
    Resume(ResumeArgs),
    /// Restart one session (or all active sessions with --all), optionally switching model
    Restart(RestartArgs),
    /// Switch the model of one or all sessions, or list available models for a provider
    Model(ModelArgs),
    /// Read, update, or clear a group's persistent control-plane status summary
    Summary(SummaryArgs),
    /// Read, set, or clear a session's concise functional title (max 5 words)
    Title(TitleArgs),
}

impl Command {
    /// The subcommand's name as typed on the command line.
    pub fn name(&self) -> &'static str {
        match self {
            Self::List(_) => "list",
            Self::Show(_) => "show",
            Self::Send(_) => "send",
            Self::Start(_) => "start",
            Self::Resume(_) => "resume",
            Self::Restart(_) => "restart",
            Self::Model(_) => "model",
            Self::Summary(_) => "summary",
            Self::Title(_) => "title",
        }
    }
}

// The argument structs below deliberately carry no `///` doc comment: clap would use it as the
// subcommand's `about` text in place of the variant's.

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ListArgs {
    /// Output full DashboardState as JSON
    #[arg(long)]
    pub json: bool,

    /// Omit closed sessions (`close`)
    #[arg(long)]
    pub active_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ShowArgs {
    /// Session ID or unique prefix
    pub session_id: String,

    /// Output SessionConversation as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SendArgs {
    /// Session ID or unique prefix
    pub session_id: String,

    /// Instruction / message text to send
    #[arg(required = true, num_args = 1..)]
    pub message: Vec<String>,

    /// Sender session ID or unique prefix (defaults to PANOPTES_SESSION_ID; recorded as a panoptes peer link)
    #[arg(long, value_name = "SESSION_ID")]
    pub from: Option<String>,

    /// Send the message even if the session would run it as a command, because it starts with `!`
    /// or `/`. Such messages are refused otherwise
    #[arg(long)]
    pub allow_command: bool,

    /// Output SendMessageResult as JSON
    #[arg(long)]
    pub json: bool,
}

impl SendArgs {
    /// The message words joined with single spaces, as typed on the command line.
    pub fn text(&self) -> String {
        self.message.join(" ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct StartArgs {
    /// Provider agent_id to start (e.g. a built-in provider or plugin agent_id)
    pub agent_id: String,

    /// Working directory for the new session (defaults to the current directory)
    #[arg(long, value_name = "DIR")]
    pub cwd: Option<PathBuf>,

    /// Optional initial prompt to pass when starting the session
    #[arg(long, value_name = "TEXT")]
    pub prompt: Option<String>,

    /// Optional model identifier or alias to launch the session with
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,

    /// Output StartSessionResult as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ResumeArgs {
    /// Session ID or unique prefix of a closed session
    pub session_id: String,

    /// Optional model identifier or alias to pass when reopening the session
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,

    /// Output ResumeSessionResult as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct RestartArgs {
    /// Session ID or unique prefix (omit when using --all)
    #[arg(required_unless_present = "all", conflicts_with = "all")]
    pub session_id: Option<String>,

    /// Restart all open restart-capable sessions (optionally filtered by --agent or --group)
    #[arg(long)]
    pub all: bool,

    // `requires` alone does not refuse `restart <SESSION_ID> --agent …`: clap drops the
    // requirement when the required argument conflicts with one that is present.
    /// With --all, only restart sessions belonging to this provider agent_id
    #[arg(
        long,
        value_name = "AGENT_ID",
        requires = "all",
        conflicts_with = "session_id"
    )]
    pub agent: Option<String>,

    /// With --all, only restart sessions in this tab group (matched ignoring ASCII case)
    #[arg(
        long,
        value_name = "GROUP",
        requires = "all",
        conflicts_with = "session_id"
    )]
    pub group: Option<String>,

    /// Optional model identifier or alias to pass when reopening
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,

    /// Output result(s) as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ModelArgs {
    /// List available models for the given provider agent_id
    #[arg(long, value_name = "AGENT_ID", conflicts_with_all = ["session_id", "all", "model", "restart"])]
    pub list: Option<String>,

    /// Session ID or unique prefix (omit when using --all or --list)
    #[arg(
        required_unless_present_any = ["all", "list"],
        conflicts_with_all = ["all", "list"]
    )]
    pub session_id: Option<String>,

    /// Switch the model of all open eligible sessions (optionally filtered by --agent or --group)
    #[arg(long, conflicts_with = "list")]
    pub all: bool,

    // The conflicts are needed next to `requires`, as in `RestartArgs`.
    /// With --all, only update sessions belonging to this provider agent_id
    #[arg(
        long,
        value_name = "AGENT_ID",
        requires = "all",
        conflicts_with_all = ["session_id", "list"]
    )]
    pub agent: Option<String>,

    /// With --all, only update sessions in this tab group (matched ignoring ASCII case)
    #[arg(
        long,
        value_name = "GROUP",
        requires = "all",
        conflicts_with_all = ["session_id", "list"]
    )]
    pub group: Option<String>,

    /// Restart each target session with `--model=<MODEL>` instead of live-switching via `/model`
    #[arg(long, conflicts_with = "list")]
    pub restart: bool,

    /// Model identifier or alias to select
    #[arg(
        long = "set",
        short = 'm',
        value_name = "MODEL",
        required_unless_present = "list"
    )]
    pub model: Option<String>,

    /// Output result(s) as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SummaryArgs {
    /// Summary operation to perform
    #[command(subcommand)]
    pub action: SummaryAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum SummaryAction {
    /// Persist the control plane's concise status summary for a group
    Set(SummarySetArgs),
    /// Read the persisted summary for one group (or all groups if omitted)
    Get(SummaryGetArgs),
    /// Clear the persisted summary for a group
    Clear(SummaryClearArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SummarySetArgs {
    /// Tab group name (matched ignoring ASCII case)
    pub group: String,

    /// Ongoing action bullet line (repeatable; omit if nothing is currently active)
    #[arg(long = "action", short = 'a', value_name = "TEXT")]
    pub actions: Vec<String>,

    /// Idle session(s) line placed at the end of the bullet list (e.g. "worker-a1, worker-b2" or "none")
    #[arg(long = "idle", value_name = "SESSIONS")]
    pub idle: Option<String>,

    /// Optional free-form status text (each line becomes a bullet; prefer --action/--idle)
    #[arg(
        required_unless_present_any = ["actions", "idle"],
        conflicts_with_all = ["actions", "idle"],
        num_args = 1..
    )]
    pub status: Vec<String>,

    /// Output the saved summary record as JSON
    #[arg(long)]
    pub json: bool,
}

impl SummarySetArgs {
    /// Builds the summary text from either `--action`/`--idle` flags or positional text.
    pub fn text(&self) -> String {
        if !self.actions.is_empty() || self.idle.is_some() {
            crate::group_summaries::GroupSummaryStore::build_bullet_summary(
                &self.actions,
                self.idle.as_deref(),
            )
        } else {
            self.status.join(" ")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SummaryGetArgs {
    /// Tab group name (omit to list all persisted group summaries)
    pub group: Option<String>,

    /// Output summary record(s) as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct SummaryClearArgs {
    /// Tab group name (matched ignoring ASCII case)
    pub group: String,

    /// Output result as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct TitleArgs {
    /// Action to perform on a session's functional title
    #[command(subcommand)]
    pub command: TitleCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum TitleCommand {
    /// Set a concise functional title (max 5 words) for a session
    Set(TitleSetArgs),
    /// Print the current title for a session
    Get(TitleGetArgs),
    /// Clear a persisted title override for a session
    Clear(TitleClearArgs),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct TitleSetArgs {
    /// Target session ID (full ID or unique prefix)
    pub session_id: String,

    /// Concise functional title describing what this session does (max 5 words)
    #[arg(required = true, num_args = 1..)]
    pub title: Vec<String>,

    /// Output the result as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct TitleGetArgs {
    /// Target session ID (full ID or unique prefix)
    pub session_id: String,

    /// Output the title record as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct TitleClearArgs {
    /// Target session ID (full ID or unique prefix)
    pub session_id: String,

    /// Output result as JSON
    #[arg(long)]
    pub json: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    fn try_parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_from_args(std::iter::once("panoptes").chain(args.iter().copied()))
    }

    fn parse(args: &[&str]) -> Cli {
        try_parse(args).unwrap_or_else(|err| panic!("failed to parse {args:?}: {err}"))
    }

    #[test]
    fn clap_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn no_subcommand_opens_the_dashboard_with_default_options() {
        let cli = parse(&[]);
        assert_eq!(cli.command, None);
        assert_eq!(
            cli.global,
            GlobalArgs {
                interval_ms: 1000,
                recent_hours: 24,
                plugins: Vec::new(),
                provider_dirs: Vec::new(),
                no_quota: false,
                log_file: None,
            }
        );
    }

    #[rstest]
    #[case::list(&["list"], Command::List(ListArgs { json: false, active_only: false }))]
    #[case::list_json_active(
        &["list", "--json", "--active-only"],
        Command::List(ListArgs { json: true, active_only: true })
    )]
    #[case::show(
        &["show", "abc123"],
        Command::Show(ShowArgs { session_id: "abc123".into(), json: false })
    )]
    #[case::show_json(
        &["show", "abc123", "--json"],
        Command::Show(ShowArgs { session_id: "abc123".into(), json: true })
    )]
    #[case::send_words(
        &["send", "abc123", "Add", "more", "tests", "--json"],
        Command::Send(SendArgs {
            session_id: "abc123".into(),
            message: vec!["Add".into(), "more".into(), "tests".into()],
            from: None,
            allow_command: false,
            json: true,
        })
    )]
    #[case::send_command(
        &["send", "abc123", "/compact", "--allow-command"],
        Command::Send(SendArgs {
            session_id: "abc123".into(),
            message: vec!["/compact".into()],
            from: None,
            allow_command: true,
            json: false,
        })
    )]
    #[case::send_with_from(
        &["send", "--from", "sender-1", "abc123", "Check", "CI"],
        Command::Send(SendArgs {
            session_id: "abc123".into(),
            message: vec!["Check".into(), "CI".into()],
            from: Some("sender-1".into()),
            allow_command: false,
            json: false,
        })
    )]
    #[case::send_with_from_equals(
        &["send", "--from=sender-1", "abc123", "Ping"],
        Command::Send(SendArgs {
            session_id: "abc123".into(),
            message: vec!["Ping".into()],
            from: Some("sender-1".into()),
            allow_command: false,
            json: false,
        })
    )]
    #[case::start(
        &["start", "demo-agent", "--cwd", "/tmp/work", "--prompt", "Audit", "--json"],
        Command::Start(StartArgs {
            agent_id: "demo-agent".into(),
            cwd: Some(PathBuf::from("/tmp/work")),
            prompt: Some("Audit".into()),
            model: None,
            json: true,
        })
    )]
    #[case::resume(
        &["resume", "abc123"],
        Command::Resume(ResumeArgs { session_id: "abc123".into(), model: None, json: false })
    )]
    #[case::resume_json(
        &["resume", "abc123", "--json"],
        Command::Resume(ResumeArgs { session_id: "abc123".into(), model: None, json: true })
    )]
    #[case::restart_single(
        &["restart", "abc123", "--model", "opus"],
        Command::Restart(RestartArgs {
            session_id: Some("abc123".into()),
            all: false,
            agent: None,
            group: None,
            model: Some("opus".into()),
            json: false,
        })
    )]
    #[case::restart_all(
        &["restart", "--all", "--agent", "claude-code", "--model", "opus", "--json"],
        Command::Restart(RestartArgs {
            session_id: None,
            all: true,
            agent: Some("claude-code".into()),
            group: None,
            model: Some("opus".into()),
            json: true,
        })
    )]
    #[case::model_list(
        &["model", "--list", "claude-code", "--json"],
        Command::Model(ModelArgs {
            list: Some("claude-code".into()),
            session_id: None,
            all: false,
            agent: None,
            group: None,
            restart: false,
            model: None,
            json: true,
        })
    )]
    #[case::model_all(
        &["model", "--all", "--set", "opus", "--restart"],
        Command::Model(ModelArgs {
            list: None,
            session_id: None,
            all: true,
            agent: None,
            group: None,
            restart: true,
            model: Some("opus".into()),
            json: false,
        })
    )]
    #[case::summary_set(
        &["summary", "set", "Backend", "Coordinating", "2", "workers", "--json"],
        Command::Summary(SummaryArgs {
            action: SummaryAction::Set(SummarySetArgs {
                group: "Backend".into(),
                actions: Vec::new(),
                idle: None,
                status: vec!["Coordinating".into(), "2".into(), "workers".into()],
                json: true,
            })
        })
    )]
    #[case::summary_set_structured(
        &[
            "summary",
            "set",
            "Backend",
            "--action",
            "worker-a1: auth refactor",
            "--action",
            "worker-b2: running tests",
            "--idle",
            "worker-c3",
        ],
        Command::Summary(SummaryArgs {
            action: SummaryAction::Set(SummarySetArgs {
                group: "Backend".into(),
                actions: vec![
                    "worker-a1: auth refactor".into(),
                    "worker-b2: running tests".into(),
                ],
                idle: Some("worker-c3".into()),
                status: Vec::new(),
                json: false,
            })
        })
    )]
    #[case::summary_set_idle_only(
        &["summary", "set", "Backend", "--idle", "worker-a1, worker-b2"],
        Command::Summary(SummaryArgs {
            action: SummaryAction::Set(SummarySetArgs {
                group: "Backend".into(),
                actions: Vec::new(),
                idle: Some("worker-a1, worker-b2".into()),
                status: Vec::new(),
                json: false,
            })
        })
    )]
    #[case::summary_get(
        &["summary", "get", "Backend"],
        Command::Summary(SummaryArgs {
            action: SummaryAction::Get(SummaryGetArgs {
                group: Some("Backend".into()),
                json: false,
            })
        })
    )]
    #[case::summary_clear(
        &["summary", "clear", "Backend", "--json"],
        Command::Summary(SummaryArgs {
            action: SummaryAction::Clear(SummaryClearArgs {
                group: "Backend".into(),
                json: true,
            })
        })
    )]
    fn parses_subcommand(#[case] args: &[&str], #[case] expected: Command) {
        let command = parse(args).command;
        assert_eq!(command.as_ref().map(Command::name), Some(args[0]));
        assert_eq!(command, Some(expected));
    }

    #[rstest]
    #[case::show_without_id(&["show"])]
    #[case::send_without_message(&["send", "abc123"])]
    #[case::send_without_anything(&["send"])]
    #[case::start_without_agent(&["start"])]
    #[case::resume_without_id(&["resume"])]
    #[case::restart_one_of_an_agent(&["restart", "abc123", "--agent", "claude-code"])]
    #[case::restart_one_of_a_group(&["restart", "abc123", "--group", "Backend"])]
    #[case::model_of_one_of_a_group(&["model", "abc123", "--set", "opus", "--group", "Backend"])]
    #[case::model_list_of_a_group(&["model", "--list", "claude-code", "--group", "Backend"])]
    #[case::unknown_subcommand(&["frobnicate"])]
    #[case::removed_serve_subcommand(&["serve"])]
    #[case::removed_port_option(&["--port", "4747"])]
    #[case::removed_no_server_option(&["--no-server"])]
    #[case::removed_api_send_option(&["--allow-api-send"])]
    #[case::negative_interval(&["--interval-ms", "-5"])]
    #[case::no_quota_takes_no_value(&["--no-quota=false"])]
    #[case::provider_dir_missing_eq(&["--provider-dir", "agent-a"])]
    #[case::provider_dir_empty_id(&["--provider-dir", "=/tmp/a"])]
    #[case::provider_dir_empty_path(&["--provider-dir", "agent-a="])]
    fn rejects_invalid_command_line(#[case] args: &[&str]) {
        assert!(try_parse(args).is_err(), "{args:?} should not parse");
    }

    #[rstest]
    #[case::before(&["--plugin", "a", "--plugin", "b", "list"], &["a", "b"])]
    #[case::after(&["list", "--plugin", "a", "--plugin", "b"], &["a", "b"])]
    #[case::around(&["--plugin", "a", "list", "--plugin", "b"], &["a", "b"])]
    #[case::around_a_nested_subcommand(
        &["--plugin", "a", "title", "--plugin", "b", "get", "id", "--plugin", "c"],
        &["a", "b", "c"]
    )]
    #[case::before_a_nested_subcommand(
        &["--plugin", "a", "summary", "--plugin", "b", "get"],
        &["a", "b"]
    )]
    #[case::the_same_twice(&["--plugin", "a", "list", "--plugin", "a"], &["a"])]
    #[case::in_a_message(&["--plugin", "a", "send", "id", "--", "--plugin", "b"], &["a"])]
    #[case::dashboard(&["--plugin", "a", "--plugin", "b"], &["a", "b"])]
    fn plugins_are_kept_wherever_they_are_given(#[case] args: &[&str], #[case] plugins: &[&str]) {
        assert_eq!(parse(args).global.plugins, plugins);
    }

    /// For the same agent, the directory given last wins.
    #[test]
    fn provider_dirs_are_kept_wherever_they_are_given() {
        let dir = "--provider-dir";
        let cli = parse(&[dir, "a=/1", dir, "b=/2", "list", dir, "a=/3"]);
        let dirs = cli.global.provider_dir_map();
        let expected = [("a", "/3"), ("b", "/2")];
        assert_eq!(
            dirs,
            expected.map(|(id, dir)| (id.into(), dir.into())).into()
        );
    }

    #[test]
    fn global_options_are_accepted_after_the_subcommand() {
        let cli = parse(&[
            "list",
            "--interval-ms",
            "500",
            "--recent-hours",
            "0",
            "--plugin",
            "p1",
            "--plugin",
            "p2",
            "--provider-dir",
            "agent-a=/tmp/a",
            "--provider-dir",
            "agent-b=/tmp/b",
            "--no-quota",
            "--log-file",
            "/tmp/c.log",
        ]);
        assert_eq!(
            cli.command,
            Some(Command::List(ListArgs {
                json: false,
                active_only: false
            }))
        );
        assert_eq!(
            cli.global,
            GlobalArgs {
                interval_ms: 500,
                recent_hours: 0,
                plugins: vec!["p1".into(), "p2".into()],
                provider_dirs: vec![
                    ("agent-a".into(), PathBuf::from("/tmp/a")),
                    ("agent-b".into(), PathBuf::from("/tmp/b")),
                ],
                no_quota: true,
                log_file: Some(PathBuf::from("/tmp/c.log")),
            }
        );
        assert_eq!(
            cli.global.provider_dir_map(),
            BTreeMap::from([
                ("agent-a".into(), PathBuf::from("/tmp/a")),
                ("agent-b".into(), PathBuf::from("/tmp/b")),
            ])
        );
    }

    #[test]
    fn global_options_are_accepted_before_the_subcommand() {
        let cli = parse(&["--recent-hours", "3", "--log-file", "/tmp/c.log", "list"]);
        assert_eq!(cli.global.recent_hours, 3);
        assert_eq!(cli.global.log_file, Some(PathBuf::from("/tmp/c.log")));
    }

    #[test]
    fn no_quota_applies_to_the_dashboard_without_a_subcommand() {
        let cli = parse(&["--no-quota"]);
        assert_eq!(cli.command, None);
        assert!(cli.global.no_quota);
    }

    #[rstest]
    #[case::below_minimum(5, 100)]
    #[case::at_minimum(100, 100)]
    #[case::above_minimum(1500, 1500)]
    fn interval_is_clamped_to_minimum(#[case] requested: u64, #[case] effective: u64) {
        let global = parse(&["--interval-ms", &requested.to_string()]).global;
        assert_eq!(global.effective_interval_ms(), effective);
        assert_eq!(global.poll_interval(), Duration::from_millis(effective));
    }

    #[test]
    fn send_text_joins_words_with_single_spaces() {
        let cli = parse(&["send", "abc", "fix", "the", "bug"]);
        let Some(Command::Send(args)) = cli.command else {
            panic!("expected send");
        };
        assert_eq!(args.text(), "fix the bug");
    }
}
