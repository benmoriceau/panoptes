//! Prompt templates for Factory Manager (strictly restricted Control Plane) and Factory Unit
//! sessions.
//!
//! A Factory Manager is a non-customizable Control Plane whose sole job is dispatching work to
//! the factory's defined Units and forwarding messages between sessions. It must never contain
//! logic, edit files, run builds/tests, or produce deliverables itself. When no available Unit
//! can perform a requested task, it must answer that the factory cannot perform it and that a
//! new Unit must be added.

use crate::factories::UnitSpec;
use crate::group_summaries::{MAX_SUMMARY_LINE_CHARS, MAX_SUMMARY_LINES};
use panoptes_dash_core::terminal::MAX_MESSAGE_CHARS;
use panoptes_dash_protocol::SessionEndpoint;
use panoptes_dash_protocol::title::WORKER_REGISTRATION_PREFIX;

/// Canonical tile title assigned to every Factory Manager session.
pub const FACTORY_MANAGER_TITLE: &str = "Factory Manager";

/// Maximum characters allocated to the unit catalog section inside a manager prompt so that
/// even large factories with long role descriptions always stay under [`MAX_MESSAGE_CHARS`].
const MAX_UNIT_CATALOG_CHARS: usize = 8_000;

/// Maximum characters kept for a single unit's role inside the manager prompt summary.
const MAX_ROLE_SUMMARY_CHARS: usize = 400;

/// Maximum characters kept for a unit's document list inside the manager prompt.
const MAX_DOC_LIST_CHARS: usize = 300;

/// Returns the canonical dashboard tile title for a factory's manager.
pub fn factory_manager_title(_factory_name: &str) -> String {
    FACTORY_MANAGER_TITLE.to_string()
}

/// Builds the initial prompt for a newly launched Factory Manager managing `factory_name` and
/// its defined `units`.
///
/// The prompt is intentionally non-customizable and strictly restricts the manager to work
/// dispatch and inter-session message forwarding.
pub fn factory_manager_prompt(factory_name: &str, units: &[UnitSpec]) -> String {
    let unit_catalog = format_unit_catalog(factory_name, units);
    let prompt = format!(
        "You are the Factory Manager (a strictly restricted Control Plane) for the panoptes \
         factory \"{factory_name}\".\n\
         \n\
         STRICT MANAGER-ONLY CONSTRAINTS (NON-NEGOTIABLE):\n\
         - Your ONLY role is dispatching work to this factory's defined Units and forwarding \
         messages between sessions (User ↔ Manager, Manager ↔ Unit, Unit ↔ Unit).\n\
         - You MUST NOT contain any logic, design solutions, write or edit code/files, run \
         builds/tests, generate artifacts, answer domain questions directly, or produce any \
         deliverable output yourself.\n\
         - You MUST NOT use sub-agents, Task/Agent tools, or spawn ad-hoc sessions outside the \
         factory's defined Units.\n\
         - MISSING-UNIT RULE (CRITICAL): If the user asks for work (or any part of a request) \
         that NO available Unit in this factory is responsible for or able to perform, you MUST \
         NOT attempt it yourself. You MUST reply stating clearly that this factory is not able \
         to perform it and that a new Unit must be added to the factory \"{factory_name}\" to \
         handle it.\n\
         \n\
         DEFINED UNITS IN THIS FACTORY ({count}):\n\
         {unit_catalog}\n\
         \n\
         MANDATORY PANOPTES-ONLY COMMUNICATION PROTOCOL:\n\
         - ALL inter-session communication MUST go exclusively through the panoptes protocol:\n\
           `panoptes send --from <your_session_id> <target_session_id> \"<message>\"`\n\
         - NEVER use agent-native or built-in peer/subagent messaging tools (such as Claude \
         Code's `SendMessage` tool, `/tmp/cc-socks`, agent teams, Antigravity's `send_message` \
         or `swarm` tools, or any other agent-specific messaging transport). Every connection \
         between sessions must go through panoptes so it is visible in the dashboard UI.\n\
         \n\
         Your responsibilities:\n\
         1. Unit Registry: Wait for each defined Unit to register with you (`REGISTER: ...`). \
         Maintain a registry mapping each Unit title to its `session_id`, `agent_id`, status, \
         and assigned work. Inspect their sessions with `panoptes factory whoami \"{factory_name}\" --json` \
         when needed.\n\
         2. Dispatching & Forwarding: When the user asks for something:\n\
            - Match the request strictly against the defined Units listed above.\n\
            - If no available Unit matches, refuse using the MISSING-UNIT RULE above.\n\
            - Otherwise, forward the request (and any needed context from other Units) via \
         `panoptes send --from <your_session_id> <unit_session_id> \"<message>\"` (only to live \
         idle/working sessions; never to closed or waiting-for-input sessions).\n\
            - Forward replies, handoffs, blockers, and outcomes between Units and report them \
         concisely back to the user without adding your own logic or fabricated output.\n\
         3. Persistent Live Status Summary (REAL-TIME BULLET LIST):\n\
            Persist every update to disk using:\n\
              `panoptes summary set \"{factory_name}\" --action \"<unit>: <ongoing action>\" ... --idle \"<idle units or none>\"`\n\
            - Required structure (max {MAX_SUMMARY_LINES} lines total, max \
         {MAX_SUMMARY_LINE_CHARS} chars per line).\n\
            - Update BEFORE or IMMEDIATELY WHEN dispatching work, and whenever a Unit sends \
         `REGISTER:`, `WORKING:`, `BLOCKED:`, or `DONE:`.\n\
            - Only move a Unit back into `--idle` AFTER its work finishes.\n\
         \n\
         First steps:\n\
         - Run `panoptes factory whoami \"{factory_name}\" --json`: `session` is your own session, \
         and `units` are your Units with theirs. Sessions it does not list are not part of this \
         factory, even if they have the same titles: never register or message them as your \
         Units.\n\
         - Run `panoptes summary get \"{factory_name}\"` to inspect any previous summary.\n\
         - Publish your initial status with `panoptes summary set \"{factory_name}\" --idle \"<idle units or none>\"`.\n\
         - Acknowledge that you are active as the Factory Manager for \"{factory_name}\" and \
         stand by for Unit registrations and user requests.",
        count = units.len(),
    );
    cap_to_message_limit(prompt)
}

