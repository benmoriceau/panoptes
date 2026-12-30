//! Scripted stdio plugins: POSIX `sh` scripts answering the JSON-RPC protocol with canned
//! replies. Every request is appended to `<script>.requests`, one JSON line each, and
//! [`crash_on`] makes a plugin exit.

use super::{ALPHA, BETA, DEAD, LIVE, live_pid, sh_quote, write_plugin};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// `agent_id` of the scripted single-session plugin.
pub const PLUGIN_AGENT: &str = "fake-agent";
/// The one (idle) session the scripted single-session plugin reports.
pub const PLUGIN_SESSION: &str = "feed0000-0000-4000-8000-000000000009";
/// The closed session the scripted resumable plugin reports next to [`PLUGIN_SESSION`].
pub const PLUGIN_CLOSED_SESSION: &str = "c105ed00-0000-4000-8000-00000000000c";
/// `agent_id` of the multi-session fixture plugin.
pub const FIXTURE_AGENT: &str = "fixture-agent";

/// Writes a single-session plugin script at `path` (parent directories are created) and makes it
/// executable. `send_reply` is the JSON-RPC reply body to `agent.send_message`: an object
/// holding either `result` or `error`.
#[allow(dead_code)]
pub fn install(path: &Path, send_reply: &Value) -> PathBuf {
    install_with_start(path, send_reply, None)
}

/// Like [`install`], optionally enabling `supports_start_session` and answering
/// `agent.start_session` with `start_reply`.
#[allow(dead_code)]
pub fn install_with_start(path: &Path, send_reply: &Value, start_reply: Option<&Value>) -> PathBuf {
    let mut arms = vec![("agent.send_message", reply_fields(send_reply), "")];
    if let Some(reply) = start_reply {
        arms.push(("agent.start_session", reply_fields(reply), ""));
    }
    let features = json!({
        "supports_send_message": true,
        "supports_start_session": start_reply.is_some()
    });
    install_single_session(path, features, arms)
}

/// Like [`install`], for a plugin that titles its sessions itself: it answers `agent.set_title`
/// with `title_reply`.
#[allow(dead_code)]
pub fn install_titled(path: &Path, title_reply: &Value) -> PathBuf {
    let arms = vec![("agent.set_title", reply_fields(title_reply), "")];
    install_single_session(path, json!({ "supports_set_title": true }), arms)
}

/// Writes a plugin script at `path` that reports [`PLUGIN_SESSION`] and answers `arms`, which its
/// manifest announces with `features`.
fn install_single_session(
    path: &Path,
    features: Value,
    arms: Vec<(&str, String, &str)>,
) -> PathBuf {
    let mut manifest = json!({
        "agent_id": PLUGIN_AGENT,
        "display_name": "Fake Agent",
        "protocol_version": panoptes_dash_protocol::PROTOCOL_VERSION,
        "supports_poll": true
    });
    let features = features.as_object().expect("features is an object");
    manifest.as_object_mut().unwrap().extend(features.clone());
    let sessions = json!({
        "sessions": [{
            "session_id": PLUGIN_SESSION,
            "agent_id": PLUGIN_AGENT,
            "agent_display_name": "Fake Agent",
            "title": "scripted session",
            "status": "idle",
            "updated_at_ms": 1_764_590_000_000u64
        }]
    });
    let mut all = vec![
        (
            "agent.handshake",
            reply_fields(&json!({ "result": manifest })),
            "",
        ),
        (
            "agent.list_sessions",
            reply_fields(&json!({ "result": sessions })),
            "",
        ),
    ];
    all.extend(arms);
    all.push((
        "agent.shutdown",
        reply_fields(&json!({ "result": { "ok": true } })),
        "exit 0",
    ));
    write_script(path, &all)
}

/// Writes a plugin script at `path` that starts, but answers `agent.list_sessions` with an error.
#[allow(dead_code)]
pub fn install_failing_poll(path: &Path) -> PathBuf {
    let manifest = json!({
        "agent_id": PLUGIN_AGENT,
        "display_name": "Fake Agent",
        "protocol_version": panoptes_dash_protocol::PROTOCOL_VERSION,
        "supports_poll": true
    });
    let failure = json!({ "error": { "code": -32000, "message": "state store is locked" } });
    let arms = vec![
        (
            "agent.handshake",
            reply_fields(&json!({ "result": manifest })),
            "",
        ),
        ("agent.list_sessions", reply_fields(&failure), ""),
        (
            "agent.shutdown",
            reply_fields(&json!({ "result": { "ok": true } })),
            "exit 0",
        ),
    ];
    write_script(path, &arms)
}

