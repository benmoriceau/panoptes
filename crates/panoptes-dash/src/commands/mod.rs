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

use anyhow::{Context, Result};
use serde::Serialize;
use std::io::{self, BufWriter, StdoutLock, Write};

/// Runs `render` against a buffered, locked stdout and flushes it.
///
/// A closed pipe (`panoptes list | head -1`) is not an error: the reader simply stopped
/// listening.
///
/// # Errors
/// Any other write failure.
pub fn write_stdout<F>(render: F) -> Result<()>
where
    F: FnOnce(&mut BufWriter<StdoutLock<'static>>) -> io::Result<()>,
{
    let mut out = BufWriter::new(io::stdout().lock());
    match render(&mut out).and_then(|()| out.flush()) {
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result.context("failed to write to stdout"),
    }
}

/// Writes `value` as pretty-printed JSON followed by a newline.
///
/// # Errors
/// Serialization or write failure.
pub fn write_json<W: Write, T: Serialize>(w: &mut W, value: &T) -> io::Result<()> {
    serde_json::to_writer_pretty(&mut *w, value)?;
    writeln!(w)
}

/// Prints each startup warning to stderr as `warning: <text>`.
pub fn print_warnings(warnings: &[String]) {
    for warning in warnings {
        eprintln!("warning: {warning}");
    }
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
}
