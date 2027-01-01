//! `panoptes summary`: read, persist, or clear a group control plane's live status summary.

use crate::cli::{SummaryAction, SummaryArgs, SummaryClearArgs, SummaryGetArgs, SummarySetArgs};
use crate::commands::{load_factories, print_warnings, write_json, write_stdout};
use crate::factories::FactoryStore;
use crate::group_summaries::{GroupSummary, GroupSummaryError, GroupSummaryStore};
use crate::tab_groups::TabGroupStore;
use anyhow::Result;
use panoptes_dash_core::clock::now_ms;
use serde::Serialize;
use std::io::{self, Write};

/// Message shown when a group has no control-plane orchestrator.
pub const NO_ORCHESTRATOR_MESSAGE: &str =
    "This feature is not available because no orchestrator is present.";

/// JSON response returned by `panoptes summary get <group> --json`.
#[derive(Debug, Clone, Serialize)]
pub struct GroupSummaryLookup {
    /// Canonical tab group name.
    pub group: String,
    /// Whether the group currently has a registered control plane.
    pub has_control_plane: bool,
    /// Persisted summary record, if any.
    pub summary: Option<GroupSummary>,
}

/// JSON response returned by `panoptes summary clear <group> --json`.
#[derive(Debug, Clone, Serialize)]
pub struct ClearSummaryResult {
    /// Canonical tab group name.
    pub group: String,
    /// Whether a persisted summary existed and was removed.
    pub cleared: bool,
}

/// Executes `panoptes summary <set|get|clear>` without starting providers or plugins.
pub fn run(args: &SummaryArgs) -> Result<()> {
    let (factories, groups) = load_factories();
    let stores = (&factories, &groups);
    let (mut summaries, summary_warnings) = GroupSummaryStore::load_default();
    if !summary_warnings.is_empty() {
        let msgs: Vec<String> = summary_warnings.iter().map(ToString::to_string).collect();
        print_warnings(&msgs);
    }

    match &args.action {
        SummaryAction::Set(set) => run_set(stores, &mut summaries, set, now_ms()),
        SummaryAction::Get(get) => run_get(stores, &summaries, get),
        SummaryAction::Clear(clear) => run_clear(&groups, &mut summaries, clear),
    }
}

fn run_set(
    (factories, groups): (&FactoryStore, &TabGroupStore),
    summaries: &mut GroupSummaryStore,
    args: &SummarySetArgs,
    updated_at_ms: u64,
) -> Result<()> {
    let canonical = groups
        .canonical_group_name(&args.group)
        .ok_or_else(|| GroupSummaryError::UnknownGroup {
            name: args.group.clone(),
        })?
        .to_string();
    let control_plane = factories
        .manager_of(groups, &canonical)
        .cloned()
        .ok_or_else(|| GroupSummaryError::NoControlPlane {
            group: canonical.clone(),
        })?;

    let saved = summaries
        .set(&canonical, &args.text(), updated_at_ms, Some(control_plane))?
        .clone();
    summaries.save_group(&canonical)?;

    if args.json {
        write_stdout(|w| write_json(w, &saved))
    } else {
        write_stdout(|w| write_set_receipt(w, &saved))
    }
}

fn run_get(
    (factories, groups): (&FactoryStore, &TabGroupStore),
    summaries: &GroupSummaryStore,
    args: &SummaryGetArgs,
) -> Result<()> {
    if let Some(requested) = args.group.as_deref() {
        let canonical = groups
            .canonical_group_name(requested)
            .ok_or_else(|| GroupSummaryError::UnknownGroup {
                name: requested.to_string(),
            })?
            .to_string();
        let has_control_plane = factories.manager_of(groups, &canonical).is_some();
        let summary = if has_control_plane {
            summaries.get(&canonical).cloned()
        } else {
            None
        };
        let lookup = GroupSummaryLookup {
            group: canonical,
            has_control_plane,
            summary,
        };
        return if args.json {
            write_stdout(|w| write_json(w, &lookup))
        } else {
            write_stdout(|w| write_single_summary(w, &lookup))
        };
    }

    let entries: Vec<GroupSummary> = summaries
        .all()
        .filter(|entry| factories.manager_of(groups, &entry.group).is_some())
        .cloned()
        .collect();
    if args.json {
        write_stdout(|w| write_json(w, &entries))
    } else {
        write_stdout(|w| write_all_summaries(w, &entries))
    }
}

