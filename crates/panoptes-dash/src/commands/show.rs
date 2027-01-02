//! `panoptes show`: print a session's conversation transcript.

use crate::bootstrap::Runtime;
use crate::cli::ShowArgs;
use crate::commands::{poll_sessions, print_warnings, resolve_session, write_json, write_stdout};
use crate::tui;
use anyhow::Result;
use panoptes_dash_protocol::{
    ConversationMessage, MessageRole, SessionConversation, SessionSnapshot,
};
use std::io::{self, Write};

/// Width of the `=====` rule under the header.
const RULE_WIDTH: usize = 96;

/// Polls once, resolves the session argument and prints its transcript as text or, with
/// `--json`, as `SessionConversation`.
///
/// # Errors
/// The session argument is unknown or ambiguous, the transcript cannot be read, or writing to
/// stdout failed.
pub async fn run(mut runtime: Runtime, args: &ShowArgs) -> Result<()> {
    print_warnings(&runtime.warnings);
    let state = poll_sessions(&mut runtime.engine).await;
    let session = resolve_session(&state.sessions, &args.session_id)?;
    let conversation = runtime
        .engine
        .conversation_service()
        .get_conversation(&session.agent_id, &session.session_id)
        .await?;

    if args.json {
        write_stdout(|w| write_json(w, &conversation))
    } else {
        write_stdout(|w| write_conversation(w, session, &conversation))
    }
}

/// Renders the session header followed by every message.
///
/// # Errors
/// Write failure.
pub fn write_conversation<W: Write>(
    w: &mut W,
    session: &SessionSnapshot,
    conversation: &SessionConversation,
) -> io::Result<()> {
    write_header(w, session)?;
    if conversation.messages.is_empty() {
        return writeln!(w, "No conversation messages recorded yet.");
    }
    for message in &conversation.messages {
        write_message(w, &session.agent_display_name, message)?;
    }
    writeln!(w)
}

fn write_header<W: Write>(w: &mut W, session: &SessionSnapshot) -> io::Result<()> {
    writeln!(
        w,
        "{} | {} | status: {}",
        session.agent_display_name,
        session.session_id,
        session.status_label()
    )?;
    writeln!(w, "Title: {}", session.title)?;
    if let Some(question) = &session.pending_question {
        writeln!(w, "Question: {question}")?;
    }
    if let Some(cwd) = &session.cwd {
        writeln!(w, "Dir:   {}", tui::shorten_home_path(cwd))?;
    }
    if let Some(usage) = &session.usage {
        writeln!(w, "Usage: {}", tui::format_usage_plain(Some(usage)))?;
    }
    writeln!(w, "{}", "=".repeat(RULE_WIDTH))
}

