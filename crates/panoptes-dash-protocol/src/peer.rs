//! Canonical cross-session peer messaging format for the `panoptes` protocol.
//!
//! Every inter-session message exchanged through `panoptes` (whether between Claude Code,
//! Antigravity, or a third-party plugin) uses this single wire and prompt format:
//!
//! - On the JSON-RPC wire: [`SendMessageParams::from`](crate::SendMessageParams::from) carries
//!   the optional sender [`SessionEndpoint`].
//! - In the delivered prompt text: [`format_peer_message`] wraps the body in a canonical
//!   `[Panoptes Peer from <agent_id>/<session_id>]` header that every provider recognizes with
//!   [`parse_peer_message`].
//! - In shell transcripts: [`parse_panoptes_send_command`] extracts outbound
//!   `panoptes send [--from <sender>] <target> <message>` invocations so providers can
//!   reconstruct peer history without relying on agent-specific messaging tools.

use crate::SessionEndpoint;

/// Opening prefix of every delivered panoptes peer message envelope.
pub const PEER_MESSAGE_HEADER_PREFIX: &str = "[Panoptes Peer from ";

/// Maximum characters kept in a peer link summary.
pub const MAX_PEER_SUMMARY_CHARS: usize = 100;

/// Characters of a session ID kept in short peer conversation labels (`from <id>` / `to <id>`).
pub const SHORT_ENDPOINT_CHARS: usize = 8;

/// A parsed `[Panoptes Peer from <agent_id>/<session_id>]` envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerMessageEnvelope {
    /// Sender endpoint parsed from the header.
    pub from: SessionEndpoint,
    /// Trimmed non-empty message body following the header.
    pub body: String,
}

/// A parsed `panoptes send` shell command invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanoptesSendCall {
    /// Explicit sender session ID/prefix from `--from` or `PANOPTES_SESSION_ID`, if present.
    pub from: Option<String>,
    /// Target session ID or unique prefix.
    pub target: String,
    /// Message text (positional arguments joined by single spaces).
    pub message: String,
}

/// Wraps `body` in the canonical `[Panoptes Peer from <agent_id>/<session_id>]` envelope.
///
/// Single-line bodies are separated from `]` by a single space; multiline bodies begin on the
/// next line. If `body` already starts with a valid envelope from the exact same `from`
/// endpoint, it is returned trimmed without double-wrapping.
///
/// ```
/// use panoptes_dash_protocol::SessionEndpoint;
/// use panoptes_dash_protocol::peer::format_peer_message;
///
/// let from = SessionEndpoint {
///     agent_id: "claude-code".into(),
///     session_id: "sess-1234".into(),
/// };
/// assert_eq!(
///     format_peer_message(&from, "Run tests"),
///     "[Panoptes Peer from claude-code/sess-1234] Run tests"
/// );
/// assert_eq!(
///     format_peer_message(&from, "Line 1\nLine 2"),
///     "[Panoptes Peer from claude-code/sess-1234]\nLine 1\nLine 2"
/// );
/// ```
pub fn format_peer_message(from: &SessionEndpoint, body: &str) -> String {
    let trimmed = body.trim();
    if let Some(existing) = parse_peer_message(trimmed)
        && existing.from == *from
    {
        return trimmed.to_string();
    }
    let sep = if trimmed.contains('\n') { '\n' } else { ' ' };
    format!(
        "{PEER_MESSAGE_HEADER_PREFIX}{}/{}]{sep}{trimmed}",
        from.agent_id, from.session_id
    )
}

