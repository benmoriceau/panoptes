//! Finds the session that runs this command: named by `PANOPTES_SESSION_ID`, or else found
//! through its parent processes and the variable its agent sets.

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
    let parents = parents(&SystemRunner::new(), std::process::id(), sessions);
    caller_among(sessions, parents, &engine.session_id_vars(), |var| {
        std::env::var(var).ok()
    })
}

/// What the parent processes tell about the calling session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parents {
    /// The nearest one that is an open session's process.
    Session(u32),
    /// None of them is a session's process.
    NoSession,
    /// They could not all be read.
    Unknown,
}

/// Walks up to [`MAX_ANCESTOR_HOPS`] parent PIDs via `ps`.
fn parents(runner: &dyn CommandRunner, start_pid: u32, sessions: &[SessionSnapshot]) -> Parents {
    let mut current = start_pid;
    for _ in 0..MAX_ANCESTOR_HOPS {
        match parent_pid(runner, current) {
            Some(0 | 1) => return Parents::NoSession,
            Some(ppid) if ppid != current => current = ppid,
            _ => return Parents::Unknown,
        }
        let is_owner = |s: &SessionSnapshot| s.status.is_open() && s.pid == Some(current);
        if sessions.iter().any(is_owner) {
            return Parents::Session(current);
        }
    }
    Parents::Unknown
}

/// The caller, which `parents` must allow: programs started from a session inherit its variable,
/// even when they no longer run in it. The variables `vars` (`agent_id`, variable) decide
/// between the sessions of one process, or if no process tells.
fn caller_among(
    sessions: &[SessionSnapshot],
    parents: Parents,
    vars: &[(String, &'static str)],
    env: impl Fn(&str) -> Option<String>,
) -> Option<SessionEndpoint> {
    let possible: Vec<&SessionSnapshot> = sessions
        .iter()
        .filter(|s| s.status.is_open())
        .filter(|s| match parents {
            Parents::Session(pid) => s.pid == Some(pid),
            Parents::NoSession => s.pid.is_none(),
            Parents::Unknown => true,
        })
        .collect();
    match (parents, &possible[..]) {
        (Parents::Session(_), [only]) => Some(endpoint_of(only)),
        _ => from_agent_vars(vars, &possible, env),
    }
}

/// The session named by one of `vars`. None if they name several: an agent started inside
/// another one's session inherits its variable.
fn from_agent_vars(
    vars: &[(String, &'static str)],
    sessions: &[&SessionSnapshot],
    env: impl Fn(&str) -> Option<String>,
) -> Option<SessionEndpoint> {
    let mut named = vars.iter().filter_map(|(agent_id, var)| {
        let session_id = env(var)?;
        sessions
            .iter()
            .find(|s| s.agent_id == *agent_id && s.session_id == session_id)
    });
    named
        .next()
        .filter(|_| named.next().is_none())
        .map(|session| endpoint_of(session))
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
    #[case::direct_parent(&[(500, 300)], Parents::Session(300))]
    #[case::grandparent_past_a_closed_one(&[(500, 400), (400, 300)], Parents::Session(300))]
    #[case::no_session_up_to_init(&[(500, 450), (450, 1)], Parents::NoSession)]
    #[case::a_loop(&[(500, 500)], Parents::Unknown)]
    #[case::too_many(
        &[(500, 9), (9, 10), (10, 11), (11, 12), (12, 13), (13, 14), (14, 15), (15, 16), (16, 1)],
        Parents::Unknown
    )]
    fn the_nearest_parent_with_an_open_session_counts(
        #[case] tree: &'static [(u32, u32)],
        #[case] expected: Parents,
    ) {
        let closed = session("closed").pid(400).status(SessionStatus::Close);
        let sessions = [closed.build(), session("open").pid(300).build()];
        assert_eq!(parents(&ps_tree(tree), 500, &sessions), expected);
    }

    #[test]
    fn a_failing_ps_tells_nothing() {
        let failing = FakeRunner::new().on_program("ps", CommandOutput::failed("boom"));
        let sessions = [session("open").pid(300).build()];
        assert_eq!(parents(&failing, 500, &sessions), Parents::Unknown);
    }

    /// `one` and `two` share a process; `no-pid` is one whose process is not known.
    #[rstest]
    #[case::alone_in_its_process(Parents::Session(400), None, Some("alone"))]
    #[case::inherited_by_another_session(Parents::Session(400), Some("one"), Some("alone"))]
    #[case::shared_process(Parents::Session(300), None, None)]
    #[case::shared_process_and_variable(Parents::Session(300), Some("two"), Some("two"))]
    #[case::shared_process_of_others(Parents::Session(300), Some("alone"), None)]
    #[case::inherited_by_a_shell(Parents::NoSession, Some("alone"), None)]
    #[case::unknown_process(Parents::NoSession, Some("no-pid"), Some("no-pid"))]
    #[case::unreadable_parents(Parents::Unknown, Some("alone"), Some("alone"))]
    #[case::nothing_known(Parents::Unknown, None, None)]
    fn the_variable_counts_only_if_the_processes_allow_it(
        #[case] parents: Parents,
        #[case] variable: Option<&str>,
        #[case] expected: Option<&str>,
    ) {
        let sessions = [
            session("one").pid(300).build(),
            session("two").pid(300).build(),
            session("alone").pid(400).build(),
            session("no-pid").build(),
        ];
        let vars = [(AGENT_ID.to_string(), "A_ID")];
        let found = caller_among(&sessions, parents, &vars, |_| variable.map(str::to_string));
        assert_eq!(found.map(|s| s.session_id).as_deref(), expected);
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
        let found = caller_among(&sessions, Parents::Unknown, &vars, |var| {
            let value = env.iter().find(|(name, _)| *name == var);
            value.map(|(_, value)| value.to_string())
        });
        assert_eq!(found.map(|s| s.session_id).as_deref(), expected);
    }
}
