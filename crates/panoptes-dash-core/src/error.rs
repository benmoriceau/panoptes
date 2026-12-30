//! Typed errors shared across the core crate.
//!
//! Every public API of the crate returns a concrete error type, so callers can match on the
//! cause instead of searching message text:
//!
//! - [`SendError`]: why a message was not delivered to a session.
//! - [`StartSessionError`]: why a new session could not be started for a provider.
//! - [`ResumeSessionError`]: why a closed session could not be resumed.
//! - [`RestartSessionError`]: why a session could not be restarted.
//! - [`SetModelError`]: why a session's model could not be changed.
//! - [`ModelNameError`] and [`TitleError`]: why a model name or a session title was refused.
//! - [`TerminateError`]: why a session's process could not be stopped.
//! - [`QuotaError`]: why a provider's remaining account quotas could not be read.
//! - [`AdapterError`]: why an [`AgentAdapter`](crate::adapter::AgentAdapter) call failed.
//! - [`PluginHostError`](crate::plugin_host::PluginHostError): why a stdio plugin did not
//!   start.
//!
//! Each error's `Display` describes only its own level; the underlying cause is available
//! through [`std::error::Error::source`] (`anyhow`'s `{:#}` prints the whole chain).

use crate::display_text::clean_line_in_place;
use crate::plugin_host::CallError;
use crate::provider_support::process::MAX_MODEL_NAME_LEN;
use crate::terminal::RunError;
use panoptes_dash_protocol::title::TitleError;
use std::error::Error as StdError;
use std::fmt::Write as _;
use std::io;
use std::time::Duration;
use thiserror::Error;

/// Why a model identifier or alias was refused (see
/// [`validate_model_name`](crate::provider_support::process::validate_model_name)).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ModelNameError {
    /// The name is blank.
    #[error("model name cannot be empty")]
    Empty,
    /// The name is longer than [`MAX_MODEL_NAME_LEN`].
    #[error("model name is too long (max {MAX_MODEL_NAME_LEN} characters)")]
    TooLong,
    /// The name starts with `-`, so an agent's CLI could read it as an option.
    #[error("model name must not start with '-'")]
    LeadingDash,
    /// The name holds whitespace, a control character, or an invisible one that disguises it.
    #[error("model name must not contain whitespace, control or invisible characters")]
    ForbiddenCharacter,
}

/// Why a session's process could not be stopped (see
/// [`terminate_and_wait`](crate::provider_support::process::terminate_and_wait)).
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum TerminateError {
    /// The number cannot be the PID of a process.
    #[error("invalid pid {0}")]
    InvalidPid(u32),
    /// The operating system refused to signal the process.
    #[error("SIGTERM to pid {pid} failed: {source}")]
    Signal {
        /// The process that was signalled.
        pid: u32,
        /// The OS error.
        #[source]
        source: io::Error,
    },
    /// The process was signalled, but still runs.
    #[error("process {pid} did not exit within {}s", .timeout.as_secs())]
    StillRunning {
        /// The process that was signalled.
        pid: u32,
        /// How long it was given to exit.
        timeout: Duration,
    },
    /// This platform has no way to ask a process to exit.
    #[error("stopping a running session is not supported on this platform")]
    Unsupported,
}

