//! `panoptes start`: launch a new session for a coding-agent provider.

use crate::bootstrap::Runtime;
use crate::cli::StartArgs;
use crate::commands::{print_warnings, write_json, write_stdout};
use anyhow::{Result, bail};
use panoptes_dash_protocol::{StartSessionParams, StartSessionResult};
use std::io::{self, Write};

/// Reason shown when a provider answers `ok: false` without saying why.
const UNEXPLAINED_FAILURE: &str = "the provider reported a failed launch";

/// Asks the provider named by `args.agent_id` to start a new session.
///
/// Prints a one-line receipt or, with `--json`, the `StartSessionResult`. Any failure
/// (unsupported provider, invalid directory/prompt, launch error, or `ok: false`) prints
/// `Error: …` on stderr, nothing on stdout, and exits with status 1.
///
/// # Errors
/// The provider cannot start sessions, parameters are invalid, launch failed, or stdout write
/// failed.
pub async fn run(runtime: Runtime, args: &StartArgs) -> Result<()> {
    print_warnings(&runtime.warnings);
    let params = StartSessionParams {
        cwd: args.cwd.as_ref().map(|p| p.display().to_string()),
        prompt: args.prompt.clone(),
        model: args.model.clone(),
        effort: args.effort.clone(),
        ..StartSessionParams::default()
    };
    let answer = runtime
        .engine
        .conversation_service()
        .start_session(&args.agent_id, &params, None)
        .await?;
    let result = ensure_started(answer)?;

    if args.json {
        write_stdout(|w| write_json(w, &result))
    } else {
        write_stdout(|w| write_receipt(w, &args.agent_id, &result))
    }
}

/// Passes a successful launch through and turns `ok: false` into an error.
///
/// # Errors
/// `launch failed: <reason>` when `result.ok` is false.
pub fn ensure_started(result: StartSessionResult) -> Result<StartSessionResult> {
    if !result.ok {
        let reason = result.launch.as_deref().unwrap_or(UNEXPLAINED_FAILURE);
        bail!("launch failed: {reason}");
    }
    Ok(result)
}

/// `Started <agent_id> session[ (<session_id>)][ via <launch>]`.
///
/// # Errors
/// Write failure.
pub fn write_receipt<W: Write>(
    w: &mut W,
    agent_id: &str,
    result: &StartSessionResult,
) -> io::Result<()> {
    let id = result
        .session_id
        .as_deref()
        .map(|s| format!(" ({s})"))
        .unwrap_or_default();
    let via = result
        .launch
        .as_deref()
        .map(|l| format!(" via {l}"))
        .unwrap_or_default();
    writeln!(w, "Started {agent_id} session{id}{via}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::id_and_launch(
        Some("s-42"),
        Some("tmux main:2"),
        "Started agent-alpha session (s-42) via tmux main:2\n"
    )]
    #[case::launch_only(
        None,
        Some("iTerm2 tab"),
        "Started agent-beta session via iTerm2 tab\n"
    )]
    #[case::neither(None, None, "Started custom session\n")]
    fn receipt_formats_optional_fields(
        #[case] session_id: Option<&str>,
        #[case] launch: Option<&str>,
        #[case] expected: &str,
    ) {
        let agent = if expected.contains("agent-alpha") {
            "agent-alpha"
        } else if expected.contains("agent-beta") {
            "agent-beta"
        } else {
            "custom"
        };
        let result = StartSessionResult {
            ok: true,
            session_id: session_id.map(str::to_string),
            launch: launch.map(str::to_string),
        };
        let mut buf = Vec::new();
        write_receipt(&mut buf, agent, &result).unwrap();
        assert_eq!(String::from_utf8(buf).unwrap(), expected);
    }

    #[rstest]
    #[case::with_reason(Some("no terminal"), "launch failed: no terminal")]
    #[case::without_reason(None, "launch failed: the provider reported a failed launch")]
    fn failed_launch_is_an_error(#[case] launch: Option<&str>, #[case] expected: &str) {
        let res = StartSessionResult {
            ok: false,
            session_id: None,
            launch: launch.map(str::to_string),
        };
        assert_eq!(ensure_started(res).unwrap_err().to_string(), expected);
    }
}
