//! `panoptes factory whoami`: tells a session who it is in a factory, and who the others are.
//!
//! It also works before the dashboard has added the sessions to the factory: until then they
//! are found by their [`launch_name`], if they started after the factory was created.

use crate::bootstrap::Runtime;
use crate::cli::FactoryWhoamiArgs;
use crate::commands::caller::{detect_caller, endpoint_of, named_caller};
use crate::commands::{
    load_factories, poll_sessions, print_warnings, resolve_session, write_json, write_stdout,
};
use crate::factories::{FactoryError, FactoryInstance, launch_name};
use crate::factory_prompts::FACTORY_MANAGER_TITLE;
use crate::pending::is_named;
use crate::tab_groups::TabGroupStore;
use anyhow::{Result, bail};
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot, SessionStatus};
use serde::Serialize;
use std::io::{self, Write};

/// An agent may report when a session started in whole seconds.
const START_PRECISION_MS: u64 = 1_000;

/// A session of the factory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Member {
    agent_id: String,
    session_id: String,
    status: SessionStatus,
}

/// A Unit of the factory, with its session if there is one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitMember {
    title: String,
    session: Option<Member>,
}

/// JSON output of `panoptes factory whoami --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WhoamiOutput {
    factory: String,
    /// The session that asks.
    session: SessionEndpoint,
    /// `"manager"`, `"unit"`, or `None` if it is not part of this factory.
    role: Option<&'static str>,
    /// Its Unit's title.
    unit: Option<String>,
    /// The Factory Manager, once its session is open.
    manager: Option<Member>,
    units: Vec<UnitMember>,
}

/// Polls once and prints who the calling session is in the factory.
///
/// # Errors
/// The factory does not exist, the calling session cannot be told, or stdout failed.
pub async fn run(mut runtime: Runtime, args: &FactoryWhoamiArgs) -> Result<()> {
    print_warnings(&runtime.warnings);
    let (factories, groups) = load_factories();
    let factory = groups
        .canonical_group_name(&args.factory)
        .and_then(|group| factories.instance(group))
        .ok_or_else(|| FactoryError::UnknownFactory {
            name: args.factory.clone(),
        })?;
    let sessions = poll_sessions(&mut runtime.engine).await.sessions;
    let caller = match named_caller() {
        Some(name) => Some(endpoint_of(resolve_session(&sessions, name.trim())?)),
        None => detect_caller(&runtime.engine, &sessions),
    };
    let Some(caller) = caller else {
        bail!(
            "cannot tell which session this is; run it from a session, or set PANOPTES_SESSION_ID"
        );
    };
    let out = describe(factory, &groups, &sessions, caller);
    if args.json {
        write_stdout(|w| write_json(w, &out))
    } else {
        write_stdout(|w| write_whoami(w, &out))
    }
}

/// Who `caller` and the others are in `factory`. Needs the titles that the agents report.
fn describe(
    factory: &FactoryInstance,
    groups: &TabGroupStore,
    sessions: &[SessionSnapshot],
    caller: SessionEndpoint,
) -> WhoamiOutput {
    let find = |endpoint: &SessionEndpoint| {
        sessions
            .iter()
            .find(|session| endpoint_of(session) == *endpoint)
    };
    // A deleted factory of this name can have left sessions open.
    let is_since = |started: u64| {
        let created = factory.created_at_ms;
        created.is_none_or(|created| started.saturating_add(START_PRECISION_MS) >= created)
    };
    let is_new = |session: &SessionSnapshot| match session.started_at_ms {
        Some(started) => is_since(started),
        None => factory.created_at_ms.is_none(),
    };
    // Only if it is the only one, as any session can be given that name.
    let launched_as = |title: &str| {
        let name = launch_name(&factory.group, title);
        let mut named = sessions
            .iter()
            .filter(|s| s.status.is_open() && is_new(s) && is_named(s, &name));
        named.next().filter(|_| named.next().is_none())
    };
    let manager = groups
        .control_plane_for(&factory.group)
        .and_then(find)
        .or_else(|| factory.manager_sessions.last().and_then(find))
        .filter(|session| session.status.is_open())
        .or_else(|| launched_as(FACTORY_MANAGER_TITLE));
    let units: Vec<(&str, Option<&SessionSnapshot>)> = factory
        .units
        .iter()
        .map(|unit| {
            let current = factory
                .unit_sessions
                .iter()
                .find(|bound| !bound.replaced && bound.is_for(&unit.title))
                .and_then(|bound| find(&bound.endpoint()));
            let session = current
                .filter(|session| session.status.is_open())
                .or_else(|| launched_as(&unit.title))
                .or(current);
            (unit.title.as_str(), session)
        })
        .collect();

    let is_caller = |session: &SessionSnapshot| endpoint_of(session) == caller;
    // A session that a newer one has replaced keeps its role when it is reopened.
    let worked_as = factory
        .unit_sessions
        .iter()
        .find(|bound| !bound.removed && bound.endpoint() == caller);
    let unit = units
        .iter()
        .find(|(_, session)| session.is_some_and(is_caller))
        .map(|(title, _)| title.to_string())
        .or_else(|| worked_as.map(|bound| bound.unit_title.clone()));
    let managed = factory.manager_sessions.contains(&caller)
        || groups.was_control_plane(&caller.agent_id, &caller.session_id)
            && groups.group_for(&caller.agent_id, &caller.session_id) == Some(&*factory.group);
    let role = if managed || manager.is_some_and(is_caller) {
        Some("manager")
    } else {
        unit.as_ref().map(|_| "unit")
    };
    let member = |session: &SessionSnapshot| Member {
        agent_id: session.agent_id.clone(),
        session_id: session.session_id.clone(),
        status: session.status,
    };
    WhoamiOutput {
        factory: factory.group.clone(),
        role,
        unit,
        manager: manager.map(member),
        units: units
            .into_iter()
            .map(|(title, session)| UnitMember {
                title: title.to_string(),
                session: session.map(member),
            })
            .collect(),
        session: caller,
    }
}