/// Why a message could not be delivered to a session.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SendError {
    /// No session with that endpoint is known to the dashboard.
    #[error("session not found")]
    NotFound,
    /// The session has ended.
    #[error("session is closed")]
    Closed,
    /// The session is blocked on an interactive prompt; typing into it could answer the prompt.
    #[error("session is waiting for input ({detail}); switch to its terminal first")]
    WaitingForInput {
        /// What the session is waiting on, e.g. `"permission prompt"`.
        detail: String,
    },
    /// The message is empty, or too long, after sanitizing.
    #[error("invalid message: {0}")]
    InvalidMessage(String),
    /// The typed text would start with a character that agents take as "run this", not as text to
    /// read. Nothing was typed.
    #[error(
        "the message starts with `{marker}`, so the session could run it as a command instead of reading it"
    )]
    Command {
        /// `!` or `/`.
        marker: char,
    },
    /// A peer message tried to address the same session that sent it.
    #[error("cannot send a peer message to the same session")]
    SelfSend,
    /// The session's provider cannot deliver messages to it.
    #[error("provider '{agent_id}' does not support sending messages")]
    Unsupported {
        /// The provider that was asked to deliver.
        agent_id: String,
    },
    /// Other messages were being typed into the session's terminal for as long as this one could
    /// wait. Nothing was typed.
    #[error("another message is being delivered to this session; try again in a moment")]
    Busy,
    /// What tells whether the session can take input exists, but could not be read (for example,
    /// another process has it locked). Nothing was typed.
    #[error("cannot check that the session is ready for input: {0}; try again in a moment")]
    Unverified(String),
    /// Delivery was attempted and failed.
    #[error("delivery failed: {0}")]
    Delivery(String),
}

/// Why a new session could not be started for a coding-agent provider.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum StartSessionError {
    /// The requested working directory is invalid or does not exist.
    #[error("invalid working directory: {0}")]
    InvalidCwd(String),
    /// The initial prompt is invalid (e.g. too long) after sanitizing.
    #[error("invalid prompt: {0}")]
    InvalidPrompt(String),
    /// The requested model identifier is invalid.
    #[error("invalid model: {0}")]
    InvalidModel(ModelNameError),
    /// No registered provider for `agent_id` supports starting new sessions.
    #[error("provider '{agent_id}' does not support starting sessions")]
    Unsupported {
        /// The provider that was asked to start a session.
        agent_id: String,
    },
    /// Launching the session was attempted and failed.
    #[error("launch failed: {0}")]
    Launch(String),
}

/// Why a closed session could not be resumed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ResumeSessionError {
    /// No session with that endpoint is known to the dashboard.
    #[error("session not found")]
    NotFound,
    /// The session is still running; switch to it instead of resuming it.
    #[error("session is still running")]
    StillOpen,
    /// The session's provider cannot resume sessions.
    #[error("provider '{agent_id}' does not support resuming sessions")]
    Unsupported {
        /// The provider that was asked to resume the session.
        agent_id: String,
    },
    /// The provider can resume sessions, but not this one (for example, its working directory
    /// no longer exists), or not now, because it is a plugin that has stopped.
    #[error("session cannot be resumed: {0}")]
    NotResumable(String),
    /// The requested model identifier is invalid.
    #[error("invalid model: {0}")]
    InvalidModel(ModelNameError),
    /// Reopening the session was attempted and failed.
    #[error("resume failed: {0}")]
    Launch(String),
}

/// Why a session could not be restarted.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum RestartSessionError {
    /// No session with that endpoint is known to the dashboard.
    #[error("session not found")]
    NotFound,
    /// The session's provider cannot restart sessions.
    #[error("provider '{agent_id}' does not support restarting sessions")]
    Unsupported {
        /// The provider that was asked to restart the session.
        agent_id: String,
    },
    /// The session is blocked on an interactive prompt; resolve it before restarting.
    #[error("session is waiting for input ({detail}); switch to its terminal first")]
    WaitingForInput {
        /// What the session is waiting on, e.g. `"permission prompt"`.
        detail: String,
    },
    /// The provider can restart sessions, but not this one (for example, an IDE session), or not
    /// now, because it is a plugin that has stopped.
    #[error("session cannot be restarted: {0}")]
    NotRestartable(String),
    /// The requested model identifier is invalid.
    #[error("invalid model: {0}")]
    InvalidModel(ModelNameError),
    /// Stopping the running process failed or timed out.
    #[error("failed to stop running session: {0}")]
    StopFailed(String),
    /// Reopening the session failed, or was found impossible before stopping it.
    #[error("restart launch failed: {0}")]
    Launch(String),
}

