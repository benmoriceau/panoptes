//! `panoptes factory`: create, inspect, manage, start, and message factories.

use crate::bootstrap::Runtime;
use crate::cli::{
    FactoryAction, FactoryAddUnitArgs, FactoryArgs, FactoryAskArgs, FactoryCreateArgs,
    FactoryDeleteArgs, FactoryListArgs, FactoryRemoveUnitArgs, FactoryShowArgs, FactoryStartArgs,
};
use crate::commands::factory_attach::{ATTACH_TIMEOUT, SavedState, attach_launched};
use crate::commands::{factory_whoami, poll_sessions, print_warnings, write_json, write_stdout};
use crate::factories::{
    DefaultFactoryBackend, FactoryBackend, FactoryBlueprint, FactoryError, FactoryInstance,
    FactoryStore, UnitSpec,
};
use crate::pending::{PendingAttachment, PendingAttachments, resolved_folder};
use crate::tab_groups::TabGroupStore;
use anyhow::{Context, Result, bail};
use panoptes_dash_core::adapter::AdapterRegistry;
use panoptes_dash_core::clock::now_ms;
use panoptes_dash_core::engine::ConversationService;
use panoptes_dash_protocol::{
    ProviderManifest, SendMessageResult, SessionEndpoint, SessionSnapshot, StartSessionResult,
};
use panoptes_dash_providers::register_builtin_providers;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{self, Write};

/// Launch receipt for one session started by `panoptes factory start`.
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

/// JSON output returned by `panoptes factory start --json`.
#[derive(Debug, Clone, Serialize)]
pub struct FactoryStartReceipt {
    /// Canonical factory name.
    pub factory: String,
    /// Sessions launched during this call.
    pub launched: Vec<FactoryLaunchReceipt>,
}

/// JSON output returned by `panoptes factory show --json`.
#[derive(Debug, Clone, Serialize)]
pub struct FactoryShowOutput {
    /// Saved blueprint definition.
    pub blueprint: FactoryBlueprint,
    /// Active instance state, when the factory has been started.
    pub instance: Option<FactoryInstance>,
}

/// The built-in agents, known without starting any provider or plugin.
fn builtin_providers() -> Vec<ProviderManifest> {
    let mut registry = AdapterRegistry::new();
    register_builtin_providers(&mut registry, &BTreeMap::new());
    registry.manifests()
}

/// Runs blueprint-only factory subcommands without starting providers or plugins.
pub fn run_offline(args: &FactoryArgs) -> Result<()> {
    let (mut store, warning) = FactoryStore::load_default();
    if let Some(err) = warning {
        print_warnings(&[err.to_string()]);
    }
    match &args.action {
        FactoryAction::List(list) => run_list(&store, list),
        FactoryAction::Show(show) => run_show(&store, show),
        FactoryAction::Create(create) => run_create(&mut store, create),
        FactoryAction::AddUnit(add) => run_add_unit(&mut store, add),
        FactoryAction::RemoveUnit(rem) => run_remove_unit(&mut store, rem),
        FactoryAction::Delete(del) => run_delete(&mut store, del),
        FactoryAction::Start(_) | FactoryAction::Ask(_) | FactoryAction::Whoami(_) => {
            unreachable!("these require Runtime")
        }
    }
}

/// Runs live factory subcommands (`start`, `ask` and `whoami`) that require the engine runtime.
pub async fn run_online(runtime: Runtime, args: &FactoryArgs) -> Result<()> {
    match &args.action {
        FactoryAction::Start(start) => run_start(runtime, start).await,
        FactoryAction::Ask(ask) => run_ask(runtime, ask).await,
        FactoryAction::Whoami(whoami) => factory_whoami::run(runtime, whoami).await,
        _ => unreachable!("offline subcommands handled before Runtime::start"),
    }
}

fn run_list(store: &FactoryStore, args: &FactoryListArgs) -> Result<()> {
    if args.json {
        let blueprints = store.blueprints().to_vec();
        write_stdout(|w| write_json(w, &blueprints))
    } else {
        write_stdout(|w| write_factory_list(w, store))
    }
}

fn run_show(store: &FactoryStore, args: &FactoryShowArgs) -> Result<()> {
    let blueprint =
        store
            .blueprint(&args.name)
            .cloned()
            .ok_or_else(|| FactoryError::UnknownBlueprint {
                name: args.name.clone(),
            })?;
    let instance = store.instance(&blueprint.name).cloned();
    let out = FactoryShowOutput {
        blueprint,
        instance,
    };
    if args.json {
        write_stdout(|w| write_json(w, &out))
    } else {
        write_stdout(|w| write_factory_detail(w, &out, &builtin_providers()))
    }
}

