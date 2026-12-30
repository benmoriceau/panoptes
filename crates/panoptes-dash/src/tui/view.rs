//! Root screen: composes every widget of one frame from the laid-out [`FrameLayout`].

use super::app::App;
use super::keymap::{DASHBOARD, DashboardCommand, Placement, SEARCH, hints};
use super::layout::FrameLayout;
use super::state::{Modal, resumes_on_switch};
use super::theme::Theme;
use super::widgets::control_guard::ControlGuard;
use super::widgets::detail::DetailModal;
use super::widgets::empty_state::EmptyState;
use super::widgets::footer::{Footer, footer_message};
use super::widgets::header::HeaderBar;
use super::widgets::modals::{
    AssignTabGroupModal, ConfirmDeleteTabGroupModal, ConfirmHideModal, HelpModal, NewSessionModal,
    NewTabGroupModal, RestartSessionModal, SelectModelModal,
};
use super::widgets::search_bar::SearchBar;
use super::widgets::summary_bar::SummaryBar;
use super::widgets::tab_bar::TabBar;
use super::widgets::tile_grid::TileGrid;
use crate::format::ClockZone;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;

/// The whole dashboard: header, tabs, tiles, footer, and any open modal on top.
#[derive(Debug, Clone, Copy)]
pub struct DashboardScreen<'a> {
    /// The app (already updated by the layout step for this frame).
    pub app: &'a App,
    /// Layout of this frame.
    pub frame: &'a FrameLayout,
    /// Colours.
    pub theme: &'a Theme,
    /// Current time (relative ages, notice expiry).
    pub now_ms: u64,
    /// Time zone of clock displays.
    pub clock: ClockZone,
}

