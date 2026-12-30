//! Test builders shared by the crate's unit tests.

use panoptes_dash_protocol::{
    LinkDirection, SessionEndpoint, SessionLink, SessionSnapshot, SessionStatus, SessionUsage,
};
use std::collections::BTreeMap;

/// Writes `contents` to `path` as an executable (mode 755) script. A `sh` child does the
/// writing, so this process never holds the file open for writing.
///
/// Tests run in parallel threads. On Linux, a child that another test spawns keeps a copy of
/// every descriptor open at that moment until it execs. If one is this script, still open for
/// writing, running it fails with `ETXTBSY` ("Text file busy").
#[cfg(unix)]
pub fn write_executable(path: &std::path::Path, contents: &str) {
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    let mut writer = Command::new("/bin/sh")
        .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(contents.as_bytes())
        .unwrap();
    let status = writer.wait().unwrap();
    assert!(
        status.success(),
        "writing {} failed: {status}",
        path.display()
    );
}

/// Writes a stdio plugin with [`write_executable`] and runs it once without input, which ends it.
///
/// macOS checks a new executable on its first launch. With many tests writing scripts at once,
/// that can take longer than the few seconds a plugin has to answer the handshake.
#[cfg(unix)]
pub fn write_plugin(path: &std::path::Path, contents: &str) {
    use std::process::{Command, Stdio};
    write_executable(path, contents);
    let status = Command::new(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "{} failed: {status}", path.display());
}

/// Agent ID used by every builder in this module.
pub const AGENT_ID: &str = "agent-alpha";

/// Builds a [`SessionSnapshot`] with neutral defaults: an idle `agent-alpha` session titled
/// `Task <id>` in `/tmp/proj`, no PID, peer name, group or usage.
pub fn session(id: &str) -> SessionBuilder {
    SessionBuilder(SessionSnapshot {
        session_id: id.into(),
        agent_id: AGENT_ID.into(),
        agent_display_name: "Agent Alpha".into(),
        title: format!("Task {id}"),
        status: SessionStatus::Idle,
        status_detail: None,
        pending_question: None,
        cwd: Some("/tmp/proj".into()),
        pid: None,
        started_at_ms: Some(100),
        updated_at_ms: 200,
        peer_name: None,
        group_id: None,
        usage: None,
        metadata: BTreeMap::new(),
    })
}

/// Fluent [`SessionSnapshot`] builder; see [`session`].
#[derive(Debug, Clone)]
pub struct SessionBuilder(SessionSnapshot);

impl SessionBuilder {
    pub fn title(mut self, title: &str) -> Self {
        self.0.title = title.into();
        self
    }

    pub fn status(mut self, status: SessionStatus) -> Self {
        self.0.status = status;
        self
    }

    pub fn detail(mut self, detail: &str) -> Self {
        self.0.status_detail = Some(detail.into());
        self
    }

    pub fn pending_question(mut self, question: &str) -> Self {
        self.0.pending_question = Some(question.into());
        self
    }

    pub fn cwd(mut self, cwd: Option<&str>) -> Self {
        self.0.cwd = cwd.map(str::to_string);
        self
    }

    pub fn pid(mut self, pid: u32) -> Self {
        self.0.pid = Some(pid);
        self
    }

    pub fn peer(mut self, name: &str) -> Self {
        self.0.peer_name = Some(name.into());
        self
    }

    pub fn group(mut self, group_id: &str) -> Self {
        self.0.group_id = Some(group_id.into());
        self
    }

    pub fn started_at(mut self, ms: u64) -> Self {
        self.0.started_at_ms = Some(ms);
        self
    }

    pub fn usage(mut self, usage: SessionUsage) -> Self {
        self.0.usage = Some(usage);
        self
    }

    pub fn build(self) -> SessionSnapshot {
        self.0
    }
}

/// Endpoint of the `agent-alpha` session `id`.
pub fn endpoint(id: &str) -> SessionEndpoint {
    SessionEndpoint {
        agent_id: AGENT_ID.into(),
        session_id: id.into(),
    }
}

/// Link between two `agent-alpha` sessions, last active at `message_count * 100` ms.
pub fn link(source: &str, target: &str, direction: LinkDirection, messages: usize) -> SessionLink {
    SessionLink {
        source: endpoint(source),
        target: endpoint(target),
        direction,
        message_count: messages,
        last_message_summary: None,
        last_activity_ms: u64::try_from(messages)
            .unwrap_or(u64::MAX)
            .saturating_mul(100),
    }
}
