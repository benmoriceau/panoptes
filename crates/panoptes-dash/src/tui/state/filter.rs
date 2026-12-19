//! Status filter and sort order of the tile grid.

use panoptes_dash_protocol::SessionStatus;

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
    /// Working sessions.
    Working,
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
            StatusFilter::Working => StatusFilter::Idle,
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
            StatusFilter::Idle => "idle",
            StatusFilter::Close => "close",
        }
    }

    /// Whether a session with `status` passes the filter.
    pub fn matches(self, status: SessionStatus) -> bool {
        match self {
            StatusFilter::All => true,
            StatusFilter::OpenOnly => status.is_open(),
            StatusFilter::WaitingForInput => status == SessionStatus::WaitingForInput,
            StatusFilter::Working => status == SessionStatus::Working,
            StatusFilter::Idle => status == SessionStatus::Idle,
            StatusFilter::Close => status == SessionStatus::Close,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn status_filter_matching(
        #[values(
            SessionStatus::WaitingForInput,
            SessionStatus::Working,
            SessionStatus::Idle,
            SessionStatus::Close
        )]
        status: SessionStatus,
    ) {
        assert!(StatusFilter::All.matches(status));
        assert_eq!(StatusFilter::OpenOnly.matches(status), status.is_open());
        assert_eq!(
            StatusFilter::WaitingForInput.matches(status),
            status == SessionStatus::WaitingForInput
        );
        assert_eq!(
            StatusFilter::Working.matches(status),
            status == SessionStatus::Working
        );
        assert_eq!(
            StatusFilter::Idle.matches(status),
            status == SessionStatus::Idle
        );
        assert_eq!(
            StatusFilter::Close.matches(status),
            status == SessionStatus::Close
        );
    }
}