fn write_whoami<W: Write>(w: &mut W, out: &WhoamiOutput) -> io::Result<()> {
    let role = match (out.role, &out.unit) {
        (Some("manager"), _) => "its Factory Manager".to_string(),
        (_, Some(unit)) => format!("its Unit '{unit}'"),
        _ => "not part of it".to_string(),
    };
    let shown = |member: &Option<Member>| match member {
        Some(member) => format!("{} [{}]", member.session_id, member.status.as_str()),
        None => "no session yet".to_string(),
    };
    writeln!(w, "Factory: {}", out.factory)?;
    writeln!(w, "You: {}, {role}", out.session.session_id)?;
    writeln!(w, "Manager: {}", shown(&out.manager))?;
    writeln!(w, "Units ({}):", out.units.len())?;
    for unit in &out.units {
        writeln!(w, "  • {}: {}", unit.title, shown(&unit.session))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factories::{FactoryBlueprint, FactoryStore, UnitSpec};
    use crate::test_support::session;

    /// The factories A and B of one blueprint, and the sessions `a-mgr`, `a-api`, `b-mgr` and
    /// `b-api` in one folder, added to their factory or not yet.
    fn two_factories(bound: bool) -> (FactoryStore, TabGroupStore, Vec<SessionSnapshot>) {
        let blueprint = FactoryBlueprint {
            units: vec![UnitSpec {
                title: "API".into(),
                role: "r".into(),
                ..UnitSpec::default()
            }],
            ..FactoryBlueprint::new("A", None)
        };
        let mut factories = FactoryStore::new_in_memory();
        let mut groups = TabGroupStore::new_in_memory();
        let mut sessions = Vec::new();
        for (group, id) in [("A", "a"), ("B", "b")] {
            groups.create_group(group).unwrap();
            factories.create_factory(&blueprint, group, None, 0);
            let mut manager = session(&format!("{id}-mgr")).build();
            manager.peer_name = Some(launch_name(group, FACTORY_MANAGER_TITLE));
            let mut unit = session(&format!("{id}-api")).build();
            unit.title = launch_name(group, "API");
            if bound {
                // The sessions were renamed since.
                (manager.peer_name, unit.title) = (None, "API".into());
                let manager = endpoint_of(&manager);
                groups.set_control_plane(group, Some(manager)).unwrap();
                factories.bind_unit_session(group, "API", endpoint_of(&unit));
            }
            sessions.extend([unit, manager]);
        }
        (factories, groups, sessions)
    }

    fn id(member: &Option<Member>) -> Option<&str> {
        member.as_ref().map(|member| &*member.session_id)
    }

    #[rstest::rstest]
    fn each_factory_sees_only_its_own_sessions(#[values(true, false)] bound: bool) {
        let (factories, groups, sessions) = two_factories(bound);
        for (group, other, caller, role) in [
            ("A", "B", "a-mgr", "manager"),
            ("A", "B", "a-api", "unit"),
            ("B", "A", "b-mgr", "manager"),
            ("B", "A", "b-api", "unit"),
        ] {
            let caller = endpoint_of(&session(caller).build());
            let ask = |group| {
                let factory = factories.instance(group).unwrap();
                describe(factory, &groups, &sessions, caller.clone())
            };
            let out = ask(group);
            assert_eq!(out.role, Some(role));
            assert_eq!(out.unit.as_deref(), (role == "unit").then_some("API"));
            assert_eq!(out.session, caller);
            let prefix = group.to_ascii_lowercase();
            assert_eq!(id(&out.manager), Some(&*format!("{prefix}-mgr")));
            assert_eq!(id(&out.units[0].session), Some(&*format!("{prefix}-api")));
            assert_eq!((ask(other).role, ask(other).unit), (None, None));
        }
    }

    #[rstest::rstest]
    fn a_manager_counts_once_it_is_open(#[values(true, false)] bound: bool) {
        let (factories, groups, mut sessions) = two_factories(bound);
        sessions[1].status = SessionStatus::Close;
        sessions[0].status = SessionStatus::Close;
        let factory = factories.instance("A").unwrap();
        let caller = endpoint_of(&sessions[0]);
        let out = describe(factory, &groups, &sessions, caller);
        assert_eq!(out.manager, None);
        let unit = bound.then_some("a-api");
        assert_eq!(id(&out.units[0].session), unit);
    }

    #[test]
    fn replaced_sessions_keep_their_role() {
        let (mut factories, mut groups, sessions) = two_factories(true);
        let new = |id: &str| endpoint_of(&session(id).build());
        factories.bind_unit_session("A", "API", new("a-api-2"));
        groups.set_control_plane("A", Some(new("a-mgr-2"))).unwrap();
        let factory = factories.instance("A").unwrap();
        let role = |id| describe(factory, &groups, &sessions, new(id)).role;
        assert_eq!(role("a-api"), Some("unit"));
        assert_eq!(role("a-mgr"), Some("manager"));
        assert_eq!(role("b-mgr"), None);
    }

    #[test]
    fn two_sessions_of_one_name_are_not_told_apart() {
        let (factories, groups, mut sessions) = two_factories(false);
        let mut twin = sessions[1].clone();
        twin.session_id = "twin".into();
        sessions.push(twin);
        let factory = factories.instance("A").unwrap();
        let caller = endpoint_of(&sessions[0]);
        assert_eq!(describe(factory, &groups, &sessions, caller).manager, None);
    }

    /// "A" was deleted with its sessions left open, and started again at 10 s.
    #[rstest::rstest]
    #[case::left_open(Some(5_000), None)]
    #[case::start_not_known(None, None)]
    #[case::same_second(Some(9_000), Some("a-mgr"))]
    #[case::its_own(Some(12_000), Some("a-mgr"))]
    fn a_session_of_an_earlier_factory_of_that_name_is_not_found(
        #[case] started: Option<u64>,
        #[case] expected: Option<&str>,
    ) {
        let (mut factories, groups, mut sessions) = two_factories(false);
        let blueprint = factories.definition("A").unwrap();
        factories.create_factory(&blueprint, "A", None, 10_000);
        for session in &mut sessions {
            session.started_at_ms = started;
        }
        let factory = factories.instance("A").unwrap();
        let caller = endpoint_of(&session("new").build());
        let out = describe(factory, &groups, &sessions, caller);
        assert_eq!(id(&out.manager), expected);
        assert_eq!(out.units[0].session.is_some(), expected.is_some());
    }

    #[test]
    fn a_factory_without_a_start_time_finds_its_sessions_by_name() {
        let (factories, groups, mut sessions) = two_factories(false);
        sessions[1].started_at_ms = None;
        let factory = FactoryInstance {
            created_at_ms: None,
            ..factories.instance("A").unwrap().clone()
        };
        let caller = endpoint_of(&sessions[0]);
        let out = describe(&factory, &groups, &sessions, caller);
        assert_eq!(id(&out.manager), Some("a-mgr"));
    }

    #[test]
    fn the_text_names_the_caller_and_everyone_else() {
        let (factories, groups, mut sessions) = two_factories(true);
        sessions.remove(1);
        let factory = factories.instance("A").unwrap();
        let text = |caller: &str| {
            let caller = endpoint_of(&session(caller).build());
            let mut buf = Vec::new();
            write_whoami(&mut buf, &describe(factory, &groups, &sessions, caller)).unwrap();
            String::from_utf8(buf).unwrap()
        };
        assert_eq!(
            text("a-api"),
            "Factory: A\nYou: a-api, its Unit 'API'\nManager: no session yet\nUnits (1):\n  \
             • API: a-api [idle]\n"
        );
        assert!(text("b-mgr").contains("You: b-mgr, not part of it"));
    }
}
