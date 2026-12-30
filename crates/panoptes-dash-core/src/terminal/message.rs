//! Validating a message, and the session it is for, before anything is typed.

use crate::display_text::is_unsafe_char;
use crate::error::SendError;
use panoptes_dash_protocol::{SessionSnapshot, SessionStatus};

/// The longest message, in characters after sanitizing, that may be sent to a session.
pub const MAX_MESSAGE_CHARS: usize = 16_000;

/// A message that passed [`sanitize_message`]: no control characters other than `\n` and
/// `\t`, no invisible characters that make it look like another message, no trailing newline,
/// not blank, at most [`MAX_MESSAGE_CHARS`] characters.
///
/// Backends only accept this type, so unsanitized text (which could, for example, close a
/// bracketed paste early with `ESC [201~`) can never reach a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedMessage(String);

impl SanitizedMessage {
    /// The message text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The `!` or `/` that would make an agent run this message as a shell or slash command once
    /// it is typed. Whitespace before it does not count: agents skip it too.
    pub fn command_marker(&self) -> Option<char> {
        let first = self.0.trim_start().chars().next();
        first.filter(|ch| matches!(ch, '!' | '/'))
    }

    /// The message text, by value.
    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Display for SanitizedMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Normalizes line endings to `\n`, strips control characters other than `\n` and `\t`
/// (ESC, Ctrl+C, Ctrl+D, NUL, …) and [deceptive](crate::display_text::is_deceptive) invisible
/// ones (right-to-left overrides, zero-width spaces, …), trims trailing newlines, and rejects
/// messages that are then blank or longer than [`MAX_MESSAGE_CHARS`].
///
/// # Errors
/// [`SendError::InvalidMessage`] for a blank or over-long message.
pub fn sanitize_message(raw: &str) -> Result<SanitizedMessage, SendError> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let stripped: String = normalized
        .chars()
        .filter(|&ch| !is_unsafe_char(ch) || ch == '\n' || ch == '\t')
        .collect();
    let cleaned = stripped.trim_end_matches('\n');
    if cleaned.trim().is_empty() {
        return Err(SendError::InvalidMessage("message cannot be empty".into()));
    }
    let chars = cleaned.chars().count();
    if chars > MAX_MESSAGE_CHARS {
        return Err(SendError::InvalidMessage(format!(
            "message is too long ({chars} characters; the limit is {MAX_MESSAGE_CHARS})"
        )));
    }
    Ok(SanitizedMessage(cleaned.to_string()))
}

