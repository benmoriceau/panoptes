//! Canonical session title resolution shared by every coding-agent provider and plugin.
//!
//! When `panoptes` starts a worker session inside a tab group that has a Control Plane
//! (orchestrator), the initial prompt sent to the coding agent carries a
//! [`WORKER_REGISTRATION_PREFIX`] block instructing the worker to register with the control
//! plane. Coding agents typically auto-generate a session title from that first prompt (for
//! example `"Register with panoptes control plane"`), which would otherwise stay on every
//! worker tile even after a human gives the session its real task.
//!
//! Every provider (built-in or 3rd-party stdio plugin) uses this module so that:
//! - worker sessions launched with a registration prompt ignore auto-generated titles derived
//!   from that bootstrap prompt and take their title from the first human prompt (the second
//!   prompt when no task was supplied at launch, or the human text before
//!   [`WORKER_REGISTRATION_PREFIX`] when a task was supplied at launch);
//! - explicit human renames (such as `/rename`) still win over everything;
//! - normal sessions and Control Plane sessions keep their standard title priority.

use std::path::Path;
use thiserror::Error;

/// Marker line identifying the synthetic control-plane worker registration block appended or
/// sent as the initial prompt of a worker session.
pub const WORKER_REGISTRATION_PREFIX: &str = "[Group Control Plane]";

/// Fallback title used when no title, prompt, or working directory basename is available.
pub const UNTITLED_SESSION: &str = "Untitled session";

/// Maximum number of characters kept for titles and prompt-derived labels.
pub const MAX_TITLE_CHARS: usize = 160;

/// Maximum number of words allowed in a functional session title (enforced by
/// [`validate_session_title`] and [`clean_prompt_title`]).
pub const MAX_TITLE_WORDS: usize = 5;

/// Alias for [`MAX_TITLE_WORDS`] when deriving a title from a user prompt.
pub const MAX_PROMPT_TITLE_WORDS: usize = MAX_TITLE_WORDS;

/// Why [`validate_session_title`] refused a title.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum TitleError {
    /// The title holds a control character, such as a line break.
    #[error("title must not contain control characters")]
    ControlCharacter,
    /// The title is blank.
    #[error("title must not be empty")]
    Empty,
    /// The title has more than [`MAX_TITLE_WORDS`] words.
    #[error("title must be at most {MAX_TITLE_WORDS} words (got {words})")]
    TooManyWords {
        /// How many words it has.
        words: usize,
    },
    /// The title has more than [`MAX_TITLE_CHARS`] characters.
    #[error("title must be at most {MAX_TITLE_CHARS} characters")]
    TooLong,
}

/// Validates and normalizes an explicit session title supplied to `agent.set_title` or
/// `panoptes title set`.
///
/// # Errors
/// [`TitleError`] for a blank title, or one with control characters, more than
/// [`MAX_TITLE_WORDS`] words or more than [`MAX_TITLE_CHARS`] characters. Its message is meant
/// for whoever supplied the title.
///
/// ```
/// use panoptes_dash_protocol::sdk::PluginError;
/// use panoptes_dash_protocol::title::{TitleError, validate_session_title};
///
/// assert_eq!(
///     validate_session_title("  Audit   JWT token refresh ").unwrap(),
///     "Audit JWT token refresh"
/// );
/// assert_eq!(validate_session_title(""), Err(TitleError::Empty));
/// assert_eq!(
///     validate_session_title("one two three four five six"),
///     Err(TitleError::TooManyWords { words: 6 })
/// );
///
/// // In a plugin's `PluginHandler::set_title`:
/// let reply = validate_session_title("").map_err(|err| PluginError::invalid_params(err.to_string()));
/// assert_eq!(reply.unwrap_err().message(), "title must not be empty");
/// ```
pub fn validate_session_title(raw: &str) -> Result<String, TitleError> {
    if raw.chars().any(char::is_control) {
        return Err(TitleError::ControlCharacter);
    }
    let cleaned = normalize_whitespace(raw);
    if cleaned.is_empty() {
        return Err(TitleError::Empty);
    }
    let words = cleaned.split_whitespace().count();
    if words > MAX_TITLE_WORDS {
        return Err(TitleError::TooManyWords { words });
    }
    if cleaned.chars().count() > MAX_TITLE_CHARS {
        return Err(TitleError::TooLong);
    }
    Ok(cleaned)
}

