//! `panoptes model`: list available models or change the model of one or all sessions.

use crate::bootstrap::Runtime;
use crate::cli::ModelArgs;
use crate::commands::{
    poll_sessions, print_warnings, require_provider, resolve_session, write_json, write_stdout,
};
use crate::tab_groups::TabGroupStore;
use anyhow::{Result, bail};
use panoptes_dash_protocol::{ModelOption, SessionEndpoint, SessionSnapshot, SetModelResult};
use serde::Serialize;
use std::io::{self, Write};

/// Per-session outcome reported by `panoptes model --all --json`.
#[derive(Debug, Clone, Serialize)]
pub struct BulkModelEntry {
    /// Agent that owns the session.
    pub agent_id: String,
    /// Session identifier.
    pub session_id: String,
    /// Requested model.
    pub model: String,
    /// Whether updating this session succeeded.
    pub ok: bool,
    /// Delivery or launch description on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Failure reason on error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Lists models (`--list`) or updates the model of one or all sessions.
pub async fn run(mut runtime: Runtime, args: &ModelArgs) -> Result<()> {
    print_warnings(&runtime.warnings);
    let svc = runtime.engine.conversation_service();
    if let Some(agent_id) = args.list.as_ref().or(args.agent.as_ref()) {
        require_provider(
            &runtime.engine.state_receiver().borrow().providers,
            agent_id,
        )?;
    }

    if let Some(agent_id) = &args.list {
        let models = svc.list_models(agent_id).await?;
        return if args.json {
            write_stdout(|w| write_json(w, &models))
        } else {
            write_stdout(|w| write_model_list(w, agent_id, &models))
        };
    }

    let model = args
        .model
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("missing --set <MODEL>"))?;
    let state = poll_sessions(&mut runtime.engine).await;

    if !args.all {
        let query = args.session_id.as_deref().unwrap_or_default();
        let session = resolve_session(&state.sessions, query)?;
        let endpoint = SessionEndpoint {
            agent_id: session.agent_id.clone(),
            session_id: session.session_id.clone(),
        };
        let result = if args.restart {
            let res = svc.restart_session(&endpoint, Some(model), None).await?;
            SetModelResult {
                ok: res.ok,
                detail: res.launch,
            }
        } else {
            svc.set_model(&endpoint, model).await?
        };
        return if args.json {
            write_stdout(|w| write_json(w, &result))
        } else {
            write_stdout(|w| write_receipt(w, session, model, args.restart, &result))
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
            state.providers.iter().any(|p| {
                p.agent_id == s.agent_id
                    && if args.restart {
                        p.supports_restart_session
                    } else {
                        p.supports_model_selection
                    }
            })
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
        let outcome = if args.restart {
            svc.restart_session(&endpoint, Some(model), None)
                .await
                .map(|r| (r.ok, r.launch))
                .map_err(|e| e.to_string())
        } else {
            svc.set_model(&endpoint, model)
                .await
                .map(|r| (r.ok, r.detail))
                .map_err(|e| e.to_string())
        };
        match outcome {
            Ok((ok, detail)) => entries.push(BulkModelEntry {
                agent_id: session.agent_id.clone(),
                session_id: session.session_id.clone(),
                model: model.to_string(),
                ok,
                detail,
                error: None,
            }),
            Err(err) => {
                failures += 1;
                entries.push(BulkModelEntry {
                    agent_id: session.agent_id.clone(),
                    session_id: session.session_id.clone(),
                    model: model.to_string(),
                    ok: false,
                    detail: None,
                    error: Some(err),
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
        bail!("{failures} of {} model updates failed", entries.len());
    }
    Ok(())
}

/// Renders the available models for `agent_id`.
pub fn write_model_list<W: Write>(
    w: &mut W,
    agent_id: &str,
    models: &[ModelOption],
) -> io::Result<()> {
    if models.is_empty() {
        return writeln!(w, "No models advertised by provider '{agent_id}'.");
    }
    for m in models {
        match &m.display_name {
            Some(name) => writeln!(w, "{}\t{name}", m.id)?,
            None => writeln!(w, "{}", m.id)?,
        }
    }
    Ok(())
}

/// Renders a single-session model update receipt.
pub fn write_receipt<W: Write>(
    w: &mut W,
    session: &SessionSnapshot,
    model: &str,
    restarted: bool,
    result: &SetModelResult,
) -> io::Result<()> {
    let label = session.peer_name.as_deref().unwrap_or(&session.session_id);
    let verb = if restarted {
        "Restarted"
    } else {
        "Switched model of"
    };
    let via = result
        .detail
        .as_deref()
        .map(|d| format!(" via {d}"))
        .unwrap_or_default();
    writeln!(w, "{verb} {label} ({}) to {model}{via}", session.session_id)
}

/// Renders bulk model update results.
pub fn write_bulk_receipt<W: Write>(w: &mut W, entries: &[BulkModelEntry]) -> io::Result<()> {
    if entries.is_empty() {
        return writeln!(w, "No matching open sessions to update.");
    }
    for entry in entries {
        if entry.ok {
            let via = entry
                .detail
                .as_deref()
                .map(|d| format!(" via {d}"))
                .unwrap_or_default();
            writeln!(
                w,
                "OK    {}/{} -> {}{via}",
                entry.agent_id, entry.session_id, entry.model
            )?;
        } else {
            let err = entry.error.as_deref().unwrap_or("unknown error");
            writeln!(w, "FAIL  {}/{}: {err}", entry.agent_id, entry.session_id)?;
        }
    }
    Ok(())
}
