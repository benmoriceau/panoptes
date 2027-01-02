//! Canonical pending-question extraction and normalization shared by every coding-agent
//! provider and plugin.
//!
//! Coding agents ask the user questions in two ways:
//! - through an explicit question tool (such as `ask_question` or `AskUserQuestion`), which
//!   blocks the turn until the tool returns;
//! - in plain text at the end of an assistant reply, without calling a blocking tool or
//!   requiring a tool output (so the agent's own state machine considers the turn finished
//!   and transitions to `idle`).
//!
//! Every provider (built-in or 3rd-party stdio plugin) can use [`extract_pending_question`]
//! on the latest assistant reply to populate [`SessionSnapshot::pending_question`] and report
//! [`SessionStatus::WaitingForInput`], so unanswered questions surface consistently on the
//! dashboard instead of sitting silently as `idle`.

use crate::{SessionSnapshot, SessionStatus};

/// Maximum number of characters kept in [`SessionSnapshot::pending_question`].
pub const MAX_QUESTION_CHARS: usize = 240;

/// Short label displayed when a session has a pending question without a separate
/// `status_detail`.
pub const QUESTION_DETAIL_LABEL: &str = "answer question";

/// Normalizes an explicit question string (for example from a question tool's arguments or a
/// plugin payload): collapses whitespace, strips control characters, and caps length at
/// [`MAX_QUESTION_CHARS`]. Returns `None` if nothing remains.
///
/// ```
/// use panoptes_dash_protocol::question::normalize_question_text;
///
/// assert_eq!(
///     normalize_question_text("  Which   database\nshould I use?  "),
///     Some("Which database should I use?".to_string())
/// );
/// assert_eq!(normalize_question_text("   \n\t  "), None);
/// ```
pub fn normalize_question_text(raw: &str) -> Option<String> {
    let cleaned = collapse_whitespace(raw);
    if cleaned.is_empty() {
        return None;
    }
    Some(truncate_chars(&cleaned, MAX_QUESTION_CHARS))
}

/// Normalizes [`SessionSnapshot::pending_question`] and reconciles it with
/// [`SessionSnapshot::status`]:
/// - cleans and truncates `pending_question` (dropping blank values);
/// - clears `pending_question` on closed sessions;
/// - promotes an `idle` session with a non-empty `pending_question` to
///   [`SessionStatus::WaitingForInput`].
///
/// ```
/// use panoptes_dash_protocol::question::normalize_snapshot_question;
/// use panoptes_dash_protocol::{SessionSnapshot, SessionStatus};
///
/// let mut session = SessionSnapshot {
///     session_id: "s-1".into(),
///     agent_id: "my-agent".into(),
///     agent_display_name: "My Agent".into(),
///     title: "Refactor auth".into(),
///     status: SessionStatus::Idle,
///     status_detail: None,
///     waiting_kind: None,
///     pending_question: Some("  Which OAuth provider should I wire up? ".into()),
///     cwd: None,
///     pid: None,
///     started_at_ms: None,
///     updated_at_ms: 1,
///     peer_name: None,
///     group_id: None,
///     usage: None,
///     metadata: Default::default(),
/// };
/// normalize_snapshot_question(&mut session);
/// assert_eq!(session.status, SessionStatus::WaitingForInput);
/// assert_eq!(
///     session.pending_question.as_deref(),
///     Some("Which OAuth provider should I wire up?")
/// );
/// ```
pub fn normalize_snapshot_question(session: &mut SessionSnapshot) {
    if session.status == SessionStatus::Close {
        session.pending_question = None;
        return;
    }
    session.pending_question = session
        .pending_question
        .as_deref()
        .and_then(normalize_question_text);
    if session.status == SessionStatus::Idle && session.pending_question.is_some() {
        session.status = SessionStatus::WaitingForInput;
    }
}