fn run_create(store: &mut FactoryStore, args: &FactoryCreateArgs) -> Result<()> {
    let cwd = args.cwd.as_ref().map(|p| p.display().to_string());
    let mut bp = FactoryBlueprint::new(args.name.clone(), cwd);
    if let Some(agent_id) = &args.agent {
        bp.agent_id.clone_from(agent_id);
    }
    bp.model.clone_from(&args.model);
    bp.effort.clone_from(&args.effort);
    let saved = store.save_blueprint(&bp, None)?;
    store.save()?;
    print_warnings(&saved.subagent_warnings(&builtin_providers()));
    if args.json {
        write_stdout(|w| write_json(w, &saved))
    } else {
        write_stdout(|w| writeln!(w, "Created factory blueprint '{}'", saved.name))
    }
}

fn run_add_unit(store: &mut FactoryStore, args: &FactoryAddUnitArgs) -> Result<()> {
    // A model belongs to an agent, so the unit keeps this one even if the factory's changes.
    let agent_id = args.agent.clone().or_else(|| {
        let blueprint = store.blueprint(&args.factory)?;
        args.model.as_ref().map(|_| blueprint.agent_id.clone())
    });
    let unit = UnitSpec {
        title: args.title.clone(),
        role: args.role.clone(),
        attached_documents: args.docs.iter().map(|p| p.display().to_string()).collect(),
        work_in_sub_unit: args.sub_unit,
        agent_id,
        model: args.model.clone(),
        effort: args.effort.clone(),
    };
    let updated = store.add_unit(&args.factory, &unit)?;
    store.save()?;
    let added = FactoryBlueprint {
        units: updated.units.last().cloned().into_iter().collect(),
        ..updated.clone()
    };
    print_warnings(&added.subagent_warnings(&builtin_providers()));
    if args.json {
        write_stdout(|w| write_json(w, &updated))
    } else {
        write_stdout(|w| {
            writeln!(
                w,
                "Added unit '{}' to factory blueprint '{}'",
                args.title.trim(),
                updated.name
            )
        })
    }
}

fn run_remove_unit(store: &mut FactoryStore, args: &FactoryRemoveUnitArgs) -> Result<()> {
    let updated = store.remove_unit(&args.factory, &args.title)?;
    store.save()?;
    if args.json {
        write_stdout(|w| write_json(w, &updated))
    } else {
        write_stdout(|w| {
            writeln!(
                w,
                "Removed unit '{}' from factory blueprint '{}'",
                args.title, updated.name
            )
        })
    }
}

fn run_delete(store: &mut FactoryStore, args: &FactoryDeleteArgs) -> Result<()> {
    let deleted = store.delete_blueprint(&args.name)?;
    store.save()?;
    if args.json {
        write_stdout(|w| write_json(w, &deleted))
    } else {
        write_stdout(|w| writeln!(w, "Deleted factory blueprint '{}'", deleted.name))
    }
}

async fn run_start(mut runtime: Runtime, args: &FactoryStartArgs) -> Result<()> {
    let (mut factories, f_warning) = FactoryStore::load_default();
    if let Some(err) = f_warning {
        runtime.warnings.push(err.to_string());
    }
    let (mut groups, g_warning) = TabGroupStore::load_default();
    if let Some(err) = g_warning {
        runtime.warnings.push(err.to_string());
    }

    // A factory that runs already keeps its own definition.
    let running = groups
        .canonical_group_name(&args.name)
        .and_then(|group| factories.definition(group));
    let blueprint = running
        .as_ref()
        .or_else(|| factories.blueprint(&args.name))
        .cloned()
        .ok_or_else(|| FactoryError::UnknownBlueprint {
            name: args.name.clone(),
        })?;
    if blueprint.units.is_empty() {
        return Err(FactoryError::NoUnits {
            blueprint: blueprint.name,
        }
        .into());
    }
    if let Some(existing) = groups.canonical_group_name(&blueprint.name)
        && running.is_none()
    {
        bail!("tab group '{existing}' already exists and is not a factory");
    }

    let state = poll_sessions(&mut runtime.engine).await;
    if let Some(agent_id) = blueprint.missing_agent(&state.providers) {
        bail!(
            "provider '{agent_id}' is not available, or cannot start sessions and receive messages"
        );
    }
    print_warnings(&blueprint.subagent_warnings(&state.providers));
    let blueprint = match running {
        Some(running) => running,
        None => {
            let group = groups.create_group(&blueprint.name)?;
            factories.create_factory(&blueprint, &group, blueprint.cwd.clone())
        }
    };
    let group_name = blueprint.name.clone();
    groups.save()?;
    factories.save()?;

    let open_manager = groups.control_plane_for(&group_name).cloned().filter(|cp| {
        state.sessions.iter().any(|s| {
            s.agent_id == cp.agent_id && s.session_id == cp.session_id && s.status.is_open()
        })
    });

    let mut launched = Vec::new();
    let mut pending = PendingAttachments::default();
    let outcome = launch_missing(
        &runtime.engine.conversation_service(),
        &blueprint,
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
        launched,
    };
    if args.json {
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
                backend.unit_launch(blueprint, unit, manager.as_ref())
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
                 another start would launch it again",
                launch.title,
                ATTACH_TIMEOUT.as_secs()
            )
        })
        .collect()
}

