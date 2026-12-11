//! Test-only plugins: POSIX `sh` scripts that answer JSON-RPC requests with canned replies.
//!
//! The scripts need nothing but `/bin/sh` and its `printf` builtin. Each one appends every
//! request it receives to `<script>.requests`, so tests can check what the host sent.

use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// One `case` arm: when a request line matches the `sh` glob `pattern`, print `lines`.
struct Rule {
    pattern: String,
    lines: Vec<Line>,
    exit: bool,
}

impl Rule {
    fn reply(pattern: String, reply: &Value) -> Self {
        Self {
            pattern,
            lines: vec![Line::Reply(reply_fields(reply))],
            exit: false,
        }
    }
}

enum Line {
    /// A reply to the request: `{"jsonrpc":"2.0","id":<request id><fields>}`.
    Reply(String),
    /// A line printed verbatim.
    Raw(String),
}

/// Builder for a scripted plugin.
pub(super) struct FakePlugin {
    handshake: Rule,
    rules: Vec<Rule>,
}

impl FakePlugin {
    /// A plugin whose handshake returns `manifest` and that exits on `agent.shutdown`.
    ///
    /// Requests without a rule get a `-32601` *Method not found* reply.
    pub(super) fn new(manifest: Value) -> Self {
        Self {
            handshake: Rule::reply(
                method_pattern("agent.handshake"),
                &json!({ "result": manifest }),
            ),
            rules: Vec::new(),
        }
    }

    /// A plugin with every capability flag set.
    pub(super) fn capable(agent_id: &str) -> Self {
        Self::new(json!({
            "agent_id": agent_id,
            "display_name": "Fake Agent",
            "protocol_version": panoptes_dash_protocol::PROTOCOL_VERSION,
            "supports_poll": true,
            "supports_push": true,
            "supports_send_message": true,
            "supports_start_session": true,
            "supports_resume_session": true
        }))
    }

    /// Replies to `method` with `reply`, an object holding `result` or `error`.
    pub(super) fn on(mut self, method: &str, reply: Value) -> Self {
        self.rules.push(Rule::reply(method_pattern(method), &reply));
        self
    }

    /// Replies to `method` for `session_id` with `reply`. Add these before [`Self::on`] for
    /// the same method: the first matching rule wins.
    pub(super) fn on_session(mut self, method: &str, session_id: &str, reply: Value) -> Self {
        let pattern = format!("*'\"method\":\"{method}\"'*'\"session_id\":\"{session_id}\"'*");
        self.rules.push(Rule::reply(pattern, &reply));
        self
    }

    /// Prints `line` verbatim right after the handshake reply.
    pub(super) fn after_handshake(mut self, line: &str) -> Self {
        self.handshake.lines.push(Line::Raw(line.to_string()));
        self
    }

    /// Writes the script as an executable file at `path` (parent directories are created).
    pub(super) fn install(self, path: &Path) -> PathBuf {
        std::fs::create_dir_all(path.parent().expect("script path has a parent")).unwrap();
        std::fs::write(path, self.script()).unwrap();
        make_executable(path);
        path.to_path_buf()
    }

    fn script(&self) -> String {
        let shutdown = Rule {
            exit: true,
            ..Rule::reply(
                method_pattern("agent.shutdown"),
                &json!({ "result": { "ok": true } }),
            )
        };
        let not_found = Rule::reply(
            "*".to_string(),
            &json!({ "error": { "code": -32601, "message": "Method not found" } }),
        );
        let mut script = String::from(concat!(
            "#!/bin/sh\n",
            "log=\"$0.requests\"\n",
            "while IFS= read -r line; do\n",
            "  printf '%s\\n' \"$line\" >> \"$log\"\n",
            "  id=${line#*\\\"id\\\":}\n",
            "  id=${id%%,*}\n",
            "  case \"$line\" in\n",
        ));
        let arms = std::iter::once(&self.handshake)
            .chain(&self.rules)
            .chain([&shutdown, &not_found]);
        for rule in arms {
            write_arm(&mut script, rule);
        }
        script.push_str("  esac\ndone\n");
        script
    }
}

fn write_arm(script: &mut String, rule: &Rule) {
    writeln!(script, "    {})", rule.pattern).unwrap();
    for line in &rule.lines {
        match line {
            Line::Reply(fields) => writeln!(
                script,
                "      printf '{{\"jsonrpc\":\"2.0\",\"id\":%s%s}}\\n' \"$id\" {}",
                sh_quote(fields)
            ),
            Line::Raw(raw) => writeln!(script, "      printf '%s\\n' {}", sh_quote(raw)),
        }
        .unwrap();
    }
    if rule.exit {
        script.push_str("      exit 0\n");
    }
    script.push_str("      ;;\n");
}

/// The requests a plugin installed at `path` has received so far, as JSON values.
pub(super) fn received_requests(path: &Path) -> Vec<Value> {
    let mut log = path.as_os_str().to_owned();
    log.push(".requests");
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The method names of [`received_requests`].
pub(super) fn received_methods(path: &Path) -> Vec<String> {
    received_requests(path)
        .iter()
        .map(|request| request["method"].as_str().unwrap().to_string())
        .collect()
}

fn method_pattern(method: &str) -> String {
    format!("*'\"method\":\"{method}\"'*")
}

/// `{"result":…}` as `,"result":…`, ready to splice after `"id":N`; empty for `{}`.
fn reply_fields(reply: &Value) -> String {
    let object = serde_json::to_string(reply).unwrap();
    let fields = &object[1..object.len() - 1];
    if fields.is_empty() {
        String::new()
    } else {
        format!(",{fields}")
    }
}

fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) {}
