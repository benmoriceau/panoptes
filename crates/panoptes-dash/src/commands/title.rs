//! `panoptes title`: get, set, or clear a session's concise functional title (max 5 words).

use crate::bootstrap::Runtime;
use crate::cli::{TitleArgs, TitleClearArgs, TitleCommand, TitleGetArgs, TitleSetArgs};
use crate::commands::{poll_sessions, print_warnings, resolve_session, write_json, write_stdout};
use crate::session_titles::SessionTitleStore;
use anyhow::{Context, Result, bail};
use panoptes_dash_protocol::title::validate_session_title;
use panoptes_dash_protocol::{SessionEndpoint, SetTitleResult};
use std::io::Write;

/// Dispatches `panoptes title set|get|clear`.
pub async fn run(runtime: Runtime, args: &TitleArgs) -> Result<()> {
    match &args.command {
        TitleCommand::Set(set) => run_set(runtime, set).await,
        TitleCommand::Get(get) => run_get(runtime, get).await,
        TitleCommand::Clear(clear) => run_clear(runtime, clear).await,
    }
}

async fn run_set(mut runtime: Runtime, args: &TitleSetArgs) -> Result<()> {
    let raw_title = args.title.join(" ");
    let clean_title = validate_session_title(&raw_title)
        .map_err(|reason| anyhow::anyhow!("invalid title: {reason}"))?;

    let state = poll_sessions(&mut runtime.engine).await;
    let session = resolve_session(&state.sessions, &args.session_id)?;
    let endpoint = SessionEndpoint {
        agent_id: session.agent_id.clone(),
        session_id: session.session_id.clone(),
    };

    let supports_native = state
        .providers
        .iter()
        .any(|p| p.agent_id == session.agent_id && p.supports_set_title);

    let result = if supports_native {
        runtime
            .engine
            .conversation_service()
            .set_title(&endpoint, &clean_title)
            .await
            .with_context(|| format!("failed to set title for {}", session.session_id))?
    } else {
        SetTitleResult {
            ok: true,
            detail: Some("persisted in panoptes title store".to_string()),
        }
    };

    let (mut store, warning) = SessionTitleStore::load_default();
    if let Some(err) = warning {
        runtime.warnings.push(err.to_string());
    }
    store.set(&endpoint, &clean_title)?;
    store.save()?;

    if args.json {
        write_stdout(|w| write_json(w, &result))
    } else {
        print_warnings(&runtime.warnings);
        write_stdout(|w| {
            writeln!(
                w,
                "Set title for {} ({}): {}",
                session.session_id, session.agent_id, clean_title
            )
        })
    }
}

async fn run_get(mut runtime: Runtime, args: &TitleGetArgs) -> Result<()> {
    let mut state = poll_sessions(&mut runtime.engine).await;
    let (store, warning) = SessionTitleStore::load_default();
    if let Some(err) = warning {
        runtime.warnings.push(err.to_string());
    }
    store.apply_to_sessions(&mut state.sessions);
    let session = resolve_session(&state.sessions, &args.session_id)?;

    if args.json {
        write_stdout(|w| {
            write_json(
                w,
                &serde_json::json!({
                    "agent_id": session.agent_id,
                    "session_id": session.session_id,
                    "title": session.title,
                }),
            )
        })
    } else {
        print_warnings(&runtime.warnings);
        write_stdout(|w| writeln!(w, "{}", session.title))
    }
}

async fn run_clear(mut runtime: Runtime, args: &TitleClearArgs) -> Result<()> {
    let state = poll_sessions(&mut runtime.engine).await;
    let session = resolve_session(&state.sessions, &args.session_id)?;
    let endpoint = SessionEndpoint {
        agent_id: session.agent_id.clone(),
        session_id: session.session_id.clone(),
    };

    let (mut store, warning) = SessionTitleStore::load_default();
    if let Some(err) = warning {
        runtime.warnings.push(err.to_string());
    }
    let cleared = store.clear(&endpoint);
    if cleared {
        store.save()?;
    }

    if args.json {
        write_stdout(|w| {
            write_json(
                w,
                &serde_json::json!({
                    "ok": true,
                    "cleared": cleared,
                    "agent_id": session.agent_id,
                    "session_id": session.session_id,
                }),
            )
        })
    } else {
        print_warnings(&runtime.warnings);
        if cleared {
            write_stdout(|w| writeln!(w, "Cleared title override for {}", session.session_id))
        } else {
            bail!("no title override stored for {}", session.session_id);
        }
    }
}