/// Turns are set off by a blank line and a `[speaker]` header; tool and system events are
/// one-line `  * [label] text` entries.
fn write_message<W: Write>(
    w: &mut W,
    agent_name: &str,
    message: &ConversationMessage,
) -> io::Result<()> {
    let label = message.label.as_deref();
    let content = &message.content;
    match message.role {
        MessageRole::User => writeln!(w, "\n[You]\n{content}"),
        MessageRole::Assistant => writeln!(w, "\n[{agent_name}]\n{content}"),
        MessageRole::Peer => writeln!(w, "\n[⇄ Peer {}]\n{content}", label.unwrap_or("peer")),
        MessageRole::Tool => writeln!(w, "  * [{}] {content}", label.unwrap_or("Tool")),
        MessageRole::System => writeln!(w, "  * [{}] {content}", label.unwrap_or("System")),
        _ => writeln!(w, "  * [{}] {content}", label.unwrap_or("Message")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::write_clean;
    use crate::test_support::session;
    use panoptes_dash_protocol::SessionUsage;
    use rstest::rstest;

    fn message(role: MessageRole, content: &str, label: Option<&str>) -> ConversationMessage {
        ConversationMessage {
            role,
            content: content.into(),
            timestamp_ms: None,
            label: label.map(str::to_string),
        }
    }

    fn conversation(messages: Vec<ConversationMessage>) -> SessionConversation {
        SessionConversation {
            agent_id: "agent-alpha".into(),
            session_id: "s1".into(),
            messages,
        }
    }

    fn render(session: &SessionSnapshot, conversation: &SessionConversation) -> String {
        let mut buf = Vec::new();
        write_conversation(&mut buf, session, conversation).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn render_message(message: ConversationMessage) -> String {
        let mut buf = Vec::new();
        write_message(&mut buf, "Agent Alpha", &message).unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn empty_conversation_prints_header_and_placeholder() {
        let s = session("s1")
            .usage(SessionUsage {
                context_tokens: Some(10_000),
                context_limit_tokens: Some(200_000),
                total_tokens: 50_000,
                cost_usd: Some(1.25),
                ..Default::default()
            })
            .build();
        insta::assert_snapshot!(render(&s, &conversation(vec![])));
    }

    #[test]
    fn header_omits_missing_dir_and_usage() {
        let s = session("s1").cwd(None).build();
        let out = render(&s, &conversation(vec![]));
        assert!(!out.contains("Dir:"), "{out}");
        assert!(!out.contains("Usage:"), "{out}");
    }

    #[test]
    fn full_conversation_layout() {
        let messages = vec![
            message(MessageRole::User, "Prompt", None),
            message(MessageRole::Assistant, "Reply", None),
            message(MessageRole::Tool, "ls", Some("Bash")),
            message(MessageRole::Peer, "Hi", Some("from p1")),
            message(MessageRole::System, "Done", None),
        ];
        insta::assert_snapshot!(render(&session("s1").build(), &conversation(messages)));
    }

    #[rstest]
    #[case::user(MessageRole::User, None, "\n[You]\nbody\n")]
    #[case::assistant_uses_agent_name(MessageRole::Assistant, None, "\n[Agent Alpha]\nbody\n")]
    #[case::tool_default_label(MessageRole::Tool, None, "  * [Tool] body\n")]
    #[case::tool_label(MessageRole::Tool, Some("Bash"), "  * [Bash] body\n")]
    #[case::peer_default_label(MessageRole::Peer, None, "\n[⇄ Peer peer]\nbody\n")]
    #[case::peer_label(MessageRole::Peer, Some("from p1"), "\n[⇄ Peer from p1]\nbody\n")]
    #[case::system_default_label(MessageRole::System, None, "  * [System] body\n")]
    #[case::system_label(MessageRole::System, Some("error"), "  * [error] body\n")]
    fn message_rendering(
        #[case] role: MessageRole,
        #[case] label: Option<&str>,
        #[case] expected: &str,
    ) {
        assert_eq!(render_message(message(role, "body", label)), expected);
    }

    #[test]
    fn control_characters_never_reach_the_output() {
        let s = session("s1").title("Fix\x1b]0;OWNED\x07 the bug").build();
        let messages = vec![
            message(MessageRole::User, "\x1b[1mrun\x1b[0m it\n\ttwice", None),
            message(
                MessageRole::Tool,
                "ok\x1b]52;c;ZXZpbA==\x07",
                Some("Ba\u{9b}2Jsh"),
            ),
        ];
        let mut buf = Vec::new();
        write_clean(&mut buf, |w| {
            write_conversation(w, &s, &conversation(messages))
        })
        .unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(
            !out.chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t'),
            "{out:?}"
        );
        assert!(out.contains("Title: Fix the bug\n"), "{out}");
        assert!(
            out.ends_with("[You]\nrun it\n\ttwice\n  * [Bash] ok\n\n"),
            "{out}"
        );
    }

    #[test]
    fn header_uses_waiting_on_command_status_label() {
        use panoptes_dash_protocol::{SessionStatus, WaitingKind};

        let s = session("s1")
            .status(SessionStatus::Working)
            .waiting_kind(WaitingKind::Command)
            .build();
        let out = render(&s, &conversation(vec![]));
        assert!(out.contains("status: waiting on command\n"), "{out}");
    }
}
