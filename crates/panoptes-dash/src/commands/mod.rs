//! One module per subcommand. Each command owns its plain-text renderer, written against
//! `impl Write` so tests can render into a buffer.

pub mod dashboard;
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

use anyhow::{Context, Result, bail};
use panoptes_dash_core::display_text::{clean_text, is_deceptive};
use panoptes_dash_core::engine::DashboardEngine;
use panoptes_dash_protocol::{DashboardState, ProviderManifest};
use serde::Serialize;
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

/// Checks that one of `providers` is the one named `agent_id`: a mistyped name must not look like
/// a provider that has nothing to show.
fn require_provider(providers: &[ProviderManifest], agent_id: &str) -> Result<()> {
    if providers.iter().any(|p| p.agent_id == agent_id) {
        return Ok(());
    }
    let known: Vec<&str> = providers.iter().map(|p| p.agent_id.as_str()).collect();
    bail!(
        "Provider '{agent_id}' does not exist (available: {})",
        known.join(", ")
    );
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
/// the C0 controls, as are invisible characters that make text look like something else. Nothing
/// in the value is lost.
///
/// # Errors
/// Serialization or write failure.
pub fn write_json<W: Write, T: Serialize>(w: &mut W, value: &T) -> io::Result<()> {
    let json = serde_json::to_string_pretty(value)?;
    let mut rest = json.as_str();
    while let Some(at) = rest.find(|c| matches!(c, '\u{7f}'..='\u{9f}') || is_deceptive(c)) {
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
    fn write_json_escapes_characters_that_disguise_text() {
        let value = serde_json::json!({ "cwd": "/a\u{202E}b\u{FEFF} 👩\u{200D}💻" });
        let mut buf = Vec::new();
        write_json(&mut buf, &value).unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains("\"/a\\u202eb\\ufeff 👩\u{200D}💻\""), "{out}");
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
