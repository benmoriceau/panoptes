//! Reference 3rd-party coding-agent plugin built on `panoptes-dash-protocol`.
//!
//! Build it and attach it to the dashboard:
//!
//! ```text
//! cargo build --release -p panoptes-dash-protocol --examples
//! panoptes --plugin ./target/release/examples/mock_custom_agent
//! ```

use panoptes_dash_protocol::question::extract_pending_question;
use panoptes_dash_protocol::sdk::{PluginError, PluginHandler, run_stdio_plugin};
use panoptes_dash_protocol::title::{
    SessionTitleInputs, clean_prompt_title, contains_worker_registration, resolve_session_title,
    validate_session_title,
};
use panoptes_dash_protocol::{
    ConversationMessage, GetConversationParams, LinkDirection, ListSessionsParams, MessageRole,
    ModelOption, PROTOCOL_VERSION, ProviderManifest, RestartSessionParams, RestartSessionResult,
    ResumeSessionParams, ResumeSessionResult, SendMessageParams, SendMessageResult,
    SessionConversation, SessionEndpoint, SessionLink, SessionSnapshot, SessionStatus,
    SessionUsage, SetModelParams, SetModelResult, SetTitleParams, SetTitleResult,
    StartSessionParams, StartSessionResult,
};
use std::collections::{BTreeMap, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};

const AGENT_ID: &str = "custom-agent";
const DISPLAY_NAME: &str = "Custom Agent (Mock)";
const SESSION_IDS: [&str; 3] = ["custom-001", "custom-002", "custom-003"];
/// A session that starts closed; `agent.resume_session` reopens it.
const CLOSED_SESSION_ID: &str = "custom-000";
/// The models offered, as `(id, display name)`.
const MODELS: [(&str, &str); 2] = [
    ("demo-model-pro", "Demo Model Pro"),
    ("demo-model-fast", "Demo Model Fast"),
];

/// A fake agent with three open sessions and a closed one; messages sent to it are appended
/// to the transcripts, `agent.start_session` adds new mock sessions,
/// `agent.resume_session` reopens the closed one, and `agent.restart_session` and
/// `agent.set_model` change what the open ones report.
struct MockCustomAgent {
    started_at_ms: u64,
    sent_messages: HashMap<String, Vec<ConversationMessage>>,
    started_sessions: Vec<SessionSnapshot>,
    next_session_num: usize,
    /// When the closed session was resumed, if it was.
    resumed_at_ms: Option<u64>,
    /// When each restarted session was last restarted.
    restarted_at_ms: HashMap<String, u64>,
    /// The model chosen for each session that was switched to another.
    chosen_models: HashMap<String, String>,
}

impl MockCustomAgent {
    fn new() -> Self {
        Self {
            started_at_ms: now_ms(),
            sent_messages: HashMap::new(),
            started_sessions: Vec::new(),
            next_session_num: 4,
            resumed_at_ms: None,
            restarted_at_ms: HashMap::new(),
            chosen_models: HashMap::new(),
        }
    }

    /// The session that starts closed, open again once resumed.
    fn resumable_session(&self) -> SessionSnapshot {
        let closed_at = self.started_at_ms.saturating_sub(3_600_000);
        let (status, updated_at_ms, pid) = match self.resumed_at_ms {
            Some(resumed_at) => (SessionStatus::Idle, resumed_at, Some(std::process::id())),
            None => (SessionStatus::Close, closed_at, None),
        };
        SessionSnapshot {
            cwd: Some("/Users/dev/ci-pipeline".to_string()),
            started_at_ms: Some(closed_at.saturating_sub(600_000)),
            pid,
            ..snapshot(
                CLOSED_SESSION_ID,
                "Fix flaky CI pipeline",
                status,
                updated_at_ms,
            )
        }
    }

    /// Checks that `session_id` can be restarted or switched to another model. The dashboard
    /// checked it too, but the session may have changed since it was last listed.
    fn check_controllable(&mut self, session_id: &str) -> Result<(), PluginError> {
        let sessions = self.list_sessions(ListSessionsParams::default())?;
        match sessions.iter().find(|s| s.session_id == session_id) {
            None => Err(PluginError::invalid_params(format!(
                "unknown session '{session_id}'"
            ))),
            Some(session) => match session.status {
                SessionStatus::Close => Err(PluginError::failed("session is closed")),
                SessionStatus::WaitingForInput => {
                    Err(PluginError::failed("session is waiting for input"))
                }
                _ => Ok(()),
            },
        }
    }

