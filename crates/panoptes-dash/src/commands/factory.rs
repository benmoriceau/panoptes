//! `panoptes factory`: create, inspect, manage and message factories. `factory_start.rs` starts them.

use crate::bootstrap::Runtime;
use crate::changes::SharedStore;
use crate::cli::{
    FactoryAction, FactoryAddUnitArgs, FactoryArgs, FactoryAskArgs, FactoryCreateArgs,
    FactoryDeleteArgs, FactoryExportArgs, FactoryImportArgs, FactoryListArgs,
    FactoryRemoveUnitArgs, FactoryShowArgs,
};
use crate::commands::{
    factory_start, factory_whoami, poll_sessions, print_warnings, write_json, write_stdout,
};
use crate::factories::{
    FactoryBlueprint, FactoryError, FactoryInstance, FactoryStore, TransferError, UnitSpec,
    export_blueprint, read_blueprint,
};
use crate::tab_groups::TabGroupStore;
use anyhow::{Context, Result, bail};
use panoptes_dash_core::adapter::AdapterRegistry;
use panoptes_dash_protocol::{ProviderManifest, SendMessageResult};
use panoptes_dash_providers::register_builtin_providers;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{self, Write};

/// JSON output returned by `panoptes factory show --json`.
#[derive(Debug, Clone, Serialize)]
pub struct FactoryShowOutput {
    /// Saved blueprint definition.
    pub blueprint: FactoryBlueprint,
    /// The factories started from it.
    pub factories: Vec<FactoryInstance>,
}

/// An entry of `panoptes factory list --json`.
#[derive(Debug, Clone, Serialize)]
pub struct FactoryListEntry {
    /// Saved blueprint definition.
    #[serde(flatten)]
    pub blueprint: FactoryBlueprint,
    /// Names of the factories started from it.
    pub factories: Vec<String>,
}

/// JSON output returned by `panoptes factory export --json`.
#[derive(Debug, Clone, Serialize)]
struct FactoryExportOutput {
    path: std::path::PathBuf,
    blueprint: String,
}

/// The saved factories and tabs. Adds what could not be read to `warnings`.
pub(super) fn load_stores(warnings: &mut Vec<String>) -> (FactoryStore, TabGroupStore) {
    let (factories, factories_error) = FactoryStore::load_default();
    let (groups, groups_error) = TabGroupStore::load_default();
    warnings.extend(factories_error.map(|err| err.to_string()));
    warnings.extend(groups_error.map(|err| err.to_string()));
    (factories, groups)
}

/// Names of the factories started from the blueprint `name`.
pub(super) fn factory_names(
    store: &FactoryStore,
    groups: &TabGroupStore,
    name: &str,
) -> Vec<String> {
    let factories = store.running_from(name, groups);
    factories.map(|factory| factory.group.clone()).collect()
}

/// The stored name of the running factory `name`.
///
/// # Errors
/// There is none. If `name` is a blueprint, the error lists its factories.
pub(super) fn running_factory(
    store: &FactoryStore,
    groups: &TabGroupStore,
    name: &str,
) -> Result<String> {
    if let Some(group) = groups.canonical_group_name(name)
        && store.is_factory(group)
    {
        return Ok(group.to_string());
    }
    let Some(blueprint) = store.blueprint(name) else {
        let name = name.to_string();
        return Err(FactoryError::UnknownFactory { name }.into());
    };
    let names = factory_names(store, groups, name);
    if names.is_empty() {
        bail!(
            "'{0}' is a blueprint without a factory: `panoptes factory start '{0}'` starts one",
            blueprint.name
        );
    }
    bail!(
        "'{}' is a blueprint, not a factory; its factories: {}",
        blueprint.name,
        names.join(", ")
    );
}

/// The built-in agents, known without starting any provider or plugin.
fn builtin_providers() -> Vec<ProviderManifest> {
    let mut registry = AdapterRegistry::new();
    register_builtin_providers(&mut registry, &BTreeMap::new());
    registry.manifests()
}

/// Runs blueprint-only factory subcommands without starting providers or plugins.
pub fn run_offline(args: &FactoryArgs) -> Result<()> {
    let mut warnings = Vec::new();
    let (mut store, groups) = load_stores(&mut warnings);
    print_warnings(&warnings);
    match &args.action {
        FactoryAction::List(list) => run_list(&store, &groups, list),
        FactoryAction::Show(show) => run_show(&store, &groups, show),
        FactoryAction::Create(create) => run_create(&mut store, create),
        FactoryAction::AddUnit(add) => run_add_unit(&mut store, &groups, add),
        FactoryAction::RemoveUnit(rem) => run_remove_unit(&mut store, &groups, rem),
        FactoryAction::Delete(del) => run_delete(&mut store, del),
        FactoryAction::Export(export) => run_export(&store, export),
        FactoryAction::Import(import) => run_import(&mut store, import),
        FactoryAction::Start(_)
        | FactoryAction::StartMissing(_)
        | FactoryAction::Ask(_)
        | FactoryAction::Whoami(_) => {
            unreachable!("these require Runtime")
        }
    }
}

