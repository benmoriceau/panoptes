//! `panoptes model`: list available models or change the model of one or all sessions.

use crate::bootstrap::Runtime;
use crate::cli::ModelArgs;
use crate::commands::{
    check_one_agent, forget_launched_models, load_factories, poll_sessions, print_warnings,
    resolve_session, write_json, write_stdout,
};
use anyhow::{Result, bail};
use panoptes_dash_core::adapter::ModelChoice;
use panoptes_dash_core::error::SetModelError;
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
    /// Requested effort level, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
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
    let choice = ModelChoice::new(Some(model), args.effort.as_deref());
    let state = poll_sessions(&mut runtime.engine).await;
    let (factories, groups) = load_factories();

    if !args.all {
        let query = args.session_id.as_deref().unwrap_or_default();
        let session = resolve_session(&state.sessions, query)?;
        let endpoint = SessionEndpoint {
            agent_id: session.agent_id.clone(),
            session_id: session.session_id.clone(),
        };
        let result = if args.restart {
            let reopen = factories.reopen_options(&groups, &endpoint, &choice);
            let res = svc.restart_session(&endpoint, &reopen, None).await?;
            SetModelResult {
                ok: res.ok,
                detail: res.launch,
            }
        } else {
            svc.set_model(&endpoint, model, args.effort.as_deref())
                .await
                .map_err(|err| anyhow::anyhow!(live_failure(err)))?
        };
        forget_launched_models(&[endpoint], &choice);
        return if args.json {
            write_stdout(|w| write_json(w, &result))
        } else {
            write_stdout(|w| write_receipt(w, session, &label(&choice), args.restart, &result))
        };
    }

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
            args.group
                .as_deref()
                .is_none_or(|g| groups.group_for(&s.agent_id, &s.session_id) == Some(g))
        })
        .collect();
    check_one_agent(&targets, &choice)?;

    let mut entries = Vec::with_capacity(targets.len());
    let mut failures = 0usize;
    for session in targets {
        let endpoint = SessionEndpoint {
            agent_id: session.agent_id.clone(),
            session_id: session.session_id.clone(),
        };
        let outcome = if args.restart {
            let reopen = factories.reopen_options(&groups, &endpoint, &choice);
            svc.restart_session(&endpoint, &reopen, None)
                .await
                .map(|r| (r.ok, r.launch))
                .map_err(|e| e.to_string())
        } else {
            svc.set_model(&endpoint, model, args.effort.as_deref())
                .await
                .map(|r| (r.ok, r.detail))
                .map_err(live_failure)
        };
        if outcome.is_ok() {
            forget_launched_models(&[endpoint], &choice);
        }
        match outcome {
            Ok((ok, detail)) => entries.push(BulkModelEntry {
                agent_id: session.agent_id.clone(),
                session_id: session.session_id.clone(),
                model: model.to_string(),
                effort: choice.effort.clone(),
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
                    effort: choice.effort.clone(),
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

/// `opus`, or `opus (high)` with an effort.
fn label(choice: &ModelChoice) -> String {
    let model = choice.model.as_deref().unwrap_or_default();
    match &choice.effort {
        Some(effort) => format!("{model} ({effort})"),
        None => model.to_string(),
    }
}

/// Why a live switch failed, naming the flag that helps when the effort needs a restart.
fn live_failure(err: SetModelError) -> String {
    match err {
        SetModelError::EffortNeedsRestart => format!("{err}; add --restart"),
        other => other.to_string(),
    }
}

/// Renders the available models for `agent_id`: id, name and effort levels, tab-separated.
pub fn write_model_list<W: Write>(
    w: &mut W,
    agent_id: &str,
    models: &[ModelOption],
) -> io::Result<()> {
    if models.is_empty() {
        return writeln!(w, "No models advertised by provider '{agent_id}'.");
    }
    for m in models {
        let name = m.display_name.as_deref().unwrap_or_default();
        let row = format!("{}\t{name}\t{}", m.id, m.effort_levels.join(","));
        writeln!(w, "{}", row.trim_end_matches('\t'))?;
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
                entry.agent_id,
                entry.session_id,
                label(&ModelChoice::new(
                    Some(&entry.model),
                    entry.effort.as_deref()
                ))
            )?;
        } else {
            let err = entry.error.as_deref().unwrap_or("unknown error");
            writeln!(w, "FAIL  {}/{}: {err}", entry.agent_id, entry.session_id)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(write: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> String {
        let mut buf = Vec::new();
        write(&mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn levels_are_the_third_column() {
        let model = |id: &str, name: Option<&str>, levels: &[&str]| ModelOption {
            id: id.into(),
            display_name: name.map(str::to_string),
            effort_levels: levels.iter().map(ToString::to_string).collect(),
        };
        let models = [
            model("opus", Some("Opus"), &["low", "high"]),
            model("haiku", Some("Haiku"), &[]),
            model("raw", None, &["max"]),
            model("bare", None, &[]),
        ];
        assert_eq!(
            rendered(|w| write_model_list(w, "a", &models)),
            "opus\tOpus\tlow,high\nhaiku\tHaiku\nraw\t\tmax\nbare\n"
        );
    }

    #[test]
    fn bulk_receipts_name_the_effort() {
        let entry = BulkModelEntry {
            agent_id: "a".into(),
            session_id: "s1".into(),
            model: "opus".into(),
            effort: Some("high".into()),
            ok: true,
            detail: None,
            error: None,
        };
        assert_eq!(
            rendered(|w| write_bulk_receipt(w, &[entry])),
            "OK    a/s1 -> opus (high)\n"
        );
    }

    #[test]
    fn an_effort_that_needs_a_restart_names_the_flag() {
        assert!(live_failure(SetModelError::EffortNeedsRestart).ends_with("add --restart"));
        assert_eq!(live_failure(SetModelError::Closed), "session is closed");
    }
}