/// Inspects the latest assistant reply text and extracts a pending question when the reply
/// ends by asking the user something (without requiring a tool output).
///
/// Returns `None` when:
/// - the text is empty or contains only code blocks;
/// - a question appeared earlier in the message and was followed by a declarative resolution
///   paragraph;
/// - the only `?` characters are inside fenced code blocks, inline code spans, or URLs;
/// - the trailing question is a generic polite sign-off (e.g. `"Anything else I can help
///   with?"`).
///
/// ```
/// use panoptes_dash_protocol::question::extract_pending_question;
///
/// assert_eq!(
///     extract_pending_question("I found two options.\n\nWhich database should I use?"),
///     Some("Which database should I use?".to_string())
/// );
/// assert_eq!(
///     extract_pending_question("Why did it fail?\n\nI traced the bug and fixed all tests."),
///     None
/// );
/// assert_eq!(
///     extract_pending_question("Done! Let me know if you need anything else."),
///     None
/// );
/// ```
pub fn extract_pending_question(assistant_text: &str) -> Option<String> {
    let without_fences = strip_fenced_code_blocks(assistant_text);
    let last_paragraph = last_non_empty_paragraph(&without_fences)?;

    // Check the last non-empty line first (handles single-paragraph replies and bullet lists of
    // questions), then fall back to the whole trailing paragraph if it wraps across lines.
    let candidate_lines: Vec<&str> = last_paragraph
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if candidate_lines.is_empty() {
        return None;
    }

    let last_line = *candidate_lines.last()?;
    let question = extract_trailing_question_from_text(last_line).or_else(|| {
        if candidate_lines.len() > 1 {
            let joined = candidate_lines.join(" ");
            extract_trailing_question_from_text(&joined)
        } else {
            None
        }
    })?;

    if is_generic_signoff(&question) {
        return None;
    }
    normalize_question_text(&question)
}

/// Removes triple-backtick and triple-tilde fenced code blocks so code syntax (`?`, ternaries,
/// URLs in snippets) never triggers question detection.
fn strip_fenced_code_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fence: Option<char> = None;

    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker)
                && trimmed.chars().take_while(|&c| c == marker).count() >= 3
            {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            fence = Some('`');
            continue;
        }
        if trimmed.starts_with("~~~") {
            fence = Some('~');
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Returns the last paragraph separated by one or more blank lines.
fn last_non_empty_paragraph(text: &str) -> Option<String> {
    let mut current: Vec<&str> = Vec::new();
    let mut last: Option<String> = None;

    for line in text.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                last = Some(current.join("\n"));
                current.clear();
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        last = Some(current.join("\n"));
    }
    last
}

/// Extracts the final question sentence from `text` if `text` ends with a natural-language
/// question mark (`?` or `？`).
fn extract_trailing_question_from_text(text: &str) -> Option<String> {
    let trimmed = strip_list_prefix(text.trim());
    if trimmed.is_empty() {
        return None;
    }

    // Strip a trailing parenthetical hint like "(default: yes)" if a question mark precedes it.
    let without_note = strip_trailing_parenthetical(trimmed);
    let core = trim_trailing_closers(without_note);

    let q_char = core.chars().last()?;
    if q_char != '?' && q_char != '？' {
        return None;
    }

    // Reject `?` that is inside an inline code span or a URL query string.
    let q_byte = core.len() - q_char.len_utf8();
    if is_inside_inline_code(core, q_byte) || is_inside_url(core, q_byte) {
        return None;
    }

    let sentence = trailing_sentence(core);
    let cleaned = strip_markdown_wrappers(sentence.trim());
    let before_q = cleaned.trim_end_matches(['?', '？']).trim();
    if !before_q.chars().any(char::is_alphabetic) {
        return None;
    }
    Some(cleaned)
}

/// Strips a leading bullet (`- `, `* `, `• `) or numbered-list marker (`1. `, `2) `).
fn strip_list_prefix(line: &str) -> &str {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("• "))
    {
        return rest.trim_start();
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let after = &trimmed[digits..];
        if let Some(rest) = after
            .strip_prefix(". ")
            .or_else(|| after.strip_prefix(") "))
        {
            return rest.trim_start();
        }
    }
    trimmed
}

