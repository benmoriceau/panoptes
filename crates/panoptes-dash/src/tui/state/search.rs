//! The search that narrows the grid down to matching sessions.

use super::TextArea;
use crate::format::shorten_home_path;
use panoptes_dash_protocol::SessionSnapshot;

/// Maximum length of a search.
pub const MAX_SEARCH_CHARS: usize = 64;

/// What the grid is searched for. Empty when there is no search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    text: String,
    /// The words of `text`, in lower case.
    words: Vec<String>,
}

impl SearchQuery {
    /// A search for sessions with every word of `text`, whatever its case.
    pub fn new(text: &str) -> Self {
        Self {
            text: text.trim().to_string(),
            words: text.split_whitespace().map(str::to_lowercase).collect(),
        }
    }

    /// The search as it was typed, without the spaces around it.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether there is something to search for.
    pub fn is_active(&self) -> bool {
        !self.words.is_empty()
    }

    /// Whether every word appears in the session's title, folder, id, peer name or agent.
    pub fn matches(&self, session: &SessionSnapshot) -> bool {
        if !self.is_active() {
            return true;
        }
        let folder = session.cwd.as_deref().unwrap_or_default();
        let fields = [
            session.title.to_lowercase(),
            folder.to_lowercase(),
            // As the tile shows it: `~/project`.
            shorten_home_path(folder).to_lowercase(),
            session.session_id.to_lowercase(),
            session
                .peer_name
                .as_deref()
                .unwrap_or_default()
                .to_lowercase(),
            session.agent_id.to_lowercase(),
            session.agent_display_name.to_lowercase(),
        ];
        self.words
            .iter()
            .all(|word| fields.iter().any(|field| field.contains(word.as_str())))
    }
}

/// The search while it is being typed; the grid already follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchState {
    /// The text and its cursor.
    pub editor: TextArea,
}

impl SearchState {
    /// Goes on typing `query`.
    pub fn new(query: &SearchQuery) -> Self {
        let mut editor = TextArea::single_line(MAX_SEARCH_CHARS);
        editor.insert_str(query.text());
        Self { editor }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::SessionBuilder;
    use rstest::rstest;

    fn session() -> SessionSnapshot {
        let mut session = SessionBuilder::new("E440DCDA-14c0")
            .agent("claude-code", "Claude Code")
            .peer("snake-c9")
            .build();
        session.title = "Fix the Élan parser".into();
        session.cwd = Some("/srv/Games/arcade".into());
        session
    }

    #[rstest]
    #[case::title("parser", true)]
    #[case::folder("games/arc", true)]
    #[case::id("e440dcda", true)]
    #[case::peer_name("SNAKE", true)]
    #[case::agent_name("claude code", true)]
    #[case::agent_id("claude-code", true)]
    #[case::beyond_ascii("élan", true)]
    #[case::words_in_different_fields("arcade fix snake", true)]
    #[case::spaces_around("  parser ", true)]
    #[case::one_word_missing("parser audit", false)]
    #[case::nowhere("audit", false)]
    #[case::empty("", true)]
    #[case::blank("  ", true)]
    fn looks_at_every_field(#[case] text: &str, #[case] expected: bool) {
        assert_eq!(SearchQuery::new(text).matches(&session()), expected);
    }

    #[test]
    fn a_session_without_folder_or_peer_name_can_match() {
        let mut session = session();
        session.cwd = None;
        session.peer_name = None;
        assert!(SearchQuery::new("parser").matches(&session));
        assert!(!SearchQuery::new("snake").matches(&session));
    }

    #[test]
    fn a_folder_matches_as_the_tile_shows_it() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let mut session = session();
        session.cwd = Some(home.join("arcade").to_string_lossy().into_owned());
        assert!(SearchQuery::new("~/arcade").matches(&session));
    }

    #[test]
    fn only_words_make_a_search_active() {
        assert!(!SearchQuery::default().is_active());
        assert!(!SearchQuery::new("  ").is_active());
        assert!(SearchQuery::new("a").is_active());
        assert_eq!(SearchQuery::new(" a  b ").text(), "a  b");
    }
}