/// Writes a plugin script declaring `supports_resume_session` at `path`. It reports the idle
/// [`PLUGIN_SESSION`] and the closed [`PLUGIN_CLOSED_SESSION`], and answers
/// `agent.resume_session` with `resume_reply` (an object holding `result` or `error`).
#[allow(dead_code)]
pub fn install_resumable(path: &Path, resume_reply: &Value) -> PathBuf {
    let manifest = json!({
        "agent_id": PLUGIN_AGENT,
        "display_name": "Fake Agent",
        "protocol_version": panoptes_dash_protocol::PROTOCOL_VERSION,
        "supports_poll": true,
        "supports_resume_session": true
    });
    let sessions = json!({
        "sessions": [
            {
                "session_id": PLUGIN_SESSION,
                "agent_id": PLUGIN_AGENT,
                "agent_display_name": "Fake Agent",
                "title": "scripted session",
                "status": "idle",
                "pid": live_pid(),
                "updated_at_ms": 1_764_590_000_000u64
            },
            {
                "session_id": PLUGIN_CLOSED_SESSION,
                "agent_id": PLUGIN_AGENT,
                "agent_display_name": "Fake Agent",
                "title": "finished session",
                "peer_name": "night-shift",
                "status": "close",
                "updated_at_ms": 1_764_580_000_000u64
            }
        ]
    });
    let arms = vec![
        (
            "agent.handshake",
            reply_fields(&json!({ "result": manifest })),
            "",
        ),
        (
            "agent.list_sessions",
            reply_fields(&json!({ "result": sessions })),
            "",
        ),
        ("agent.resume_session", reply_fields(resume_reply), ""),
        (
            "agent.shutdown",
            reply_fields(&json!({ "result": { "ok": true } })),
            "exit 0",
        ),
    ];
    write_script(path, &arms)
}

/// Installs a scripted fixture plugin reporting the four standard test sessions (`ALPHA`, `BETA`,
/// `DEAD`, `LIVE`) plus `agent.get_conversation` for `ALPHA`.
#[allow(dead_code)]
pub fn install_fixture(path: &Path, live_open: bool) -> PathBuf {
    let manifest = json!({
        "agent_id": FIXTURE_AGENT,
        "display_name": "Fixture Agent",
        "protocol_version": panoptes_dash_protocol::PROTOCOL_VERSION,
        "supports_poll": true,
        "supports_send_message": true,
        "supports_start_session": false
    });
    let live_session = if live_open {
        json!({
            "session_id": LIVE,
            "agent_id": FIXTURE_AGENT,
            "agent_display_name": "Fixture Agent",
            "title": "Keep the live session running",
            "cwd": "/tmp/fixture/live",
            "pid": live_pid(),
            "peer_name": "live-one",
            "status": "idle",
            "updated_at_ms": 1_764_590_000_000u64
        })
    } else {
        json!({
            "session_id": LIVE,
            "agent_id": FIXTURE_AGENT,
            "agent_display_name": "Fixture Agent",
            "title": "Keep the live session running",
            "cwd": "/tmp/fixture/live",
            "status": "close",
            "updated_at_ms": 1_764_590_000_000u64
        })
    };
    let sessions = json!({
        "sessions": [
            live_session,
            {
                "session_id": ALPHA,
                "agent_id": FIXTURE_AGENT,
                "agent_display_name": "Fixture Agent",
                "title": "Alpha parser refactor",
                "cwd": "/tmp/fixture/alpha",
                "status": "close",
                "updated_at_ms": 1_764_589_000_000u64,
                "usage": {
                    "model": "demo-model-fast",
                    "context_tokens": 18000,
                    "context_limit_tokens": 200000,
                    "input_tokens": 12000,
                    "output_tokens": 3000,
                    "total_tokens": 15000,
                    "cost_usd": 0.12
                },
                "metadata": { "git_branch": "main" }
            },
            {
                "session_id": BETA,
                "agent_id": FIXTURE_AGENT,
                "agent_display_name": "Fixture Agent",
                "title": "Write the beta release notes",
                "cwd": "/tmp/fixture/beta",
                "status": "close",
                "updated_at_ms": 1_764_588_000_000u64
            },
            {
                "session_id": DEAD,
                "agent_id": FIXTURE_AGENT,
                "agent_display_name": "Fixture Agent",
                "title": "Benchmark the dead worker",
                "cwd": "/tmp/fixture/dead",
                "peer_name": "dead-worker",
                "status": "close",
                "status_detail": "process exited",
                "updated_at_ms": 1_764_587_000_000u64
            }
        ]
    });
    let conversation = json!({
        "agent_id": FIXTURE_AGENT,
        "session_id": ALPHA,
        "messages": [
            {
                "role": "user",
                "content": "Refactor the alpha parser",
                "timestamp_ms": 1_764_589_000_000u64
            },
            {
                "role": "assistant",
                "content": "Looking at the parser now.",
                "timestamp_ms": 1_764_589_001_000u64
            },
            {
                "role": "tool",
                "label": "Bash",
                "content": "cargo test",
                "timestamp_ms": 1_764_589_002_000u64
            },
            {
                "role": "tool",
                "label": "error",
                "content": "2 tests failed",
                "timestamp_ms": 1_764_589_003_000u64
            },
            {
                "role": "assistant",
                "content": "Fixed both failing tests.",
                "timestamp_ms": 1_764_589_004_000u64
            }
        ]
    });
    let arms = vec![
        (
            "agent.handshake",
            reply_fields(&json!({ "result": manifest })),
            "",
        ),
        (
            "agent.list_sessions",
            reply_fields(&json!({ "result": sessions })),
            "",
        ),
        (
            "agent.get_conversation",
            reply_fields(&json!({ "result": { "conversation": conversation } })),
            "",
        ),
        (
            "agent.send_message",
            reply_fields(&json!({ "result": { "ok": false, "delivery": "fixture refuses send" } })),
            "",
        ),
        (
            "agent.shutdown",
            reply_fields(&json!({ "result": { "ok": true } })),
            "exit 0",
        ),
    ];
    write_script(path, &arms)
}