/// Checks whether `session` may receive a typed instruction right now.
///
/// Refuses closed sessions, and sessions blocked on an interactive dialog, because typed text
/// plus Enter could answer the dialog. A session in
/// [`WaitingForInput`](SessionStatus::WaitingForInput) blocks typing when it describes the
/// blocking prompt in `status_detail` (otherwise it may simply be waiting for its next
/// instruction).
///
/// The snapshot may be up to one poll interval old, so this is a first line of defence only:
/// providers that verify targets at send time re-check live readiness before typing.
///
/// # Errors
/// [`SendError::Closed`] or [`SendError::WaitingForInput`].
pub fn ensure_sendable(session: &SessionSnapshot) -> Result<(), SendError> {
    if !session.status.is_open() {
        return Err(SendError::Closed);
    }
    if session.status == SessionStatus::WaitingForInput
        && let Some(detail) = &session.status_detail
    {
        return Err(SendError::WaitingForInput {
            detail: detail.clone(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::session;
    use proptest::prelude::*;
    use rstest::rstest;

    fn ok(raw: &str) -> String {
        sanitize_message(raw).unwrap().into_string()
    }

    #[rstest]
    #[case::empty("")]
    #[case::whitespace_and_newlines("   \n\t\r\n  ")]
    #[case::only_control_chars("\x1b\x03\x04\x00")]
    #[case::only_invisible_chars("\u{200B}\u{FEFF} \u{202E}\u{2060}")]
    fn rejects_blank_messages(#[case] raw: &str) {
        assert_eq!(
            sanitize_message(raw),
            Err(SendError::InvalidMessage("message cannot be empty".into()))
        );
    }

    #[rstest]
    #[case::trailing_newlines("  Add tests\n\r\n", "  Add tests")]
    #[case::mixed_line_endings("Line 1\r\nLine 2\rLine 3\t✓\n", "Line 1\nLine 2\nLine 3\t✓")]
    #[case::paste_terminator("\x1b[201~\x03\x04", "[201~")]
    #[case::esc_ctrl_c_ctrl_d_nul("hello\x1b[201~world\x03\x04\x00!", "hello[201~world!")]
    #[case::c1_controls("a\u{85}b\u{9b}c", "abc")]
    #[case::bidi_controls("a\u{202E}b\u{2066}c\u{2069}\u{200E}\u{061C}d", "abcd")]
    #[case::zero_width("\u{FEFF}a\u{200B}b\u{2060}c", "abc")]
    #[case::joiners_are_kept("👩\u{200D}💻 می\u{200C}خواهم", "👩\u{200D}💻 می\u{200C}خواهم")]
    fn cleans_messages(#[case] raw: &str, #[case] expected: &str) {
        assert_eq!(ok(raw), expected);
    }

    #[rstest]
    #[case::shell("!rm -rf build", Some('!'))]
    #[case::slash("/clear", Some('/'))]
    #[case::after_whitespace(" \t\n\u{a0}\u{3000}!ls", Some('!'))]
    #[case::after_removed_characters("\x1b\u{200B} \u{FEFF}/model opus", Some('/'))]
    #[case::text("Run ls!", None)]
    #[case::on_a_later_line("Try this:\n!ls\n/clear", None)]
    #[case::envelope("[Panoptes Peer from ag/s1] !ls", None)]
    fn finds_what_would_make_an_agent_run_the_message(
        #[case] raw: &str,
        #[case] expected: Option<char>,
    ) {
        assert_eq!(sanitize_message(raw).unwrap().command_marker(), expected);
    }

    #[test]
    fn accepts_a_message_of_exactly_the_maximum_length() {
        let raw = "é".repeat(MAX_MESSAGE_CHARS);
        assert_eq!(ok(&raw).chars().count(), MAX_MESSAGE_CHARS);
    }

    #[test]
    fn rejects_a_message_over_the_maximum_length() {
        let raw = "x".repeat(MAX_MESSAGE_CHARS + 1);
        let err = sanitize_message(&raw).unwrap_err();
        assert!(matches!(err, SendError::InvalidMessage(_)));
        assert!(err.to_string().contains("too long"), "{err}");
    }

    #[test]
    fn counts_length_after_stripping() {
        let raw = format!("{}\x1b\x1b\n\n", "x".repeat(MAX_MESSAGE_CHARS));
        assert_eq!(ok(&raw).len(), MAX_MESSAGE_CHARS);
    }

    #[rstest]
    #[case::idle("demo-agent", SessionStatus::Idle, None)]
    #[case::working("demo-agent", SessionStatus::Working, None)]
    #[case::waiting_without_prompt_detail("custom-agent", SessionStatus::WaitingForInput, None)]
    fn allows_sessions_ready_for_input(
        #[case] agent: &str,
        #[case] status: SessionStatus,
        #[case] detail: Option<&str>,
    ) {
        assert_eq!(
            ensure_sendable(&session(agent, status, detail, Some(1))),
            Ok(())
        );
    }

    #[test]
    fn refuses_closed_sessions() {
        let closed = session("demo-agent", SessionStatus::Close, None, None);
        assert_eq!(ensure_sendable(&closed), Err(SendError::Closed));
    }

    #[rstest]
    #[case::with_permission_detail("demo-agent", Some("permission prompt"), "permission prompt")]
    #[case::with_confirmation_detail(
        "demo-agent",
        Some("interactive confirmation"),
        "interactive confirmation"
    )]
    #[case::custom_agent_describing_a_prompt("custom-agent", Some("approval"), "approval")]
    fn refuses_sessions_blocked_on_a_dialog(
        #[case] agent: &str,
        #[case] detail: Option<&str>,
        #[case] expected: &str,
    ) {
        let waiting = session(agent, SessionStatus::WaitingForInput, detail, Some(1));
        assert_eq!(
            ensure_sendable(&waiting),
            Err(SendError::WaitingForInput {
                detail: expected.into()
            })
        );
    }

    /// Strings rich in the characters `sanitize_message` treats specially.
    fn messy_text() -> impl Strategy<Value = String> {
        let interesting = prop_oneof![
            Just('\n'),
            Just('\r'),
            Just('\t'),
            Just('\x1b'),
            Just('\x03'),
            Just('\x00'),
            Just('\u{9b}'),
            Just('\u{202E}'),
            Just('\u{200B}'),
            Just(' '),
        ];
        prop::collection::vec(prop_oneof![any::<char>(), interesting], 0..64)
            .prop_map(|chars| chars.into_iter().collect())
    }

    proptest! {
        #[test]
        fn output_has_no_unsafe_chars_but_newline_and_tab(raw in messy_text()) {
            if let Ok(msg) = sanitize_message(&raw) {
                prop_assert!(
                    msg.as_str().chars().all(|c| !is_unsafe_char(c) || c == '\n' || c == '\t')
                );
            }
        }

        #[test]
        fn output_never_ends_with_a_newline(raw in messy_text()) {
            if let Ok(msg) = sanitize_message(&raw) {
                prop_assert!(!msg.as_str().ends_with('\n'));
            }
        }

        #[test]
        fn sanitizing_is_idempotent(raw in messy_text()) {
            if let Ok(msg) = sanitize_message(&raw) {
                prop_assert_eq!(sanitize_message(msg.as_str()), Ok(msg.clone()));
            }
        }

        #[test]
        fn output_is_never_blank(raw in messy_text()) {
            if let Ok(msg) = sanitize_message(&raw) {
                prop_assert!(!msg.as_str().trim().is_empty());
            }
        }
    }
}
