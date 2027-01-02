//! `panoptes factory start` and `start-missing`: launches the sessions of a factory.

use crate::bootstrap::Runtime;
use crate::changes::SharedStore;
use crate::cli::{FactoryStartArgs, FactoryStartMissingArgs};
use crate::commands::factory::{factory_names, load_stores, running_factory};
use crate::commands::factory_attach::{ATTACH_TIMEOUT, SavedState, attach_launched};
use crate::commands::{poll_sessions, print_warnings, write_json, write_stdout};
use crate::factories::{
    DefaultFactoryBackend, FactoryBackend, FactoryBlueprint, FactoryError, FactoryStore,
};
use crate::group_summaries::{GroupSummaryStore, delete_group_file};
use crate::pending::{PendingAttachment, PendingAttachments, resolved_folder};
use crate::tab_groups::{NewGroupError, TabGroupStore};
use anyhow::{Context, Result, anyhow, bail};
use panoptes_dash_core::clock::now_ms;
use panoptes_dash_core::engine::ConversationService;
use panoptes_dash_protocol::{
    DashboardState, SessionEndpoint, SessionSnapshot, StartSessionResult,
};
use serde::Serialize;
use std::io::{self, Write};

/// Launch receipt for one session started by `factory start` or `factory start-missing`.
#[derive(Debug, Clone, Serialize)]
pub struct FactoryLaunchReceipt {
    /// `"manager"` or `"unit"`.
    pub role: String,
    /// Expected tile title (`"Factory Manager"` or the unit's title).
    pub title: String,
    /// Provider `agent_id` used to start the session.
    pub agent_id: String,
    /// Launch result returned by the provider.
    pub result: StartSessionResult,
}

/// JSON output returned by `factory start --json` and `factory start-missing --json`.
#[derive(Debug, Clone, Serialize)]
pub struct FactoryStartReceipt {
    /// Canonical factory name.
    pub factory: String,
    /// Name of the blueprint it was started from.
    pub blueprint: String,
    /// Sessions launched during this call.
    pub launched: Vec<FactoryLaunchReceipt>,
}

/// Starts a new factory from a blueprint.
pub async fn run_start(mut runtime: Runtime, args: &FactoryStartArgs) -> Result<()> {
    let (mut factories, mut groups) = load_stores(&mut runtime.warnings);
    let name = &args.blueprint;
    let Some(blueprint) = factories.blueprint(name).cloned() else {
        if let Ok(factory) = running_factory(&factories, &groups, name) {
            bail!(
                "'{factory}' is a factory whose blueprint is gone; \
                 `panoptes factory start-missing` starts the sessions it is missing"
            );
        }
        return Err(FactoryError::UnknownBlueprint { name: name.clone() }.into());
    };
    let known = factory_names(&factories, &groups, name);
    if args.name.is_none() && !known.is_empty() {
        bail!(
            "blueprint '{}' has a factory already ({}): give --name <factory> to start another, or \
             run `panoptes factory start-missing <factory>` to start the sessions one is missing",
            blueprint.name,
            known.join(", ")
        );
    }
    blueprint.check_models().map_err(|err| {
        anyhow!(
            "{err}; edit those units in the dashboard (press F, then e), or replace them with \
             `panoptes factory remove-unit` and `add-unit`"
        )
    })?;
    let cwd = match &args.cwd {
        Some(cwd) => FactoryStore::validate_cwd(Some(&cwd.display().to_string()))?,
        None => blueprint.cwd.clone(),
    };
    let name = args.name.as_deref().unwrap_or(&blueprint.name);
    let refused = |err| anyhow!("{err}; choose a name with --name <factory>");
    groups.clone().create_group(name).map_err(refused)?;
    let state = ready_state(&mut runtime, &blueprint).await?;
    // Another process may have taken the name since.
    let group = groups.save_new_group(name).map_err(|err| match err {
        NewGroupError::Name(err) => refused(err),
        NewGroupError::File(err) => err.into(),
    })?;
    let factory = factories.create_factory(&blueprint, &group, cwd, now_ms());
    factories.save()?;
    // A summary left by an earlier tab of this name would be shown as this factory's.
    if let Some(dir) = GroupSummaryStore::default_dir()
        && let Err(err) = delete_group_file(&dir, &group)
    {
        runtime.warnings.push(err.to_string());
    }
    start_sessions(runtime, &factory, state, (factories, groups), args.json).await
}