impl Widget for DashboardScreen<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let Self {
            app,
            frame,
            theme,
            now_ms,
            clock,
        } = self;
        let state = &app.state;
        let view = &app.view;
        let screen = &frame.screen;

        HeaderBar {
            state,
            filter: view.filter,
            sort: view.sort,
            app_created_only: view.app_created_only,
            interval_ms: app.info.interval_ms,
            clock,
            theme,
        }
        .render(screen.header, buf);

        let tabs = app.tab_summaries();
        let tab_hints = hints(DASHBOARD, Placement::TabBar, |_| false);
        TabBar {
            tabs: &tabs,
            active: app.active_tab_index(),
            hints: &tab_hints,
            theme,
        }
        .render(screen.tabs, buf);

        if screen.summary.height > 0 {
            SummaryBar {
                active_tab: &app.active_tab,
                tab_groups: &app.tab_groups,
                summaries: &app.group_summaries,
                sessions: &state.sessions,
                now_ms,
                theme,
            }
            .render(screen.summary, buf);
        }

        if app.shows_search() {
            let typing = match &app.modal {
                Modal::Search(search) => Some(search),
                _ => None,
            };
            let entries = if typing.is_some() {
                hints(SEARCH, Placement::Footer, |_| false)
            } else {
                hints(DASHBOARD, Placement::SearchBar, |_| false)
            };
            SearchBar {
                query: &view.search,
                typing,
                matching: frame.visible.len(),
                total: app.count_without_search(),
                hints: &entries,
                theme,
            }
            .render(screen.search, buf);
        }

        if frame.visible.is_empty() && !frame.has_new_session {
            EmptyState {
                tab: &app.active_tab,
                search: &view.search,
                filter: view.filter,
                hide_closed: view.hide_closed,
                app_created_only: view.app_created_only,
                theme,
            }
            .render(screen.body, buf);
        } else {
            TileGrid {
                scene: &frame.scene,
                sessions: &frame.visible,
                all_sessions: &state.sessions,
                providers: &state.providers,
                links: &state.links,
                groups: &app.tab_groups,
                selected: frame.selected,
                scroll_y: app.grid.scroll_y,
                spinner_frame: app.spinner_idx,
                now_ms,
                theme,
            }
            .render(screen.body, buf);
        }

        let selected_resumes = frame
            .visible
            .get(frame.selected)
            .is_some_and(|session| resumes_on_switch(state, session));
        let footer_hints = hints(DASHBOARD, Placement::Footer, |c| match c {
            DashboardCommand::ToggleClosed => view.hide_closed,
            DashboardCommand::ToggleAppCreated => view.app_created_only,
            DashboardCommand::SwitchTo => selected_resumes,
            _ => false,
        });
        let error_hints = app.error_hints();
        Footer {
            hints: &footer_hints,
            quotas: &state.quotas,
            quotas_updated_at_ms: state.quotas_updated_at_ms,
            clock,
            message: footer_message(
                app.notice.as_ref(),
                &state.errors,
                &app.info.startup_warnings,
                &error_hints,
                now_ms,
                theme,
            ),
            now_ms,
            theme,
        }
        .render(screen.footer, buf);

        let below_help = match &app.modal {
            Modal::Help(help) => &help.behind,
            open => open,
        };
        match below_help {
            // The search is typed into its bar above the grid.
            Modal::None | Modal::Search(_) | Modal::Help(_) => {}
            Modal::Detail(detail) => {
                if let Some(frame) = &frame.detail {
                    DetailModal {
                        frame,
                        detail,
                        state,
                        groups: &app.tab_groups,
                        show_tools: view.show_tools,
                        notice: app.notice.as_ref(),
                        error_hints: &error_hints,
                        now_ms,
                        spinner_frame: app.spinner_idx,
                        clock,
                        theme,
                    }
                    .render(area, buf);
                }
            }
            Modal::ConfirmHide(confirm) => ConfirmHideModal {
                session: &confirm.session,
                theme,
            }
            .render(area, buf),
            Modal::ConfirmDeleteTabGroup(confirm) => ConfirmDeleteTabGroupModal {
                state: confirm,
                theme,
            }
            .render(area, buf),
            Modal::AssignTabGroup(picker) => AssignTabGroupModal {
                state: picker,
                groups: &app.tab_groups,
                theme,
            }
            .render(area, buf),
            Modal::NewTabGroup(dialog) => NewTabGroupModal {
                state: dialog,
                theme,
            }
            .render(area, buf),
            Modal::NewSession(dialog) => NewSessionModal {
                state: dialog,
                theme,
            }
            .render(area, buf),
            Modal::RestartSession(dialog) => RestartSessionModal {
                state: dialog,
                theme,
            }
            .render(area, buf),
            Modal::SelectModel(dialog) => SelectModelModal {
                state: dialog,
                theme,
            }
            .render(area, buf),
        }

        if let (Modal::Help(help), Some(frame)) = (&app.modal, &frame.help) {
            HelpModal {
                frame,
                page: help.page,
                scroll: help.scroll,
                theme,
            }
            .render(area, buf);
        }

        ControlGuard.render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use crate::tab_groups::TabGroupStore;
    use crate::tui::action::Action;
    use crate::tui::app::App;
    use crate::tui::state::{
        ActiveTab, AppInfo, ComposerState, ConfirmHideState, DetailState, LoadTicket, Modal,
        NOTICE_MS, NewTabGroupState, Notice,
    };
    use crate::tui::test_support::{
        FIXED_NOW_MS, IDLE_ID, SessionBuilder, WAITING_ID, WORKING_ID, act, app, app_with,
        app_with_groups, conversation, dashboard, endpoint, key, link, message, open_detail, press,
        render_screen, render_screen_buffer, sample_dashboard, select, selected_id, type_text,
    };
    use crate::tui::theme::Theme;
    use crossterm::event::KeyCode;
    use panoptes_dash_core::display_text::is_unsafe_char;
    use panoptes_dash_protocol::{
        ConversationMessage, DashboardState, LinkDirection, MessageRole, SessionGroup,
    };

    use ratatui::style::Color;

    fn assert_contains_all(rendered: &str, needles: &[&str]) {
        for needle in needles {
            assert!(
                rendered.contains(needle),
                "missing {needle:?} in\n{rendered}"
            );
        }
    }

    #[test]
    fn dashboard_at_120x32_shows_every_status_title_id_and_cost() {
        let rendered = render_screen(&mut app(), 120, 32);
        insta::assert_snapshot!(rendered);
        assert_contains_all(
            &rendered,
            &[
                "waiting for input",
                "working",
                "idle",
                "close",
                "Build minesweeper CLI game",
                "Snake game CLI tool",
                "Audit security rules",
                "Multiplayer army attacks",
                WAITING_ID,
                WORKING_ID,
                "175.8k",
                "3.96M",
                "$4.34",
                "$5.46",
                "Est: $22.1",
                "s: Switch",
                "n: New",
                "/: Search",
                "x: Hide",
                "f: Filter",
                "o: Sort",
                "q: Quit",
                "?: Help",
            ],
        );
    }

    /// The terminal can be dark or light, so text has to be readable on both.
    #[test]
    fn no_screen_assumes_a_dark_or_a_light_background() {
        let theme = Theme::default();
        let on = |action| {
            let mut app = app_with(linked_triangle(), TabGroupStore::new_in_memory());
            act(&mut app, action);
            app
        };
        let mut conversing = on(Action::ComposeToSelected);
        type_text(&mut conversing, "hi");
        if let Some(detail) = conversing.modal.detail_mut() {
            let said = [
                MessageRole::User,
                MessageRole::Assistant,
                MessageRole::System,
            ]
            .map(|role| message(role, "Said something"));
            detail.conversation = Some(conversation(WAITING_ID, said.to_vec()));
        }
        for (screen, mut app) in [
            (
                "grid",
                app_with(linked_triangle(), TabGroupStore::new_in_memory()),
            ),
            ("conversation", conversing),
            ("help", on(Action::OpenHelp)),
            ("search", on(Action::OpenSearch)),
            ("group picker", on(Action::OpenAssignTabGroup)),
            ("new group", on(Action::OpenNewTabGroup)),
            ("new session", on(Action::OpenNewSession)),
            ("restart", on(Action::OpenRestartSession)),
            ("model", on(Action::OpenSelectModel)),
            ("hide", on(Action::RequestHide)),
        ] {
            for cell in &render_screen_buffer(&mut app, 120, 40).content {
                let highlighted = cell.bg == theme.accent;
                assert!(highlighted || cell.bg == Color::Reset, "{screen}: {cell:?}");
                let fixed = [Color::White, Color::Gray, Color::DarkGray, Color::Black];
                let readable = highlighted || cell.symbol() == " " || !fixed.contains(&cell.fg);
                assert!(readable, "{screen}: {cell:?}");
            }
        }
    }

    #[test]
    fn narrow_terminal_uses_a_single_column() {
        let rendered = render_screen(&mut app(), 70, 36);
        insta::assert_snapshot!(rendered);
        assert_contains_all(
            &rendered,
            &[
                "waiting for input",
                "Build minesweeper CLI game",
                "Snake game CLI tool",
                "175.8k/1M (18%)",
                "3.96M",
                "$4.34",
            ],
        );
    }

    fn linked_triangle() -> DashboardState {
        let mut state = sample_dashboard();
        for session in &mut state.sessions[..3] {
            session.group_id = Some("group-1".into());
        }
        state.sessions[2].peer_name = Some("workspace-bc".into());
        let links = vec![
            link(IDLE_ID, WAITING_ID, LinkDirection::SourceToTarget, 1),
            link(IDLE_ID, WORKING_ID, LinkDirection::SourceToTarget, 1),
            link(WAITING_ID, WORKING_ID, LinkDirection::Bidirectional, 3),
        ];
        state.links.clone_from(&links);
        state.groups = vec![SessionGroup {
            group_id: "group-1".into(),
            members: vec![
                endpoint(WAITING_ID),
                endpoint(WORKING_ID),
                endpoint(IDLE_ID),
            ],
            links,
            last_activity_ms: FIXED_NOW_MS,
        }];
        state
    }

    #[test]
    fn linked_sessions_render_as_a_cluster_with_connectors() {
        let mut app = app_with(linked_triangle(), TabGroupStore::new_in_memory());
        select(&mut app, 2);
        let rendered = render_screen(&mut app, 160, 32);
        insta::assert_snapshot!(rendered);
        assert_contains_all(
            &rendered,
            &[
                "Linked Group #1 · 3 sessions · 5 msgs",
                "┌",
                "┐",
                "▲",
                "▼",
                "◄",
                "3m",
                "1msg",
                "1m",
                "#1",
                "#2",
                "#3",
                "$4.34",
                "$5.46",
                "$0.75",
            ],
        );
    }

    #[test]
    fn cross_agent_panoptes_links_render_as_a_cluster_with_connectors() {
        use panoptes_dash_protocol::{SessionEndpoint, SessionLink};

        let mut state = sample_dashboard();
        state.sessions[0].agent_id = "claude-code".into();
        state.sessions[0].agent_display_name = "Claude Code".into();
        state.sessions[1].agent_id = "antigravity".into();
        state.sessions[1].agent_display_name = "Antigravity CLI".into();
        let link = SessionLink {
            source: SessionEndpoint {
                agent_id: "claude-code".into(),
                session_id: state.sessions[0].session_id.clone(),
            },
            target: SessionEndpoint {
                agent_id: "antigravity".into(),
                session_id: state.sessions[1].session_id.clone(),
            },
            direction: LinkDirection::Bidirectional,
            message_count: 4,
            last_message_summary: Some("Schema ready".into()),
            last_activity_ms: FIXED_NOW_MS,
        };
        state.links = vec![link.clone()];
        state.groups = vec![SessionGroup {
            group_id: format!("cluster:claude-code/{}", state.sessions[0].session_id),
            members: vec![link.source.clone(), link.target.clone()],
            links: vec![link],
            last_activity_ms: FIXED_NOW_MS,
        }];
        let mut app = app_with(state, TabGroupStore::new_in_memory());
        let rendered = render_screen(&mut app, 140, 28);
        assert_contains_all(
            &rendered,
            &[
                "Linked Group #1 · 2 sessions · 4 msgs",
                "Claude Code",
                "Antigravity CLI",
                "#1",
                "#2",
            ],
        );
    }

    #[test]
    fn detail_modal_shows_conversation_and_live_status() {
        let mut app = app();
        open_detail(&mut app, WAITING_ID);
        let detail = app.modal.detail_mut().unwrap();
        detail.set_conversation(conversation(
            WAITING_ID,
            vec![
                ConversationMessage {
                    timestamp_ms: Some(1_700_000_000_000),
                    ..message(MessageRole::User, "Create a minesweeper CLI game")
                },
                ConversationMessage {
                    timestamp_ms: Some(1_700_000_001_000),
                    label: Some("Write".into()),
                    ..message(MessageRole::Tool, "minesweeper.py")
                },
                ConversationMessage {
                    timestamp_ms: Some(1_700_000_002_000),
                    ..message(
                        MessageRole::Assistant,
                        "I built minesweeper.py and verified the tests.",
                    )
                },
            ],
        ));
        let rendered = render_screen(&mut app, 120, 36);
        insta::assert_snapshot!(rendered);
        assert_contains_all(
            &rendered,
            &[
                "Agent Alpha · Conversation",
                "You",
                "Create a minesweeper CLI game",
                "[Write] minesweeper.py",
                "I built minesweeper.py and verified the tests.",
                "waiting for your input",
                "$4.34",
                "[Last line]",
            ],
        );
    }

    #[test]
    fn scrolled_detail_shows_line_position_and_peers() {
        let mut state = sample_dashboard();
        state.links.push(link(
            WAITING_ID,
            WORKING_ID,
            LinkDirection::SourceToTarget,
            2,
        ));
        let mut app = app_with(state, TabGroupStore::new_in_memory());
        open_detail(&mut app, WAITING_ID);
        let detail = app.modal.detail_mut().unwrap();
        detail.follow_tail = false;
        let messages = (0..25)
            .map(|i| message(MessageRole::User, &format!("Message {i}")))
            .collect();
        detail.set_conversation(conversation(WAITING_ID, messages));
        let rendered = render_screen(&mut app, 160, 20);
        assert_contains_all(&rendered, &["[Line 1/", "Peers:"]);
    }

    #[test]
    fn a_kept_search_is_shown_above_its_results() {
        let mut app = app();
        press(&mut app, key(KeyCode::Char('/')));
        type_text(&mut app, "game");
        press(&mut app, key(KeyCode::Enter));
        insta::assert_snapshot!(render_screen(&mut app, 80, 24));
    }

    #[test]
    fn hide_confirmation_at_standard_size() {
        let mut app = app();
        app.modal = Modal::ConfirmHide(Box::new(ConfirmHideState {
            session: sample_dashboard().sessions[0].clone(),
        }));
        let rendered = render_screen(&mut app, 120, 32);
        insta::assert_snapshot!(rendered);
        assert_contains_all(
            &rendered,
            &[
                "Hide Session?",
                "Hide this session from the dashboard?",
                "Agent Alpha (minesweeper-b0)",
                "Build minesweeper CLI game",
                "Non-destructive: files and running processes stay untouched.",
                "[y/Enter] Confirm",
                "Cancel",
            ],
        );
    }

    #[test]
    fn hide_confirmation_at_compact_size() {
        let mut app = app();
        app.modal = Modal::ConfirmHide(Box::new(ConfirmHideState {
            session: sample_dashboard().sessions[0].clone(),
        }));
        let rendered = render_screen(&mut app, 40, 14);
        insta::assert_snapshot!(rendered);
        assert_contains_all(&rendered, &["Hide Session?", "Confirm", "Cancel"]);
    }

    fn empty_app() -> App {
        let info = AppInfo {
            interval_ms: 500,
            startup_warnings: vec!["warn-init".into()],
            default_cwd: None,
        };
        App::new(
            info,
            DashboardState::default(),
            TabGroupStore::new_in_memory(),
        )
    }

    #[test]
    fn empty_dashboard_with_active_notice() {
        let mut app = empty_app();
        app.notice = Some(Notice::info("Switched to peer", FIXED_NOW_MS, NOTICE_MS));
        let rendered = render_screen(&mut app, 160, 20);
        insta::assert_snapshot!(rendered);
        assert_contains_all(
            &rendered,
            &["No matching agent sessions", "Switched to peer", "500ms"],
        );
    }

    #[test]
    fn expired_notice_is_hidden() {
        let mut app = empty_app();
        app.notice = Some(Notice::info("Old notice", 0, 1));
        let rendered = render_screen(&mut app, 160, 20);
        assert!(!rendered.contains("Old notice"));
    }

    #[test]
    fn startup_warning_shows_when_there_is_no_notice() {
        let rendered = render_screen(&mut empty_app(), 160, 20);
        assert!(rendered.contains("warn-init"));
    }

    fn grouped_app() -> App {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Frontend").unwrap();
        groups.create_group("Backend").unwrap();
        groups
            .assign_session("agent-alpha", WAITING_ID, Some("Frontend"))
            .unwrap();
        app_with_groups(groups)
    }

    #[test]
    fn tab_bar_counts_and_tile_group_badge() {
        let rendered = render_screen(&mut grouped_app(), 120, 32);
        insta::assert_snapshot!(rendered);
        assert_contains_all(
            &rendered,
            &[
                "1: All (4)",
                "2: Ungrouped (3)",
                "3: Frontend (1)",
                "4: Backend (0)",
                "[Frontend]",
            ],
        );
    }

    #[test]
    fn narrow_terminal_falls_back_to_inline_badge_and_scrolls_tabs() {
        let mut app = grouped_app();
        app.tab_groups.create_group("ExtraLongGroup").unwrap();
        app.tab_groups.create_group("AnotherGroup").unwrap();
        app.set_active_tab(ActiveTab::TabGroup("Frontend".into()));
        let rendered = render_screen(&mut app, 38, 24);
        insta::assert_snapshot!(rendered);
        assert!(rendered.contains("[Frontend]"));
        assert!(rendered.contains('‹') || rendered.contains('›'));
    }

    #[test]
    fn detail_modal_shows_the_group() {
        let mut app = grouped_app();
        open_detail(&mut app, WAITING_ID);
        let rendered = render_screen(&mut app, 120, 32);
        assert!(rendered.contains("Group: [Frontend]"));
    }

    #[test]
    fn empty_group_tab_explains_itself() {
        let mut app = grouped_app();
        for provider in &mut app.state.providers {
            provider.supports_start_session = false;
        }
        app.tab_groups.create_group("EmptyTab").unwrap();
        app.set_active_tab(ActiveTab::TabGroup("EmptyTab".into()));
        let rendered = render_screen(&mut app, 120, 32);
        assert_contains_all(&rendered, &["No matching agent sessions", "EmptyTab"]);
    }

    #[test]
    fn empty_dashboard_with_launchable_providers_shows_plus_tile() {
        let mut state = sample_dashboard();
        state.sessions.clear();
        state.counts = Default::default();
        let mut app = app_with(state, TabGroupStore::new_in_memory());
        let rendered = render_screen(&mut app, 120, 24);
        assert_contains_all(
            &rendered,
            &["▶ New Session", "+ Start new session", "Agent Alpha"],
        );
    }

    #[test]
    fn app_only_mode_renders_header_badge_footer_toggle_and_only_app_created_tiles() {
        let mut app = app();
        app.app_created_sessions.insert(endpoint(WORKING_ID));
        press(&mut app, key(KeyCode::Char('a')));
        // Clear the transient notice so the 160-col footer shows the full toggle hint.
        app.notice = None;
        let rendered = render_screen(&mut app, 160, 24);
        assert_contains_all(
            &rendered,
            &["[app-only]", "1: All (1)", "Snake game CLI tool", "a: All"],
        );
        assert!(!rendered.contains("Build minesweeper CLI game"));
        assert!(!rendered.contains("Audit security rules"));
        assert!(!rendered.contains("Multiplayer army attacks"));
    }

    #[test]
    fn new_session_modal_renders_over_dashboard() {
        let mut app = app();
        press(&mut app, key(KeyCode::Char('+')));
        let rendered = render_screen(&mut app, 120, 32);
        assert_contains_all(
            &rendered,
            &[
                "+ Start New Session",
                "Agent Alpha",
                "Agent Beta",
                "Folder:",
            ],
        );
    }

    #[test]
    fn assign_dialog_offers_creating_a_group() {
        let mut app = app();
        press(&mut app, key(KeyCode::Char('g')));
        let rendered = render_screen(&mut app, 120, 32);
        assert_contains_all(&rendered, &["Assign Tile to Group", "+ Create new group"]);
    }

    #[test]
    fn new_group_dialog_shows_validation_errors() {
        let mut app = app();
        let mut dialog = NewTabGroupState::new(None, Vec::new(), None);
        dialog.editor.insert_str("All");
        dialog.error = Some(app.tab_groups.create_group("All").unwrap_err().to_string());
        app.modal = Modal::NewTabGroup(dialog);
        let rendered = render_screen(&mut app, 120, 32);
        assert_contains_all(&rendered, &["New Group", "reserved tab names"]);
    }

    #[test]
    fn composer_on_working_session_shows_queue_title_and_placeholder() {
        let mut app = app();
        // Opened on the working session while the first tile stays selected behind it.
        let mut detail = DetailState::new(&sample_dashboard().sessions[1], LoadTicket(0));
        detail.composer = Some(ComposerState::default());
        app.modal = Modal::Detail(Box::new(detail));
        let rendered = render_screen(&mut app, 120, 34);
        insta::assert_snapshot!(rendered);
        assert_contains_all(
            &rendered,
            &[
                "Send Instruction (queues into working session)",
                "Type follow-up instruction",
                "Enter: Send",
            ],
        );
    }

    #[test]
    fn detail_hints_and_error_notice() {
        let mut app = app();
        open_detail(&mut app, WAITING_ID);
        let rendered = render_screen(&mut app, 120, 34);
        assert!(rendered.contains("i/m: Message"));
        app.notice = Some(Notice::error(
            "Cannot send message: permission prompt",
            FIXED_NOW_MS,
            NOTICE_MS,
        ));
        let rendered = render_screen(&mut app, 120, 34);
        assert!(rendered.contains("permission prompt"));
    }

    #[test]
    fn without_a_control_plane_the_tiles_start_right_below_the_tabs() {
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Solo").unwrap();
        let mut app = app_with_groups(groups);
        for tab in [ActiveTab::All, ActiveTab::TabGroup("Solo".into())] {
            app.set_active_tab(tab);
            let rendered = render_screen(&mut app, 120, 32);
            assert!(!rendered.contains("Summary"), "{rendered}");
            assert_eq!(
                app.grid.height,
                32 - 4 - 1,
                "all but header, tabs and footer"
            );
        }
    }

    #[test]
    fn summary_header_lists_ongoing_actions_and_live_idle_worker_on_separate_lines() {
        use crate::group_summaries::GroupSummaryStore;
        use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot, SessionStatus};

        let mut state = sample_dashboard();
        let make_session = |id: &str, status: SessionStatus, title: &str| SessionSnapshot {
            agent_id: "antigravity".into(),
            agent_display_name: "Antigravity CLI".into(),
            session_id: id.into(),
            status,
            status_detail: None,
            pending_question: None,
            title: title.into(),
            cwd: Some("/tmp/project".into()),
            pid: Some(31_000),
            peer_name: None,
            group_id: None,
            started_at_ms: Some(FIXED_NOW_MS - 120_000),
            updated_at_ms: FIXED_NOW_MS - 10_000,
            usage: None,
            metadata: Default::default(),
        };
        state.sessions = vec![
            make_session(
                "2febb52f-0ef9-4405-a55a-ec3fb4a0593b",
                SessionStatus::Idle,
                "Register worker session with control plane",
            ),
            make_session(
                "bca9c5e6-e3b1-4575-aca5-0c24bb8f6509",
                SessionStatus::Working,
                "Register with panoptes control plane",
            ),
            make_session(
                "ccd74f8e-e8bb-4676-b4a5-2bc39b9241ff",
                SessionStatus::Working,
                "Initialize Test antigravity control plane",
            ),
        ];

        let cp = SessionEndpoint {
            agent_id: "antigravity".into(),
            session_id: "ccd74f8e-e8bb-4676-b4a5-2bc39b9241ff".into(),
        };
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Test antigravity").unwrap();
        groups
            .assign_session(
                "antigravity",
                "2febb52f-0ef9-4405-a55a-ec3fb4a0593b",
                Some("Test antigravity"),
            )
            .unwrap();
        groups
            .assign_session(
                "antigravity",
                "bca9c5e6-e3b1-4575-aca5-0c24bb8f6509",
                Some("Test antigravity"),
            )
            .unwrap();
        groups
            .set_control_plane("Test antigravity", Some(cp.clone()))
            .unwrap();

        let mut summaries = GroupSummaryStore::new_in_memory();
        summaries
            .set(
                "Test antigravity",
                "Worker bca9c5e6 adding -n/--count CLI option to triple-word; checking 2febb52f status",
                FIXED_NOW_MS - 23_000,
                Some(cp),
            )
            .unwrap();

        let mut app = App::with_summaries(
            AppInfo {
                interval_ms: 1000,
                startup_warnings: Vec::new(),
                default_cwd: None,
            },
            state,
            groups,
            summaries,
        );
        app.set_active_tab(ActiveTab::TabGroup("Test antigravity".into()));

        let rendered = render_screen(&mut app, 120, 32);
        assert_contains_all(
            &rendered,
            &[
                "Summary · ★ Test antigravity",
                "• Worker bca9c5e6 adding -n/--count CLI option to triple-word; checking 2febb52f status",
                "• Idle: 2febb52f",
            ],
        );
    }

    #[test]
    fn summary_header_shows_each_non_idle_worker_even_when_persisted_summary_is_stale_idle() {
        use crate::group_summaries::GroupSummaryStore;
        use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot, SessionStatus};

        let mut state = sample_dashboard();
        let make_session = |id: &str, status: SessionStatus, title: &str| SessionSnapshot {
            agent_id: "antigravity".into(),
            agent_display_name: "Antigravity CLI".into(),
            session_id: id.into(),
            status,
            status_detail: None,
            pending_question: None,
            title: title.into(),
            cwd: Some("/tmp/project".into()),
            pid: Some(31_000),
            peer_name: None,
            group_id: None,
            started_at_ms: Some(FIXED_NOW_MS - 3_600_000),
            updated_at_ms: FIXED_NOW_MS - 5_000,
            usage: None,
            metadata: Default::default(),
        };
        state.sessions = vec![
            make_session(
                "2febb52f-0ef9-4405-a55a-ec3fb4a0593b",
                SessionStatus::Working,
                "Register worker session with control plane",
            ),
            make_session(
                "bca9c5e6-e3b1-4575-aca5-0c24bb8f6509",
                SessionStatus::Working,
                "Register with panoptes control plane",
            ),
            make_session(
                "ccd74f8e-e8bb-4676-b4a5-2bc39b9241ff",
                SessionStatus::Working,
                "Initialize Test antigravity control plane",
            ),
        ];

        let cp = SessionEndpoint {
            agent_id: "antigravity".into(),
            session_id: "ccd74f8e-e8bb-4676-b4a5-2bc39b9241ff".into(),
        };
        let mut groups = TabGroupStore::new_in_memory();
        groups.create_group("Test antigravity").unwrap();
        groups
            .assign_session(
                "antigravity",
                "2febb52f-0ef9-4405-a55a-ec3fb4a0593b",
                Some("Test antigravity"),
            )
            .unwrap();
        groups
            .assign_session(
                "antigravity",
                "bca9c5e6-e3b1-4575-aca5-0c24bb8f6509",
                Some("Test antigravity"),
            )
            .unwrap();
        groups
            .set_control_plane("Test antigravity", Some(cp.clone()))
            .unwrap();

        let mut summaries = GroupSummaryStore::new_in_memory();
        summaries
            .set(
                "Test antigravity",
                "• Idle; bca9c5e6 added -n/--count & --help to triple-word",
                FIXED_NOW_MS - 3_600_000,
                Some(cp),
            )
            .unwrap();

        let mut app = App::with_summaries(
            AppInfo {
                interval_ms: 1000,
                startup_warnings: Vec::new(),
                default_cwd: None,
            },
            state,
            groups,
            summaries,
        );
        app.set_active_tab(ActiveTab::TabGroup("Test antigravity".into()));

        let rendered = render_screen(&mut app, 120, 32);
        assert_contains_all(
            &rendered,
            &[
                "Summary · ★ Test antigravity",
                "• 2febb52f: working — Register worker session with control plane",
                "• bca9c5e6: working — Register with panoptes control plane",
                "• Idle: none",
            ],
        );
    }

    #[test]
    fn footer_renders_remaining_quotas_alongside_shortcuts_when_available() {
        use panoptes_dash_protocol::{ProviderQuota, QuotaWindow};

        let mut state = sample_dashboard();
        state.quotas_updated_at_ms = Some(FIXED_NOW_MS);
        state.quotas = vec![
            ProviderQuota {
                agent_id: "claude-code".into(),
                label: "Claude".into(),
                session: Some(QuotaWindow {
                    remaining_percent: 91.0,
                    resets_at_ms: None,
                }),
                weekly: Some(QuotaWindow {
                    remaining_percent: 74.0,
                    resets_at_ms: None,
                }),
                updated_at_ms: Some(FIXED_NOW_MS),
            },
            ProviderQuota {
                agent_id: "antigravity".into(),
                label: "Antigravity (Gemini)".into(),
                session: Some(QuotaWindow {
                    remaining_percent: 99.0,
                    resets_at_ms: None,
                }),
                weekly: Some(QuotaWindow {
                    remaining_percent: 95.0,
                    resets_at_ms: None,
                }),
                updated_at_ms: Some(FIXED_NOW_MS),
            },
        ];
        let mut app = app_with(state, TabGroupStore::new_in_memory());
        let rendered = render_screen(&mut app, 120, 32);
        assert_contains_all(
            &rendered,
            &[
                "Quota",
                "Claude: Session █████ 91% · Weekly ████░ 74%",
                "Antigravity (Gemini): Session █████ 99% · Weekly █████ 95%",
                "Updated 22:15:00",
                "q: Quit",
                "hjkl: Move",
            ],
        );
    }

    /// Text as it would be if it reached the app without being cleaned by the engine.
    const HOSTILE: &str = "a\x1b]52;c;ZXZpbA==\x07b\u{9b}2Jc\x7fd\u{202E}e\u{200B}";

    #[test]
    fn unsafe_characters_never_reach_the_terminal() {
        let mut state = sample_dashboard();
        let session = &mut state.sessions[0];
        session.title = HOSTILE.into();
        session.agent_display_name = HOSTILE.into();
        session.status_detail = Some(HOSTILE.into());
        session.peer_name = Some(HOSTILE.into());
        session.cwd = Some(HOSTILE.into());
        let id = session.session_id.clone();
        state.errors = vec![HOSTILE.into()];
        let mut app = app_with(state, TabGroupStore::new_in_memory());

        let grid = render_screen(&mut app, 160, 48);
        assert!(
            !grid.chars().any(|c| is_unsafe_char(c) && c != '\n'),
            "{grid:?}"
        );

        open_detail(&mut app, &id);
        app.notice = Some(Notice::info(HOSTILE, FIXED_NOW_MS, NOTICE_MS));
        let messages = vec![message(MessageRole::Assistant, HOSTILE)];
        let detail = app.modal.detail_mut().unwrap();
        detail.set_conversation(conversation(&id, messages));
        let detail = render_screen(&mut app, 160, 48);
        assert!(
            !detail.chars().any(|c| is_unsafe_char(c) && c != '\n'),
            "{detail:?}"
        );
        assert!(detail.contains("ZXZpbA=="), "{detail}");
    }

    #[test]
    fn footer_shows_only_key_hints_without_quotas() {
        let mut app = app_with(sample_dashboard(), TabGroupStore::new_in_memory());
        assert_eq!(app.state.quotas, Vec::new());

        let rendered = render_screen(&mut app, 120, 32);

        assert!(!rendered.contains("Quota"), "{rendered}");
        let last = rendered.lines().last().expect("the screen has rows");
        assert!(last.contains("q: Quit"), "{rendered}");
    }

    #[test]
    fn a_grid_taller_than_65535_rows_still_shows_the_selected_tile() {
        // One column of 9-row tiles: the last session starts at row 71,991.
        let last = 7_999;
        let sessions = (0..=last)
            .map(|i| SessionBuilder::new(&format!("sess-{i}")).build())
            .collect();
        let mut app = app_with(dashboard(sessions), TabGroupStore::new_in_memory());
        select(&mut app, last);
        let rendered = render_screen(&mut app, 80, 30);
        assert_eq!(app.grid.rects[last].y, 71_991);
        assert_contains_all(&rendered, &["ID: sess-7998", "ID: sess-7999"]);

        press(&mut app, key(KeyCode::Up));
        assert_eq!(selected_id(&app).as_deref(), Some("sess-7998"));
    }
}