/// Parses a `[Panoptes Peer from <agent_id>/<session_id>] <body>` envelope.
///
/// Returns `None` when the header is missing or malformed, either endpoint field is empty or
/// contains whitespace/control characters, or the body after `]` is blank.
///
/// ```
/// use panoptes_dash_protocol::peer::parse_peer_message;
///
/// let env = parse_peer_message("[Panoptes Peer from antigravity/abc-123] Check CI").unwrap();
/// assert_eq!(env.from.agent_id, "antigravity");
/// assert_eq!(env.from.session_id, "abc-123");
/// assert_eq!(env.body, "Check CI");
/// assert!(parse_peer_message("plain user prompt").is_none());
/// ```
pub fn parse_peer_message(raw: &str) -> Option<PeerMessageEnvelope> {
    let trimmed = raw.trim_start();
    let after_prefix = trimmed.strip_prefix(PEER_MESSAGE_HEADER_PREFIX)?;
    let close = after_prefix.find(']')?;
    let endpoint_raw = &after_prefix[..close];
    let (agent_id, session_id) = endpoint_raw.split_once('/')?;
    if !is_valid_endpoint_part(agent_id) || !is_valid_endpoint_part(session_id) {
        return None;
    }
    let body = after_prefix[close + 1..].trim();
    if body.is_empty() {
        return None;
    }
    Some(PeerMessageEnvelope {
        from: SessionEndpoint {
            agent_id: agent_id.to_string(),
            session_id: session_id.to_string(),
        },
        body: body.to_string(),
    })
}

fn is_valid_endpoint_part(part: &str) -> bool {
    !part.is_empty() && !part.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// First non-blank line of `body`, whitespace-collapsed and truncated to
/// [`MAX_PEER_SUMMARY_CHARS`] characters (with `…` if truncated).
///
/// ```
/// use panoptes_dash_protocol::peer::peer_message_summary;
///
/// assert_eq!(
///     peer_message_summary("\n  first   line \nsecond"),
///     Some("first line".to_string())
/// );
/// assert_eq!(peer_message_summary("   \n  "), None);
/// ```
pub fn peer_message_summary(body: &str) -> Option<String> {
    let first = body
        .lines()
        .map(collapse_whitespace)
        .find(|line| !line.is_empty())?;
    Some(truncate_chars(&first, MAX_PEER_SUMMARY_CHARS))
}

/// Short label for a session endpoint ID (the first [`SHORT_ENDPOINT_CHARS`] characters).
///
/// ```
/// use panoptes_dash_protocol::peer::short_endpoint_label;
///
/// assert_eq!(short_endpoint_label("12345678-abcd-ef00"), "12345678");
/// assert_eq!(short_endpoint_label("s1"), "s1");
/// ```
pub fn short_endpoint_label(session_id: &str) -> String {
    session_id.chars().take(SHORT_ENDPOINT_CHARS).collect()
}

/// Parses the first `panoptes send` invocation in a shell command line.
///
/// Handles chained commands (`&&`, `||`, `;`, newlines), single/double quotes and backslash
/// escapes, leading `KEY=VALUE` assignments (capturing `PANOPTES_SESSION_ID`), global options,
/// `--from <id>` / `--from=<id>`, `--allow-command` and `--json`.
///
/// ```
/// use panoptes_dash_protocol::peer::parse_panoptes_send_command;
///
/// let call = parse_panoptes_send_command(
///     r#"cd /repo && panoptes send --from abc12345 def67890 "Run unit tests""#,
/// )
/// .unwrap();
/// assert_eq!(call.from.as_deref(), Some("abc12345"));
/// assert_eq!(call.target, "def67890");
/// assert_eq!(call.message, "Run unit tests");
/// ```
pub fn parse_panoptes_send_command(command: &str) -> Option<PanoptesSendCall> {
    for segment in split_shell_segments(command) {
        if let Some(call) = parse_send_segment(&segment) {
            return Some(call);
        }
    }
    None
}

fn parse_send_segment(segment: &str) -> Option<PanoptesSendCall> {
    let tokens = tokenize_shell(segment);
    let mut idx = 0;
    let mut env_from: Option<String> = None;

    while idx < tokens.len() {
        let tok = &tokens[idx];
        if let Some((key, val)) = tok.split_once('=')
            && !key.is_empty()
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            if key == "PANOPTES_SESSION_ID" && !val.trim().is_empty() {
                env_from = Some(val.trim().to_string());
            }
            idx += 1;
            continue;
        }
        break;
    }

    let program = tokens.get(idx)?;
    if !is_panoptes_program(program) {
        return None;
    }
    idx += 1;

    // Skip global options that appear before the `send` subcommand.
    while idx < tokens.len() {
        let tok = tokens[idx].as_str();
        if tok == "send" {
            idx += 1;
            break;
        }
        if let Some(consumed) = skip_global_option(&tokens, idx) {
            idx += consumed;
            continue;
        }
        return None;
    }

    // Parse options and positionals after `send`.
    let mut from_flag: Option<String> = None;
    let mut positionals: Vec<&str> = Vec::new();
    let mut after_double_dash = false;
    while idx < tokens.len() {
        let tok = tokens[idx].as_str();
        if after_double_dash {
            positionals.push(tok);
            idx += 1;
            continue;
        }
        if tok == "--" {
            after_double_dash = true;
            idx += 1;
            continue;
        }
        if matches!(tok, "--json" | "--allow-command") {
            idx += 1;
            continue;
        }
        if tok == "--from" {
            let val = tokens.get(idx + 1)?.trim();
            if !val.is_empty() {
                from_flag = Some(val.to_string());
            }
            idx += 2;
            continue;
        }
        if let Some(val) = tok.strip_prefix("--from=") {
            let val = val.trim();
            if !val.is_empty() {
                from_flag = Some(val.to_string());
            }
            idx += 1;
            continue;
        }
        if let Some(consumed) = skip_global_option(&tokens, idx) {
            idx += consumed;
            continue;
        }
        positionals.push(tok);
        idx += 1;
    }

    if positionals.len() < 2 {
        return None;
    }
    let target = positionals[0].trim();
    let message = positionals[1..].join(" ");
    let message = message.trim();
    if target.is_empty() || message.is_empty() {
        return None;
    }

    Some(PanoptesSendCall {
        from: from_flag.or(env_from),
        target: target.to_string(),
        message: message.to_string(),
    })
}