/// Returns `true` when `prompt` carries the panoptes worker registration block
/// ([`WORKER_REGISTRATION_PREFIX`]), either at the start of the prompt or on its own line
/// after an initial user prompt.
///
/// ```
/// use panoptes_dash_protocol::title::contains_worker_registration;
///
/// assert!(contains_worker_registration(
///     "[Group Control Plane]\nYou are a worker session..."
/// ));
/// assert!(contains_worker_registration(
///     "Refactor the router\n\n[Group Control Plane]\nYou are a worker session..."
/// ));
/// assert!(!contains_worker_registration(
///     "You are the Control Plane coordinator for the panoptes session group \"Backend\"."
/// ));
/// assert!(!contains_worker_registration("Fix the login bug"));
/// ```
pub fn contains_worker_registration(prompt: &str) -> bool {
    worker_registration_offset(prompt).is_some()
}

/// Removes any [`WORKER_REGISTRATION_PREFIX`] block from `prompt` and returns the trimmed
/// human text that preceded it, or `None` if the prompt was purely a registration prompt or
/// blank.
///
/// ```
/// use panoptes_dash_protocol::title::strip_worker_registration;
///
/// assert_eq!(
///     strip_worker_registration("[Group Control Plane]\nYou are a worker session..."),
///     None
/// );
/// assert_eq!(
///     strip_worker_registration("Refactor the router\n\n[Group Control Plane]\nYou are a worker..."),
///     Some("Refactor the router")
/// );
/// assert_eq!(
///     strip_worker_registration("  Fix the login bug  "),
///     Some("Fix the login bug")
/// );
/// ```
pub fn strip_worker_registration(prompt: &str) -> Option<&str> {
    let prefix = match worker_registration_offset(prompt) {
        Some(offset) => &prompt[..offset],
        None => prompt,
    };
    let trimmed = prefix.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Byte offset where [`WORKER_REGISTRATION_PREFIX`] begins at the start of a line (ignoring
/// leading whitespace on that line), if present.
fn worker_registration_offset(prompt: &str) -> Option<usize> {
    let mut offset = 0;
    for line in prompt.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with(WORKER_REGISTRATION_PREFIX) {
            return Some(offset + (line.len() - trimmed.len()));
        }
        offset += line.len();
    }
    None
}

/// Collapses runs of whitespace into single spaces, trims both ends, and truncates to
/// [`MAX_TITLE_CHARS`]. Returns `None` when blank.
pub fn clean_title_text(raw: &str) -> Option<String> {
    let cleaned = normalize_whitespace(raw);
    if cleaned.is_empty() {
        None
    } else {
        Some(truncate_chars(&cleaned, MAX_TITLE_CHARS))
    }
}

/// Extracts a prompt suitable for use as a session title: strips any
/// [`WORKER_REGISTRATION_PREFIX`] block, rejects slash commands and local-command markup,
/// strips common conversational lead-in filler (e.g. `"In this project, I want you to ..."`),
/// normalizes whitespace, caps at [`MAX_PROMPT_TITLE_WORDS`] words (with `…` if truncated),
/// and truncates to [`MAX_TITLE_CHARS`].
///
/// ```
/// use panoptes_dash_protocol::title::clean_prompt_title;
///
/// assert_eq!(
///     clean_prompt_title("[Group Control Plane]\nYou are a worker..."),
///     None
/// );
/// assert_eq!(
///     clean_prompt_title("Refactor router\n\n[Group Control Plane]\nYou are a worker..."),
///     Some("Refactor router".to_string())
/// );
/// assert_eq!(clean_prompt_title("/model opus"), None);
/// assert_eq!(
///     clean_prompt_title("  Fix   the login bug  "),
///     Some("Fix the login bug".to_string())
/// );
/// assert_eq!(
///     clean_prompt_title("In this project, I want you to refactor the authentication middleware so expired tokens fail"),
///     Some("Refactor the authentication middleware so…".to_string())
/// );
/// ```
pub fn clean_prompt_title(raw: &str) -> Option<String> {
    let human = strip_worker_registration(raw)?;
    let human_owned = crate::peer::parse_peer_message(human).map(|env| env.body);
    let human = human_owned.as_deref().unwrap_or(human);
    let cleaned = normalize_whitespace(human);
    if cleaned.is_empty()
        || cleaned.starts_with('/')
        || cleaned.starts_with("<command-name>")
        || cleaned.starts_with("<local-command")
    {
        return None;
    }
    let meaningful = strip_conversational_lead_in(&cleaned);
    let capped = truncate_words(&meaningful, MAX_PROMPT_TITLE_WORDS);
    Some(truncate_chars(&capped, MAX_TITLE_CHARS))
}

/// Inputs used by [`resolve_session_title`] to compute a canonical
/// [`SessionSnapshot::title`](crate::SessionSnapshot::title).
#[derive(Debug, Clone, Default)]
pub struct SessionTitleInputs<'a> {
    /// Explicit titles manually set by a human (e.g. `/rename`), in priority order.
    /// Always win, even for worker sessions started with [`WORKER_REGISTRATION_PREFIX`].
    pub explicit_titles: &'a [Option<&'a str>],
    /// Agent- or AI-generated titles (e.g. LLM summary, auto-title), in priority order.
    /// Suppressed when `started_with_worker_registration` is `true` so a title generated from
    /// the registration prompt (like `"Register with panoptes control plane"`) does not hide
    /// the human's task.
    pub auto_titles: &'a [Option<&'a str>],
    /// First non-registration human prompt in the session (for a worker started without a task
    /// prompt, this is the second prompt in the conversation).
    pub first_human_prompt: Option<&'a str>,
    /// Most recent non-registration human prompt in the session.
    pub last_human_prompt: Option<&'a str>,
    /// Lower-priority provider fallback titles (e.g. preview, agent name, away summary), in
    /// priority order. Suppressed when `started_with_worker_registration` is `true`.
    pub fallback_titles: &'a [Option<&'a str>],
    /// Working directory of the session; its basename is used before [`UNTITLED_SESSION`].
    pub cwd: Option<&'a str>,
    /// Whether the session's first user prompt carried [`WORKER_REGISTRATION_PREFIX`].
    pub started_with_worker_registration: bool,
    /// For normal (non-worker-registration) sessions, prefer `last_human_prompt` over
    /// `first_human_prompt`. Ignored when `started_with_worker_registration` is `true`, where
    /// `first_human_prompt` always takes precedence.
    pub prefer_last_human_prompt: bool,
}

