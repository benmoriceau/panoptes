//! Finds the session that runs this command: named by `PANOPTES_SESSION_ID`, or else found
//! through its parent processes or the variable its agent sets.

use panoptes_dash_core::engine::DashboardEngine;
use panoptes_dash_core::terminal::{CommandRunner, CommandSpec, SystemRunner};
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot};

/// Maximum parent-PID hops inspected.
const MAX_ANCESTOR_HOPS: usize = 8;

/// The session id or prefix in `PANOPTES_SESSION_ID`, if set.
pub fn named_caller() -> Option<String> {
    std::env::var("PANOPTES_SESSION_ID")
        .ok()
        .filter(|name| !name.trim().is_empty())
}

/// The open session among `sessions` that runs this command, if it can be told.
pub fn detect_caller(
    engine: &DashboardEngine,
    sessions: &[SessionSnapshot],
) -> Option<SessionEndpoint> {
    from_processes(&SystemRunner::new(), std::process::id(), sessions).or_else(|| {
        from_agent_vars(&engine.session_id_vars(), sessions, |var| {
            std::env::var(var).ok()
        })
    })
}

/// Walks up to [`MAX_ANCESTOR_HOPS`] parent PIDs via `ps` and returns the first open session
/// owning an ancestor process.
fn from_processes(
    runner: &dyn CommandRunner,
    start_pid: u32,
    sessions: &[SessionSnapshot],
) -> Option<SessionEndpoint> {
    if sessions.is_empty() {
        return None;
    }
    let mut current = start_pid;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let ppid = parent_pid(runner, current)?;
        if ppid <= 1 || ppid == current {
            return None;
        }
        let owner = sessions
            .iter()
            .find(|s| s.status.is_open() && s.pid == Some(ppid));
        if let Some(owner) = owner {
            return Some(endpoint_of(owner));
        }
        current = ppid;
    }
    None
}

/// The open session named by one of `vars` (`agent_id`, variable). None if they name several: an
/// agent started inside another one's session inherits its variable.
fn from_agent_vars(
    vars: &[(String, &'static str)],
    sessions: &[SessionSnapshot],
    env: impl Fn(&str) -> Option<String>,
) -> Option<SessionEndpoint> {
    let mut named = vars.iter().filter_map(|(agent_id, var)| {
        let session_id = env(var)?;
        sessions
            .iter()
            .find(|s| s.status.is_open() && s.agent_id == *agent_id && s.session_id == session_id)
    });
    named
        .next()
        .filter(|_| named.next().is_none())
        .map(endpoint_of)
}

/// Identifies `session`.
pub fn endpoint_of(session: &SessionSnapshot) -> SessionEndpoint {
    SessionEndpoint {
        agent_id: session.agent_id.clone(),
        session_id: session.session_id.clone(),
    }
}

fn parent_pid(runner: &dyn CommandRunner, pid: u32) -> Option<u32> {
    let spec = CommandSpec::new("ps").args(["-o", "ppid=", "-p", &pid.to_string()]);
    let output = runner.run(&spec).ok()?;
    if !output.success {
        return None;
    }
    output.stdout_text().trim().parse::<u32>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{AGENT_ID, session};
    use panoptes_dash_core::terminal::CommandOutput;
    use panoptes_dash_core::terminal::testing::FakeRunner;
    use panoptes_dash_protocol::SessionStatus;
    use rstest::rstest;

    fn ps_tree(pairs: &'static [(u32, u32)]) -> FakeRunner {
        let mut runner = FakeRunner::new();
        for &(pid, ppid) in pairs {
            let pid_str = pid.to_string();
            runner = runner.on(
                move |spec| {
                    spec.program == "ps"
                        && spec.args.last().map(String::as_str) == Some(pid_str.as_str())
                },
                CommandOutput::ok(format!("{ppid}\n")),
            );
        }
        runner
    }

    #[rstest]
    #[case::direct_parent(&[(500, 300)], Some("open"))]
    #[case::grandparent_past_a_closed_one(&[(500, 400), (400, 300)], Some("open"))]
    #[case::a_loop(&[(500, 500)], None)]
    #[case::no_session_up_to_init(&[(500, 1)], None)]
    fn a_parent_process_names_its_open_session(
        #[case] tree: &'static [(u32, u32)],
        #[case] expected: Option<&str>,
    ) {
        let closed = session("closed").pid(400).status(SessionStatus::Close);
        let sessions = [closed.build(), session("open").pid(300).build()];
        let found = from_processes(&ps_tree(tree), 500, &sessions);
        assert_eq!(found.as_ref().map(|s| &*s.session_id), expected);
        assert_eq!(from_processes(&ps_tree(tree), 500, &[]), None);
    }

    #[test]
    fn a_failing_ps_names_no_session() {
        let failing = FakeRunner::new().on_program("ps", CommandOutput::failed("boom"));
        let sessions = [session("open").pid(300).build()];
        assert_eq!(from_processes(&failing, 500, &sessions), None);
    }

    #[rstest]
    #[case::its_own(&[("A_ID", "a")], Some("a"))]
    #[case::closed(&[("A_ID", "closed")], None)]
    #[case::unknown(&[("A_ID", "x")], None)]
    #[case::of_another_agent(&[("B_ID", "a")], None)]
    #[case::two_agents_nested(&[("A_ID", "a"), ("B_ID", "b")], None)]
    #[case::unset(&[], None)]
    fn an_agents_variable_names_its_open_session(
        #[case] env: &[(&str, &str)],
        #[case] expected: Option<&str>,
    ) {
        let sessions = [
            session("a").build(),
            session("closed").status(SessionStatus::Close).build(),
            SessionSnapshot {
                agent_id: "beta".into(),
                ..session("b").build()
            },
        ];
        let vars = [(AGENT_ID.to_string(), "A_ID"), ("beta".to_string(), "B_ID")];
        let found = from_agent_vars(&vars, &sessions, |var| {
            let value = env.iter().find(|(name, _)| *name == var);
            value.map(|(_, value)| value.to_string())
        });
        assert_eq!(found.map(|s| s.session_id).as_deref(), expected);
    }
}