fn is_panoptes_program(raw: &str) -> bool {
    if matches!(raw, "$BIN" | "${BIN}") {
        return true;
    }
    let base = raw.rsplit('/').next().unwrap_or(raw);
    base == "panoptes"
}

fn skip_global_option(tokens: &[String], idx: usize) -> Option<usize> {
    let tok = tokens[idx].as_str();
    const VALUE_FLAGS: &[&str] = &[
        "--interval-ms",
        "--recent-hours",
        "--plugin",
        "--provider-dir",
        "--log-file",
    ];
    for flag in VALUE_FLAGS {
        if tok == *flag {
            return Some(if idx + 1 < tokens.len() { 2 } else { 1 });
        }
        if let Some(rest) = tok.strip_prefix(flag)
            && rest.starts_with('=')
        {
            return Some(1);
        }
    }
    None
}

/// Splits a shell command line into segments on unquoted `&&`, `||`, `;`, or `\n`.
fn split_shell_segments(input: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    while let Some(ch) = chars.next() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if !in_single && ch == '\\' {
            current.push(ch);
            escaped = true;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            current.push(ch);
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            current.push(ch);
            continue;
        }
        if !in_single && !in_double {
            if matches!(ch, ';' | '\n') {
                if !current.trim().is_empty() {
                    segments.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
                continue;
            }
            if matches!(ch, '&' | '|') && chars.peek() == Some(&ch) {
                chars.next();
                if !current.trim().is_empty() {
                    segments.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
                continue;
            }
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }
    segments
}

/// Tokenizes one shell command segment, handling single quotes, double quotes, and escapes.
fn tokenize_shell(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = segment.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '\\' {
                if let Some(&next) = chars.peek()
                    && matches!(next, '"' | '\\' | '$' | '`' | '\n')
                {
                    chars.next();
                    if next != '\n' {
                        current.push(next);
                    }
                } else {
                    current.push(ch);
                }
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                in_token = true;
            }
            '"' => {
                in_double = true;
                in_token = true;
            }
            '\\' => {
                if let Some(next) = chars.next()
                    && next != '\n'
                {
                    current.push(next);
                    in_token = true;
                }
            }
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            other => {
                current.push(other);
                in_token = true;
            }
        }
    }
    if in_token {
        tokens.push(current);
    }
    tokens
}