/// Strips one trailing parenthetical note such as ` (default: yes)` when the text before it
/// ends with `?` or `？`.
fn strip_trailing_parenthetical(text: &str) -> &str {
    let trimmed = text.trim_end();
    if let Some(without_close) = trimmed.strip_suffix(')')
        && let Some(open) = without_close.rfind('(')
    {
        let before = without_close[..open].trim_end();
        if trim_trailing_closers(before).ends_with(['?', '？']) {
            return before;
        }
    }
    trimmed
}

/// Trims closing quotes, brackets, and emphasis markers after a question mark.
fn trim_trailing_closers(text: &str) -> &str {
    text.trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '”' | '’' | ')' | ']' | '*' | '_')
    })
}

/// Returns `true` if `byte_idx` falls inside an inline `` `...` `` span.
fn is_inside_inline_code(text: &str, byte_idx: usize) -> bool {
    let mut in_code = false;
    for (idx, ch) in text.char_indices() {
        if idx >= byte_idx {
            break;
        }
        if ch == '`' {
            in_code = !in_code;
        }
    }
    in_code
}

/// Returns `true` if the token containing `byte_idx` looks like a URL (`http://` or `https://`).
fn is_inside_url(text: &str, byte_idx: usize) -> bool {
    let prefix = &text[..byte_idx];
    let token_start = prefix
        .rfind(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '<' | '"' | '\''))
        .map_or(0, |i| i + 1);
    let token = &text[token_start..byte_idx];
    token.starts_with("http://") || token.starts_with("https://")
}

/// Returns the final sentence of `text` (after the last `. `, `! `, `; `, or newline).
fn trailing_sentence(text: &str) -> &str {
    let body = text.trim_end_matches(['?', '？']);
    let mut split_at = 0;
    let bytes = body.as_bytes();
    for (idx, ch) in body.char_indices() {
        if ch == '\n' {
            split_at = idx + 1;
        } else if matches!(ch, '.' | '!' | '。' | '！') {
            let next = idx + ch.len_utf8();
            if next < bytes.len() && bytes[next].is_ascii_whitespace() {
                split_at = next;
            }
        }
    }
    text[split_at..].trim()
}

/// Removes balanced leading/trailing markdown emphasis (`**`, `*`, `_`) and surrounding quotes.
fn strip_markdown_wrappers(text: &str) -> String {
    let mut s = text.trim();
    loop {
        let stripped = s
            .strip_prefix("**")
            .and_then(|t| t.strip_suffix("**"))
            .or_else(|| s.strip_prefix('*').and_then(|t| t.strip_suffix('*')))
            .or_else(|| s.strip_prefix('"').and_then(|t| t.strip_suffix('"')))
            .map(str::trim);
        match stripped {
            Some(inner) if !inner.is_empty() => s = inner,
            _ => break,
        }
    }
    // Also clean leading unmatched emphasis like `**Which option?` when trailing `**` was trimmed.
    s = s.trim_start_matches(['*', '_']).trim();
    s.to_string()
}

/// Returns `true` for generic conversational closings that do not block work.
fn is_generic_signoff(question: &str) -> bool {
    let lower = collapse_whitespace(question).to_ascii_lowercase();
    let core = lower.trim_end_matches(['?', '？', ' ']);
    matches!(
        core,
        "anything else"
            | "anything else i can help with"
            | "is there anything else"
            | "is there anything else i can help with"
            | "is there anything else you need"
            | "is there anything else you'd like me to help with"
            | "is there anything else you would like me to help with"
            | "any other questions"
            | "any questions"
            | "do you have any questions"
            | "do you have any other questions"
            | "need anything else"
            | "can i help with anything else"
            | "how else can i help"
    )
}