impl From<ResumeSessionError> for RestartSessionError {
    fn from(err: ResumeSessionError) -> Self {
        match err {
            ResumeSessionError::NotFound => Self::NotFound,
            ResumeSessionError::StillOpen => {
                Self::StopFailed("session process is still running".into())
            }
            ResumeSessionError::Unsupported { agent_id } => Self::Unsupported { agent_id },
            ResumeSessionError::NotResumable(reason) => Self::NotRestartable(reason),
            ResumeSessionError::InvalidModel(reason) => Self::InvalidModel(reason),
            ResumeSessionError::Launch(reason) => Self::Launch(reason),
        }
    }
}

impl From<StartSessionError> for RestartSessionError {
    fn from(err: StartSessionError) -> Self {
        match err {
            StartSessionError::InvalidCwd(reason) => {
                Self::NotRestartable(format!("invalid working directory: {reason}"))
            }
            StartSessionError::InvalidModel(reason) => Self::InvalidModel(reason),
            StartSessionError::Launch(reason) => Self::Launch(reason),
            other => Self::Launch(other.to_string()),
        }
    }
}

impl From<TerminateError> for RestartSessionError {
    fn from(err: TerminateError) -> Self {
        Self::StopFailed(err.to_string())
    }
}

/// Why a session's model could not be changed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SetModelError {
    /// No session with that endpoint is known to the dashboard.
    #[error("session not found")]
    NotFound,
    /// The session has ended; resume or restart it with `--model` instead.
    #[error("session is closed")]
    Closed,
    /// The session is blocked on an interactive prompt; typing into it could answer the prompt.
    #[error("session is waiting for input ({detail}); switch to its terminal first")]
    WaitingForInput {
        /// What the session is waiting on, e.g. `"permission prompt"`.
        detail: String,
    },
    /// The requested model identifier is invalid.
    #[error("invalid model: {0}")]
    InvalidModel(ModelNameError),
    /// The session's provider cannot change models on live sessions.
    #[error("provider '{agent_id}' does not support selecting models")]
    Unsupported {
        /// The provider that was asked to change the model.
        agent_id: String,
    },
    /// Changing the model was attempted and failed.
    #[error("model change failed: {0}")]
    Failed(String),
}

/// Why a session's title could not be updated.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SetTitleError {
    /// No session with that endpoint is known to the dashboard.
    #[error("session not found")]
    NotFound,
    /// The requested title is invalid (blank, contains control characters, or exceeds 5 words).
    #[error("invalid title: {0}")]
    InvalidTitle(TitleError),
    /// The session's provider does not implement `agent.set_title`.
    #[error("provider '{agent_id}' does not support setting session titles")]
    Unsupported {
        /// The provider that was asked to set the title.
        agent_id: String,
    },
    /// Updating the title was attempted and failed.
    #[error("title update failed: {0}")]
    Failed(String),
}

/// Why the account quotas of a provider could not be read, although its CLI is installed and
/// has not been logged out of.
///
/// These errors are logged, so they never hold a token, a credential, or anything read from
/// where credentials are stored.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum QuotaError {
    /// The stored login has expired; the provider's CLI renews it the next time it runs.
    #[error("the stored login has expired")]
    LoginExpired,
    /// A login is stored, but not in a form that can be used.
    #[error("the stored login cannot be read")]
    LoginUnreadable,
    /// The command that looks the quotas up could not be run, or did not finish in time.
    #[error(transparent)]
    Command(#[from] RunError),
    /// The command that looks the quotas up reported failure.
    #[error("{command} failed{}", reason_suffix(.reason))]
    CommandFailed {
        /// The command, e.g. `"agy usage"`.
        command: &'static str,
        /// What the command said about it, if that is safe to log (may be empty).
        reason: String,
    },
    /// The answer of the command that looks the quotas up could not be decoded.
    #[error("unexpected answer from {command}")]
    InvalidAnswer {
        /// The command, e.g. `"agy usage"`.
        command: &'static str,
        /// The underlying JSON error.
        #[source]
        source: serde_json::Error,
    },
}