fn collapse_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        None => text.to_string(),
        Some((cut, _)) if max_chars > 1 => {
            let prefix: String = text[..cut].chars().take(max_chars - 1).collect();
            format!("{prefix}…")
        }
        Some((cut, _)) => text[..cut].to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rstest::rstest;

    fn ep(agent_id: &str, session_id: &str) -> SessionEndpoint {
        SessionEndpoint {
            agent_id: agent_id.into(),
            session_id: session_id.into(),
        }
    }

    #[test]
    fn formats_single_and_multiline_messages() {
        let from = ep("claude-code", "sess-1234");
        assert_eq!(
            format_peer_message(&from, "  Check CI  "),
            "[Panoptes Peer from claude-code/sess-1234] Check CI"
        );
        assert_eq!(
            format_peer_message(&from, "Line 1\nLine 2"),
            "[Panoptes Peer from claude-code/sess-1234]\nLine 1\nLine 2"
        );
    }

    #[test]
    fn does_not_double_wrap_same_sender_envelope() {
        let from = ep("claude-code", "sess-1234");
        let wrapped = format_peer_message(&from, "Hello");
        assert_eq!(format_peer_message(&from, &wrapped), wrapped);
    }

    #[test]
    fn wraps_envelope_from_different_sender_when_relayed() {
        let a = ep("claude-code", "sess-a");
        let b = ep("antigravity", "sess-b");
        let inner = format_peer_message(&a, "Hello");
        let relayed = format_peer_message(&b, &inner);
        let parsed = parse_peer_message(&relayed).unwrap();
        assert_eq!(parsed.from, b);
        assert_eq!(parsed.body, inner);
    }

    #[rstest]
    #[case::single_line(
        "[Panoptes Peer from claude-code/abc-123] Run tests",
        Some(("claude-code", "abc-123", "Run tests"))
    )]
    #[case::multiline(
        "  [Panoptes Peer from antigravity/def-456]\nFirst line\nSecond line\n",
        Some(("antigravity", "def-456", "First line\nSecond line"))
    )]
    #[case::slash_in_session_id(
        "[Panoptes Peer from custom/team/s1] Ping",
        Some(("custom", "team/s1", "Ping"))
    )]
    #[case::blank_body("[Panoptes Peer from claude-code/abc]   \n  ", None)]
    #[case::missing_slash("[Panoptes Peer from claude-code] Hi", None)]
    #[case::empty_agent("[Panoptes Peer from /abc] Hi", None)]
    #[case::empty_session("[Panoptes Peer from claude-code/] Hi", None)]
    #[case::space_in_agent("[Panoptes Peer from claude code/abc] Hi", None)]
    #[case::unterminated("[Panoptes Peer from claude-code/abc Hi", None)]
    #[case::plain_text("Just a normal prompt", None)]
    #[case::legacy_claude_xml(
        "<cross-session-message from=\"uds:/tmp/cc-socks/1.sock\">hi</cross-session-message>",
        None
    )]
    fn parses_peer_envelopes(#[case] raw: &str, #[case] expected: Option<(&str, &str, &str)>) {
        let got = parse_peer_message(raw);
        match expected {
            Some((agent, session, body)) => {
                let env = got.expect("expected valid envelope");
                assert_eq!(env.from, ep(agent, session));
                assert_eq!(env.body, body);
            }
            None => assert_eq!(got, None),
        }
    }

    #[test]
    fn summarizes_first_non_blank_line_and_truncates() {
        assert_eq!(
            peer_message_summary("\n  \n  first   line\nsecond").as_deref(),
            Some("first line")
        );
        assert_eq!(peer_message_summary("   \n\t "), None);
        let long = "a".repeat(MAX_PEER_SUMMARY_CHARS + 20);
        let summary = peer_message_summary(&long).unwrap();
        assert_eq!(summary.chars().count(), MAX_PEER_SUMMARY_CHARS);
        assert!(summary.ends_with('…'));
    }

    #[rstest]
    #[case::basic(
        r#"panoptes send --from sender-1 target-2 "Run tests""#,
        Some((Some("sender-1"), "target-2", "Run tests"))
    )]
    #[case::from_equals_and_json(
        r#"panoptes send --from=sender-1 --json target-2 Hello world"#,
        Some((Some("sender-1"), "target-2", "Hello world"))
    )]
    #[case::allow_command(
        r#"panoptes send --allow-command target-2 /compact"#,
        Some((None, "target-2", "/compact"))
    )]
    #[case::env_var_sender(
        r#"PANOPTES_SESSION_ID=env-sender panoptes send target-2 'Check schema'"#,
        Some((Some("env-sender"), "target-2", "Check schema"))
    )]
    #[case::from_flag_overrides_env_var(
        r#"PANOPTES_SESSION_ID=env-sender panoptes send --from flag-sender target-2 hi"#,
        Some((Some("flag-sender"), "target-2", "hi"))
    )]
    #[case::chained_with_absolute_path_and_global_flags(
        r#"cd /repo && /usr/local/bin/panoptes --provider-dir claude-code=/tmp/c --recent-hours=12 send target-2 "Done; check PR""#,
        Some((None, "target-2", "Done; check PR"))
    )]
    #[case::bin_variable_invocation(
        r#""$BIN" send --from s1 s2 "Sync API""#,
        Some((Some("s1"), "s2", "Sync API"))
    )]
    #[case::escaped_quotes(
        r#"panoptes send s2 "Say \"hi\"""#,
        Some((None, "s2", r#"Say "hi""#))
    )]
    #[case::missing_message(r#"panoptes send s2"#, None)]
    #[case::other_subcommand(r#"panoptes list --json"#, None)]
    #[case::non_panoptes_command(r#"echo panoptes send s1 hi"#, None)]
    #[case::blank_message(r#"panoptes send s1 "   ""#, None)]
    fn parses_panoptes_send_commands(
        #[case] cmd: &str,
        #[case] expected: Option<(Option<&str>, &str, &str)>,
    ) {
        let got = parse_panoptes_send_command(cmd);
        match expected {
            Some((from, target, message)) => {
                let call = got.expect("expected parsed send call");
                assert_eq!(call.from.as_deref(), from);
                assert_eq!(call.target, target);
                assert_eq!(call.message, message);
            }
            None => assert_eq!(got, None),
        }
    }

    #[test]
    fn short_endpoint_label_caps_at_eight_chars() {
        assert_eq!(short_endpoint_label("abcdef0123456789"), "abcdef01");
        assert_eq!(short_endpoint_label("abc"), "abc");
    }

    proptest! {
        #[test]
        fn parse_peer_message_never_panics(raw in ".*") {
            let _ = parse_peer_message(&raw);
            let _ = parse_peer_message(&format!("{PEER_MESSAGE_HEADER_PREFIX}{raw}"));
        }

        #[test]
        fn parse_panoptes_send_command_never_panics(raw in ".*") {
            let _ = parse_panoptes_send_command(&raw);
            let _ = parse_panoptes_send_command(&format!("panoptes send {raw}"));
        }
    }
}
