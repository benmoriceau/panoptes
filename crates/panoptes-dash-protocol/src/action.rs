//! What the dashboard asks a plugin to do to a session, with its parameters and result: send a
//! message, start, resume or restart it, and set its model or title.

use crate::SessionEndpoint;
use serde::{Deserialize, Serialize};

/// Parameters sent with `agent.send_message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendMessageParams {
    /// Session that should receive the message.
    pub session_id: String,
    /// Sanitized message text (control characters removed, newlines kept).
    pub message: String,
    /// Sending session when this message originated from another session via the `panoptes`
    /// peer protocol (`panoptes send --from ...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<SessionEndpoint>,
}

/// Result returned by `agent.send_message`, and printed by `panoptes send --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendMessageResult {
    /// Whether the message was delivered.
    pub ok: bool,
    /// How the message was delivered, e.g. `"tmux %3"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
}

/// Parameters sent with `agent.start_session`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartSessionParams {
    /// Working directory for the new session, if specified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional sanitized initial prompt to run when the session starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Optional model identifier or alias to launch the session with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Result returned by `agent.start_session`, and printed by `panoptes start --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartSessionResult {
    /// Whether starting the session succeeded.
    pub ok: bool,
    /// Identifier of the newly started session, when known at launch time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Human-readable launch description, e.g. `"tmux main:2"` or `"iTerm2 tab"` (or failure
    /// reason when `ok` is `false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
}

/// Parameters sent with `agent.resume_session`.
///
/// ```
/// use panoptes_dash_protocol::ResumeSessionParams;
///
/// let params: ResumeSessionParams = serde_json::from_str(r#"{"session_id":"s-1"}"#).unwrap();
/// assert_eq!(params.session_id, "s-1");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeSessionParams {
    /// Closed session to reopen, as the plugin reported it from `agent.list_sessions`.
    pub session_id: String,
    /// Optional model identifier or alias to pass when reopening the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Result returned by `agent.resume_session`, and printed by `panoptes resume --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeSessionResult {
    /// Whether the session was reopened.
    pub ok: bool,
    /// Human-readable launch description, e.g. `"tmux main:2"` or `"iTerm2 tab"` (or failure
    /// reason when `ok` is `false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
}

/// Parameters sent with `agent.restart_session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartSessionParams {
    /// Session to restart, as the plugin reported it from `agent.list_sessions`.
    pub session_id: String,
    /// Optional model identifier or alias to pass when reopening the restarted session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Result returned by `agent.restart_session`, and printed by `panoptes restart --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartSessionResult {
    /// Whether the session was restarted.
    pub ok: bool,
    /// Human-readable launch description, e.g. `"tmux main:2"` or `"iTerm2 tab"` (or failure
    /// reason when `ok` is `false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
}

/// A model offered by a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    /// Stable model identifier or alias passed to the provider CLI (e.g. `"opus"`, `"gemini-4-neon-high"`).
    pub id: String,
    /// Optional human-readable label (e.g. `"Gemini Neon (High)"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

/// Result returned by `agent.list_models`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListModelsResult {
    /// Available models in display order.
    pub models: Vec<ModelOption>,
}

/// Parameters sent with `agent.set_model`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetModelParams {
    /// Live session whose model should be changed.
    pub session_id: String,
    /// Model identifier or alias to select.
    pub model: String,
}

/// Result returned by `agent.set_model`, and printed by `panoptes model --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetModelResult {
    /// Whether the model change was delivered.
    pub ok: bool,
    /// Human-readable description of how the model was updated (e.g. `"tmux %3"`), or failure
    /// reason when `ok` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Parameters sent with `agent.set_title`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetTitleParams {
    /// Session whose title should be updated.
    pub session_id: String,
    /// Concise functional title for the session (at most
    /// [`title::MAX_TITLE_WORDS`](crate::title::MAX_TITLE_WORDS) words).
    pub title: String,
}

