//! State of the conversation detail view, its message composer, and the bookkeeping of the
//! conversation loads running in the background.

use super::TextArea;
use crate::tui::widgets::detail::composer::{ComposerRows, composer_rows};
use crate::tui::widgets::detail::conversation::TranscriptCache;
use panoptes_dash_core::terminal::MAX_MESSAGE_CHARS;
use panoptes_dash_protocol::{SessionConversation, SessionEndpoint, SessionSnapshot};

/// Identifies one conversation load. Tickets increase over the dashboard's lifetime, so an
/// answer can be matched to the detail view that asked for it and ordered against the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LoadTicket(pub u64);

/// The conversation loads of one detail view.
///
/// At most one reload is queued while loads are in flight, so a slow provider is not asked
/// again on every dashboard update; and an answer older than the one shown is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConversationLoads {
    /// Tickets below this one were issued for an earlier detail view.
    first: LoadTicket,
    /// Newest ticket whose answer was applied.
    applied: Option<LoadTicket>,
    /// Loads started and not answered yet.
    in_flight: usize,
    /// A reload was requested while loads were in flight.
    queued: bool,
}

/// What to do with a conversation-load answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadAnswer {
    /// Show it: it is the newest answer of this view.
    Apply,
    /// Drop it: a newer answer is already shown.
    Stale,
    /// Drop it: it was requested by an earlier detail view.
    Foreign,
}

impl ConversationLoads {
    /// No load yet; `first` is the first ticket this view will issue.
    pub fn new(first: LoadTicket) -> Self {
        Self {
            first,
            applied: None,
            in_flight: 0,
            queued: false,
        }
    }

    /// Whether a reload may start now. Otherwise one is queued until the loads in flight are
    /// answered.
    pub fn may_start(&mut self) -> bool {
        if self.in_flight == 0 {
            true
        } else {
            self.queued = true;
            false
        }
    }

    /// Records that the load `ticket` started.
    pub fn started(&mut self) {
        self.in_flight += 1;
    }

    /// Records the answer to `ticket`.
    pub fn answered(&mut self, ticket: LoadTicket) -> LoadAnswer {
        if ticket < self.first {
            return LoadAnswer::Foreign;
        }
        self.in_flight = self.in_flight.saturating_sub(1);
        if self.applied.is_some_and(|applied| applied >= ticket) {
            return LoadAnswer::Stale;
        }
        self.applied = Some(ticket);
        LoadAnswer::Apply
    }

    /// Whether a queued reload is due (nothing is in flight any more); clears the queue.
    pub fn take_queued(&mut self) -> bool {
        let due = self.queued && self.in_flight == 0;
        if due {
            self.queued = false;
        }
        due
    }

    /// Number of loads started and not answered yet.
    #[cfg(test)]
    pub fn in_flight(&self) -> usize {
        self.in_flight
    }
}

/// Composer rows and the `(text revision, width)` they were wrapped for.
type WrapCache = Option<((u64, usize), ComposerRows)>;

/// The message composer inside the detail view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerState {
    /// The message being typed.
    pub editor: TextArea,
    /// Validation or delivery error.
    pub error: Option<String>,
    wrapped: WrapCache,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            editor: TextArea::multi_line(MAX_MESSAGE_CHARS),
            error: None,
            wrapped: None,
        }
    }
}

impl ComposerState {
    /// A composer holding `draft` (cursor at the end) and showing `error`.
    pub fn with_draft(draft: &str, error: Option<String>) -> Self {
        let mut composer = Self::default();
        composer.editor.insert_str(draft);
        composer.error = error;
        composer
    }

    /// Wraps the text into rows `width` columns wide, reusing the previous wrap unless the text,
    /// the cursor or the width changed.
    pub fn wrap(&mut self, width: usize) -> &ComposerRows {
        let key = (self.editor.revision(), width);
        if self
            .wrapped
            .as_ref()
            .is_none_or(|(cached, _)| *cached != key)
        {
            self.wrapped = None;
        }
        let editor = &self.editor;
        let (_, rows) = self
            .wrapped
            .get_or_insert_with(|| (key, composer_rows(editor.text(), editor.cursor(), width)));
        rows
    }

    /// The rows of the last [`Self::wrap`] for `width`, if the text has not changed since.
    pub fn cached_rows(&self, width: usize) -> Option<&ComposerRows> {
        let key = (self.editor.revision(), width);
        self.wrapped
            .as_ref()
            .filter(|(cached, _)| *cached == key)
            .map(|(_, rows)| rows)
    }
}

/// The conversation detail view.
#[derive(Debug, Clone)]
pub struct DetailState {
    /// Session whose conversation is shown.
    pub target: SessionEndpoint,
    /// That session as last seen in the dashboard state (shown if it disappears from it).
    pub last_seen: SessionSnapshot,
    /// Last loaded conversation.
    pub conversation: Option<SessionConversation>,
    /// Last load error.
    pub error: Option<String>,
    /// First visible transcript row.
    pub scroll: usize,
    /// Largest valid `scroll` for the current viewport (computed by the layout step).
    pub max_scroll: usize,
    /// Rows moved by page up/down (computed by the layout step).
    pub page_size: usize,
    /// Whether the view sticks to the newest message.
    pub follow_tail: bool,
    /// Open message composer.
    pub composer: Option<ComposerState>,
    /// Text of the message being delivered, put back into the composer if delivery fails.
    pub unsent: Option<String>,
    /// Conversation loads in flight.
    pub loads: ConversationLoads,
    /// Wrapped transcript rows, rebuilt only when the conversation or width changes.
    pub transcript: TranscriptCache,
}

