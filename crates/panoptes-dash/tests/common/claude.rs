//! A Claude Code home (`$HOME/.claude`) for end-to-end tests of the built-in Claude Code
//! provider: transcripts under `projects/<project>/` and pid files under `sessions/`, laid out
//! the way Claude Code writes them.

use super::Fixture;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

/// `agent_id` of the built-in Claude Code provider.
pub const CLAUDE_AGENT: &str = "claude-code";
/// The Claude Code session the helpers write.
pub const CLAUDE_SESSION: &str = "c1a0de00-0000-4000-8000-00000000000d";

/// The fixture's `~/.claude`.
pub fn claude_dir(fixture: &Fixture) -> PathBuf {
    fixture.home().join(".claude")
}

/// Claude Code's project directory name for `cwd`: every character that is not an ASCII
/// letter or digit becomes `-`.
pub fn project_dir_name(cwd: &Path) -> String {
    cwd.to_str()
        .expect("fixture paths are UTF-8")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Writes the transcript of [`CLAUDE_SESSION`], started in `project` (where Claude Code files
/// it) and last working in `later_cwd`, as when Claude `cd`s into a subdirectory. Its process
/// is gone unless a pid file is written too.
pub fn write_transcript(fixture: &Fixture, project: &Path, later_cwd: &Path) -> PathBuf {
    let line = |cwd: &Path, message: serde_json::Value| {
        json!({
            "type": message["role"],
            "sessionId": CLAUDE_SESSION,
            "cwd": cwd,
            "timestamp": "2026-12-01T12:00:00Z",
            "message": message,
        })
        .to_string()
    };
    let lines = [
        line(
            project,
            json!({ "role": "user", "content": "Fix the flaky resume test" }),
        ),
        line(
            later_cwd,
            json!({ "id": "msg-1", "role": "assistant", "content": "Fixed." }),
        ),
    ];
    let dir = claude_dir(fixture)
        .join("projects")
        .join(project_dir_name(project));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{CLAUDE_SESSION}.jsonl"));
    fs::write(&path, lines.join("\n") + "\n").unwrap();
    path
}

/// Writes the pid file of a running, idle Claude Code process `pid` for [`CLAUDE_SESSION`].
pub fn write_pid_file(fixture: &Fixture, pid: u32, cwd: &Path) {
    let dir = claude_dir(fixture).join("sessions");
    fs::create_dir_all(&dir).unwrap();
    let record = json!({
        "pid": pid,
        "sessionId": CLAUDE_SESSION,
        "cwd": cwd,
        "kind": "interactive",
        "status": "idle",
    });
    fs::write(dir.join(format!("{pid}.json")), record.to_string()).unwrap();
}