fn run_clear(
    groups: &TabGroupStore,
    summaries: &mut GroupSummaryStore,
    args: &SummaryClearArgs,
) -> Result<()> {
    let canonical = groups
        .canonical_group_name(&args.group)
        .ok_or_else(|| GroupSummaryError::UnknownGroup {
            name: args.group.clone(),
        })?
        .to_string();
    let cleared = summaries.remove_group(&canonical)?;
    let result = ClearSummaryResult {
        group: canonical,
        cleared,
    };
    if args.json {
        write_stdout(|w| write_json(w, &result))
    } else {
        write_stdout(|w| write_clear_receipt(w, &result))
    }
}

/// Renders the confirmation line(s) for `panoptes summary set`.
pub fn write_set_receipt<W: Write>(w: &mut W, record: &GroupSummary) -> io::Result<()> {
    let lines = record.lines();
    if lines.len() <= 1 {
        writeln!(
            w,
            "Updated summary for {}: {}",
            record.group, record.summary
        )
    } else {
        writeln!(w, "Updated summary for {}:", record.group)?;
        for line in lines {
            writeln!(w, "  {line}")?;
        }
        Ok(())
    }
}

/// Renders `panoptes summary get <group>`.
pub fn write_single_summary<W: Write>(w: &mut W, lookup: &GroupSummaryLookup) -> io::Result<()> {
    if !lookup.has_control_plane {
        return writeln!(w, "{}: {NO_ORCHESTRATOR_MESSAGE}", lookup.group);
    }
    match &lookup.summary {
        Some(record) => {
            let lines = record.lines();
            if lines.len() <= 1 {
                writeln!(w, "{}: {}", record.group, record.summary)
            } else {
                writeln!(w, "{}:", record.group)?;
                for line in lines {
                    writeln!(w, "  {line}")?;
                }
                Ok(())
            }
        }
        None => writeln!(w, "{}: (no summary recorded yet)", lookup.group),
    }
}

/// Renders `panoptes summary get` (all groups).
pub fn write_all_summaries<W: Write>(w: &mut W, entries: &[GroupSummary]) -> io::Result<()> {
    if entries.is_empty() {
        return writeln!(w, "No persisted control-plane summaries.");
    }
    for entry in entries {
        let lines = entry.lines();
        if lines.len() <= 1 {
            writeln!(w, "{}: {}", entry.group, entry.summary)?;
        } else {
            writeln!(w, "{}:", entry.group)?;
            for line in lines {
                writeln!(w, "  {line}")?;
            }
        }
    }
    Ok(())
}

/// Renders `panoptes summary clear <group>`.
pub fn write_clear_receipt<W: Write>(w: &mut W, result: &ClearSummaryResult) -> io::Result<()> {
    if result.cleared {
        writeln!(w, "Cleared summary for {}.", result.group)
    } else {
        writeln!(w, "No summary was set for {}.", result.group)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_protocol::SessionEndpoint;
    use tempfile::tempdir;

    fn setup_stores() -> (tempfile::TempDir, TabGroupStore, GroupSummaryStore) {
        let dir = tempdir().unwrap();
        let (mut groups, _) = TabGroupStore::load_from_path(dir.path().join("groups.json"));
        groups.create_group("Backend").unwrap();
        groups.create_group("Solo").unwrap();
        groups
            .set_control_plane(
                "Backend",
                Some(SessionEndpoint {
                    agent_id: "claude-code".into(),
                    session_id: "cp-1".into(),
                }),
            )
            .unwrap();
        let (summaries, _) = GroupSummaryStore::load_from_dir(dir.path().join("summaries"));
        (dir, groups, summaries)
    }

    #[test]
    fn set_refuses_unknown_group_and_group_without_control_plane() {
        let (_dir, groups, mut summaries) = setup_stores();
        let missing = SummarySetArgs {
            group: "Ghost".into(),
            actions: Vec::new(),
            idle: None,
            status: vec!["Doing".into(), "work".into()],
            json: false,
        };
        let err = run_set(
            (&FactoryStore::new_in_memory(), &groups),
            &mut summaries,
            &missing,
            1_000,
        )
        .unwrap_err();
        assert!(err.to_string().contains("does not exist"), "{err}");

        let no_cp = SummarySetArgs {
            group: "Solo".into(),
            actions: Vec::new(),
            idle: None,
            status: vec!["Doing".into(), "work".into()],
            json: false,
        };
        let err = run_set(
            (&FactoryStore::new_in_memory(), &groups),
            &mut summaries,
            &no_cp,
            1_000,
        )
        .unwrap_err();
        assert!(err.to_string().contains("no control plane"), "{err}");
    }

    #[test]
    fn formatters_render_expected_lines() {
        let mut buf = Vec::new();
        write_single_summary(
            &mut buf,
            &GroupSummaryLookup {
                group: "Solo".into(),
                has_control_plane: false,
                summary: None,
            },
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            format!("Solo: {NO_ORCHESTRATOR_MESSAGE}\n")
        );
    }
}
