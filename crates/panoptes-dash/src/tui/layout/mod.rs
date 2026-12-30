//! The layout step: everything computed from the terminal size before drawing.
//!
//! [`update`] is the only place that writes layout results back into the [`App`]: the
//! selection's index (derived from its anchored session), the tile rectangles, the grid scroll,
//! the scroll ranges of the detail view and the help overlay, and the cached wraps. Widgets then
//! render from the returned [`FrameLayout`] and the app without mutating anything.

pub mod centered;
pub mod detail;
pub mod graph;
pub mod grid_rect;
pub mod help;
pub mod navigation;
pub mod scene;
pub mod scroll;

use super::app::App;
use super::help::{error_lines, lines, sections};
use super::keymap::{DASHBOARD, Placement, hints};
use super::state::{ActiveTab, HelpPage, Modal, find_session};
use super::theme::Theme;
use super::widgets::detail::detail_hints;
use super::widgets::footer::{footer_message, quota_row_count};
use super::widgets::hint_area::{HintArea, Message};
use super::widgets::summary_bar::resolved_summary_lines;
use crate::format::ClockZone;
use crate::group_summaries::MAX_SUMMARY_LINES;
use detail::DetailLayout;
use help::HelpFrame;
use panoptes_dash_protocol::SessionSnapshot;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use scene::{DashboardScene, build_scene, grid_columns};

/// Smallest terminal that still has room for a long message above the key hints.
const MIN_HEIGHT_FOR_MESSAGE: u16 = 16;

/// The six horizontal regions of the dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenAreas {
    /// Title and counters.
    pub header: Rect,
    /// Group tabs.
    pub tabs: Rect,
    /// Control-plane summary header for the active group (empty without a control plane).
    pub summary: Rect,
    /// The search, while there is one.
    pub search: Rect,
    /// Tile grid (or empty state).
    pub body: Rect,
    /// Key hints and notices.
    pub footer: Rect,
}

impl ScreenAreas {
    /// Splits the terminal area, sizing the summary bar to fit `summary_lines` bullet lines (no
    /// rows for none),
    /// giving the search a line when `searching`, and giving the footer `hint_rows` for the key
    /// hints and the current message, and extra rows for remaining quotas when available.
    pub fn split(
        area: Rect,
        summary_lines: usize,
        searching: bool,
        quota_lines: usize,
        hint_rows: u16,
    ) -> Self {
        let quota_rows = if area.height < 6 {
            0
        } else {
            u16::try_from(quota_lines).unwrap_or(0)
        };
        let hint_rows = if area.height < MIN_HEIGHT_FOR_MESSAGE {
            1
        } else {
            hint_rows
        };
        let footer_height = hint_rows.saturating_add(quota_rows);
        let summary_height = if area.height < 10 || summary_lines == 0 {
            0
        } else {
            let lines = u16::try_from(summary_lines.min(MAX_SUMMARY_LINES)).unwrap_or(1);
            let desired = lines.saturating_add(2);
            let max_allowed = area.height.saturating_sub(13 + footer_height).max(3);
            desired.min(max_allowed)
        };
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(2),
                Constraint::Length(2),
                Constraint::Length(summary_height),
                Constraint::Length(u16::from(searching)),
                Constraint::Min(1),
                Constraint::Length(footer_height),
            ])
            .split(area);
        Self {
            header: chunks[0],
            tabs: chunks[1],
            summary: chunks[2],
            search: chunks[3],
            body: chunks[4],
            footer: chunks[5],
        }
    }
}

/// Number of content lines needed by the summary bar for the active tab: none without a control
/// plane, which is who writes the summary.
fn active_summary_lines(app: &App) -> usize {
    let ActiveTab::TabGroup(group) = &app.active_tab else {
        return 0;
    };
    if app.tab_groups.control_plane_for(group).is_none() {
        return 0;
    }
    resolved_summary_lines(
        &app.active_tab,
        &app.tab_groups,
        &app.group_summaries,
        &app.state.sessions,
    )
    .map_or(1, |lines| lines.len().max(1))
}

/// Rows the footer needs for its key hints and the current message.
fn footer_hint_rows(app: &App, width: u16) -> u16 {
    let theme = Theme::default();
    let entries = hints(DASHBOARD, Placement::Footer, |_| false);
    let more = app.error_hints();
    HintArea {
        hints: &entries,
        message: footer_message(
            app.notice.as_ref(),
            &app.state.errors,
            &app.info.startup_warnings,
            &more,
            app.now_ms,
            &theme,
        ),
        theme: &theme,
    }
    .height(width)
}