impl DetailState {
    /// A detail view of `session` that has not loaded anything yet; `first_ticket` is the
    /// ticket of its first load.
    pub fn new(session: &SessionSnapshot, first_ticket: LoadTicket) -> Self {
        Self {
            target: super::endpoint_of(session),
            last_seen: session.clone(),
            conversation: None,
            error: None,
            scroll: 0,
            max_scroll: 0,
            page_size: 10,
            follow_tail: true,
            composer: None,
            unsent: None,
            loads: ConversationLoads::new(first_ticket),
            transcript: TranscriptCache::default(),
        }
    }

    /// Scrolls up by `rows`, leaving live-follow mode.
    pub fn scroll_up(&mut self, rows: usize) {
        self.follow_tail = false;
        self.scroll = self.scroll.saturating_sub(rows);
    }

    /// Scrolls down by `rows`, re-entering live-follow mode at the end.
    pub fn scroll_down(&mut self, rows: usize) {
        self.scroll = (self.scroll + rows).min(self.max_scroll);
        if self.scroll >= self.max_scroll {
            self.follow_tail = true;
        }
    }

    /// Jumps to the first row.
    pub fn scroll_to_top(&mut self) {
        self.follow_tail = false;
        self.scroll = 0;
    }

    /// Jumps to the end and follows new messages.
    pub fn scroll_to_bottom(&mut self) {
        self.follow_tail = true;
        self.scroll = self.max_scroll;
    }

    /// Stores a freshly loaded conversation.
    pub fn set_conversation(&mut self, conversation: SessionConversation) {
        self.conversation = Some(conversation);
        self.error = None;
    }

    /// Records a load failure (the previous conversation stays visible).
    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::sample_sessions;

    fn scrolled(scroll: usize, max: usize) -> DetailState {
        DetailState {
            scroll,
            max_scroll: max,
            follow_tail: scroll == max,
            ..DetailState::new(&sample_sessions()[0], LoadTicket(0))
        }
    }

    #[test]
    fn scroll_up_leaves_follow_mode() {
        let mut d = scrolled(20, 20);
        d.scroll_up(1);
        assert_eq!((d.scroll, d.follow_tail), (19, false));
    }

    #[test]
    fn scroll_down_to_the_end_resumes_follow_mode() {
        let mut d = scrolled(19, 20);
        d.scroll_down(1);
        assert_eq!((d.scroll, d.follow_tail), (20, true));
    }

    #[test]
    fn scroll_down_clamps_to_max() {
        let mut d = scrolled(18, 20);
        d.scroll_down(5);
        assert_eq!(d.scroll, 20);
    }

    #[test]
    fn page_up_then_page_down() {
        let mut d = scrolled(20, 20);
        d.scroll_up(5);
        assert_eq!((d.scroll, d.follow_tail), (15, false));
        d.scroll_down(5);
        assert_eq!((d.scroll, d.follow_tail), (20, true));
    }

    #[test]
    fn top_and_bottom() {
        let mut d = scrolled(20, 20);
        d.scroll_to_top();
        assert_eq!((d.scroll, d.follow_tail), (0, false));
        d.scroll_to_bottom();
        assert_eq!((d.scroll, d.follow_tail), (20, true));
    }

    #[test]
    fn a_new_view_starts_live_without_conversation() {
        let d = DetailState::new(&sample_sessions()[1], LoadTicket(7));
        assert!(d.follow_tail && d.conversation.is_none() && d.composer.is_none());
        assert_eq!(d.target.session_id, sample_sessions()[1].session_id);
    }

    #[test]
    fn set_error_keeps_previous_conversation() {
        let mut d = scrolled(0, 0);
        d.set_conversation(SessionConversation::default());
        d.set_error("boom".into());
        assert!(d.conversation.is_some());
        assert_eq!(d.error.as_deref(), Some("boom"));
    }

    #[test]
    fn loads_queue_one_reload_while_busy() {
        let mut loads = ConversationLoads::new(LoadTicket(5));
        assert!(loads.may_start());
        loads.started();
        assert!(!loads.may_start());
        assert!(!loads.may_start());
        assert!(!loads.take_queued());
        assert_eq!(loads.answered(LoadTicket(5)), LoadAnswer::Apply);
        assert!(loads.take_queued());
        assert!(!loads.take_queued());
    }

    #[test]
    fn older_and_foreign_answers_are_dropped() {
        let mut loads = ConversationLoads::new(LoadTicket(5));
        loads.started();
        loads.started();
        assert_eq!(loads.answered(LoadTicket(6)), LoadAnswer::Apply);
        assert_eq!(loads.answered(LoadTicket(5)), LoadAnswer::Stale);
        assert_eq!(loads.answered(LoadTicket(4)), LoadAnswer::Foreign);
        assert_eq!(loads.in_flight(), 0);
    }

    #[test]
    fn composer_wrap_is_cached_until_the_text_changes() {
        let mut composer = ComposerState::with_draft("hello", None);
        assert!(composer.cached_rows(20).is_none());
        let rows = composer.wrap(20).clone();
        assert_eq!(composer.cached_rows(20), Some(&rows));
        assert!(composer.cached_rows(30).is_none());
        composer.editor.insert_str("!");
        assert!(composer.cached_rows(20).is_none());
    }
}
