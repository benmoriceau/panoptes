//! What `agy` has no start option for, carried by the first prompt instead: the session's title
//! and the rule against sub-agents.

use panoptes_dash_core::error::StartSessionError;

/// Starts the first line of a first prompt that names the session.
const TITLE_MARKER: &str = "[Panoptes Title] ";

/// Names every way into sub-agents that `agy` has. It asks; nothing in `agy` enforces it.
const NO_SUBAGENTS_RULE: &str = "SUB-AGENTS ARE OFF in this session. Never call `invoke_subagent` \
    or `define_subagent`, and never use `/boost`, `/swarm`, `/teamwork` or `/run-workflow`. Do all \
    work yourself, in this session.";

/// The first prompt of a session: `title` on a line of its own, then `prompt`, then the rule
/// against sub-agents unless they are allowed. `None` when there is nothing to say; a title alone
/// does not start a turn.
///
/// # Errors
/// [`StartSessionError::InvalidTitle`] for a title with control characters.
pub(super) fn start_prompt(
    title: Option<&str>,
    prompt: Option<&str>,
    allow_subagents: bool,
) -> Result<Option<String>, StartSessionError> {
    let title = title.map(str::trim).filter(|title| !title.is_empty());
    if title.is_some_and(|title| title.chars().any(char::is_control)) {
        return Err(StartSessionError::InvalidTitle(
            "title must not contain control characters".into(),
        ));
    }
    let prompt = prompt.map(str::trim).filter(|prompt| !prompt.is_empty());
    let rule = (!allow_subagents).then_some(NO_SUBAGENTS_RULE);
    let body: Vec<&str> = prompt.into_iter().chain(rule).collect();
    if body.is_empty() {
        return Ok(None);
    }
    let title = title.map_or_else(String::new, |title| format!("{TITLE_MARKER}{title}\n"));
    Ok(Some(title + &body.join("\n\n")))
}

/// Splits a first prompt into the title [`start_prompt`] put on its first line, if any, and the
/// rest.
pub(super) fn split_title(prompt: &str) -> (Option<&str>, &str) {
    let Some(rest) = prompt.strip_prefix(TITLE_MARKER) else {
        return (None, prompt);
    };
    let (title, body) = rest.split_once('\n').unwrap_or((rest, ""));
    (Some(title.trim()).filter(|t| !t.is_empty()), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_leads_and_the_rule_ends_the_prompt() {
        let prompt = start_prompt(Some(" API "), Some("[Group Control Plane]\nHi"), false)
            .unwrap()
            .unwrap();
        assert_eq!(
            prompt,
            format!("[Panoptes Title] API\n[Group Control Plane]\nHi\n\n{NO_SUBAGENTS_RULE}")
        );
        assert_eq!(split_title(&prompt).0, Some("API"));
        assert!(split_title(&prompt).1.starts_with("[Group Control Plane]"));
    }

    #[test]
    fn without_a_prompt_only_the_rule_starts_a_turn() {
        assert_eq!(start_prompt(Some("API"), None, true).unwrap(), None);
        let prompt = start_prompt(None, Some("  "), false).unwrap();
        assert_eq!(prompt.as_deref(), Some(NO_SUBAGENTS_RULE));
    }

    #[test]
    fn a_marker_off_the_first_line_is_text() {
        let prompt = "Hello\n[Panoptes Title] API";
        assert_eq!(split_title(prompt), (None, prompt));
    }

    #[test]
    fn control_characters_in_a_title_are_refused() {
        let refused = start_prompt(Some("A\nB"), Some("Hi"), true);
        assert!(matches!(refused, Err(StartSessionError::InvalidTitle(_))));
    }
}