fn reason_suffix(reason: &str) -> String {
    if reason.is_empty() {
        String::new()
    } else {
        format!(": {reason}")
    }
}

impl From<SendError> for SetModelError {
    fn from(err: SendError) -> Self {
        match err {
            SendError::NotFound => Self::NotFound,
            SendError::Closed => Self::Closed,
            SendError::WaitingForInput { detail } => Self::WaitingForInput { detail },
            SendError::Unsupported { agent_id } => Self::Unsupported { agent_id },
            // The model name was validated, so an invalid message is not about the model.
            SendError::InvalidMessage(_)
            | SendError::SelfSend
            | SendError::Busy
            | SendError::Unverified(_)
            | SendError::Command { .. } => Self::Failed(err.to_string()),
            SendError::Delivery(reason) => Self::Failed(reason),
        }
    }
}

impl From<StartSessionError> for ResumeSessionError {
    /// A failure of the terminal launch that reopens a session (see
    /// [`launch_in_terminal`](crate::terminal::launch_in_terminal)).
    fn from(err: StartSessionError) -> Self {
        match err {
            StartSessionError::InvalidCwd(reason) => {
                Self::NotResumable(format!("invalid working directory: {reason}"))
            }
            StartSessionError::Launch(reason) => Self::Launch(reason),
            other => Self::Launch(other.to_string()),
        }
    }
}