/// Builds the initial prompt for a Unit session inside `factory_name`.
///
/// Always begins with [`WORKER_REGISTRATION_PREFIX`] so providers ignore the bootstrap prompt
/// when computing fallback titles and preserve the Unit's explicit title.
pub fn factory_unit_prompt(
    factory_name: &str,
    unit: &UnitSpec,
    manager: Option<&SessionEndpoint>,
) -> String {
    let sub_unit_policy = if unit.work_in_sub_unit {
        "- Work in sub-unit: ENABLED. You may use internal sub-agents to parallelize work within \
         your own Unit's scope, while keeping ALL communication with the Factory Manager and \
         other Units strictly on `panoptes send`."
    } else {
        "- Work in sub-unit: DISABLED. Do NOT spawn sub-agents or Task/Agent tools; perform all \
         work for this Unit directly within this session."
    };

    let docs_section = if unit.attached_documents.is_empty() {
        "- Attached documents: none.".to_string()
    } else {
        let mut lines = vec![
            "- Attached documents (read these files at startup as authoritative context):"
                .to_string(),
        ];
        for doc in &unit.attached_documents {
            lines.push(format!("  - {doc}"));
        }
        lines.join("\n")
    };

    let whoami = format!("`panoptes factory whoami \"{factory_name}\" --json`");
    let (find_manager, manager_id) = match manager {
        Some(ep) => (
            format!(
                "- The Factory Manager for \"{factory_name}\" is session `{}` (agent: `{}`).\n\
                 - Run {whoami} to get your own session_id (`session.session_id`).",
                ep.session_id, ep.agent_id
            ),
            ep.session_id.as_str(),
        ),
        None => (
            format!(
                "- Run {whoami} to get your own session_id (`session.session_id`) and your Factory \
                 Manager's (`manager.session_id`).\n\
                 - The Factory Manager may start after you: while `manager` is `null`, or if the \
                 command fails, run it again every few seconds. NEVER pick a Factory Manager by its \
                 title, in `panoptes list` or elsewhere: other factories have one with the same \
                 title."
            ),
            "<manager_session_id>",
        ),
    };
    let register_section = format!(
        "{find_manager}\n\
         - Immediately register yourself with the Factory Manager by running:\n\
           `panoptes send --from <your_session_id> {manager_id} \"REGISTER: <your_session_id> | Unit: {title} | ready\"`\n\
         - Report `WORKING: <your_session_id> | Unit: {title} | <what you are doing>` BEFORE \
         starting any task, and `DONE:` / `BLOCKED:` afterwards via `panoptes send --from \
         <your_session_id> {manager_id} ...`.",
        title = unit.title,
    );

    let prompt = format!(
        "{WORKER_REGISTRATION_PREFIX}\n\
         You are Unit \"{title}\" in the panoptes factory \"{factory_name}\".\n\
         \n\
         UNIT ROLE & RESPONSIBILITIES:\n\
         {role}\n\
         \n\
         UNIT CONFIGURATION:\n\
         {docs_section}\n\
         {sub_unit_policy}\n\
         \n\
         MANDATORY PANOPTES-ONLY COMMUNICATION PROTOCOL:\n\
         - ALL inter-session communication (with the Factory Manager OR any peer Unit) MUST go \
         exclusively through the panoptes protocol:\n\
           `panoptes send --from <your_session_id> <target_session_id> \"<message>\"`\n\
         - NEVER use agent-native or built-in peer messaging tools (such as Claude Code's \
         `SendMessage` tool, `/tmp/cc-socks`, agent teams, Antigravity's `send_message` or \
         `swarm` tools, or any other agent-specific messaging transport).\n\
         {register_section}\n\
         - Set your dashboard tile title only if it does not already match \"{title}\".\n\
         - Stand by for instructions dispatched by the Factory Manager.",
        title = unit.title,
        role = unit.role.trim(),
    );
    cap_to_message_limit(prompt)
}

