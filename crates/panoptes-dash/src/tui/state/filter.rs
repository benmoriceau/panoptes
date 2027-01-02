//! Status filter and sort order of the tile grid.

use crate::format::StatusKind;
use panoptes_dash_protocol::SessionSnapshot;

/// Tile ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    /// Arrival order (clusters first, then unclustered newest first); positions stay fixed
    /// across status and activity changes.
    Stable,
    /// Waiting first, then working, idle, closed; most recently updated first.
    Priority,
}

impl SortMode {
    /// The other sort mode.
    pub fn toggle(self) -> Self {
        match self {
            SortMode::Stable => SortMode::Priority,
            SortMode::Priority => SortMode::Stable,
        }
    }

    /// Label shown in the header.
    pub fn label(self) -> &'static str {
        match self {
            SortMode::Stable => "stable",
            SortMode::Priority => "priority",
        }
    }
}

/// Which statuses are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusFilter {
    /// Every session.
    All,
    /// Every session that is not closed.
    OpenOnly,
    /// Sessions waiting for input.
    WaitingForInput,
    /// Working sessions (excluding those waiting on a command).
    Working,
    /// Working sessions waiting on a shell command.
    WaitingOnCommand,
    /// Idle sessions.
    Idle,
    /// Closed sessions.
    Close,
}

impl StatusFilter {
    /// The next filter in the `f` cycle.
    pub fn next(self) -> Self {
        match self {
            StatusFilter::All => StatusFilter::OpenOnly,
            StatusFilter::OpenOnly => StatusFilter::WaitingForInput,
            StatusFilter::WaitingForInput => StatusFilter::Working,
            StatusFilter::Working => StatusFilter::WaitingOnCommand,
            StatusFilter::WaitingOnCommand => StatusFilter::Idle,
            StatusFilter::Idle => StatusFilter::Close,
            StatusFilter::Close => StatusFilter::All,
        }
    }

    /// Label shown in the header.
    pub fn label(self) -> &'static str {
        match self {
            StatusFilter::All => "all",
            StatusFilter::OpenOnly => "open",
            StatusFilter::WaitingForInput => "waiting for input",
            StatusFilter::Working => "working",
            StatusFilter::WaitingOnCommand => "waiting on command",
            StatusFilter::Idle => "idle",
            StatusFilter::Close => "close",
        }
    }

    /// Whether `session` passes the filter.
    pub fn matches(self, session: &SessionSnapshot) -> bool {
        let kind = StatusKind::of_session(session);
        match self {
            StatusFilter::All => true,
            StatusFilter::OpenOnly => session.status.is_open(),
            StatusFilter::WaitingForInput => kind == StatusKind::WaitingForInput,
            StatusFilter::Working => kind == StatusKind::Working,
            StatusFilter::WaitingOnCommand => kind == StatusKind::WaitingOnCommand,
            StatusFilter::Idle => kind == StatusKind::Idle,
            StatusFilter::Close => kind == StatusKind::Close,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::SessionBuilder;
    use panoptes_dash_protocol::{SessionStatus, WaitingKind};
    use rstest::rstest;

    #[test]
    fn sort_mode_toggles_and_labels() {
        assert_eq!(SortMode::Stable.toggle(), SortMode::Priority);
        assert_eq!(SortMode::Priority.toggle(), SortMode::Stable);
        assert_eq!(SortMode::Stable.label(), "stable");
        assert_eq!(SortMode::Priority.label(), "priority");
    }

    #[test]
    fn status_filter_cycles_through_every_filter_with_labels() {
        let expected = [
            (StatusFilter::All, "all"),
            (StatusFilter::OpenOnly, "open"),
            (StatusFilter::WaitingForInput, "waiting for input"),
            (StatusFilter::Working, "working"),
            (StatusFilter::WaitingOnCommand, "waiting on command"),
            (StatusFilter::Idle, "idle"),
            (StatusFilter::Close, "close"),
        ];
        let mut filter = StatusFilter::All;
        for (exp_filter, exp_label) in expected {
            assert_eq!((filter, filter.label()), (exp_filter, exp_label));
            filter = filter.next();
        }
        assert_eq!(filter, StatusFilter::All);
    }

    #[rstest]
    #[case::waiting(SessionStatus::WaitingForInput, None)]
    #[case::working(SessionStatus::Working, None)]
    #[case::waiting_on_command(SessionStatus::Working, Some(WaitingKind::Command))]
    #[case::idle(SessionStatus::Idle, None)]
    #[case::close(SessionStatus::Close, None)]
    fn status_filter_matching(
        #[case] status: SessionStatus,
        #[case] waiting_kind: Option<WaitingKind>,
    ) {
        let mut session = SessionBuilder::new("s").status(status).build();
        session.waiting_kind = waiting_kind;
        let is_cmd = status == SessionStatus::Working && waiting_kind == Some(WaitingKind::Command);
        assert!(StatusFilter::All.matches(&session));
        assert_eq!(StatusFilter::OpenOnly.matches(&session), status.is_open());
        assert_eq!(
            StatusFilter::WaitingForInput.matches(&session),
            status == SessionStatus::WaitingForInput
        );
        assert_eq!(
            StatusFilter::Working.matches(&session),
            status == SessionStatus::Working && !is_cmd
        );
        assert_eq!(StatusFilter::WaitingOnCommand.matches(&session), is_cmd);
        assert_eq!(
            StatusFilter::Idle.matches(&session),
            status == SessionStatus::Idle
        );
        assert_eq!(
            StatusFilter::Close.matches(&session),
            status == SessionStatus::Close
        );
    }
}
