//! `panoptes send`: deliver a message to a live session via the `panoptes` protocol.

use crate::bootstrap::Runtime;
use crate::cli::SendArgs;
use crate::commands::caller::{detect_caller, endpoint_of, named_caller};
use crate::commands::{poll_sessions, print_warnings, resolve_session, write_json, write_stdout};
use anyhow::{Result, bail};
use panoptes_dash_protocol::{SendMessageResult, SessionEndpoint, SessionSnapshot};
use std::io::{self, Write};

/// Reason shown when a provider answers `ok: false` without saying why.
const UNEXPLAINED_FAILURE: &str = "the provider reported a failed delivery";

/// Polls once, resolves the target (and optional sender) session, and sends the message through
/// the target session's provider. Prints a one-line receipt or, with `--json`, the
/// `SendMessageResult`.
///
/// Closed sessions, sessions waiting on a prompt, empty messages, and self-sends are refused
/// before anything is delivered. Every refusal or failed delivery, including a provider
/// answering `ok: false`, prints `Error: …` on stderr, nothing on stdout, and exits with
/// status 1.
///
/// # Errors
/// The session argument is unknown or ambiguous, the send is refused or fails, or writing to
/// stdout failed.
pub async fn run(mut runtime: Runtime, args: &SendArgs) -> Result<()> {
    print_warnings(&runtime.warnings);
    let state = poll_sessions(&mut runtime.engine).await;
    let session = resolve_session(&state.sessions, &args.session_id)?;
    let named = named_caller();
    let from = resolve_sender(
        &state.sessions,
        session,
        args.from.as_deref().or(named.as_deref()),
        || detect_caller(&runtime.engine, &state.sessions),
    )?;
    let answer = runtime
        .engine
        .conversation_service()
        .send_message_from(session, &args.text(), from.as_ref())
        .await?;
    let result = ensure_delivered(answer)?;

    if args.json {
        write_stdout(|w| write_json(w, &result))
    } else {
        write_stdout(|w| write_receipt(w, session, &result))
    }
}

/// The sender named by `--from` or `PANOPTES_SESSION_ID`, or else the one `detect` finds. A
/// session that is found to message itself counts as no sender.
fn resolve_sender(
    sessions: &[SessionSnapshot],
    target: &SessionSnapshot,
    named: Option<&str>,
    detect: impl FnOnce() -> Option<SessionEndpoint>,
) -> Result<Option<SessionEndpoint>> {
    let target = endpoint_of(target);
    let Some(named) = named.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(detect().filter(|sender| *sender != target));
    };
    let sender = endpoint_of(resolve_session(sessions, named)?);
    if sender == target {
        bail!("cannot send a peer message to the same session");
    }
    Ok(Some(sender))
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

    #[test]
    fn a_session_is_never_its_own_sender() {
        let target = session("s1").build();
        let sessions = [target.clone(), session("s2").build()];
        let resolve = |named: Option<&str>, detected: &str| {
            let detected = endpoint_of(&session(detected).build());
            resolve_sender(&sessions, &target, named, || Some(detected))
        };
        assert_eq!(
            resolve(Some("s1"), "s2").unwrap_err().to_string(),
            "cannot send a peer message to the same session"
        );
        assert!(resolve(Some("s9"), "s2").is_err());
        for named in [Some("s2"), Some("  "), None] {
            let sender = resolve(named, "s2").unwrap().unwrap();
            assert_eq!(sender.session_id, "s2");
        }
        assert_eq!(resolve(None, "s1").unwrap(), None);
    }
}
