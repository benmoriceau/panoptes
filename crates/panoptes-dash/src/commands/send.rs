//! `panoptes send`: deliver a message to a live session via the `panoptes` protocol.

use crate::bootstrap::Runtime;
use crate::cli::SendArgs;
use crate::commands::{poll_sessions, print_warnings, resolve_session, write_json, write_stdout};
use anyhow::{Result, anyhow, bail};
use panoptes_dash_core::engine::CommandPolicy;
use panoptes_dash_core::error::SendError;
use panoptes_dash_core::terminal::{CommandRunner, CommandSpec, SystemRunner};
use panoptes_dash_protocol::{SendMessageResult, SessionEndpoint, SessionSnapshot};
use std::io::{self, Write};

/// Reason shown when a provider answers `ok: false` without saying why.
const UNEXPLAINED_FAILURE: &str = "the provider reported a failed delivery";

/// Maximum parent-PID hops inspected when auto-detecting a sending session.
const MAX_ANCESTOR_HOPS: usize = 8;

/// Polls once, resolves the target (and optional sender) session, and sends the message through
/// the target session's provider. Prints a one-line receipt or, with `--json`, the
/// `SendMessageResult`.
///
/// Closed sessions, sessions waiting on a prompt, empty messages, self-sends, and messages that
/// the session would run as a command (without `--allow-command`) are refused before anything is
/// delivered. Every refusal or failed delivery, including a provider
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
    let env_from = std::env::var("PANOPTES_SESSION_ID").ok();
    let from = resolve_sender(
        &state.sessions,
        session,
        args.from.as_deref().or(env_from.as_deref()),
    )?;
    let commands = if args.allow_command {
        CommandPolicy::Allow
    } else {
        CommandPolicy::Refuse
    };
    let answer = runtime
        .engine
        .conversation_service()
        .send_message_from(session, &args.text(), from.as_ref(), commands)
        .await
        .map_err(explain)?;
    let result = ensure_delivered(answer)?;

    if args.json {
        write_stdout(|w| write_json(w, &result))
    } else {
        write_stdout(|w| write_receipt(w, session, &result))
    }
}

/// `err`, with what to do about it where the flags of this command matter.
///
/// Agents read this too, so it says who may decide to use the flag.
fn explain(err: SendError) -> anyhow::Error {
    match err {
        SendError::Command { .. } => anyhow!(
            "{err}. Reword it, or pass --allow-command if the user asked for this exact command"
        ),
        other => other.into(),
    }
}

/// Resolves the sender endpoint from explicit `--from` / `PANOPTES_SESSION_ID`, or falls back
/// to walking ancestor PIDs to attribute session-initiated `panoptes send` calls automatically.
fn resolve_sender(
    sessions: &[SessionSnapshot],
    target: &SessionSnapshot,
    explicit_from: Option<&str>,
) -> Result<Option<SessionEndpoint>> {
    if let Some(raw) = explicit_from.map(str::trim).filter(|s| !s.is_empty()) {
        let sender = resolve_session(sessions, raw)?;
        if sender.agent_id == target.agent_id && sender.session_id == target.session_id {
            bail!("cannot send a peer message to the same session");
        }
        return Ok(Some(SessionEndpoint {
            agent_id: sender.agent_id.clone(),
            session_id: sender.session_id.clone(),
        }));
    }
    let runner = SystemRunner::new();
    Ok(detect_ancestor_sender(
        &runner,
        std::process::id(),
        sessions,
        target,
    ))
}

/// Walks up to [`MAX_ANCESTOR_HOPS`] parent PIDs via `ps` and returns the first open session
/// (other than `target`) owning an ancestor process.
pub(crate) fn detect_ancestor_sender(
    runner: &dyn CommandRunner,
    start_pid: u32,
    sessions: &[SessionSnapshot],
    target: &SessionSnapshot,
) -> Option<SessionEndpoint> {
    if sessions.is_empty() {
        return None;
    }
    let mut current = start_pid;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let ppid = parent_pid(runner, current)?;
        if ppid <= 1 || ppid == current {
            return None;
        }
        if let Some(sender) = sessions.iter().find(|s| {
            s.status.is_open()
                && s.pid == Some(ppid)
                && !(s.agent_id == target.agent_id && s.session_id == target.session_id)
        }) {
            return Some(SessionEndpoint {
                agent_id: sender.agent_id.clone(),
                session_id: sender.session_id.clone(),
            });
        }
        current = ppid;
    }
    None
}