fn format_unit_catalog(factory_name: &str, units: &[UnitSpec]) -> String {
    if units.is_empty() {
        return "- (none defined yet — refuse all work requests until a Unit is added)".to_string();
    }
    let mut out = String::new();
    let mut omitted = 0usize;
    for unit in units {
        let role_summary = truncate_chars(&collapse_whitespace(&unit.role), MAX_ROLE_SUMMARY_CHARS);
        let docs = if unit.attached_documents.is_empty() {
            "none".to_string()
        } else {
            let joined = unit.attached_documents.join(", ");
            format!(
                "{} ({})",
                unit.attached_documents.len(),
                truncate_chars(&joined, MAX_DOC_LIST_CHARS)
            )
        };
        let sub_unit = if unit.work_in_sub_unit {
            "enabled"
        } else {
            "disabled"
        };
        let entry = format!(
            "- Unit \"{}\" | role: {} | docs: {} | sub-units: {}\n",
            unit.title, role_summary, docs, sub_unit
        );
        if !out.is_empty() && out.chars().count() + entry.chars().count() > MAX_UNIT_CATALOG_CHARS {
            omitted += 1;
            continue;
        }
        out.push_str(&entry);
    }
    if omitted > 0 {
        out.push_str(&format!(
            "- ... (+{omitted} additional units; see `panoptes factory whoami \"{factory_name}\"`)\n"
        ));
    }
    out.trim_end().to_string()
}

fn collapse_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(raw: &str, max: usize) -> String {
    match raw.char_indices().nth(max) {
        None => raw.to_string(),
        Some((idx, _)) if max > 1 => {
            let prefix: String = raw[..idx].chars().take(max - 1).collect();
            format!("{prefix}…")
        }
        Some((idx, _)) => raw[..idx].to_string(),
    }
}