/// Resolves a canonical session title according to the `panoptes` protocol rules.
///
/// - When `inputs.started_with_worker_registration` is `true`:
///   1. first non-empty entry in `explicit_titles`
///   2. `first_human_prompt` (stripped of any registration block)
///   3. `last_human_prompt` (stripped of any registration block)
///   4. `cwd` basename
///   5. [`UNTITLED_SESSION`]
/// - Otherwise (normal sessions and Control Plane sessions):
///   1. first non-empty entry in `explicit_titles`
///   2. first non-empty entry in `auto_titles`
///   3. `first_human_prompt` / `last_human_prompt` (ordered by `prefer_last_human_prompt`)
///   4. first non-empty entry in `fallback_titles`
///   5. `cwd` basename
///   6. [`UNTITLED_SESSION`]
///
/// ```
/// use panoptes_dash_protocol::title::{SessionTitleInputs, resolve_session_title};
///
/// // Worker session whose auto-title was generated from the registration prompt:
/// let title = resolve_session_title(&SessionTitleInputs {
///     auto_titles: &[Some("Register with panoptes control plane")],
///     first_human_prompt: Some("Implement OAuth login"),
///     last_human_prompt: Some("Add unit tests"),
///     cwd: Some("/work/app"),
///     started_with_worker_registration: true,
///     ..SessionTitleInputs::default()
/// });
/// assert_eq!(title, "Implement OAuth login");
/// ```
pub fn resolve_session_title(inputs: &SessionTitleInputs<'_>) -> String {
    let explicit = first_clean_title(inputs.explicit_titles);
    let first_prompt = inputs.first_human_prompt.and_then(clean_prompt_title);
    let last_prompt = inputs.last_human_prompt.and_then(clean_prompt_title);

    if inputs.started_with_worker_registration {
        return explicit
            .or(first_prompt)
            .or(last_prompt)
            .or_else(|| cwd_basename(inputs.cwd))
            .unwrap_or_else(|| UNTITLED_SESSION.to_string());
    }

    let prompt = if inputs.prefer_last_human_prompt {
        last_prompt.or(first_prompt)
    } else {
        first_prompt.or(last_prompt)
    };

    explicit
        .or_else(|| first_clean_title(inputs.auto_titles))
        .or(prompt)
        .or_else(|| first_clean_title(inputs.fallback_titles))
        .or_else(|| cwd_basename(inputs.cwd))
        .unwrap_or_else(|| UNTITLED_SESSION.to_string())
}

