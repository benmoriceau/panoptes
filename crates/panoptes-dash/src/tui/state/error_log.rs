//! The errors of this run, kept after their notice is gone.

use panoptes_dash_core::engine::is_loading_message;
use std::collections::VecDeque;

/// Errors kept; the oldest go first.
const MAX_ERRORS: usize = 50;

/// An error and when it last happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedError {
    /// What was reported.
    pub text: String,
    /// Unix time (ms) of the last time it was.
    pub at_ms: u64,
}

/// The entries of `DashboardState::errors` that report a failure; the others say that a provider
/// is still loading.
pub fn failures(errors: &[String]) -> impl Iterator<Item = &String> {
    errors.iter().filter(|entry| !is_loading_message(entry))
}

/// The latest errors, newest first, each text once.
#[derive(Debug, Clone, Default)]
pub struct ErrorLog {
    entries: VecDeque<LoggedError>,
}

impl ErrorLog {
    /// Adds an error. One that is already listed moves to the front instead.
    pub fn push(&mut self, text: impl Into<String>, at_ms: u64) {
        let text = text.into();
        self.entries.retain(|entry| entry.text != text);
        self.entries.push_front(LoggedError { text, at_ms });
        self.entries.truncate(MAX_ERRORS);
    }

    /// The errors, newest first.
    pub fn iter(&self) -> impl Iterator<Item = &LoggedError> {
        self.entries.iter()
    }

    /// Whether nothing went wrong so far.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(log: &ErrorLog) -> Vec<(&str, u64)> {
        log.iter()
            .map(|entry| (entry.text.as_str(), entry.at_ms))
            .collect()
    }

    #[test]
    fn the_newest_error_comes_first_and_a_repeated_one_is_listed_once() {
        let mut log = ErrorLog::default();
        assert!(log.is_empty());
        log.push("a", 1);
        log.push("b", 2);
        assert_eq!(texts(&log), [("b", 2), ("a", 1)]);
        log.push("a", 3);
        assert_eq!(texts(&log), [("a", 3), ("b", 2)]);
    }

    #[test]
    fn old_errors_make_room_for_new_ones() {
        let mut log = ErrorLog::default();
        for n in 0..=MAX_ERRORS as u64 {
            log.push(format!("error {n}"), n);
        }
        assert_eq!(log.iter().count(), MAX_ERRORS);
        assert_eq!(texts(&log)[0], ("error 50", 50));
        assert_eq!(texts(&log)[MAX_ERRORS - 1], ("error 1", 1));
    }
}