    fn choose_model(&mut self, session_id: &str, model: &str) -> Result<(), PluginError> {
        if !MODELS.iter().any(|(id, _)| *id == model) {
            return Err(PluginError::invalid_params(format!(
                "unknown model '{model}'"
            )));
        }
        self.chosen_models
            .insert(session_id.to_string(), model.to_string());
        Ok(())
    }

    fn scripted_messages(&self, session_id: &str) -> Vec<ConversationMessage> {
        let base = self.started_at_ms;
        match session_id {
            "custom-001" => vec![
                message(
                    MessageRole::User,
                    "Implement OAuth2 PKCE login flow for the auth service.",
                    base,
                    None,
                ),
                message(
                    MessageRole::Assistant,
                    "I'll inspect the existing router and add PKCE code challenge verification.",
                    base + 1_500,
                    None,
                ),
                message(
                    MessageRole::Tool,
                    "cargo test --package auth-service",
                    base + 4_000,
                    Some("Bash"),
                ),
                message(
                    MessageRole::Peer,
                    "Shared PKCE endpoint contract with portal-ui.",
                    base + 5_000,
                    Some("to portal-ui"),
                ),
            ],
            "custom-002" => vec![
                message(
                    MessageRole::User,
                    "Review the billing database migration script for zero-downtime safety.",
                    base.saturating_sub(120_000),
                    None,
                ),
                message(
                    MessageRole::Assistant,
                    "Adding an index concurrently requires running outside a transaction \
                     block. May I edit `migrations/004_billing.sql`?",
                    base.saturating_sub(115_000),
                    None,
                ),
            ],
            "custom-003" => vec![
                message(
                    MessageRole::User,
                    "Build the unified login UI screen.",
                    base.saturating_sub(60_000),
                    None,
                ),
                message(
                    MessageRole::Peer,
                    "PKCE challenge endpoint is /oauth/authorize?code_challenge_method=S256",
                    base + 5_000,
                    Some("from auth-agent"),
                ),
            ],
            _ => Vec::new(),
        }
    }
}

impl PluginHandler for MockCustomAgent {
    fn manifest(&self) -> ProviderManifest {
        ProviderManifest {
            agent_id: AGENT_ID.to_string(),
            display_name: DISPLAY_NAME.to_string(),
            protocol_version: PROTOCOL_VERSION.to_string(),
            supports_poll: true,
            supports_push: false,
            supports_send_message: true,
            supports_start_session: true,
            supports_resume_session: true,
            supports_restart_session: true,
            supports_model_selection: true,
            supports_set_title: true,
        }
    }

