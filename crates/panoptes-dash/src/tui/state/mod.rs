//! The pieces of the dashboard's state: view options, the anchored selection, the open modal
//! (dialogs and the detail view), notices, tabs and the text editor. [`App`](super::app::App)
//! owns them; the layout step writes only the view geometry ([`GridView`], detail scroll range,
//! cached wraps).

mod detail;
mod error_log;
mod filter;
mod help;
mod modal;
mod notice;
mod pending;
mod search;
mod selection;
mod tabs;
mod text_area;

pub use detail::{ComposerState, DetailState, LoadAnswer, LoadTicket};
pub use error_log::{ErrorLog, failures};
pub use filter::{SortMode, StatusFilter};
pub use help::{HelpPage, HelpState};
pub use modal::{
    AssignTabGroupState, AssignTarget, ConfirmDeleteTabGroupState, ConfirmHideState, Modal,
    ModelApplyMode, ModelList, NewSessionField, NewSessionState, NewTabGroupField,
    NewTabGroupState, RestartField, RestartSessionState, SelectModelField, SelectModelState,
};
pub use notice::{NOTICE_FAILURE_MS, NOTICE_LONG_MS, NOTICE_MS, NOTICE_SHORT_MS, Notice};
#[cfg(test)]
pub use pending::PENDING_ATTACHMENT_TTL_MS;
pub use pending::{PendingAttachment, PendingAttachments};
pub use search::{SearchQuery, SearchState};
pub use selection::Selection;
pub use tabs::{ActiveTab, TabSummary, neighbour_tab, numbered_tab, tab_index, tab_summaries};
pub use text_area::TextArea;

use crate::tab_groups::TabGroupStore;
use crate::tui::layout::grid_rect::GridRect;
use panoptes_dash_protocol::{DashboardState, SessionEndpoint, SessionSnapshot, SessionStatus};
use std::collections::HashSet;

/// What the user chose to see: filters, search, sort order and detail-view preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewOptions {
    /// Whether closed sessions are hidden.
    pub hide_closed: bool,
    /// Status filter.
    pub filter: StatusFilter,
    /// Text the sessions are searched for.
    pub search: SearchQuery,
    /// Tile order.
    pub sort: SortMode,
    /// Whether to show only sessions created through this app during this run.
    pub app_created_only: bool,
    /// Whether the detail view shows tool calls (kept across openings).
    pub show_tools: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            hide_closed: false,
            filter: StatusFilter::All,
            search: SearchQuery::default(),
            sort: SortMode::Stable,
            app_created_only: false,
            show_tools: true,
        }
    }
}

impl ViewOptions {
    /// Whether a session passes the closed-session, status, and app-created filters, and matches
    /// the search.
    pub fn passes(
        &self,
        session: &SessionSnapshot,
        app_created: &HashSet<SessionEndpoint>,
    ) -> bool {
        (!self.hide_closed || session.status.is_open())
            && self.filter.matches(session.status)
            && (!self.app_created_only || app_created.contains(&endpoint_of(session)))
            && self.search.matches(session)
    }
}

/// Sessions shown on `tab`, in display order.
pub fn visible_sessions(
    state: &DashboardState,
    view: &ViewOptions,
    tab: &ActiveTab,
    tab_groups: &TabGroupStore,
    app_created: &HashSet<SessionEndpoint>,
) -> Vec<SessionSnapshot> {
    let mut items: Vec<SessionSnapshot> = state
        .sessions
        .iter()
        .filter(|s| view.passes(s, app_created))
        .filter(|s| tab.contains(tab_groups.group_for(&s.agent_id, &s.session_id)))
        .cloned()
        .collect();
    if view.sort == SortMode::Priority {
        items.sort_by(|a, b| {
            a.status
                .cmp(&b.status)
                .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
    }
    items
}

/// Grid scroll and the tile geometry of the last laid-out frame (written by the layout step,
/// read by spatial navigation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GridView {
    /// Vertical scroll of the tile grid, in rows.
    pub scroll_y: u32,
    /// Width of the grid in the last frame (`None` before the first frame).
    pub width: Option<u16>,
    /// Rows of the grid on the screen in the last frame.
    pub height: u16,
    /// The sessions of the last frame's tiles, in visible order.
    pub tiles: Vec<SessionEndpoint>,
    /// Whether the last frame included the trailing `+` "New Session" tile.
    pub has_new_session: bool,
    /// Their rectangles, in grid coordinates (trailing entry is the `+` tile when present).
    pub rects: Vec<GridRect>,
}

impl GridView {
    /// Records the tiles of a frame laid out `width` columns wide.
    pub fn record(
        &mut self,
        width: u16,
        visible: &[SessionSnapshot],
        has_new_session: bool,
        rects: &[GridRect],
    ) {
        self.width = Some(width);
        self.tiles = visible.iter().map(endpoint_of).collect();
        self.has_new_session = has_new_session;
        self.rects = rects.to_vec();
    }

    /// Forgets the tiles (nothing visible) and scrolls back to the top.
    pub fn clear(&mut self) {
        self.scroll_y = 0;
        self.tiles.clear();
        self.has_new_session = false;
        self.rects.clear();
    }

    /// The recorded rectangles, if they were laid out for exactly `visible` and `has_new_session`.
    pub fn rects_for(
        &self,
        visible: &[SessionSnapshot],
        has_new_session: bool,
    ) -> Option<&[GridRect]> {
        let same = self.has_new_session == has_new_session
            && self.tiles.len() == visible.len()
            && self
                .tiles
                .iter()
                .zip(visible)
                .all(|(t, s)| t.agent_id == s.agent_id && t.session_id == s.session_id);
        same.then_some(self.rects.as_slice())
    }
}

/// Information shown in the header and footer that does not change while the dashboard runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppInfo {
    /// Poll interval shown in the header.
    pub interval_ms: u64,
    /// Warnings collected at startup, shown when nothing else needs the footer.
    pub startup_warnings: Vec<String>,
    /// Default working directory offered when starting a new session.
    pub default_cwd: Option<String>,
}