async fn run_ask(mut runtime: Runtime, args: &FactoryAskArgs) -> Result<()> {
    let (factories, f_warning) = FactoryStore::load_default();
    if let Some(err) = f_warning {
        runtime.warnings.push(err.to_string());
    }
    let (groups, g_warning) = TabGroupStore::load_default();
    if let Some(err) = g_warning {
        runtime.warnings.push(err.to_string());
    }
    let canonical = groups
        .canonical_group_name(&args.name)
        .filter(|g| factories.is_factory(g))
        .ok_or_else(|| FactoryError::UnknownBlueprint {
            name: args.name.clone(),
        })?
        .to_string();
    let manager_ep = groups
        .control_plane_for(&canonical)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Factory '{canonical}' has no running Factory Manager"))?;

    let _ = poll_sessions(&mut runtime.engine).await;
    let text = args.message.join(" ");
    let result: SendMessageResult = runtime
        .engine
        .conversation_service()
        .send_to(&manager_ep, &text)
        .await
        .with_context(|| format!("failed to send message to Factory Manager of '{canonical}'"))?;

    if args.json {
        write_stdout(|w| write_json(w, &result))
    } else {
        print_warnings(&runtime.warnings);
        write_stdout(|w| {
            let via = result
                .delivery
                .as_deref()
                .map(|d| format!(" ({d})"))
                .unwrap_or_default();
            writeln!(
                w,
                "Sent instruction to Factory Manager of '{canonical}'{via}"
            )
        })
    }
}

/// Renders the human-readable list of saved factory blueprints.
pub fn write_factory_list<W: Write>(w: &mut W, store: &FactoryStore) -> io::Result<()> {
    if store.blueprints().is_empty() {
        return writeln!(w, "No saved factory blueprints.");
    }
    for bp in store.blueprints() {
        let status = if store.is_factory(&bp.name) {
            " [running]"
        } else {
            ""
        };
        let unit_word = if bp.units.len() == 1 { "unit" } else { "units" };
        writeln!(
            w,
            "❖ {} ({} {}){status}",
            bp.name,
            bp.units.len(),
            unit_word
        )?;
    }
    Ok(())
}

/// Renders one factory blueprint and its optional active instance. `providers` tell which agents
/// enforce that sub-agents are off.
pub fn write_factory_detail<W: Write>(
    w: &mut W,
    out: &FactoryShowOutput,
    providers: &[ProviderManifest],
) -> io::Result<()> {
    let bp = &out.blueprint;
    writeln!(w, "Factory: {}", bp.name)?;
    writeln!(w, "Provider: {}", bp.agent_id)?;
    writeln!(
        w,
        "Manager: fixed dispatch-only Control Plane, on {}, sub-units: disabled{}",
        bp.manager_choice().label(&[]),
        block_note(&bp.agent_id, providers)
    )?;
    if let Some(cwd) = &bp.cwd {
        writeln!(w, "Folder: {cwd}")?;
    }
    writeln!(
        w,
        "Status: {}",
        if out.instance.is_some() {
            "running"
        } else {
            "blueprint only"
        }
    )?;
    writeln!(w, "Units ({}):", bp.units.len())?;
    for unit in &bp.units {
        writeln!(w, "  • {}", unit.title)?;
        writeln!(w, "      role: {}", unit.role.replace('\n', " "))?;
        writeln!(w, "      runs on: {}", bp.choice_for(unit).label(&[]))?;
        writeln!(
            w,
            "      sub-units: {}",
            if unit.work_in_sub_unit {
                "enabled".to_string()
            } else {
                let agent_id = bp.choice_for(unit).agent_id;
                format!("disabled{}", block_note(&agent_id, providers))
            }
        )?;
        if !unit.attached_documents.is_empty() {
            writeln!(w, "      docs: {}", unit.attached_documents.join(", "))?;
        }
    }
    Ok(())
}

/// What follows "disabled" when `agent_id` does not enforce it itself.
fn block_note(agent_id: &str, providers: &[ProviderManifest]) -> &'static str {
    match providers.iter().find(|p| p.agent_id == agent_id) {
        Some(provider) if provider.supports_subagent_block => "",
        Some(_) => " (prompt rule only)",
        None => " (checked at start)",
    }
}

/// Renders receipts for sessions started by `panoptes factory start`.
pub fn write_start_receipt<W: Write>(w: &mut W, receipt: &FactoryStartReceipt) -> io::Result<()> {
    if receipt.launched.is_empty() {
        return writeln!(w, "Factory '{}' is already running.", receipt.factory);
    }
    writeln!(
        w,
        "Started factory '{}' ({} session(s)):",
        receipt.factory,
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
