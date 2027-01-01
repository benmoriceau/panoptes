//! One module per subcommand. Each command owns its plain-text renderer, written against
//! `impl Write` so tests can render into a buffer.

mod caller;
pub mod dashboard;
pub mod factory;
mod factory_attach;
mod factory_start;
mod factory_whoami;
pub mod list;
pub mod model;
pub mod restart;
pub mod resume;
pub mod send;
pub mod show;
pub mod start;
pub mod summary;
pub mod title;

mod resolve;

pub use resolve::resolve_session;

use crate::changes::SharedStore;
use crate::factories::FactoryStore;
use crate::tab_groups::TabGroupStore;
use anyhow::{Context, Result, bail};
use panoptes_dash_core::adapter::ModelChoice;
use panoptes_dash_core::display_text::clean_text;
use panoptes_dash_core::engine::DashboardEngine;
use panoptes_dash_protocol::{DashboardState, SessionEndpoint, SessionSnapshot};
use serde::Serialize;
use std::collections::BTreeSet;
use std::io::{self, Write};

/// Polls once for a command that looks sessions up. When a provider did not answer, prints the
/// poll errors to stderr as warnings: they explain why a session of it cannot be found.
async fn poll_sessions(engine: &mut DashboardEngine) -> DashboardState {
    let state = engine.tick_once().await;
    if !engine.providers_without_answer().is_empty() {
        print_warnings(&state.errors);
    }
    state
}

/// Writes what `render` produces to stdout, without terminal control codes.
///
/// A closed pipe (`panoptes list | head -1`) is not an error: the reader simply stopped
/// listening.
///
/// # Errors
/// Any other write failure.
pub fn write_stdout<F>(render: F) -> Result<()>
where
    F: FnOnce(&mut Vec<u8>) -> io::Result<()>,
{
    match write_clean(&mut io::stdout().lock(), render) {
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result.context("failed to write to stdout"),
    }
}

/// Writes what `render` produces to `out`, without terminal control codes. The engine already
/// cleans the text it publishes; this covers every other string a command may print.
fn write_clean<W: Write>(
    out: &mut W,
    render: impl FnOnce(&mut Vec<u8>) -> io::Result<()>,
) -> io::Result<()> {
    let mut text = Vec::new();
    render(&mut text)?;
    out.write_all(clean_text(&String::from_utf8_lossy(&text)).as_bytes())?;
    out.flush()
}

/// Writes `value` as pretty-printed JSON followed by a newline.
///
/// DEL and the C1 controls, which JSON allows raw and a terminal may act on, are escaped like
/// the C0 controls, so nothing in the value is lost.
///
/// # Errors
/// Serialization or write failure.
pub fn write_json<W: Write, T: Serialize>(w: &mut W, value: &T) -> io::Result<()> {
    let json = serde_json::to_string_pretty(value)?;
    let mut rest = json.as_str();
    while let Some(at) = rest.find(|c| matches!(c, '\u{7f}'..='\u{9f}')) {
        let (clean, tail) = rest.split_at(at);
        let mut chars = tail.chars();
        let code = chars.next().map_or(0, u32::from);
        write!(w, "{clean}\\u{code:04x}")?;
        rest = chars.as_str();
    }
    writeln!(w, "{rest}")
}

/// Prints each warning to stderr as `warning: <text>`.
pub fn print_warnings(warnings: &[String]) {
    // Nothing to do when stderr is closed.
    let _ = write_warnings(&mut io::stderr().lock(), warnings);
}

/// Refuses to give one model to sessions of several agents: each has models of its own.
fn check_one_agent(targets: &[&SessionSnapshot], choice: &ModelChoice) -> Result<()> {
    let agents: BTreeSet<&str> = targets.iter().map(|s| s.agent_id.as_str()).collect();
    if *choice != ModelChoice::default() && agents.len() > 1 {
        let agents = Vec::from_iter(agents).join(", ");
        bail!(
            "a model belongs to one agent, but these are sessions of {agents}; add --agent <AGENT>"
        );
    }
    Ok(())
}