    fn list_sessions(
        &mut self,
        _params: ListSessionsParams,
    ) -> Result<Vec<SessionSnapshot>, PluginError> {
        let now = now_ms();
        let mut sessions = vec![
            SessionSnapshot {
                status_detail: Some("running cargo test".to_string()),
                cwd: Some("/Users/dev/auth-service".to_string()),
                started_at_ms: Some(self.started_at_ms),
                peer_name: Some("auth-agent".to_string()),
                usage: Some(SessionUsage {
                    context_tokens: Some(124_800),
                    context_limit_tokens: Some(1_000_000),
                    total_tokens: 1_840_200,
                    input_tokens: 9_200,
                    output_tokens: 31_000,
                    cache_read_tokens: 1_710_000,
                    cache_creation_tokens: 90_000,
                    cost_usd: Some(1.68),
                    model: Some("demo-model-pro".to_string()),
                }),
                ..snapshot(
                    SESSION_IDS[0],
                    "Implement OAuth2 PKCE login flow",
                    SessionStatus::Working,
                    now,
                )
            },
            SessionSnapshot {
                status_detail: Some("permission prompt".to_string()),
                pending_question: extract_pending_question(
                    "Adding an index concurrently requires running outside a transaction \
                     block. May I edit `migrations/004_billing.sql`?",
                ),
                cwd: Some("/Users/dev/billing-api".to_string()),
                started_at_ms: Some(self.started_at_ms.saturating_sub(120_000)),
                peer_name: Some("billing-agent".to_string()),
                usage: Some(SessionUsage {
                    context_tokens: Some(68_400),
                    context_limit_tokens: Some(200_000),
                    total_tokens: 612_000,
                    input_tokens: 4_500,
                    output_tokens: 17_500,
                    cache_read_tokens: 540_000,
                    cache_creation_tokens: 50_000,
                    cost_usd: Some(0.61),
                    model: Some("demo-model-fast".to_string()),
                }),
                ..snapshot(
                    SESSION_IDS[1],
                    "Review database migration script",
                    SessionStatus::WaitingForInput,
                    now,
                )
            },
            SessionSnapshot {
                cwd: Some("/Users/dev/web-portal".to_string()),
                started_at_ms: Some(self.started_at_ms.saturating_sub(60_000)),
                peer_name: Some("portal-ui".to_string()),
                usage: Some(SessionUsage {
                    context_tokens: Some(32_100),
                    context_limit_tokens: Some(1_000_000),
                    total_tokens: 345_000,
                    input_tokens: 1_800,
                    output_tokens: 8_200,
                    cache_read_tokens: 315_000,
                    cache_creation_tokens: 20_000,
                    cost_usd: Some(0.39),
                    model: Some("demo-model-pro".to_string()),
                }),
                ..snapshot(
                    SESSION_IDS[2],
                    "Build unified login UI screen",
                    SessionStatus::Idle,
                    now,
                )
            },
        ];
        sessions.push(self.resumable_session());
        sessions.extend(self.started_sessions.iter().cloned());
        for session in &mut sessions {
            if let Some(restarted_at) = self.restarted_at_ms.get(&session.session_id) {
                session.status = SessionStatus::Idle;
                session.status_detail = None;
                session.started_at_ms = Some(*restarted_at);
            }
            if let Some(model) = self.chosen_models.get(&session.session_id) {
                session.usage.get_or_insert_default().model = Some(model.clone());
            }
        }
        Ok(sessions)
    }

    fn list_links(&mut self) -> Result<Vec<SessionLink>, PluginError> {
        let now = now_ms();
        Ok(vec![
            SessionLink {
                source: endpoint(SESSION_IDS[0]),
                target: endpoint(SESSION_IDS[1]),
                direction: LinkDirection::Bidirectional,
                message_count: 4,
                last_message_summary: Some("Confirm user_id foreign key migration".to_string()),
                last_activity_ms: now,
            },
            SessionLink {
                source: endpoint(SESSION_IDS[0]),
                target: endpoint(SESSION_IDS[2]),
                direction: LinkDirection::SourceToTarget,
                message_count: 2,
                last_message_summary: Some("Share OAuth2 PKCE redirect contract".to_string()),
                last_activity_ms: now.saturating_sub(5_000),
            },
        ])
    }

    fn get_conversation(
        &mut self,
        params: GetConversationParams,
    ) -> Result<SessionConversation, PluginError> {
        let mut messages = self.scripted_messages(&params.session_id);
        if let Some(sent) = self.sent_messages.get(&params.session_id) {
            messages.extend(sent.iter().cloned());
        }
        Ok(SessionConversation {
            agent_id: AGENT_ID.to_string(),
            session_id: params.session_id,
            messages,
        })
    }

