//! `panoptes send`: deliver a message to a live session.

use crate::bootstrap::Runtime;
use crate::cli::SendArgs;
use crate::commands::{print_warnings, resolve_session, write_json, write_stdout};
use anyhow::{Result, bail};
use panoptes_dash_protocol::{SendMessageResult, SessionSnapshot};
use std::io::{self, Write};

/// Reason shown when a provider answers `ok: false` without saying why.
const UNEXPLAINED_FAILURE: &str = "the provider reported a failed delivery";

/// Polls once, resolves the session argument and sends the message through the session's
/// provider. Prints a one-line receipt or, with `--json`, the `SendMessageResult`.
///
/// Closed sessions, sessions waiting on a prompt and empty messages are refused by the core
/// before anything is delivered. Every refusal or failed delivery, including a provider
/// answering `ok: false`, prints `Error: …` on stderr, nothing on stdout, and exits with
/// status 1.
///
/// # Errors
/// The session argument is unknown or ambiguous, the send is refused or fails, or writing to
/// stdout failed.
pub async fn run(mut runtime: Runtime, args: &SendArgs) -> Result<()> {
    print_warnings(&runtime.warnings);
    let state = runtime.engine.tick_once().await;
    let session = resolve_session(&state.sessions, &args.session_id)?;
    let answer = runtime
        .engine
        .conversation_service()
        .send_message(session, &args.text())
        .await?;
    let result = ensure_delivered(answer)?;

    if args.json {
        write_stdout(|w| write_json(w, &result))
    } else {
        write_stdout(|w| write_receipt(w, session, &result))
    }
}

/// Passes a successful delivery through and turns `ok: false` into an error.
///
/// The engine already reports `ok: false` as a delivery error; this keeps the command from
/// ever printing a receipt for an undelivered message.
///
/// # Errors
/// `delivery failed: <reason>` when `result.ok` is false.
pub fn ensure_delivered(result: SendMessageResult) -> Result<SendMessageResult> {
    if !result.ok {
        let reason = result.delivery.as_deref().unwrap_or(UNEXPLAINED_FAILURE);
        bail!("delivery failed: {reason}");
    }
    Ok(result)
}

/// `Sent message to <peer or id> (<id>)[ via <delivery>]`.
///
/// # Errors
/// Write failure.
pub fn write_receipt<W: Write>(
    w: &mut W,
    session: &SessionSnapshot,
    result: &SendMessageResult,
) -> io::Result<()> {
    let label = session.peer_name.as_deref().unwrap_or(&session.session_id);
    let via = result
        .delivery
        .as_deref()
        .map(|d| format!(" via {d}"))
        .unwrap_or_default();
    writeln!(w, "Sent message to {label} ({}){via}", session.session_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::session;
    use rstest::rstest;

    #[rstest]
    #[case::peer_and_delivery(
        Some("worker"),
        Some("tmux"),
        "Sent message to worker (s1) via tmux\n"
    )]
    #[case::no_peer_name(None, Some("tmux"), "Sent message to s1 (s1) via tmux\n")]
    #[case::no_delivery_detail(Some("worker"), None, "Sent message to worker (s1)\n")]
    fn receipt(#[case] peer: Option<&str>, #[case] delivery: Option<&str>, #[case] expected: &str) {
        let mut s = session("s1").build();
        s.peer_name = peer.map(str::to_string);
        let result = SendMessageResult {
            ok: true,
            delivery: delivery.map(str::to_string),
        };
        let mut buf = Vec::new();
        write_receipt(&mut buf, &s, &result).unwrap();
        assert_eq!(String::from_utf8(buf).unwrap(), expected);
    }

    fn answer(ok: bool, delivery: Option<&str>) -> SendMessageResult {
        SendMessageResult {
            ok,
            delivery: delivery.map(str::to_string),
        }
    }

    #[rstest]
    #[case::with_detail(Some("tmux %3"))]
    #[case::without_detail(None)]
    fn successful_delivery_is_passed_through(#[case] delivery: Option<&str>) {
        let result = answer(true, delivery);
        assert_eq!(ensure_delivered(result.clone()).unwrap(), result);
    }

    #[rstest]
    #[case::with_reason(Some("pane is gone"), "delivery failed: pane is gone")]
    #[case::without_reason(None, "delivery failed: the provider reported a failed delivery")]
    fn failed_delivery_is_an_error(#[case] delivery: Option<&str>, #[case] expected: &str) {
        let err = ensure_delivered(answer(false, delivery)).unwrap_err();
        assert_eq!(err.to_string(), expected);
    }
}
