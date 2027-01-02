//! Test doubles: a scripted [`CommandRunner`] and small fixture builders.

#[cfg(test)]
use super::process::ProcEntry;
use super::runner::{CommandOutput, CommandRunner, CommandSpec, RunError};
use super::{Platform, TerminalEnv};
#[cfg(test)]
use panoptes_dash_protocol::{SessionSnapshot, SessionStatus};
#[cfg(test)]
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

/// One thing the code under test asked the runner to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    /// Ran an external command.
    Run(CommandSpec),
    /// Paused for a duration.
    Pause(Duration),
}

type Matcher = Box<dyn Fn(&CommandSpec) -> bool + Send + Sync>;
type Responder = Box<dyn Fn() -> Result<CommandOutput, RunError> + Send + Sync>;

struct Rule {
    matches: Matcher,
    respond: Responder,
}

/// A [`CommandRunner`] that never runs anything: it records every call and answers from
/// scripted rules. The most recently added matching rule wins; an unscripted command panics.
pub struct FakeRunner {
    rules: Vec<Rule>,
    calls: Mutex<Vec<Call>>,
    platform: Platform,
}

impl Default for FakeRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeRunner {
    /// A fake on macOS with no rules.
    pub fn new() -> Self {
        Self {
            rules: Vec::new(),
            calls: Mutex::new(Vec::new()),
            platform: Platform::MacOs,
        }
    }

    /// Pretends to run on `platform`.
    pub fn on_os(mut self, platform: Platform) -> Self {
        self.platform = platform;
        self
    }

    /// Answers commands accepted by `matches` with `output`.
    pub fn on(
        mut self,
        matches: impl Fn(&CommandSpec) -> bool + Send + Sync + 'static,
        output: CommandOutput,
    ) -> Self {
        self.rules.push(Rule {
            matches: Box::new(matches),
            respond: Box::new(move || Ok(output.clone())),
        });
        self
    }

    /// Answers commands whose argv (program first) starts with `prefix`.
    pub fn on_prefix(self, prefix: &[&str], output: CommandOutput) -> Self {
        let prefix: Vec<String> = prefix.iter().map(|s| (*s).to_string()).collect();
        self.on(
            move |spec| {
                let argv = spec.argv();
                argv.len() >= prefix.len() && argv.iter().zip(&prefix).all(|(a, p)| a == p)
            },
            output,
        )
    }

    /// Answers every run of `program`.
    pub fn on_program(self, program: &'static str, output: CommandOutput) -> Self {
        self.on(move |spec| spec.program == program, output)
    }

    /// Fails every run of `program` with the error `make_err` builds.
    pub fn on_program_err(mut self, program: &'static str, make_err: fn() -> RunError) -> Self {
        self.rules.push(Rule {
            matches: Box::new(move |spec| spec.program == program),
            respond: Box::new(move || Err(make_err())),
        });
        self
    }

    /// Answers `osascript` runs whose script text contains `needle`.
    pub fn on_script(self, needle: &'static str, output: CommandOutput) -> Self {
        self.on(
            move |spec| {
                spec.program == "osascript" && spec.args.get(1).is_some_and(|s| s.contains(needle))
            },
            output,
        )
    }

    /// Answers `ps` lookups for each of `procs`.
    #[cfg(test)]
    pub(crate) fn with_processes(self, procs: &[ProcEntry]) -> Self {
        procs.iter().fold(self, |fake, p| {
            let tty = p
                .tty
                .as_deref()
                .map_or("??", |t| t.strip_prefix("/dev/").unwrap_or(t));
            let line = format!("{} {} {tty} {}\n", p.pid, p.ppid, p.comm);
            fake.on_prefix(
                &[
                    "ps",
                    "-o",
                    "pid=,ppid=,tty=,comm=",
                    "-p",
                    &p.pid.to_string(),
                ],
                CommandOutput::ok(line),
            )
        })
    }

    /// A timeout error, for [`FakeRunner::on_program_err`].
    pub fn timeout() -> RunError {
        RunError::TimedOut {
            program: "fake".into(),
            timeout: Duration::from_secs(10),
        }
    }

    /// A launch failure, for [`FakeRunner::on_program_err`].
    pub fn not_installed() -> RunError {
        RunError::Spawn {
            program: "fake".into(),
            source: std::io::Error::from(std::io::ErrorKind::NotFound),
        }
    }

    /// The environment to pass to the code under test.
    pub fn env(&self) -> TerminalEnv<'_> {
        TerminalEnv {
            runner: self,
            platform: self.platform,
        }
    }

    /// Everything recorded so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("calls lock").clone()
    }

    /// The argv of every command run so far (pauses omitted).
    pub fn argvs(&self) -> Vec<Vec<String>> {
        self.runs()
            .iter()
            .map(|spec| spec.argv().into_iter().map(str::to_string).collect())
            .collect()
    }

    /// Every command run so far (pauses omitted).
    pub fn runs(&self) -> Vec<CommandSpec> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Run(spec) => Some(spec),
                Call::Pause(_) => None,
            })
            .collect()
    }
}

impl CommandRunner for FakeRunner {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, RunError> {
        self.calls
            .lock()
            .expect("calls lock")
            .push(Call::Run(spec.clone()));
        let rule = self
            .rules
            .iter()
            .rev()
            .find(|rule| (rule.matches)(spec))
            .unwrap_or_else(|| panic!("unscripted command: {:?}", spec.argv()));
        (rule.respond)()
    }

    fn pause(&self, duration: Duration) {
        self.calls
            .lock()
            .expect("calls lock")
            .push(Call::Pause(duration));
    }
}

/// A `ps` row.
#[cfg(test)]
pub(crate) fn proc(pid: u32, ppid: u32, tty: Option<&str>, comm: &str) -> ProcEntry {
    ProcEntry {
        pid,
        ppid,
        tty: tty.map(str::to_string),
        comm: comm.to_string(),
    }
}

/// A session snapshot with the fields the terminal module looks at.
#[cfg(test)]
pub(crate) fn session(
    agent_id: &str,
    status: SessionStatus,
    detail: Option<&str>,
    pid: Option<u32>,
) -> SessionSnapshot {
    SessionSnapshot {
        session_id: "sess-1".into(),
        agent_id: agent_id.into(),
        agent_display_name: "Agent Alpha".into(),
        title: "Test session".into(),
        status,
        status_detail: detail.map(str::to_string),
        waiting_kind: None,
        pending_question: None,
        cwd: Some("/tmp/repo".into()),
        pid,
        started_at_ms: Some(10),
        updated_at_ms: 100,
        peer_name: None,
        group_id: None,
        usage: None,
        metadata: BTreeMap::new(),
    }
}

/// An idle Agent Alpha session with `pid`.
#[cfg(test)]
pub(crate) fn idle_session(pid: u32) -> SessionSnapshot {
    session("agent-alpha", SessionStatus::Idle, None, Some(pid))
}