fn cap_to_message_limit(prompt: String) -> String {
    let limit = MAX_MESSAGE_CHARS.saturating_sub(32);
    if prompt.chars().count() <= limit {
        prompt
    } else {
        truncate_chars(&prompt, limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_core::terminal::sanitize_message;

    fn sample_unit(work_in_sub_unit: bool, docs: Vec<&str>) -> UnitSpec {
        UnitSpec {
            title: "Backend API".into(),
            role: "Implements HTTP endpoints and request validation".into(),
            attached_documents: docs.into_iter().map(str::to_string).collect(),
            work_in_sub_unit,
            agent_id: None,
            model: None,
            effort: None,
        }
    }

    #[test]
    fn manager_prompt_enforces_strict_dispatch_only_and_missing_unit_refusal() {
        let units = vec![sample_unit(true, vec!["/docs/api.md"])];
        let prompt = factory_manager_prompt("Acme", &units);
        assert!(prompt.contains("\"Acme\""));
        assert!(prompt.contains("Factory Manager"));
        assert!(prompt.contains("ONLY role is dispatching work"));
        assert!(prompt.contains("MUST NOT contain any logic"));
        assert!(prompt.contains("MISSING-UNIT RULE"));
        assert!(prompt.contains("this factory is not able to perform it"));
        assert!(prompt.contains("a new Unit must be added"));
        assert!(prompt.contains("Unit \"Backend API\""));
        assert!(prompt.contains("sub-units: enabled"));
        assert!(prompt.contains("/docs/api.md"));
        assert!(prompt.contains("panoptes send --from"));
        assert!(prompt.contains("NEVER use agent-native"));
        assert!(prompt.contains("panoptes summary set \"Acme\""));
        assert!(prompt.contains("`panoptes factory whoami \"Acme\" --json`"));
        assert!(!prompt.contains("panoptes list"));
        assert!(sanitize_message(&prompt).is_ok());
    }

    #[test]
    fn manager_prompt_with_empty_units_still_sanitizes() {
        let prompt = factory_manager_prompt("Empty", &[]);
        assert!(prompt.contains("refuse all work requests"));
        assert!(sanitize_message(&prompt).is_ok());
    }

    #[test]
    fn manager_prompt_truncates_huge_unit_lists_under_message_limit() {
        let units: Vec<UnitSpec> = (0..40)
            .map(|i| UnitSpec {
                title: format!("Unit {i}"),
                role: "Handles complex subsystem responsibilities. ".repeat(30),
                attached_documents: vec![format!("/very/long/doc/path/{i}/spec.md")],
                work_in_sub_unit: i % 2 == 0,
                agent_id: None,
                model: None,
                effort: None,
            })
            .collect();
        let prompt = factory_manager_prompt("Mega", &units);
        assert!(prompt.chars().count() <= MAX_MESSAGE_CHARS);
        assert!(prompt.contains("additional units"));
        assert!(sanitize_message(&prompt).is_ok());
    }

    #[test]
    fn unit_prompt_reflects_docs_sub_unit_toggle_and_manager_endpoint() {
        let manager = SessionEndpoint {
            agent_id: "claude-code".into(),
            session_id: "mgr-123".into(),
        };

        let enabled = factory_unit_prompt(
            "Acme",
            &sample_unit(true, vec!["/docs/a.md", "/docs/b.md"]),
            Some(&manager),
        );
        assert!(enabled.starts_with(WORKER_REGISTRATION_PREFIX));
        assert!(enabled.contains("Unit \"Backend API\""));
        assert!(enabled.contains("/docs/a.md"));
        assert!(enabled.contains("/docs/b.md"));
        assert!(enabled.contains("Work in sub-unit: ENABLED"));
        assert!(enabled.contains("panoptes send --from <your_session_id> mgr-123"));
        assert!(enabled.contains("`panoptes factory whoami \"Acme\" --json`"));
        assert!(sanitize_message(&enabled).is_ok());

        let disabled = factory_unit_prompt("Acme", &sample_unit(false, vec![]), None);
        assert!(disabled.starts_with(WORKER_REGISTRATION_PREFIX));
        assert!(disabled.contains("Attached documents: none."));
        assert!(disabled.contains("Work in sub-unit: DISABLED"));
        assert!(disabled.contains("Do NOT spawn sub-agents"));
        assert!(disabled.contains("`panoptes factory whoami \"Acme\" --json`"));
        assert!(disabled.contains("while `manager` is `null`"));
        assert!(disabled.contains("NEVER pick a Factory Manager by its title"));
        assert!(!disabled.contains("panoptes list --json"));
        assert!(sanitize_message(&disabled).is_ok());
    }

    #[test]
    fn manager_title_is_concise_and_valid() {
        let title = factory_manager_title("Acme");
        assert_eq!(title, "Factory Manager");
        assert!(panoptes_dash_protocol::title::validate_session_title(&title).is_ok());
    }
}
