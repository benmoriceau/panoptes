//! `panoptes restart`: stop and reopen one session (or all active sessions with `--all`).

use crate::bootstrap::Runtime;
use crate::cli::RestartArgs;
use crate::commands::{
    poll_sessions, print_warnings, require_provider, resolve_session, write_json, write_stdout,
};
use crate::tab_groups::TabGroupStore;
use anyhow::{Result, bail};
use panoptes_dash_protocol::{RestartSessionResult, SessionEndpoint, SessionSnapshot};
use serde::Serialize;
use std::io::{self, Write};

/// Per-session outcome reported by `panoptes restart --all --json`.
#[derive(Debug, Clone, Serialize)]
pub struct BulkRestartEntry {
    /// Agent that owns the session.
    pub agent_id: String,
    /// Session identifier.
    pub session_id: String,
    /// Whether restarting this session succeeded.
    pub ok: bool,
    /// Launch description on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
    /// Failure reason on error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Restarts one session or all eligible open sessions (filtered by `--agent` / `--group`).
///
/// Exits non-zero if a single restart fails, if any session in `--all` fails, or if there is no
/// such `--agent` or `--group`.
pub async fn run(mut runtime: Runtime, args: &RestartArgs) -> Result<()> {
    print_warnings(&runtime.warnings);
    if let Some(agent_id) = &args.agent {
        require_provider(
            &runtime.engine.state_receiver().borrow().providers,
            agent_id,
        )?;
    }
    let state = poll_sessions(&mut runtime.engine).await;
    let svc = runtime.engine.conversation_service();

    if !args.all {
        let query = args.session_id.as_deref().unwrap_or_default();
        let session = resolve_session(&state.sessions, query)?;
        let endpoint = SessionEndpoint {
            agent_id: session.agent_id.clone(),
            session_id: session.session_id.clone(),
        };
        let result = svc
            .restart_session(&endpoint, args.model.as_deref(), None)
            .await?;
        return if args.json {
            write_stdout(|w| write_json(w, &result))
        } else {
            write_stdout(|w| write_receipt(w, session, &result))
        };
    }

    let (groups, warning) = TabGroupStore::load_default();
    if let Some(warning) = warning {
        print_warnings(&[warning.to_string()]);
    }
    let group = args
        .group
        .as_deref()
        .map(|name| groups.canonical_group(name))
        .transpose()?;
    let targets: Vec<&SessionSnapshot> = state
        .sessions
        .iter()
        .filter(|s| s.status.is_open())
        .filter(|s| {
            state
                .providers
                .iter()
                .any(|p| p.agent_id == s.agent_id && p.supports_restart_session)
        })
        .filter(|s| args.agent.as_deref().is_none_or(|a| s.agent_id == a))
        .filter(|s| {
            group
                .as_deref()
                .is_none_or(|g| groups.group_for(&s.agent_id, &s.session_id) == Some(g))
        })
        .collect();

    let mut entries = Vec::with_capacity(targets.len());
    let mut failures = 0usize;
    for session in targets {
        let endpoint = SessionEndpoint {
            agent_id: session.agent_id.clone(),
            session_id: session.session_id.clone(),
        };
        match svc
            .restart_session(&endpoint, args.model.as_deref(), None)
            .await
        {
            Ok(res) => entries.push(BulkRestartEntry {
                agent_id: session.agent_id.clone(),
                session_id: session.session_id.clone(),
                ok: res.ok,
                launch: res.launch,
                error: None,
            }),
            Err(err) => {
                failures += 1;
                entries.push(BulkRestartEntry {
                    agent_id: session.agent_id.clone(),
                    session_id: session.session_id.clone(),
                    ok: false,
                    launch: None,
                    error: Some(err.to_string()),
                });
            }
        }
    }

    if args.json {
        write_stdout(|w| write_json(w, &entries))?;
    } else {
        write_stdout(|w| write_bulk_receipt(w, &entries))?;
    }
    if failures > 0 {
        bail!("{failures} of {} session restarts failed", entries.len());
    }
    Ok(())
}

/// `Restarted <peer or id> (<id>)[ via <launch>]`.
pub fn write_receipt<W: Write>(
    w: &mut W,
    session: &SessionSnapshot,
    result: &RestartSessionResult,
) -> io::Result<()> {
    let label = session.peer_name.as_deref().unwrap_or(&session.session_id);
    let via = result
        .launch
        .as_deref()
        .map(|launch| format!(" via {launch}"))
        .unwrap_or_default();
    writeln!(w, "Restarted {label} ({}){via}", session.session_id)
}

/// Writes one line per session restarted in bulk.
pub fn write_bulk_receipt<W: Write>(w: &mut W, entries: &[BulkRestartEntry]) -> io::Result<()> {
    if entries.is_empty() {
        return writeln!(w, "No matching open sessions to restart.");
    }
    for entry in entries {
        if entry.ok {
            let via = entry
                .launch
                .as_deref()
                .map(|l| format!(" via {l}"))
                .unwrap_or_default();
            writeln!(w, "OK    {}/{}{via}", entry.agent_id, entry.session_id)?;
        } else {
            let err = entry.error.as_deref().unwrap_or("unknown error");
            writeln!(w, "FAIL  {}/{}: {err}", entry.agent_id, entry.session_id)?;
        }
    }
    Ok(())
}