/// Writes the plugin script answering each JSON-RPC method of `arms` (or the pattern of a `case`
/// arm around it) with its reply fields, then running its shell command.
pub(super) fn write_script(path: &Path, arms: &[(&str, String, &str)]) -> PathBuf {
    let mut script = String::from(concat!(
        "#!/bin/sh\n",
        "log=\"$0.requests\"\n",
        "while IFS= read -r line; do\n",
        "  printf '%s\\n' \"$line\" >> \"$log\"\n",
        "  if [ -e \"$0.crash\" ]; then\n",
        "    case \"$line\" in\n",
        "      *\"\\\"method\\\":\\\"$(cat \"$0.crash\")\\\"\"*) rm \"$0.crash\"; exit 3 ;;\n",
        "    esac\n",
        "  fi\n",
        "  id=${line#*\\\"id\\\":}\n",
        "  id=${id%%,*}\n",
        "  case \"$line\" in\n",
    ));
    for (method, fields, then) in arms {
        script.push_str(&format!(
            "    *'\"method\":\"{method}\"'*)\n      printf '{{\"jsonrpc\":\"2.0\",\"id\":%s%s}}\\n' \"$id\" {}\n      {then}\n      ;;\n",
            sh_quote(fields)
        ));
    }
    let not_found = reply_fields(&json!({
        "error": { "code": -32601, "message": "Method not found" }
    }));
    script.push_str(&format!(
        "    *)\n      printf '{{\"jsonrpc\":\"2.0\",\"id\":%s%s}}\\n' \"$id\" {}\n      ;;\n  esac\ndone\n",
        sh_quote(&not_found)
    ));

    std::fs::create_dir_all(path.parent().expect("plugin path has a parent")).unwrap();
    write_plugin(path, &script);
    path.to_path_buf()
}

/// Makes the plugin installed at `path` exit with status 3, once, instead of answering `method`.
#[allow(dead_code)]
pub fn crash_on(path: &Path, method: &str) {
    std::fs::write(beside(path, ".crash"), method).unwrap();
}

/// How often the plugin installed at `path` was started and greeted.
#[allow(dead_code)]
pub fn handshakes(path: &Path) -> usize {
    received_requests(path)
        .iter()
        .filter(|request| request["method"] == "agent.handshake")
        .count()
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut file = path.as_os_str().to_owned();
    file.push(suffix);
    file.into()
}

/// The requests the plugin installed at `path` has received, as JSON values.
pub fn received_requests(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(beside(path, ".requests"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// `{"result":…}` as `,"result":…`, ready to splice after `"id":N`.
pub(super) fn reply_fields(reply: &Value) -> String {
    let object = serde_json::to_string(reply).unwrap();
    format!(",{}", &object[1..object.len() - 1])
}
