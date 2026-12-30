//! A scripted plugin whose sessions can be restarted and switched to another model, for the
//! end-to-end tests of `panoptes restart` and `panoptes model`.

#![cfg(unix)]

use super::plugin::{received_requests, reply_fields, write_script};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The model the plugin offers, with a display name.
pub const OFFERED_MODEL: &str = "demo-model-pro";
/// The model the plugin offers without a display name.
pub const UNNAMED_MODEL: &str = "demo-model-mini";
/// How the plugin says it restarted a session.
pub const RESTARTED: &str = "control window";
/// How the plugin says it switched a session to another model.
pub const SWITCHED: &str = "control rpc";
/// Why the plugin says it cannot act on a failing session.
pub const FAILURE: &str = "the worker does not answer";

/// Sessions reported by [`ControlPlugin`], as `(session id, status)`.
pub type Sessions<'a> = &'a [(&'a str, &'a str)];

/// A scripted plugin installed for one test.
pub struct ControlPlugin {
    script: PathBuf,
}

impl ControlPlugin {
    /// Writes the plugin of `agent_id` at `path`. It reports `sessions`, and restarts and switches
    /// all of them but the `failing` ones, for which it answers [`FAILURE`].
    pub fn install(path: &Path, agent_id: &str, sessions: Sessions<'_>, failing: &[&str]) -> Self {
        let manifest = json!({
            "agent_id": agent_id,
            "display_name": "Control Agent",
            "protocol_version": panoptes_dash_protocol::PROTOCOL_VERSION,
            "supports_poll": true,
            "supports_restart_session": true,
            "supports_model_selection": true
        });
        let sessions: Vec<Value> = sessions
            .iter()
            .map(|(session_id, status)| {
                json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "agent_display_name": "Control Agent",
                    "title": "controlled session",
                    "status": status,
                    "updated_at_ms": 1_764_590_000_000u64
                })
            })
            .collect();
        let result = |result: Value| reply_fields(&json!({ "result": result }));
        let failure = reply_fields(&json!({ "error": { "code": -32000, "message": FAILURE } }));

        let mut arms = vec![
            ("agent.handshake".to_string(), result(manifest)),
            (
                "agent.list_sessions".to_string(),
                result(json!({ "sessions": sessions })),
            ),
        ];
        // Before the arms for every session, because the first one that matches answers.
        for session_id in failing {
            for method in ["agent.restart_session", "agent.set_model"] {
                arms.push((about_session(method, session_id), failure.clone()));
            }
        }
        arms.extend([
            (
                "agent.restart_session".to_string(),
                result(json!({ "ok": true, "launch": RESTARTED })),
            ),
            (
                "agent.set_model".to_string(),
                result(json!({ "ok": true, "detail": SWITCHED })),
            ),
            (
                "agent.list_models".to_string(),
                result(json!({ "models": [
                    { "id": OFFERED_MODEL, "display_name": "Demo Model Pro" },
                    { "id": UNNAMED_MODEL }
                ] })),
            ),
        ]);
        let mut arms: Vec<(&str, String, &str)> = arms
            .iter()
            .map(|(method, reply)| (method.as_str(), reply.clone(), ""))
            .collect();
        arms.push(("agent.shutdown", result(json!({ "ok": true })), "exit 0"));
        Self {
            script: write_script(path, &arms),
        }
    }

    /// The value to give `--plugin`.
    pub fn script(&self) -> &Path {
        &self.script
    }

    /// The parameters of every `method` request received, sorted by session id.
    pub fn requests(&self, method: &str) -> Vec<Value> {
        let mut params: Vec<Value> = received_requests(&self.script)
            .into_iter()
            .filter(|request| request["method"] == method)
            .map(|request| request["params"].clone())
            .collect();
        params.sort_by_key(|params| params["session_id"].to_string());
        params
    }

    /// Whether the plugin was asked to restart a session or to switch its model.
    pub fn was_asked_to_act(&self) -> bool {
        ["agent.restart_session", "agent.set_model"]
            .iter()
            .any(|method| !self.requests(method).is_empty())
    }
}

/// The part of a `case` pattern of [`write_script`] matching `method` for `session_id` only.
fn about_session(method: &str, session_id: &str) -> String {
    format!("{method}\"'*'\"session_id\":\"{session_id}")
}