/// The detail view of one frame.
#[derive(Debug, Clone)]
pub struct DetailFrame {
    /// Session shown.
    pub session: SessionSnapshot,
    /// Areas of the modal.
    pub layout: DetailLayout,
}

/// Everything laid out for one frame.
#[derive(Debug, Clone)]
pub struct FrameLayout {
    /// Screen regions.
    pub screen: ScreenAreas,
    /// Sessions on the active tab, in display order.
    pub visible: Vec<SessionSnapshot>,
    /// Whether the trailing `+` "New Session" tile is shown in the grid.
    pub has_new_session: bool,
    /// Index of the selected tile (`0..visible.len()` for sessions, `visible.len()` for `+`).
    pub selected: usize,
    /// Tile layout of `visible` (empty when there is nothing to show).
    pub scene: DashboardScene,
    /// Detail view, when open and its session is known.
    pub detail: Option<DetailFrame>,
    /// Help overlay, when open.
    pub help: Option<HelpFrame>,
}

/// Lays out a frame of `area` and stores what navigation and scrolling need in `app`.
pub fn update(app: &mut App, area: Rect) -> FrameLayout {
    app.ensure_valid_active_tab();
    let quota_lines = quota_row_count(
        &app.state.quotas,
        app.state.quotas_updated_at_ms,
        ClockZone::Local,
        app.now_ms,
        area.width,
    );
    let screen = ScreenAreas::split(
        area,
        active_summary_lines(app),
        app.shows_search(),
        quota_lines,
        footer_hint_rows(app, area.width),
    );
    let visible = app.visible_sessions();
    let has_new_session = app.has_new_session_tile();
    app.selection.sync(&visible, has_new_session);
    app.grid.height = screen.body.height;

    let scene = if visible.is_empty() && !has_new_session {
        app.grid.clear();
        DashboardScene::default()
    } else {
        let selected = app.selection.index();
        let body = screen.body;
        let scene = build_scene(
            &app.state,
            &visible,
            grid_columns(body.width),
            body.width,
            selected,
            has_new_session,
        );
        app.grid
            .record(body.width, &visible, has_new_session, &scene.tile_rects);
        if !scene.bands.is_empty() && body.height > 0 && body.width > 0 {
            app.grid.scroll_y = scroll::follow_selection(
                app.grid.scroll_y,
                scene.tile_rects[selected],
                scene.total_height,
                body.height,
            );
        }
        scene
    };

    let detail = update_detail(app, area);
    let help = match &mut app.modal {
        Modal::Help(help) => {
            let page = help.page;
            let from_detail = help.behind.detail().is_some();
            Some(help::update(help, area, |width| match page {
                HelpPage::Keys => lines(&sections(from_detail), width),
                HelpPage::Errors => error_lines(
                    &app.state.errors,
                    &app.error_log,
                    &app.info.startup_warnings,
                    app.now_ms,
                    width,
                ),
            }))
        }
        _ => None,
    };
    FrameLayout {
        screen,
        selected: app.selection.index(),
        visible,
        has_new_session,
        scene,
        detail,
        help,
    }
}

/// Lays out the detail modal and clamps its scroll position.
fn update_detail(app: &mut App, area: Rect) -> Option<DetailFrame> {
    let show_tools = app.view.show_tools;
    let more = app.error_hints();
    let detail = app.modal.detail_mut()?;
    let session = find_session(&app.state, &detail.target)
        .unwrap_or(&detail.last_seen)
        .clone();
    let composing = detail.composer.is_some();
    let hint_rows = |width| {
        let theme = Theme::default();
        let entries = detail_hints(composing, |_| false);
        HintArea {
            hints: &entries,
            message: app
                .notice
                .as_ref()
                .and_then(|n| Message::of_notice(n, &more, app.now_ms, &theme)),
            theme: &theme,
        }
        .height(width)
    };
    let layout = DetailLayout::compute(
        area,
        &session,
        &app.state,
        detail.composer.as_mut(),
        hint_rows,
    );
    if let Some(body) = layout.body() {
        let rows = detail.transcript.line_count(
            &session,
            detail.conversation.as_ref(),
            detail.error.as_deref(),
            show_tools,
            usize::from(body.width),
        );
        let viewport = usize::from(body.height);
        detail.page_size = (viewport / 2).max(1);
        detail.max_scroll = rows.saturating_sub(viewport);
        detail.scroll =
            scroll::clamp_detail_scroll(detail.scroll, detail.max_scroll, detail.follow_tail);
        detail.transcript.show(detail.scroll, viewport);
    }
    Some(DetailFrame { session, layout })
}