/// Why a call to an [`AgentAdapter`](crate::adapter::AgentAdapter) failed.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum AdapterError {
    /// Sending a message was refused or failed.
    #[error(transparent)]
    Send(#[from] SendError),
    /// Starting a new session was refused or failed.
    #[error(transparent)]
    StartSession(#[from] StartSessionError),
    /// Resuming a closed session was refused or failed.
    #[error(transparent)]
    ResumeSession(#[from] ResumeSessionError),
    /// Restarting a session was refused or failed.
    #[error(transparent)]
    RestartSession(#[from] RestartSessionError),
    /// Changing a session's model was refused or failed.
    #[error(transparent)]
    SetModel(#[from] SetModelError),
    /// Updating a session's title was refused or failed.
    #[error(transparent)]
    SetTitle(#[from] SetTitleError),
    /// The provider's account quotas could not be read.
    #[error(transparent)]
    Quota(#[from] QuotaError),
    /// A JSON-RPC call to a stdio plugin failed: the plugin answered with an error, or no
    /// usable answer arrived.
    #[error(transparent)]
    Plugin(#[from] CallError),
    /// Reading the agent's state failed.
    #[error("{context}")]
    Io {
        /// What was being done, e.g. `"cannot list /home/me/.agent/projects"`.
        context: String,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// Data exchanged with the agent could not be encoded or decoded.
    #[error("{context}")]
    InvalidData {
        /// What was being decoded or encoded.
        context: String,
        /// The underlying JSON error.
        #[source]
        source: serde_json::Error,
    },
    /// The task running the adapter's blocking work panicked or was cancelled.
    #[error("{task} task failed")]
    TaskFailed {
        /// The work that was running, e.g. `"provider session poll"`.
        task: String,
        /// Why the task did not complete.
        #[source]
        source: tokio::task::JoinError,
    },
    /// Any other failure, for adapters implemented outside this crate.
    #[error(transparent)]
    Other(Box<dyn StdError + Send + Sync + 'static>),
}

impl AdapterError {
    /// Wraps any error, or a message (`&str`, `String`), as [`AdapterError::Other`].
    pub fn other(err: impl Into<Box<dyn StdError + Send + Sync + 'static>>) -> Self {
        Self::Other(err.into())
    }

    /// An [`AdapterError::Io`] for `source`, met while doing `context`.
    pub fn io(context: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

/// Result of an [`AgentAdapter`](crate::adapter::AgentAdapter) call.
pub type AdapterResult<T> = Result<T, AdapterError>;

/// `err` followed by each of its sources, separated by `": "`, cleaned for display: a cause can
/// quote a plugin or an external command.
pub(crate) fn error_chain(err: &(dyn StdError + 'static)) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        // Writing to a `String` cannot fail.
        let _ = write!(text, ": {cause}");
        source = cause.source();
    }
    clean_line_in_place(&mut text);
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_errors_convert_into_adapter_errors() {
        let err = AdapterError::from(SendError::Closed);
        assert!(matches!(err, AdapterError::Send(SendError::Closed)));
        assert_eq!(err.to_string(), "session is closed");
    }

    #[test]
    fn start_session_errors_convert_into_adapter_errors() {
        let err = AdapterError::from(StartSessionError::Unsupported {
            agent_id: "demo".into(),
        });
        assert!(matches!(
            err,
            AdapterError::StartSession(StartSessionError::Unsupported { .. })
        ));
        assert_eq!(
            err.to_string(),
            "provider 'demo' does not support starting sessions"
        );
    }

    #[test]
    fn resume_session_errors_convert_into_adapter_errors() {
        let err = AdapterError::from(ResumeSessionError::StillOpen);
        assert!(matches!(
            err,
            AdapterError::ResumeSession(ResumeSessionError::StillOpen)
        ));
        assert_eq!(err.to_string(), "session is still running");
    }

    #[test]
    fn launch_failures_convert_into_resume_errors() {
        assert_eq!(
            ResumeSessionError::from(StartSessionError::InvalidCwd("'/gone' is missing".into())),
            ResumeSessionError::NotResumable(
                "invalid working directory: '/gone' is missing".into()
            )
        );
        assert_eq!(
            ResumeSessionError::from(StartSessionError::Launch("no terminal".into())),
            ResumeSessionError::Launch("no terminal".into())
        );
        assert_eq!(
            ResumeSessionError::from(StartSessionError::InvalidPrompt("too long".into())),
            ResumeSessionError::Launch("invalid prompt: too long".into())
        );
    }

    #[test]
    fn a_process_that_cannot_be_stopped_fails_the_restart() {
        let refused = TerminateError::Signal {
            pid: 42,
            source: io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
        };
        assert_eq!(
            RestartSessionError::from(refused),
            RestartSessionError::StopFailed("SIGTERM to pid 42 failed: denied".into())
        );
    }

    #[test]
    fn quota_errors_convert_into_adapter_errors() {
        let failed = |reason: &str| {
            AdapterError::from(QuotaError::CommandFailed {
                command: "agy usage",
                reason: reason.into(),
            })
        };
        assert_eq!(failed("").to_string(), "agy usage failed");
        assert_eq!(failed("offline").to_string(), "agy usage failed: offline");
    }

    #[test]
    fn other_wraps_a_plain_message() {
        let err = AdapterError::other("io failure");
        assert_eq!(err.to_string(), "io failure");
        assert!(err.source().is_none());
    }

    #[test]
    fn io_errors_keep_their_cause_as_source() {
        let err = AdapterError::io(
            "cannot list /x",
            io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
        );
        assert_eq!(err.to_string(), "cannot list /x");
        assert_eq!(err.source().unwrap().to_string(), "denied");
    }

    #[test]
    fn error_chain_joins_every_source() {
        let err = AdapterError::io(
            "cannot list /x",
            io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
        );
        assert_eq!(error_chain(&err), "cannot list /x: denied");
    }

    #[test]
    fn error_chain_of_an_error_without_source_is_its_message() {
        assert_eq!(error_chain(&SendError::NotFound), "session not found");
    }
}