/// Sanitizes an already-built `SessionSnapshot::title` if a plugin leaked a raw
/// [`WORKER_REGISTRATION_PREFIX`] prompt into the title field.
///
/// Leaves ordinary titles untouched. If `title` contains [`WORKER_REGISTRATION_PREFIX`], keeps
/// any human prefix before it or falls back to the `cwd` basename / [`UNTITLED_SESSION`].
pub fn normalize_snapshot_title(title: &str, cwd: Option<&str>) -> String {
    if !contains_worker_registration(title) {
        return title.to_string();
    }
    clean_prompt_title(title)
        .or_else(|| cwd_basename(cwd))
        .unwrap_or_else(|| UNTITLED_SESSION.to_string())
}

fn first_clean_title(candidates: &[Option<&str>]) -> Option<String> {
    candidates
        .iter()
        .copied()
        .flatten()
        .find_map(clean_title_text)
}

fn cwd_basename(cwd: Option<&str>) -> Option<String> {
    cwd.and_then(|dir| Path::new(dir).file_name())
        .and_then(|name| name.to_str())
        .and_then(clean_title_text)
}

fn normalize_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Conversational lead-in phrases stripped iteratively from fallback prompt titles so the
/// surviving words describe the actual task rather than filler.
const LEAD_IN_PREFIXES: &[&str] = &[
    "in this project",
    "in this repo",
    "in this repository",
    "in this codebase",
    "for this project",
    "for this repo",
    "i would like you to",
    "i'd like you to",
    "i want you to",
    "i need you to",
    "i want to",
    "i need to",
    "can you please",
    "could you please",
    "would you please",
    "can you",
    "could you",
    "would you",
    "please",
    "help me to",
    "help me",
];

