//! `panoptes resume`: reopen a closed session through its provider.

use crate::bootstrap::Runtime;
use crate::cli::ResumeArgs;
use crate::commands::{
    forget_launched_models, load_factories, poll_sessions, print_warnings, resolve_session,
    write_json, write_stdout,
};
use anyhow::Result;
use panoptes_dash_core::adapter::ModelChoice;
use panoptes_dash_protocol::{ResumeSessionResult, SessionEndpoint, SessionSnapshot};
use std::io::{self, Write};

/// Polls once, resolves the session argument and asks the session's provider to resume it
/// (typically in a new terminal tab). Prints a one-line receipt or, with `--json`, the
/// `ResumeSessionResult`.
///
/// Only closed sessions that a resume-capable provider reported itself can be resumed. Every
/// refusal or failure, including a provider answering `ok: false` (which the core reports as a
/// failed resume), prints `Error: …` on stderr, nothing on stdout, and exits with status 1.
///
/// # Errors
/// The session argument is unknown or ambiguous, the session is still running, its provider
/// cannot resume it, the resume fails, or writing to stdout failed.
pub async fn run(mut runtime: Runtime, args: &ResumeArgs) -> Result<()> {
    print_warnings(&runtime.warnings);
    let state = poll_sessions(&mut runtime.engine).await;
    let session = resolve_session(&state.sessions, &args.session_id)?;
    let endpoint = SessionEndpoint {
        agent_id: session.agent_id.clone(),
        session_id: session.session_id.clone(),
    };
    let picked = ModelChoice::new(args.model.as_deref(), args.effort.as_deref());
    let (factories, groups) = load_factories();
    let reopen = factories.reopen_options(&groups, &endpoint, &picked);
    let result = runtime
        .engine
        .conversation_service()
        .resume_session(&endpoint, &reopen, None)
        .await?;
    forget_launched_models(&[endpoint], &picked);

    if args.json {
        write_stdout(|w| write_json(w, &result))
    } else {
        write_stdout(|w| write_receipt(w, session, &result))
    }
}

/// `Resumed <peer or id> (<id>)[ via <launch>]`.
///
/// # Errors
/// Write failure.
pub fn write_receipt<W: Write>(
    w: &mut W,
    session: &SessionSnapshot,
    result: &ResumeSessionResult,
) -> io::Result<()> {
    let label = session.peer_name.as_deref().unwrap_or(&session.session_id);
    let via = result
        .launch
        .as_deref()
        .map(|launch| format!(" via {launch}"))
        .unwrap_or_default();
    writeln!(w, "Resumed {label} ({}){via}", session.session_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::session;
    use rstest::rstest;

    #[rstest]
    #[case::peer_and_launch(
        Some("worker"),
        Some("iTerm2 tab"),
        "Resumed worker (s1) via iTerm2 tab\n"
    )]
    #[case::no_peer_name(None, Some("tmux"), "Resumed s1 (s1) via tmux\n")]
    #[case::no_launch_detail(Some("worker"), None, "Resumed worker (s1)\n")]
    fn receipt(#[case] peer: Option<&str>, #[case] launch: Option<&str>, #[case] expected: &str) {
        let mut s = session("s1").build();
        s.peer_name = peer.map(str::to_string);
        let result = ResumeSessionResult {
            ok: true,
            launch: launch.map(str::to_string),
        };
        let mut buf = Vec::new();
        write_receipt(&mut buf, &s, &result).unwrap();
        assert_eq!(String::from_utf8(buf).unwrap(), expected);
    }
}