/// Forgets what a factory launched `sessions` on once they run on `picked` instead. A failure is
/// only a warning: the sessions have their model.
fn forget_launched_models(sessions: &[SessionEndpoint], picked: &ModelChoice) {
    if *picked == ModelChoice::default() {
        return;
    }
    let (mut factories, _) = FactoryStore::load_default();
    let mut forgotten = false;
    for session in sessions {
        forgotten |= factories.forget_model(session);
    }
    if forgotten && let Err(err) = factories.save() {
        print_warnings(&[err.to_string()]);
    }
}

/// The saved factories and tab groups, with a warning on stderr for each damaged file.
pub fn load_factories() -> (FactoryStore, TabGroupStore) {
    let (factories, factories_warning) = FactoryStore::load_default();
    let (groups, groups_warning) = TabGroupStore::load_default();
    let warnings: Vec<String> = [factories_warning, groups_warning]
        .into_iter()
        .flatten()
        .map(|warning| warning.to_string())
        .collect();
    print_warnings(&warnings);
    (factories, groups)
}

fn write_warnings<W: Write>(w: &mut W, warnings: &[String]) -> io::Result<()> {
    for warning in warnings {
        writeln!(w, "warning: {}", clean_text(warning))?;
    }
    Ok(())
}

/// Prints the error that ends the process to stderr as `Error: <text>`, with its causes.
pub fn print_error(err: &anyhow::Error) {
    // Nothing to do when stderr is closed.
    let _ = write_error(&mut io::stderr().lock(), err);
}

fn write_error<W: Write>(w: &mut W, err: &anyhow::Error) -> io::Result<()> {
    writeln!(w, "Error: {}", clean_text(&format!("{err:?}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::SessionBuilder;

    #[test]
    fn a_model_is_refused_for_sessions_of_several_agents() {
        let alpha = SessionBuilder::new("a").build();
        let beta = SessionSnapshot {
            agent_id: "agent-beta".into(),
            ..alpha.clone()
        };
        let model = ModelChoice::new(Some("opus"), None);
        let mixed = [&alpha, &beta];
        let refused = check_one_agent(&mixed, &model).unwrap_err().to_string();
        assert!(refused.contains("agent-alpha, agent-beta"), "{refused}");
        assert!(check_one_agent(&mixed[..1], &model).is_ok());
        assert!(check_one_agent(&mixed, &ModelChoice::default()).is_ok());
    }

    #[test]
    fn write_json_pretty_prints_with_trailing_newline() {
        let mut buf = Vec::new();
        write_json(&mut buf, &serde_json::json!({ "ok": true })).unwrap();
        assert_eq!(String::from_utf8(buf).unwrap(), "{\n  \"ok\": true\n}\n");
    }

    #[test]
    fn write_json_escapes_the_control_characters_serde_json_leaves_raw() {
        let value = serde_json::json!({ "cwd\u{9b}": "/a\x1b\x7f\u{80}\u{9f}\u{a0}é" });
        let mut buf = Vec::new();
        write_json(&mut buf, &value).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert_eq!(
            out,
            "{\n  \"cwd\\u009b\": \"/a\\u001b\\u007f\\u0080\\u009f\u{a0}é\"\n}\n"
        );
        // Nothing is lost: it decodes to the original.
        let decoded: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(decoded, value);
    }

    #[test]
    fn warnings_are_written_without_control_codes() {
        let mut buf = Vec::new();
        let warnings = ["plugin `x`: bad\x1b]0;OWNED\x07 id\u{9b}".to_string()];
        write_warnings(&mut buf, &warnings).unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "warning: plugin `x`: bad id\n"
        );
    }

    #[test]
    fn errors_are_written_with_their_causes_and_without_control_codes() {
        let err = anyhow::anyhow!("spawn\x1b[2J failed\x07").context("cannot start `x`");
        let mut buf = Vec::new();
        write_error(&mut buf, &err).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(
            out.starts_with("Error: cannot start `x`\n\nCaused by:\n    spawn failed\n"),
            "{out:?}"
        );
    }
}