/// Starts the sessions that a running factory is missing.
pub async fn run_start_missing(mut runtime: Runtime, args: &FactoryStartMissingArgs) -> Result<()> {
    let (mut factories, mut groups) = load_stores(&mut runtime.warnings);
    let name = running_factory(&factories, &groups, &args.factory)?;
    let factory = factories
        .definition(&name)
        .ok_or(FactoryError::UnknownFactory { name })?;
    let state = ready_state(&mut runtime, &factory).await?;
    groups.save()?;
    factories.save()?;
    start_sessions(runtime, &factory, state, (factories, groups), args.json).await
}

/// The current sessions, once it is clear that `factory` has units and the agents it needs.
async fn ready_state(runtime: &mut Runtime, factory: &FactoryBlueprint) -> Result<DashboardState> {
    if factory.units.is_empty() {
        let blueprint = factory.name.clone();
        return Err(FactoryError::NoUnits { blueprint }.into());
    }
    let state = poll_sessions(&mut runtime.engine).await;
    if let Some(agent_id) = factory.missing_agent(&state.providers) {
        bail!(
            "provider '{agent_id}' is not available, or cannot start sessions and receive messages"
        );
    }
    print_warnings(&factory.subagent_warnings(&state.providers));
    Ok(state)
}

/// Launches what `factory` is missing, waits for the sessions to appear and prints the receipt.
async fn start_sessions(
    mut runtime: Runtime,
    factory: &FactoryBlueprint,
    state: DashboardState,
    (mut factories, mut groups): (FactoryStore, TabGroupStore),
    json: bool,
) -> Result<()> {
    let group_name = factory.name.clone();
    let manager = factories.manager_of(&groups, &group_name).cloned();
    let open_manager = manager.filter(|cp| {
        state.sessions.iter().any(|s| {
            s.agent_id == cp.agent_id && s.session_id == cp.session_id && s.status.is_open()
        })
    });

    let instance = factories.instance(&group_name);
    let blueprint = instance.map_or_else(String::new, |known| known.blueprint_name.clone());
    let mut launched = Vec::new();
    let mut pending = PendingAttachments::default();
    let outcome = launch_missing(
        &runtime.engine.conversation_service(),
        factory,
        &state.sessions,
        (&mut factories, &mut groups),
        open_manager,
        (&mut launched, &mut pending),
    )
    .await;
    // Also after a failed launch: the sessions before it are running.
    let attached = attach_launched(&mut runtime.engine, pending, SavedState::load).await;
    match attached {
        Ok(attached) => {
            for (ticket, session) in attached {
                if let Some((_, launch)) = (0..).zip(&mut launched).find(|(i, _)| *i == ticket) {
                    launch.result.session_id = Some(session.session_id);
                }
            }
            print_warnings(&unattached_warnings(&launched));
        }
        Err(err) => print_warnings(&[format!("the launched sessions could not be saved: {err}")]),
    }
    outcome?;

    let receipt = FactoryStartReceipt {
        factory: group_name,
        blueprint,
        launched,
    };
    if json {
        write_stdout(|w| write_json(w, &receipt))
    } else {
        print_warnings(&runtime.warnings);
        write_stdout(|w| write_start_receipt(w, &receipt))
    }
}