fn parent_pid(runner: &dyn CommandRunner, pid: u32) -> Option<u32> {
    let spec = CommandSpec::new("ps").args(["-o", "ppid=", "-p", &pid.to_string()]);
    let output = runner.run(&spec).ok()?;
    if !output.success {
        return None;
    }
    output.stdout_text().trim().parse::<u32>().ok()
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
    use panoptes_dash_core::terminal::CommandOutput;
    use panoptes_dash_core::terminal::testing::FakeRunner;
    use panoptes_dash_protocol::SessionStatus;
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

    fn ps_tree(pairs: &'static [(u32, u32)]) -> FakeRunner {
        let mut runner = FakeRunner::new();
        for &(pid, ppid) in pairs {
            let pid_str = pid.to_string();
            runner = runner.on(
                move |spec| {
                    spec.program == "ps"
                        && spec.args.last().map(String::as_str) == Some(pid_str.as_str())
                },
                CommandOutput::ok(format!("{ppid}\n")),
            );
        }
        runner
    }

    #[test]
    fn detect_ancestor_sender_finds_grandparent_and_skips_closed_or_self() {
        let runner = ps_tree(&[(500, 400), (400, 300), (300, 1)]);
        let closed = session("closed")
            .pid(400)
            .status(SessionStatus::Close)
            .build();
        let grandparent = session("gp").pid(300).status(SessionStatus::Idle).build();
        let target = session("target")
            .pid(999)
            .status(SessionStatus::Idle)
            .build();

        let detected = detect_ancestor_sender(
            &runner,
            500,
            &[closed, grandparent.clone(), target.clone()],
            &target,
        );
        assert_eq!(
            detected,
            Some(SessionEndpoint {
                agent_id: grandparent.agent_id,
                session_id: grandparent.session_id,
            })
        );

        // If the only matching ancestor is the target itself, no sender is returned.
        let self_only =
            detect_ancestor_sender(&runner, 500, std::slice::from_ref(&target), &target);
        assert_eq!(self_only, None);
    }

    #[test]
    fn resolve_sender_rejects_self_send() {
        let s = session("s1").pid(123).build();
        let err = resolve_sender(std::slice::from_ref(&s), &s, Some("s1")).unwrap_err();
        assert_eq!(
            err.to_string(),
            "cannot send a peer message to the same session"
        );
    }

    #[test]
    fn detect_ancestor_sender_handles_empty_direct_parent_errors_and_loops() {
        let target = session("target").pid(999).build();
        let parent = session("parent").pid(400).build();
        let direct = ps_tree(&[(500, 400)]);
        assert_eq!(detect_ancestor_sender(&direct, 500, &[], &target), None);
        assert_eq!(
            detect_ancestor_sender(&direct, 500, &[parent.clone(), target.clone()], &target),
            Some(SessionEndpoint {
                agent_id: parent.agent_id,
                session_id: parent.session_id,
            })
        );

        let self_loop = ps_tree(&[(500, 500)]);
        assert_eq!(
            detect_ancestor_sender(&self_loop, 500, std::slice::from_ref(&target), &target),
            None
        );

        let init_parent = ps_tree(&[(500, 1)]);
        assert_eq!(
            detect_ancestor_sender(&init_parent, 500, std::slice::from_ref(&target), &target),
            None
        );

        let failing_ps = FakeRunner::new().on_program("ps", CommandOutput::failed("boom"));
        assert_eq!(
            detect_ancestor_sender(&failing_ps, 500, std::slice::from_ref(&target), &target),
            None
        );

        let resolved = resolve_sender(std::slice::from_ref(&target), &target, Some("  ")).unwrap();
        assert!(resolved.is_none() || resolved.as_ref().is_some_and(|e| e.session_id != "target"));
    }
}