fn collapse_whitespace(raw: &str) -> String {
    let mut out = String::new();
    let mut in_space = false;
    for ch in raw.chars() {
        if ch.is_control() && !ch.is_whitespace() {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() {
                in_space = true;
            }
        } else {
            if in_space {
                out.push(' ');
                in_space = false;
            }
            out.push(ch);
        }
    }
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::session;
    use rstest::rstest;

    #[rstest]
    #[case::direct_question(
        "Which database should I use: Postgres or SQLite?",
        Some("Which database should I use: Postgres or SQLite?")
    )]
    #[case::trailing_paragraph_question(
        "I checked the config and found two approaches:\n1. Approach A\n2. Approach B\n\nWhich approach do you prefer?",
        Some("Which approach do you prefer?")
    )]
    #[case::multi_sentence_last_paragraph(
        "Adding an index concurrently requires running outside a transaction block. May I edit `migrations/004_billing.sql`?",
        Some("May I edit `migrations/004_billing.sql`?")
    )]
    #[case::bullet_list_of_questions(
        "A few quick questions before I start:\n- Should this be opt-in?\n- What default timeout do you want?",
        Some("What default timeout do you want?")
    )]
    #[case::numbered_list_question(
        "Before proceeding:\n1. Keep backward compatibility?",
        Some("Keep backward compatibility?")
    )]
    #[case::bold_question(
        "**Would you like me to commit these changes?**",
        Some("Would you like me to commit these changes?")
    )]
    #[case::parenthetical_default(
        "Should I also update the snapshots? (default: yes)",
        Some("Should I also update the snapshots?")
    )]
    #[case::fullwidth_question_mark(
        "データベースはどちらを使いますか？",
        Some("データベースはどちらを使いますか？")
    )]
    #[case::declarative_completion("I updated the router and all 42 tests pass.", None)]
    #[case::rhetorical_question_answered_later(
        "Why did the build fail?\n\nI traced it to a missing import and fixed it. All tests pass.",
        None
    )]
    #[case::code_block_question_mark("Here is the fix:\n```rust\nlet x = foo()?;\n```", None)]
    #[case::inline_code_question_mark("Use `Result::map_err` or `?`", None)]
    #[case::url_with_query_string("See https://example.com/docs?tab=api", None)]
    #[case::bare_question_mark("?", None)]
    #[case::generic_signoff_anything_else(
        "All done! Is there anything else I can help with?",
        None
    )]
    #[case::generic_signoff_any_questions(
        "The PR is ready. Do you have any other questions?",
        None
    )]
    #[case::let_me_know_statement("Done! Let me know if you need anything else.", None)]
    fn extracts_pending_question_accurately(#[case] text: &str, #[case] expected: Option<&str>) {
        assert_eq!(extract_pending_question(text).as_deref(), expected);
    }

    #[test]
    fn normalizes_and_truncates_long_questions() {
        let long = format!("Should I {}?", "a".repeat(300));
        let extracted = extract_pending_question(&long).unwrap();
        assert_eq!(extracted.chars().count(), MAX_QUESTION_CHARS);
        assert!(extracted.ends_with('…'));
    }

    #[test]
    fn normalize_snapshot_promotes_idle_with_question_to_waiting_for_input() {
        let mut s = session("s-1", SessionStatus::Idle);
        s.pending_question = Some("  Which branch should I target?  ".into());
        normalize_snapshot_question(&mut s);
        assert_eq!(s.status, SessionStatus::WaitingForInput);
        assert_eq!(
            s.pending_question.as_deref(),
            Some("Which branch should I target?")
        );
    }

    #[test]
    fn normalize_snapshot_clears_blank_question_and_keeps_idle() {
        let mut s = session("s-1", SessionStatus::Idle);
        s.pending_question = Some("   \n ".into());
        normalize_snapshot_question(&mut s);
        assert_eq!(s.status, SessionStatus::Idle);
        assert_eq!(s.pending_question, None);
    }

    #[test]
    fn normalize_snapshot_clears_question_on_closed_session() {
        let mut s = session("s-1", SessionStatus::Close);
        s.pending_question = Some("Still open?".into());
        normalize_snapshot_question(&mut s);
        assert_eq!(s.status, SessionStatus::Close);
        assert_eq!(s.pending_question, None);
    }
}