/// Launches the Manager, unless `manager` is one that is open, and every unit without an open
/// session. Adds each launch to `launched`, and to `pending` (its index as ticket) if the
/// provider did not name the session.
async fn launch_missing(
    svc: &ConversationService,
    blueprint: &FactoryBlueprint,
    sessions: &[SessionSnapshot],
    (factories, groups): (&mut FactoryStore, &mut TabGroupStore),
    mut manager: Option<SessionEndpoint>,
    (launched, pending): (&mut Vec<FactoryLaunchReceipt>, &mut PendingAttachments),
) -> Result<()> {
    let group = groups
        .canonical_group_name(&blueprint.name)
        .unwrap_or(&blueprint.name)
        .to_string();
    let backend = DefaultFactoryBackend;
    let manager_launch = manager.is_none().then_some(None);
    for unit in manager_launch
        .into_iter()
        .chain(blueprint.units.iter().map(Some))
    {
        let spec = match unit {
            None => backend.manager_launch(blueprint),
            Some(unit) => {
                if factories
                    .open_unit_session(&group, &unit.title, sessions)
                    .is_some()
                {
                    continue;
                }
                backend.unit_launch(blueprint, unit, manager.as_ref())?
            }
        };
        let created_ms = now_ms();
        let result = svc
            .start_session(&spec.agent_id, &spec.params, manager.as_ref())
            .await
            .with_context(|| match unit {
                None => format!("failed to start Factory Manager for '{group}'"),
                Some(unit) => format!(
                    "failed to start unit '{}' for factory '{group}'",
                    unit.title
                ),
            })?;
        if let Some(session_id) = result.session_id.clone() {
            let session = SessionEndpoint {
                agent_id: spec.agent_id.clone(),
                session_id,
            };
            if let Some(unit) = unit {
                groups.assign_session(&session.agent_id, &session.session_id, Some(&group))?;
                factories.bind_unit_session(&group, &unit.title, session.clone());
            } else {
                groups.set_control_plane(&group, Some(session.clone()))?;
                factories.bind_manager(&group, &session);
                manager = Some(session.clone());
            }
            factories.record_model(&group, &session, &spec.model_choice());
            factories.save()?;
            groups.save()?;
        } else {
            pending.push(PendingAttachment {
                ticket: launched.len() as u64,
                agent_id: spec.agent_id.clone(),
                group: Some(group.clone()),
                cwd: spec.params.cwd.clone(),
                resolved_cwd: resolved_folder(spec.params.cwd.as_deref()),
                factory_model: spec.model_choice(),
                known: sessions
                    .iter()
                    .filter(|s| s.agent_id == spec.agent_id)
                    .map(|s| s.session_id.clone())
                    .collect(),
                created_ms,
                is_control_plane: unit.is_none(),
                launch_name: spec.params.title.clone(),
                expected_title: Some(spec.expected_title.clone()),
                factory_unit: unit.map(|unit| unit.title.clone()),
            });
        }
        launched.push(FactoryLaunchReceipt {
            role: if unit.is_some() { "unit" } else { "manager" }.to_string(),
            title: spec.expected_title,
            agent_id: spec.agent_id,
            result,
        });
    }
    Ok(())
}

/// One warning for each launch whose session was not found.
fn unattached_warnings(launched: &[FactoryLaunchReceipt]) -> Vec<String> {
    launched
        .iter()
        .filter(|launch| launch.result.session_id.is_none())
        .map(|launch| {
            format!(
                "the session of '{}' did not appear within {} s, so it is not in the factory; \
                 `factory start-missing` would launch it again",
                launch.title,
                ATTACH_TIMEOUT.as_secs()
            )
        })
        .collect()
}

/// Renders receipts for sessions started by `factory start` or `factory start-missing`.
pub fn write_start_receipt<W: Write>(w: &mut W, receipt: &FactoryStartReceipt) -> io::Result<()> {
    if receipt.launched.is_empty() {
        return writeln!(
            w,
            "Factory '{}', from blueprint '{}', is already running.",
            receipt.factory, receipt.blueprint
        );
    }
    writeln!(
        w,
        "Started factory '{}' from blueprint '{}' ({} session(s)):",
        receipt.factory,
        receipt.blueprint,
        receipt.launched.len()
    )?;
    for item in &receipt.launched {
        let via = item
            .result
            .launch
            .as_deref()
            .map(|l| format!(" via {l}"))
            .unwrap_or_default();
        writeln!(w, "  • [{}] {}{via}", item.role, item.title)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_launches_without_a_session_are_warned_about() {
        let launch = |title: &str, session_id: Option<&str>| FactoryLaunchReceipt {
            role: "unit".into(),
            title: title.into(),
            agent_id: "ag".into(),
            result: StartSessionResult {
                ok: true,
                session_id: session_id.map(str::to_string),
                launch: None,
            },
        };
        let warnings = unattached_warnings(&[launch("API", Some("s1")), launch("Web", None)]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with("the session of 'Web' did not appear within 30 s"));
    }
}