    fn send_message(
        &mut self,
        params: SendMessageParams,
    ) -> Result<SendMessageResult, PluginError> {
        let text = params.message.trim();
        if text.is_empty() {
            return Err(PluginError::invalid_params("message cannot be empty"));
        }
        let known = SESSION_IDS.contains(&params.session_id.as_str())
            || self
                .started_sessions
                .iter()
                .any(|s| s.session_id == params.session_id);
        if !known {
            return Err(PluginError::invalid_params(format!(
                "unknown session '{}'",
                params.session_id
            )));
        }
        let sent = message(MessageRole::User, text, now_ms(), None);
        self.sent_messages
            .entry(params.session_id.clone())
            .or_default()
            .push(sent);
        if let Some(session) = self
            .started_sessions
            .iter_mut()
            .find(|s| s.session_id == params.session_id)
        {
            let messages = self
                .sent_messages
                .get(&params.session_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            session.title = title_from_prompts(messages, session.cwd.as_deref());
        }
        Ok(SendMessageResult {
            ok: true,
            delivery: Some("mock-stdio-rpc".to_string()),
        })
    }

    fn start_session(
        &mut self,
        params: StartSessionParams,
    ) -> Result<StartSessionResult, PluginError> {
        let now = now_ms();
        let session_id = format!("custom-{:03}", self.next_session_num);
        self.next_session_num += 1;
        let status = if params.prompt.is_some() {
            SessionStatus::Working
        } else {
            SessionStatus::Idle
        };
        if let Some(prompt) = &params.prompt {
            self.sent_messages
                .entry(session_id.clone())
                .or_default()
                .push(message(MessageRole::User, prompt, now, None));
        }
        let messages = self
            .sent_messages
            .get(&session_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let title = title_from_prompts(messages, params.cwd.as_deref());
        self.started_sessions.push(SessionSnapshot {
            cwd: params.cwd,
            started_at_ms: Some(now),
            ..snapshot(&session_id, &title, status, now)
        });
        Ok(StartSessionResult {
            ok: true,
            session_id: Some(session_id),
            launch: Some("mock-stdio-rpc".to_string()),
        })
    }

    fn resume_session(
        &mut self,
        params: ResumeSessionParams,
    ) -> Result<ResumeSessionResult, PluginError> {
        if params.session_id != CLOSED_SESSION_ID {
            return Err(PluginError::invalid_params(format!(
                "session '{}' is not closed",
                params.session_id
            )));
        }
        if self.resumed_at_ms.is_some() {
            return Err(PluginError::failed("session is already running"));
        }
        self.resumed_at_ms = Some(now_ms());
        Ok(ResumeSessionResult {
            ok: true,
            launch: Some("mock-stdio-rpc".to_string()),
        })
    }

    fn restart_session(
        &mut self,
        params: RestartSessionParams,
    ) -> Result<RestartSessionResult, PluginError> {
        self.check_controllable(&params.session_id)?;
        if let Some(model) = &params.model {
            self.choose_model(&params.session_id, model)?;
        }
        self.restarted_at_ms.insert(params.session_id, now_ms());
        Ok(RestartSessionResult {
            ok: true,
            launch: Some("mock-stdio-rpc".to_string()),
        })
    }

    fn list_models(&mut self) -> Result<Vec<ModelOption>, PluginError> {
        let option = |(id, name): (&str, &str)| ModelOption {
            id: id.to_string(),
            display_name: Some(name.to_string()),
        };
        Ok(MODELS.map(option).to_vec())
    }

    fn set_model(&mut self, params: SetModelParams) -> Result<SetModelResult, PluginError> {
        self.check_controllable(&params.session_id)?;
        self.choose_model(&params.session_id, &params.model)?;
        Ok(SetModelResult {
            ok: true,
            detail: Some("mock-stdio-rpc".to_string()),
        })
    }

    fn set_title(&mut self, params: SetTitleParams) -> Result<SetTitleResult, PluginError> {
        let clean = validate_session_title(&params.title)
            .map_err(|err| PluginError::invalid_params(err.to_string()))?;
        if let Some(session) = self
            .started_sessions
            .iter_mut()
            .find(|s| s.session_id == params.session_id)
        {
            session.title = clean;
            return Ok(SetTitleResult {
                ok: true,
                detail: Some("mock-stdio-rpc".to_string()),
            });
        }
        Err(PluginError::invalid_params(format!(
            "unknown session '{}'",
            params.session_id
        )))
    }
}

/// Resolves a mock session's title using the protocol's canonical rules so worker sessions
/// launched with `[Group Control Plane]` take their title from the first human prompt.
fn title_from_prompts(messages: &[ConversationMessage], cwd: Option<&str>) -> String {
    let user_prompts: Vec<&str> = messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .map(|m| m.content.as_str())
        .collect();
    let started_with_worker_registration = user_prompts
        .first()
        .is_some_and(|p| contains_worker_registration(p));
    let human_prompts: Vec<String> = user_prompts
        .iter()
        .filter_map(|p| clean_prompt_title(p))
        .collect();
    resolve_session_title(&SessionTitleInputs {
        first_human_prompt: human_prompts.first().map(String::as_str),
        last_human_prompt: human_prompts.last().map(String::as_str),
        fallback_titles: &[Some("New mock session")],
        cwd,
        started_with_worker_registration,
        ..SessionTitleInputs::default()
    })
}

/// A session of this agent with only the required fields set.
fn snapshot(id: &str, title: &str, status: SessionStatus, updated_at_ms: u64) -> SessionSnapshot {
    SessionSnapshot {
        session_id: id.to_string(),
        agent_id: AGENT_ID.to_string(),
        agent_display_name: DISPLAY_NAME.to_string(),
        title: title.to_string(),
        status,
        status_detail: None,
        pending_question: None,
        cwd: None,
        pid: Some(std::process::id()),
        started_at_ms: None,
        updated_at_ms,
        peer_name: None,
        group_id: None,
        usage: None,
        metadata: BTreeMap::new(),
    }
}

fn endpoint(session_id: &str) -> SessionEndpoint {
    SessionEndpoint {
        agent_id: AGENT_ID.to_string(),
        session_id: session_id.to_string(),
    }
}

fn message(
    role: MessageRole,
    content: &str,
    timestamp_ms: u64,
    label: Option<&str>,
) -> ConversationMessage {
    ConversationMessage {
        role,
        content: content.to_string(),
        timestamp_ms: Some(timestamp_ms),
        label: label.map(str::to_string),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn main() {
    if let Err(err) = run_stdio_plugin(MockCustomAgent::new()) {
        eprintln!("mock_custom_agent error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKING: &str = SESSION_IDS[0];
    const WAITING: &str = SESSION_IDS[1];

    fn session(agent: &mut MockCustomAgent, id: &str) -> SessionSnapshot {
        let sessions = agent.list_sessions(ListSessionsParams::default()).unwrap();
        sessions.into_iter().find(|s| s.session_id == id).unwrap()
    }

    fn restart(
        agent: &mut MockCustomAgent,
        id: &str,
        model: Option<&str>,
    ) -> Result<RestartSessionResult, PluginError> {
        agent.restart_session(RestartSessionParams {
            session_id: id.to_string(),
            model: model.map(str::to_string),
        })
    }

    fn set_model(
        agent: &mut MockCustomAgent,
        id: &str,
        model: &str,
    ) -> Result<SetModelResult, PluginError> {
        agent.set_model(SetModelParams {
            session_id: id.to_string(),
            model: model.to_string(),
        })
    }

    #[test]
    fn a_session_can_be_switched_to_every_model_offered() {
        let mut agent = MockCustomAgent::new();
        for model in agent.list_models().unwrap() {
            assert!(set_model(&mut agent, WORKING, &model.id).unwrap().ok);
            let usage = session(&mut agent, WORKING).usage.unwrap();
            assert_eq!(usage.model, Some(model.id));
        }
    }

    #[test]
    fn a_restarted_session_is_idle_and_keeps_its_model_unless_told_otherwise() {
        let mut agent = MockCustomAgent::new();
        let before = session(&mut agent, WORKING);
        assert_eq!(before.status, SessionStatus::Working);

        assert!(restart(&mut agent, WORKING, None).unwrap().ok);
        let after = session(&mut agent, WORKING);
        assert_eq!(after.status, SessionStatus::Idle);
        assert!(after.started_at_ms >= before.started_at_ms);
        assert_eq!(after.usage, before.usage);

        restart(&mut agent, WORKING, Some("demo-model-fast")).unwrap();
        let usage = session(&mut agent, WORKING).usage.unwrap();
        assert_eq!(usage.model.as_deref(), Some("demo-model-fast"));
    }

    #[test]
    fn what_cannot_be_done_is_refused_and_changes_nothing() {
        let mut agent = MockCustomAgent::new();
        for (id, model, reason) in [
            ("nope", "demo-model-fast", "unknown session 'nope'"),
            (WAITING, "demo-model-fast", "session is waiting for input"),
            (CLOSED_SESSION_ID, "demo-model-fast", "session is closed"),
            (WORKING, "nope", "unknown model 'nope'"),
        ] {
            let err = restart(&mut agent, id, Some(model)).unwrap_err();
            assert_eq!(err.message(), reason);
            let err = set_model(&mut agent, id, model).unwrap_err();
            assert_eq!(err.message(), reason);
        }
        assert!(agent.restarted_at_ms.is_empty());
        assert!(agent.chosen_models.is_empty());
    }
}