/// Looks a session up by endpoint.
pub fn find_session<'a>(
    state: &'a DashboardState,
    endpoint: &SessionEndpoint,
) -> Option<&'a SessionSnapshot> {
    state
        .sessions
        .iter()
        .find(|s| s.agent_id == endpoint.agent_id && s.session_id == endpoint.session_id)
}

/// Whether switching to `session` resumes it: it is closed, and its provider declares
/// `supports_resume_session`.
pub fn resumes_on_switch(state: &DashboardState, session: &SessionSnapshot) -> bool {
    session.status == SessionStatus::Close
        && state
            .providers
            .iter()
            .any(|p| p.agent_id == session.agent_id && p.supports_resume_session)
}

/// The endpoint identifying a session.
pub fn endpoint_of(session: &SessionSnapshot) -> SessionEndpoint {
    SessionEndpoint {
        agent_id: session.agent_id.clone(),
        session_id: session.session_id.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{
        AGENT_ID, CLOSED_ID, IDLE_ID, SessionBuilder, endpoint, sample_dashboard,
    };

    #[test]
    fn only_closed_sessions_of_resume_capable_providers_resume_on_switch() {
        let state = sample_dashboard();
        let closed = find_session(&state, &endpoint(CLOSED_ID)).unwrap();
        let idle = find_session(&state, &endpoint(IDLE_ID)).unwrap();
        assert_eq!(closed.agent_id, AGENT_ID);
        assert!(resumes_on_switch(&state, closed));
        assert!(!resumes_on_switch(&state, idle));

        let beta = SessionBuilder::new("beta-closed")
            .agent("agent-beta", "Agent Beta")
            .status(SessionStatus::Close)
            .build();
        let unknown = SessionBuilder::new("ghost-closed")
            .agent("ghost", "Ghost")
            .status(SessionStatus::Close)
            .build();
        assert!(!resumes_on_switch(&state, &beta));
        assert!(!resumes_on_switch(&state, &unknown));
    }

    fn statuses(sessions: &[SessionSnapshot]) -> Vec<SessionStatus> {
        sessions.iter().map(|s| s.status).collect()
    }

    fn visible(view: &ViewOptions, state: &DashboardState) -> Vec<SessionSnapshot> {
        visible_sessions(
            state,
            view,
            &ActiveTab::All,
            &TabGroupStore::new_in_memory(),
            &HashSet::new(),
        )
    }

    #[test]
    fn app_created_only_keeps_only_recorded_endpoints() {
        let state = sample_dashboard();
        let view = ViewOptions {
            app_created_only: true,
            ..ViewOptions::default()
        };
        assert!(visible(&view, &state).is_empty());

        let app_created = HashSet::from([endpoint(IDLE_ID)]);
        let shown = visible_sessions(
            &state,
            &view,
            &ActiveTab::All,
            &TabGroupStore::new_in_memory(),
            &app_created,
        );
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].session_id, IDLE_ID);
    }

    #[test]
    fn all_sessions_are_visible_by_default_in_stable_order() {
        assert_eq!(
            statuses(&visible(&ViewOptions::default(), &sample_dashboard())),
            [
                SessionStatus::WaitingForInput,
                SessionStatus::Working,
                SessionStatus::Idle,
                SessionStatus::Close,
            ]
        );
    }

    #[test]
    fn hide_closed_drops_closed_sessions() {
        let view = ViewOptions {
            hide_closed: true,
            ..ViewOptions::default()
        };
        assert_eq!(visible(&view, &sample_dashboard()).len(), 3);
    }

    #[test]
    fn status_filter_keeps_matching_sessions() {
        let view = ViewOptions {
            filter: StatusFilter::Working,
            ..ViewOptions::default()
        };
        assert_eq!(
            statuses(&visible(&view, &sample_dashboard())),
            [SessionStatus::Working]
        );
    }

    #[test]
    fn priority_sort_orders_by_status_then_recency() {
        let mut state = sample_dashboard();
        state.sessions.reverse();
        let view = ViewOptions {
            sort: SortMode::Priority,
            ..ViewOptions::default()
        };
        let sorted = visible(&view, &state);
        assert_eq!(sorted[0].status, SessionStatus::WaitingForInput);
        assert_eq!(sorted[3].status, SessionStatus::Close);
    }

    #[test]
    fn grid_rects_are_reused_only_for_the_same_tiles() {
        let state = sample_dashboard();
        let mut grid = GridView::default();
        let rects = vec![GridRect::new(0, 0, 1, 1); state.sessions.len()];
        grid.record(120, &state.sessions, false, &rects);
        assert_eq!(
            grid.rects_for(&state.sessions, false),
            Some(rects.as_slice())
        );
        assert_eq!(grid.rects_for(&state.sessions, true), None);
        let mut reordered = state.sessions.clone();
        reordered.swap(0, 1);
        assert_eq!(grid.rects_for(&reordered, false), None);
        grid.clear();
        assert_eq!(
            (grid.scroll_y, grid.rects_for(&[], false)),
            (0, Some(&[][..]))
        );
    }

    #[test]
    fn endpoint_round_trips_through_find_session() {
        let state = sample_dashboard();
        let found = find_session(&state, &endpoint_of(&state.sessions[2])).unwrap();
        assert_eq!(found.session_id, IDLE_ID);
        assert!(find_session(&state, &endpoint("gone")).is_none());
    }
}