fn strip_conversational_lead_in(cleaned: &str) -> String {
    let mut current = cleaned;
    let mut stripped_any = false;
    loop {
        let lower = current.to_ascii_lowercase();
        let mut matched = false;
        for prefix in LEAD_IN_PREFIXES {
            if let Some(rest) = lower.strip_prefix(prefix) {
                // Must end on a word/punctuation boundary, never inside a word.
                if rest.is_empty()
                    || rest.starts_with(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | ';'))
                {
                    let after = current[prefix.len()..].trim_start_matches(|c: char| {
                        c.is_whitespace() || matches!(c, ',' | ':' | ';')
                    });
                    if !after.is_empty() {
                        current = after;
                        stripped_any = true;
                        matched = true;
                        break;
                    }
                }
            }
        }
        if !matched {
            break;
        }
    }
    if stripped_any {
        capitalize_first(current)
    } else {
        current.to_string()
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn truncate_words(text: &str, max_words: usize) -> String {
    if max_words == 0 {
        return String::new();
    }
    let mut words = text.split_whitespace();
    let kept: Vec<&str> = words.by_ref().take(max_words).collect();
    if words.next().is_some() {
        format!("{}…", kept.join(" "))
    } else {
        kept.join(" ")
    }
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
    use rstest::rstest;

    #[rstest]
    #[case::pure_registration("[Group Control Plane]\nYou are a worker", true, None)]
    #[case::indented_registration("  [Group Control Plane]\nYou are a worker", true, None)]
    #[case::human_plus_registration(
        "Refactor the router\n\n[Group Control Plane]\nYou are a worker",
        true,
        Some("Refactor the router")
    )]
    #[case::control_plane_itself(
        "You are the Control Plane coordinator for the panoptes session group \"Backend\".",
        false,
        Some("You are the Control Plane coordinator for the panoptes session group \"Backend\".")
    )]
    #[case::normal_prompt("Fix the login bug", false, Some("Fix the login bug"))]
    #[case::blank("   \n  ", false, None)]
    fn registration_detection_and_stripping(
        #[case] raw: &str,
        #[case] expected_contains: bool,
        #[case] expected_human: Option<&str>,
    ) {
        assert_eq!(contains_worker_registration(raw), expected_contains);
        assert_eq!(strip_worker_registration(raw), expected_human);
    }

    #[test]
    fn worker_registration_suppresses_auto_title_and_uses_first_human_prompt() {
        let title = resolve_session_title(&SessionTitleInputs {
            auto_titles: &[Some("Register with panoptes control plane")],
            first_human_prompt: Some("Build the billing webhook with automatic retry backoff"),
            last_human_prompt: Some("Add retry backoff"),
            fallback_titles: &[Some("Register with panoptes control plane")],
            cwd: Some("/work/billing"),
            started_with_worker_registration: true,
            prefer_last_human_prompt: true,
            ..SessionTitleInputs::default()
        });
        assert_eq!(title, "Build the billing webhook with…");
    }

    #[rstest]
    #[case::under_limit("Fix login bug", Some("Fix login bug"))]
    #[case::exact_five_words("Fix the tile title bug", Some("Fix the tile title bug"))]
    #[case::over_five_words(
        "Fix the tile title bug for all coding agents",
        Some("Fix the tile title bug…")
    )]
    #[case::strips_filler_in_this_project(
        "In this project, I want you to audit OAuth token refresh",
        Some("Audit OAuth token refresh")
    )]
    #[case::strips_filler_i_want_you_to(
        "I want you to ask clarifying questions before planning",
        Some("Ask clarifying questions before planning")
    )]
    #[case::filler_only_is_kept("Please", Some("Please"))]
    #[case::strips_panoptes_peer_envelope(
        "[Panoptes Peer from claude-code/cp-1] Audit OAuth token refresh",
        Some("Audit OAuth token refresh")
    )]
    #[case::strips_multiline_panoptes_peer_envelope(
        "[Panoptes Peer from antigravity/s-1]\nFix database migration lock",
        Some("Fix database migration lock")
    )]
    fn prompt_titles_are_capped_at_five_words(#[case] raw: &str, #[case] expected: Option<&str>) {
        assert_eq!(clean_prompt_title(raw).as_deref(), expected);
    }

    #[test]
    fn validate_session_title_normalizes_whitespace() {
        assert_eq!(
            validate_session_title("  Audit   JWT token refresh ").unwrap(),
            "Audit JWT token refresh"
        );
    }

    #[rstest]
    #[case::blank("   ", TitleError::Empty, "title must not be empty")]
    #[case::control_character(
        "Bad\ntitle",
        TitleError::ControlCharacter,
        "title must not contain control characters"
    )]
    #[case::six_words(
        "one two three four five six",
        TitleError::TooManyWords { words: 6 },
        "title must be at most 5 words (got 6)"
    )]
    #[case::one_endless_word(
        &"x".repeat(MAX_TITLE_CHARS + 1),
        TitleError::TooLong,
        "title must be at most 160 characters"
    )]
    fn validate_session_title_says_why_it_refuses(
        #[case] raw: &str,
        #[case] expected: TitleError,
        #[case] message: &str,
    ) {
        assert_eq!(expected.to_string(), message);
        assert_eq!(validate_session_title(raw), Err(expected));
    }

    #[test]
    fn worker_registration_without_human_prompt_yet_falls_back_to_cwd_then_untitled() {
        let with_cwd = resolve_session_title(&SessionTitleInputs {
            auto_titles: &[Some("Register with panoptes control plane")],
            fallback_titles: &[Some("preview")],
            cwd: Some("/work/billing"),
            started_with_worker_registration: true,
            ..SessionTitleInputs::default()
        });
        assert_eq!(with_cwd, "billing");

        let without_cwd = resolve_session_title(&SessionTitleInputs {
            auto_titles: &[Some("Register with panoptes control plane")],
            started_with_worker_registration: true,
            ..SessionTitleInputs::default()
        });
        assert_eq!(without_cwd, UNTITLED_SESSION);
    }

    #[test]
    fn explicit_rename_still_wins_for_worker_sessions() {
        let title = resolve_session_title(&SessionTitleInputs {
            explicit_titles: &[Some("Custom worker name")],
            auto_titles: &[Some("Register with panoptes control plane")],
            first_human_prompt: Some("Build the billing webhook"),
            started_with_worker_registration: true,
            ..SessionTitleInputs::default()
        });
        assert_eq!(title, "Custom worker name");
    }

    #[test]
    fn normal_session_keeps_auto_title_above_prompts() {
        let title = resolve_session_title(&SessionTitleInputs {
            auto_titles: &[Some("Control Plane for Backend")],
            first_human_prompt: Some("You are the Control Plane coordinator..."),
            cwd: Some("/work/backend"),
            started_with_worker_registration: false,
            ..SessionTitleInputs::default()
        });
        assert_eq!(title, "Control Plane for Backend");
    }

    #[test]
    fn normal_session_respects_prefer_last_human_prompt() {
        let first = resolve_session_title(&SessionTitleInputs {
            first_human_prompt: Some("first"),
            last_human_prompt: Some("last"),
            prefer_last_human_prompt: false,
            ..SessionTitleInputs::default()
        });
        assert_eq!(first, "first");

        let last = resolve_session_title(&SessionTitleInputs {
            first_human_prompt: Some("first"),
            last_human_prompt: Some("last"),
            prefer_last_human_prompt: true,
            ..SessionTitleInputs::default()
        });
        assert_eq!(last, "last");
    }

    #[test]
    fn normalize_snapshot_title_strips_leaked_registration_prompts() {
        assert_eq!(
            normalize_snapshot_title(
                "[Group Control Plane]\nYou are a worker session",
                Some("/work/repo")
            ),
            "repo"
        );
        assert_eq!(
            normalize_snapshot_title(
                "Fix auth\n\n[Group Control Plane]\nYou are a worker session",
                Some("/work/repo")
            ),
            "Fix auth"
        );
        assert_eq!(
            normalize_snapshot_title("Normal title", Some("/work/repo")),
            "Normal title"
        );
    }
}