/// Result returned by `agent.set_title`, and printed by `panoptes title set --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetTitleResult {
    /// Whether the title update succeeded.
    pub ok: bool,
    /// Human-readable description of how the title was updated, or failure reason when `ok`
    /// is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::round_trip;
    use serde_json::json;

    #[test]
    fn send_message_params_round_trip() {
        let params = SendMessageParams {
            session_id: "sess-1".into(),
            message: "Continue with tests".into(),
            from: None,
        };
        let encoded = serde_json::to_value(&params).unwrap();
        assert!(encoded.get("from").is_none());
        assert_eq!(round_trip(&params), params);

        let with_from = SendMessageParams {
            session_id: "sess-2".into(),
            message: "[Panoptes Peer from claude-code/sess-1] Check CI".into(),
            from: Some(SessionEndpoint {
                agent_id: "claude-code".into(),
                session_id: "sess-1".into(),
            }),
        };
        assert_eq!(round_trip(&with_from), with_from);
    }

    #[test]
    fn send_message_result_round_trips() {
        let result = SendMessageResult {
            ok: true,
            delivery: Some("Terminal.app /dev/ttys005".into()),
        };
        assert_eq!(round_trip(&result), result);
    }

    #[test]
    fn send_message_result_delivery_is_optional() {
        let decoded: SendMessageResult = serde_json::from_str(r#"{"ok":false}"#).unwrap();
        assert_eq!(
            decoded,
            SendMessageResult {
                ok: false,
                delivery: None
            }
        );
    }

    #[test]
    fn start_session_params_round_trip_and_default_to_empty() {
        let empty: StartSessionParams = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, StartSessionParams::default());
        assert_eq!(serde_json::to_value(&empty).unwrap(), json!({}));

        let full = StartSessionParams {
            cwd: Some("/tmp/repo".into()),
            prompt: Some("Audit tests".into()),
            model: Some("opus".into()),
        };
        assert_eq!(round_trip(&full), full);
    }

    #[test]
    fn start_session_result_round_trips_and_optional_fields_omit() {
        let minimal: StartSessionResult = serde_json::from_str(r#"{"ok":true}"#).unwrap();
        assert_eq!(
            minimal,
            StartSessionResult {
                ok: true,
                session_id: None,
                launch: None,
            }
        );
        assert_eq!(serde_json::to_value(&minimal).unwrap(), json!({"ok": true}));

        let full = StartSessionResult {
            ok: true,
            session_id: Some("sess-9".into()),
            launch: Some("tmux main:2".into()),
        };
        assert_eq!(round_trip(&full), full);
    }

    #[test]
    fn resume_session_params_round_trip_and_require_the_session_id() {
        let params = ResumeSessionParams {
            session_id: "sess-3".into(),
            model: None,
        };
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({ "session_id": "sess-3" })
        );
        assert_eq!(round_trip(&params), params);
        let with_model = ResumeSessionParams {
            session_id: "sess-3".into(),
            model: Some("sonnet".into()),
        };
        assert_eq!(round_trip(&with_model), with_model);
        assert!(serde_json::from_str::<ResumeSessionParams>("{}").is_err());
    }

    #[test]
    fn restart_and_model_types_round_trip() {
        let restart = RestartSessionParams {
            session_id: "sess-3".into(),
            model: Some("opus".into()),
        };
        assert_eq!(round_trip(&restart), restart);
        let restart_res = RestartSessionResult {
            ok: true,
            launch: Some("tmux main:2".into()),
        };
        assert_eq!(round_trip(&restart_res), restart_res);
        let models = ListModelsResult {
            models: vec![
                ModelOption {
                    id: "opus".into(),
                    display_name: Some("Opus".into()),
                },
                ModelOption {
                    id: "sonnet".into(),
                    display_name: None,
                },
            ],
        };
        assert_eq!(round_trip(&models), models);
        let set = SetModelParams {
            session_id: "sess-3".into(),
            model: "opus".into(),
        };
        assert_eq!(round_trip(&set), set);
        let set_res = SetModelResult {
            ok: true,
            detail: Some("tmux %3".into()),
        };
        assert_eq!(round_trip(&set_res), set_res);
    }

    #[test]
    fn resume_session_result_round_trips_and_optional_fields_omit() {
        let minimal: ResumeSessionResult = serde_json::from_str(r#"{"ok":true}"#).unwrap();
        assert_eq!(
            minimal,
            ResumeSessionResult {
                ok: true,
                launch: None,
            }
        );
        assert_eq!(serde_json::to_value(&minimal).unwrap(), json!({"ok": true}));

        let full = ResumeSessionResult {
            ok: true,
            launch: Some("iTerm2 tab".into()),
        };
        assert_eq!(round_trip(&full), full);
    }
}