/// Runs live factory subcommands (`start`, `start-missing`, `ask` and `whoami`) that require the engine runtime.
pub async fn run_online(runtime: Runtime, args: &FactoryArgs) -> Result<()> {
    match &args.action {
        FactoryAction::Start(start) => factory_start::run_start(runtime, start).await,
        FactoryAction::StartMissing(start) => {
            factory_start::run_start_missing(runtime, start).await
        }
        FactoryAction::Ask(ask) => run_ask(runtime, ask).await,
        FactoryAction::Whoami(whoami) => factory_whoami::run(runtime, whoami).await,
        _ => unreachable!("offline subcommands handled before Runtime::start"),
    }
}

fn run_list(store: &FactoryStore, groups: &TabGroupStore, args: &FactoryListArgs) -> Result<()> {
    if args.json {
        let entry = |blueprint: &FactoryBlueprint| FactoryListEntry {
            blueprint: blueprint.clone(),
            factories: factory_names(store, groups, &blueprint.name),
        };
        let entries: Vec<_> = store.blueprints().iter().map(entry).collect();
        write_stdout(|w| write_json(w, &entries))
    } else {
        write_stdout(|w| write_factory_list(w, store, groups))
    }
}

fn run_show(store: &FactoryStore, groups: &TabGroupStore, args: &FactoryShowArgs) -> Result<()> {
    let blueprint =
        store
            .blueprint(&args.name)
            .cloned()
            .ok_or_else(|| FactoryError::UnknownBlueprint {
                name: args.name.clone(),
            })?;
    let factories = store.running_from(&blueprint.name, groups);
    let factories = factories.cloned().collect();
    let out = FactoryShowOutput {
        blueprint,
        factories,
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

fn run_add_unit(
    store: &mut FactoryStore,
    groups: &TabGroupStore,
    args: &FactoryAddUnitArgs,
) -> Result<()> {
    let unit = UnitSpec {
        title: args.title.clone(),
        role: args.role.clone(),
        attached_documents: args.docs.iter().map(|p| p.display().to_string()).collect(),
        work_in_sub_unit: args.sub_unit,
        agent_id: Some(args.agent.clone()),
        model: Some(args.model.clone()),
        effort: args.effort.clone(),
    };
    let updated = store.add_unit(&args.blueprint, &unit)?;
    store.save()?;
    let added = FactoryBlueprint {
        units: updated.units.last().cloned().into_iter().collect(),
        ..updated.clone()
    };
    print_warnings(&added.subagent_warnings(&builtin_providers()));
    note_unchanged_factories(store, groups, &updated.name);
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

fn run_remove_unit(
    store: &mut FactoryStore,
    groups: &TabGroupStore,
    args: &FactoryRemoveUnitArgs,
) -> Result<()> {
    let updated = store.remove_unit(&args.blueprint, &args.title)?;
    store.save()?;
    note_unchanged_factories(store, groups, &updated.name);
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

/// Tells on stderr that the factories of the blueprint `name` do not take its change over.
fn note_unchanged_factories(store: &FactoryStore, groups: &TabGroupStore, name: &str) {
    let names = factory_names(store, groups, name);
    if !names.is_empty() {
        eprintln!(
            "Only the blueprint changed. Its factories keep the version they started with: {}",
            names.join(", ")
        );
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

fn run_export(store: &FactoryStore, args: &FactoryExportArgs) -> Result<()> {
    let blueprint =
        store
            .blueprint(&args.blueprint)
            .ok_or_else(|| FactoryError::UnknownBlueprint {
                name: args.blueprint.clone(),
            })?;
    let home = dirs::home_dir();
    let path = match export_blueprint(blueprint, &args.folder, args.force, home.as_deref()) {
        Ok(path) => path,
        Err(TransferError::AlreadyExists { path }) => {
            bail!(
                "File already exists: {} (pass --force to overwrite)",
                path.display()
            );
        }
        Err(err) => return Err(err.into()),
    };
    if args.json {
        write_stdout(|w| {
            write_json(
                w,
                &FactoryExportOutput {
                    path,
                    blueprint: blueprint.name.clone(),
                },
            )
        })
    } else {
        write_stdout(|w| writeln!(w, "{}", path.display()))
    }
}

fn run_import(store: &mut FactoryStore, args: &FactoryImportArgs) -> Result<()> {
    let home = dirs::home_dir();
    let decoded = read_blueprint(&args.file, home.as_deref())?;
    let saved = store.import_blueprint(&decoded, args.name.as_deref())?;
    store.save()?;
    print_warnings(&saved.subagent_warnings(&builtin_providers()));
    if args.json {
        write_stdout(|w| write_json(w, &saved))
    } else {
        write_stdout(|w| writeln!(w, "Imported factory blueprint '{}'", saved.name))
    }
}

async fn run_ask(mut runtime: Runtime, args: &FactoryAskArgs) -> Result<()> {
    let (factories, groups) = load_stores(&mut runtime.warnings);
    let canonical = running_factory(&factories, &groups, &args.name)?;
    let manager_ep = factories
        .manager_of(&groups, &canonical)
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

/// Renders the human-readable list of saved factory blueprints, each with its factories.
pub fn write_factory_list<W: Write>(
    w: &mut W,
    store: &FactoryStore,
    groups: &TabGroupStore,
) -> io::Result<()> {
    if store.blueprints().is_empty() {
        writeln!(w, "No saved factory blueprints.")?;
    }
    for bp in store.blueprints() {
        let unit_word = if bp.units.len() == 1 { "unit" } else { "units" };
        writeln!(w, "❖ {} ({} {})", bp.name, bp.units.len(), unit_word)?;
        for factory in store.running_from(&bp.name, groups) {
            writeln!(w, "    {} [running]", factory.group)?;
        }
    }
    for factory in store.running(groups) {
        if store.blueprint(&factory.blueprint_name).is_none() {
            writeln!(w, "{} [running, blueprint deleted]", factory.group)?;
        }
    }
    Ok(())
}

/// Renders one factory blueprint and the names of its factories. `providers` tell which agents
/// enforce that sub-agents are off.
pub fn write_factory_detail<W: Write>(
    w: &mut W,
    out: &FactoryShowOutput,
    providers: &[ProviderManifest],
) -> io::Result<()> {
    let bp = &out.blueprint;
    writeln!(w, "Blueprint: {}", bp.name)?;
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
    let names: Vec<_> = out.factories.iter().map(|f| f.group.as_str()).collect();
    let names = if names.is_empty() {
        "none".to_string()
    } else {
        names.join(", ")
    };
    writeln!(w, "Factories: {names}")?;
    writeln!(w, "Units ({}):", bp.units.len())?;
    for unit in &bp.units {
        writeln!(w, "  • {}", unit.title)?;
        if unit.role.contains('\n') {
            writeln!(w, "      role:")?;
            for line in unit.role.split('\n') {
                if line.is_empty() {
                    writeln!(w)?;
                } else {
                    writeln!(w, "        {line}")?;
                }
            }
        } else {
            writeln!(w, "      role: {}", unit.role)?;
        }
        writeln!(w, "      runs on: {}", unit.runs_on_label(&[]))?;
        writeln!(
            w,
            "      sub-units: {}",
            if unit.work_in_sub_unit {
                "enabled".to_string()
            } else {
                let note = unit
                    .choice()
                    .map_or("", |choice| block_note(&choice.agent_id, providers));
                format!("disabled{note}")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_factory_detail_prints_multiline_role_indented_and_single_line_inline() {
        let mut bp = FactoryBlueprint::new("Acme", None);
        bp.units.push(UnitSpec {
            title: "Single".into(),
            role: "Implements routes".into(),
            agent_id: Some("claude-code".into()),
            model: Some("opus".into()),
            ..UnitSpec::default()
        });
        bp.units.push(UnitSpec {
            title: "Multi".into(),
            role: "First paragraph.\n\nSecond paragraph.\nThird line.".into(),
            agent_id: Some("claude-code".into()),
            model: Some("opus".into()),
            ..UnitSpec::default()
        });
        let out = FactoryShowOutput {
            blueprint: bp,
            factories: Vec::new(),
        };
        let mut buf = Vec::new();
        write_factory_detail(&mut buf, &out, &[]).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert!(text.contains("      role: Implements routes\n"), "{text}");
        assert!(
            text.contains(
                "      role:\n        First paragraph.\n\n        Second paragraph.\n        Third line.\n"
            ),
            "{text}"
        );
    }
}
