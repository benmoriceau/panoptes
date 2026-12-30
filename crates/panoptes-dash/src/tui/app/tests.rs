//! Behaviour of [`App::handle_event`] and [`App::update`], without a terminal.

use super::App;
use super::events::RELOAD_AFTER_SEND;
use crate::tab_groups::TabGroupStore;
use crate::tui::action::{Action, AppEvent, Effect};
use crate::tui::state::{
    ActiveTab, ComposerState, LoadTicket, Modal, NOTICE_LONG_MS, NOTICE_MS, Notice,
    PENDING_ATTACHMENT_TTL_MS, StatusFilter,
};
use crate::tui::test_support::{
    AGENT_ID, CLOSED_ID, FIXED_NOW_MS, IDLE_ID, SessionBuilder, WAITING_ID, WORKING_ID, act, app,
    app_with, app_with_groups, conversation, ctrl, dashboard, endpoint, key, message, open_detail,
    press, render_screen, sample_dashboard, sample_sessions, select, selected_id, type_text,
};
use crossterm::event::KeyCode;
use panoptes_dash_core::conversation::Conversation;
use panoptes_dash_protocol::{DashboardState, MessageRole, SessionEndpoint, SessionStatus};
use std::time::Duration;

fn handle(app: &mut App, event: AppEvent) -> Vec<Effect> {
    app.handle_event(event, FIXED_NOW_MS)
}

fn notice_text(app: &App) -> &str {
    app.notice.as_ref().map_or("", |n| n.text.as_str())
}

fn notice_is_error(app: &App) -> bool {
    app.notice.as_ref().is_some_and(Notice::is_error)
}

fn state_with(sessions: Vec<panoptes_dash_protocol::SessionSnapshot>) -> DashboardState {
    dashboard(sessions)
}

/// The conversation-load effect in `effects`, as `(target, ticket, delay)`.
fn loads(effects: &[Effect]) -> Vec<(SessionEndpoint, LoadTicket, Duration)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::LoadConversation {
                target,
                ticket,
                delay,
            } => Some((target.clone(), *ticket, *delay)),
            _ => None,
        })
        .collect()
}

fn loaded(app: &mut App, target: &SessionEndpoint, ticket: LoadTicket, text: &str) -> Vec<Effect> {
    let result = Ok(conversation(
        &target.session_id,
        vec![message(MessageRole::Assistant, text)],
    ));
    handle(
        app,
        AppEvent::ConversationLoaded {
            target: target.clone(),
            ticket,
            result,
        },
    )
}

fn shown_messages(app: &App) -> Vec<String> {
    app.modal
        .detail()
        .and_then(|d| d.conversation.as_ref())
        .map(|c: &Conversation| c.messages.iter().map(|m| m.content.clone()).collect())
        .unwrap_or_default()
}

/// Session ids that `effects` restart or switch to another model, in order.
fn acted_on(effects: &[Effect]) -> Vec<&str> {
    effects
        .iter()
        .map(|effect| match effect {
            Effect::RestartSession { target, .. } | Effect::SetModel { target, .. } => {
                target.session_id.as_str()
            }
            other => panic!("expected a restart or a model switch, got {other:?}"),
        })
        .collect()
}

// --- quit ---

#[test]
fn quit_returns_the_quit_effect() {
    assert_eq!(act(&mut app(), Action::Quit), [Effect::Quit]);
    assert_eq!(press(&mut app(), ctrl('c')), [Effect::Quit]);
}

// --- selection anchored to its session ---

#[test]
fn selection_stays_on_its_session_when_the_dashboard_reorders() {
    let mut app = app();
    select(&mut app, 2);
    assert_eq!(selected_id(&app).as_deref(), Some(IDLE_ID));
    let mut sessions = sample_sessions();
    sessions.reverse();
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    assert_eq!(selected_id(&app).as_deref(), Some(IDLE_ID));
    assert_eq!(app.selection.index(), 1);
}

#[test]
fn selection_stays_on_its_session_when_a_new_session_appears_before_it() {
    let mut app = app();
    select(&mut app, 1);
    let mut sessions = sample_sessions();
    sessions.insert(0, SessionBuilder::new("brand-new").build());
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    assert_eq!(selected_id(&app).as_deref(), Some(WORKING_ID));
}

#[test]
fn selection_keeps_its_position_when_its_session_disappears() {
    let mut app = app();
    select(&mut app, 1);
    let mut sessions = sample_sessions();
    sessions.remove(1);
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    assert_eq!(selected_id(&app).as_deref(), Some(IDLE_ID));
}

/// The dashboard is drawn before the first poll answers, when `+` is the only tile.
#[test]
fn the_first_session_is_selected_once_sessions_arrive_after_an_empty_frame() {
    let mut app = app_with(state_with(Vec::new()), TabGroupStore::new_in_memory());
    let shown = render_screen(&mut app, 100, 30);
    assert!(shown.contains("▶ New Session"), "{shown}");
    assert!(app.is_new_session_selected());

    // Far more sessions than fit on the screen.
    let sessions: Vec<_> = (0..40)
        .map(|n| SessionBuilder::new(&format!("session-{n:02}")).build())
        .collect();
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    assert_eq!(selected_id(&app).as_deref(), Some("session-00"));
    let shown = render_screen(&mut app, 100, 30);
    assert!(shown.contains("▶ Agent Alpha"), "{shown}");
    assert_eq!(app.grid.scroll_y, 0, "the grid opens at the top");
}

/// With `+` as the only tile, an arrow key moves nowhere: it does not choose `+`.
#[test]
fn arrow_keys_on_an_empty_grid_do_not_hold_the_selection_on_the_new_session_tile() {
    let mut app = app_with(state_with(Vec::new()), TabGroupStore::new_in_memory());
    for code in [KeyCode::Down, KeyCode::Right, KeyCode::Up, KeyCode::Left] {
        render_screen(&mut app, 100, 30);
        press(&mut app, key(code));
    }
    handle(&mut app, AppEvent::StateUpdated(sample_dashboard()));
    assert_eq!(selected_id(&app).as_deref(), Some(WAITING_ID));
}

#[test]
fn a_user_who_moved_to_the_new_session_tile_stays_there() {
    let mut app = app();
    render_screen(&mut app, 100, 30);
    press(&mut app, key(KeyCode::Down));
    press(&mut app, key(KeyCode::Down));
    assert!(app.is_new_session_selected());

    let mut more = sample_sessions();
    more.insert(0, SessionBuilder::new("brand-new").build());
    let fewer = sample_sessions().split_off(3);
    // Sessions appear, change, leave altogether and come back.
    for sessions in [more, fewer, Vec::new(), sample_sessions()] {
        handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
        render_screen(&mut app, 100, 30);
        assert!(app.is_new_session_selected());
    }
}

#[test]
fn a_session_arriving_on_an_empty_group_tab_is_selected() {
    let mut store = TabGroupStore::new_in_memory();
    store.create_group("Ops").unwrap();
    let mut app = app_with_groups(store);
    // The choice of `+` on one tab does not carry over to another one.
    select(&mut app, 4);
    assert!(app.is_new_session_selected());
    app.set_active_tab(ActiveTab::TabGroup("Ops".into()));
    render_screen(&mut app, 100, 30);
    assert!(app.is_new_session_selected());

    app.tab_groups
        .assign_session(AGENT_ID, IDLE_ID, Some("Ops"))
        .unwrap();
    handle(&mut app, AppEvent::StateUpdated(sample_dashboard()));
    assert_eq!(selected_id(&app).as_deref(), Some(IDLE_ID));
}

/// When the last session of the grid leaves, `+` takes its position, but the user did not go there.
#[test]
fn losing_the_last_session_selects_the_one_before_it() {
    let mut app = app();
    select(&mut app, 3);
    let mut sessions = sample_sessions();
    sessions.pop();
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    assert_eq!(selected_id(&app).as_deref(), Some(IDLE_ID));

    handle(&mut app, AppEvent::StateUpdated(state_with(Vec::new())));
    render_screen(&mut app, 100, 30);
    assert!(app.is_new_session_selected());
    handle(&mut app, AppEvent::StateUpdated(sample_dashboard()));
    assert_eq!(selected_id(&app).as_deref(), Some(WAITING_ID));
}

#[test]
fn actions_apply_to_the_anchored_session_even_before_a_redraw() {
    let mut app = app();
    select(&mut app, 0);
    let mut sessions = sample_sessions();
    sessions.rotate_left(1);
    // The new state arrives; no frame is drawn before the key.
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    let effects = act(&mut app, Action::SwitchToSelected);
    assert!(matches!(
        &effects[..],
        [Effect::SwitchSession { session, .. }] if session.session_id == WAITING_ID
    ));
}

#[test]
fn moving_the_selection_follows_the_grid() {
    let mut app = app();
    press(&mut app, key(KeyCode::Right));
    assert_eq!(selected_id(&app).as_deref(), Some(WORKING_ID));
    press(&mut app, key(KeyCode::Down));
    assert_eq!(app.selection.index(), 3);
}

#[test]
fn moving_on_an_empty_tab_does_nothing() {
    let mut app = app();
    handle(&mut app, AppEvent::StateUpdated(DashboardState::default()));
    press(&mut app, key(KeyCode::Right));
    assert_eq!(app.selection.index(), 0);
    assert_eq!(selected_id(&app), None);
}

#[test]
fn deleted_active_tab_group_falls_back_to_ungrouped() {
    let mut store = TabGroupStore::new_in_memory();
    store.create_group("Ops").unwrap();
    let mut app = app_with_groups(store);
    app.set_active_tab(ActiveTab::TabGroup("Ops".into()));
    app.tab_groups.delete_group("Ops").unwrap();
    handle(&mut app, AppEvent::StateUpdated(sample_dashboard()));
    assert_eq!(app.active_tab, ActiveTab::Ungrouped);
}

// --- switch ---

#[test]
fn switch_targets_the_selected_session_and_reports_the_outcome() {
    let mut app = app();
    select(&mut app, 1);
    let effects = press(&mut app, key(KeyCode::Char('s')));
    let [Effect::SwitchSession { session, label }] = &effects[..] else {
        panic!("unexpected {effects:?}");
    };
    assert_eq!(
        (session.session_id.as_str(), label.as_str()),
        (WORKING_ID, "snake-c9")
    );
    assert_eq!(notice_text(&app), "Switching to snake-c9…");

    handle(
        &mut app,
        AppEvent::SwitchDone {
            label: "snake-c9".into(),
            result: Ok("iTerm2 /dev/ttys003".into()),
        },
    );
    assert_eq!(
        notice_text(&app),
        "Switched to snake-c9 (iTerm2 /dev/ttys003)"
    );
    assert!(!notice_is_error(&app));

    handle(
        &mut app,
        AppEvent::SwitchDone {
            label: "snake-c9".into(),
            result: Err("session is closed".into()),
        },
    );
    assert_eq!(notice_text(&app), "Switch failed: session is closed");
    assert!(notice_is_error(&app));
}

#[test]
fn switch_from_the_detail_view_targets_its_session_not_the_selection() {
    let mut app = app();
    open_detail(&mut app, WORKING_ID);
    select(&mut app, 2);
    let effects = press(&mut app, key(KeyCode::Char('s')));
    assert!(matches!(
        &effects[..],
        [Effect::SwitchSession { session, .. }] if session.session_id == WORKING_ID
    ));
}

#[test]
fn switch_from_the_detail_view_fails_once_its_session_is_gone() {
    let mut app = app();
    open_detail(&mut app, WORKING_ID);
    let mut sessions = sample_sessions();
    sessions.remove(1);
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    let effects = press(&mut app, key(KeyCode::Char('s')));
    assert!(effects.is_empty());
    assert_eq!(notice_text(&app), "Switch failed: session not found");
}

#[test]
fn switch_without_sessions_does_nothing() {
    let mut app = app();
    handle(&mut app, AppEvent::StateUpdated(DashboardState::default()));
    assert!(act(&mut app, Action::SwitchToSelected).is_empty());
}

// --- resume ---

#[test]
fn switch_on_a_closed_session_resumes_it_and_reports_the_outcome() {
    let mut app = app();
    select(&mut app, 3);
    let effects = press(&mut app, key(KeyCode::Char('s')));
    let [Effect::ResumeSession { target, label, .. }] = &effects[..] else {
        panic!("unexpected {effects:?}");
    };
    assert_eq!(target, &endpoint(CLOSED_ID));
    let label = label.clone();
    assert_eq!(notice_text(&app), format!("Resuming {label}…"));

    handle(
        &mut app,
        AppEvent::SessionResumed {
            label: label.clone(),
            result: Ok(panoptes_dash_protocol::ResumeSessionResult {
                ok: true,
                launch: Some("iTerm2 tab".into()),
            }),
        },
    );
    assert_eq!(notice_text(&app), format!("Resumed {label} (iTerm2 tab)"));
    assert!(!notice_is_error(&app));

    handle(
        &mut app,
        AppEvent::SessionResumed {
            label,
            result: Err("session is still running".into()),
        },
    );
    assert_eq!(notice_text(&app), "Resume failed: session is still running");
    assert!(notice_is_error(&app));
}

#[test]
fn switch_from_the_detail_view_of_a_closed_session_resumes_it() {
    let mut app = app();
    open_detail(&mut app, CLOSED_ID);
    let effects = press(&mut app, key(KeyCode::Char('s')));
    assert!(matches!(
        &effects[..],
        [Effect::ResumeSession { target, .. }] if *target == endpoint(CLOSED_ID)
    ));
}

#[test]
fn switch_on_a_closed_session_whose_provider_cannot_resume_is_refused() {
    let mut app = app();
    let beta_closed = SessionBuilder::new("beta-closed")
        .agent("agent-beta", "Agent Beta")
        .status(SessionStatus::Close)
        .build();
    handle(
        &mut app,
        AppEvent::StateUpdated(state_with(vec![beta_closed])),
    );
    let effects = act(&mut app, Action::SwitchToSelected);
    assert!(effects.is_empty(), "{effects:?}");
    assert!(notice_text(&app).contains("closed and Agent Beta cannot resume sessions"));
    assert!(notice_is_error(&app));
}

#[test]
fn switch_on_a_closed_session_of_an_unknown_provider_is_refused() {
    let mut app = app();
    let orphan = SessionBuilder::new("orphan")
        .agent("pushed-only", "Pushed")
        .status(SessionStatus::Close)
        .build();
    handle(&mut app, AppEvent::StateUpdated(state_with(vec![orphan])));
    assert!(act(&mut app, Action::SwitchToSelected).is_empty());
    assert!(notice_is_error(&app));
}

// --- hide (dismiss) ---

#[test]
fn hiding_asks_for_confirmation_and_cancel_keeps_the_session() {
    let mut app = app();
    select(&mut app, 2);
    assert!(press(&mut app, key(KeyCode::Char('x'))).is_empty());
    assert!(matches!(
        &app.modal,
        Modal::ConfirmHide(confirm) if confirm.session.session_id == IDLE_ID
    ));
    assert!(press(&mut app, key(KeyCode::Char('n'))).is_empty());
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn confirming_hides_the_session_it_was_asked_about() {
    let mut app = app();
    select(&mut app, 2);
    press(&mut app, key(KeyCode::Char('x')));
    // The grid changes under the dialog: the dialog's session is still the one hidden.
    let mut sessions = sample_sessions();
    sessions.reverse();
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    let effects = press(&mut app, key(KeyCode::Char('y')));
    assert_eq!(
        effects,
        [Effect::DismissSession {
            endpoint: endpoint(IDLE_ID),
            label: "sess-idl".into(),
        }]
    );
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn dismiss_result_is_reported() {
    let mut app = app();
    handle(
        &mut app,
        AppEvent::DismissDone {
            label: "snake-c9".into(),
            result: Ok(()),
        },
    );
    assert_eq!(notice_text(&app), "snake-c9 is hidden for this run");
    handle(
        &mut app,
        AppEvent::DismissDone {
            label: "snake-c9".into(),
            result: Err("the dashboard engine stopped".into()),
        },
    );
    assert_eq!(
        notice_text(&app),
        "Could not hide the session: the dashboard engine stopped"
    );
    assert!(notice_is_error(&app));
}

#[test]
fn hiding_without_sessions_opens_nothing() {
    let mut app = app();
    handle(&mut app, AppEvent::StateUpdated(DashboardState::default()));
    act(&mut app, Action::RequestHide);
    assert!(matches!(app.modal, Modal::None));
}

// --- paging ---

#[test]
fn home_end_and_page_keys_move_through_the_grid() {
    let sessions = (0..20)
        .map(|n| SessionBuilder::new(&format!("s{n:02}")).build())
        .collect();
    let mut app = app_with(state_with(sessions), TabGroupStore::new_in_memory());
    // Two columns; the grid shows three rows of tiles at once.
    render_screen(&mut app, 120, 40);
    let page = usize::from(app.grid.height / 9) * 2;
    assert_eq!(page, 6);

    press(&mut app, key(KeyCode::Right));
    for (code, expected) in [
        (KeyCode::PageDown, "s07"),
        (KeyCode::PageDown, "s13"),
        (KeyCode::PageUp, "s07"),
        (KeyCode::PageUp, "s01"),
        (KeyCode::PageUp, "s01"),
        (KeyCode::PageDown, "s07"),
        (KeyCode::Home, "s00"),
    ] {
        press(&mut app, key(code));
        let shown = render_screen(&mut app, 120, 40);
        assert_eq!(selected_id(&app).as_deref(), Some(expected), "{code:?}");
        assert!(shown.contains('▶'), "the grid follows {code:?}:\n{shown}");
    }

    press(&mut app, key(KeyCode::End));
    assert!(app.is_new_session_selected(), "`+` is the last tile");
    assert!(render_screen(&mut app, 120, 40).contains("▶ New Session"));
}

#[test]
fn page_keys_on_an_empty_grid_do_nothing() {
    let mut app = app();
    app.state.providers.clear();
    act(&mut app, Action::Search("nowhere".into()));
    for code in [
        KeyCode::Home,
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::PageDown,
    ] {
        assert!(press(&mut app, key(code)).is_empty());
        assert!(selected_id(&app).is_none());
    }
}

// --- help ---

#[test]
fn help_opens_over_the_grid_and_closes_back_to_it() {
    for close in [KeyCode::Char('?'), KeyCode::Esc, KeyCode::Char('q')] {
        let mut app = app();
        select(&mut app, 2);
        assert!(press(&mut app, key(KeyCode::Char('?'))).is_empty());
        assert!(matches!(app.modal, Modal::Help(_)));
        assert!(press(&mut app, key(KeyCode::Char('x'))).is_empty());
        assert!(matches!(app.modal, Modal::Help(_)), "help takes all keys");
        assert!(press(&mut app, key(close)).is_empty(), "{close:?} quits");
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(selected_id(&app).as_deref(), Some(IDLE_ID));
    }
}

/// The detail view goes on behind the overlay: what it loads or sends still reaches it.
#[test]
fn help_over_the_detail_view_returns_to_it() {
    let mut app = app();
    let effects = open_detail(&mut app, WORKING_ID);
    press(&mut app, key(KeyCode::Char('?')));
    assert!(matches!(app.modal, Modal::Help(_)));
    let (target, ticket, _) = loads(&effects).remove(0);
    loaded(&mut app, &target, ticket, "meanwhile");
    press(&mut app, key(KeyCode::Esc));
    let Modal::Detail(detail) = &app.modal else {
        panic!("the detail view closed too");
    };
    assert_eq!(detail.target.session_id, WORKING_ID);
    assert_eq!(shown_messages(&app), ["meanwhile"]);
}

// --- search ---

fn visible_ids(app: &App) -> Vec<String> {
    app.visible_sessions()
        .into_iter()
        .map(|s| s.session_id)
        .collect()
}

/// Types `text` into the search input, which stays open.
fn type_search(app: &mut App, text: &str) {
    press(app, key(KeyCode::Char('/')));
    type_text(app, text);
}

#[test]
fn search_filters_as_you_type_and_enter_keeps_it() {
    let mut app = app();
    assert!(press(&mut app, key(KeyCode::Char('/'))).is_empty());
    assert_eq!(app.visible_sessions().len(), 4, "nothing typed yet");

    type_text(&mut app, "S");
    assert_eq!(app.visible_sessions().len(), 4, "every id contains an s");
    type_text(&mut app, "nake");
    assert_eq!(visible_ids(&app), [WORKING_ID]);
    assert_eq!(selected_id(&app).as_deref(), Some(WORKING_ID));

    press(&mut app, key(KeyCode::Enter));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(visible_ids(&app), [WORKING_ID]);
    // The grid has the keys again, and `/` goes on from the kept search.
    press(&mut app, key(KeyCode::Char('/')));
    press(&mut app, key(KeyCode::Backspace));
    assert!(matches!(&app.modal, Modal::Search(s) if s.editor.text() == "Snak"));
}

/// Typing an id finds a session; `Esc` then shows the others again around it.
#[test]
fn esc_clears_the_search_and_keeps_the_session_found_selected() {
    for kept in [false, true] {
        let mut app = app();
        type_search(&mut app, "audit");
        if kept {
            press(&mut app, key(KeyCode::Enter));
        }
        assert!(press(&mut app, key(KeyCode::Esc)).is_empty());
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.visible_sessions().len(), 4);
        assert_eq!(selected_id(&app).as_deref(), Some(IDLE_ID));
        // Nothing left to clear: `Esc` changes nothing, and does not quit either.
        assert!(press(&mut app, key(KeyCode::Esc)).is_empty());
        assert_eq!(selected_id(&app).as_deref(), Some(IDLE_ID));
    }
}

#[test]
fn search_keeps_the_selected_session_while_it_matches() {
    let mut app = app();
    select(&mut app, 2);
    type_search(&mut app, "tmp");
    assert_eq!(selected_id(&app).as_deref(), Some(IDLE_ID));
    type_text(&mut app, " tool");
    assert_eq!(
        selected_id(&app).as_deref(),
        Some(WORKING_ID),
        "first match"
    );
}

#[test]
fn search_works_together_with_filter_tab_and_app_only_mode() {
    let mut store = TabGroupStore::new_in_memory();
    store.create_group("Core").unwrap();
    for id in [WAITING_ID, WORKING_ID] {
        store.assign_session(AGENT_ID, id, Some("Core")).unwrap();
    }
    let mut app = app_with_groups(store);
    // "game" and "cli" are in the titles of the waiting and the working session.
    type_search(&mut app, "game cli");
    press(&mut app, key(KeyCode::Enter));
    assert_eq!(visible_ids(&app), [WAITING_ID, WORKING_ID]);
    let counts: Vec<usize> = app.tab_summaries().iter().map(|tab| tab.count).collect();
    assert_eq!(counts, [2, 0, 2], "the tabs count the matches");

    act(&mut app, Action::JumpToTab(2));
    assert!(app.visible_sessions().is_empty());
    act(&mut app, Action::JumpToTab(3));
    app.view.filter = StatusFilter::Working;
    assert_eq!(visible_ids(&app), [WORKING_ID]);
    assert_eq!(app.count_without_search(), 1);

    app.app_created_sessions.insert(endpoint(WAITING_ID));
    act(&mut app, Action::ToggleAppCreated);
    assert!(app.visible_sessions().is_empty());
    app.view.filter = StatusFilter::All;
    assert_eq!(visible_ids(&app), [WAITING_ID]);
}

#[test]
fn paste_goes_to_the_search() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('/')));
    handle(&mut app, AppEvent::Paste(format!("{IDLE_ID}\n")));
    assert_eq!(visible_ids(&app), [IDLE_ID]);
}

/// The results are sessions only; without any, the empty state explains why.
#[test]
fn a_search_hides_the_plus_tile_and_explains_an_empty_grid() {
    let mut app = app();
    assert!(app.has_new_session_tile());
    type_search(&mut app, "nowhere");
    assert!(!app.has_new_session_tile());
    let shown = render_screen(&mut app, 100, 30);
    assert!(shown.contains("0 of 4 sessions"), "{shown}");
    assert!(
        shown.contains("No session in All matches the search \"nowhere\""),
        "{shown}"
    );
    assert!(shown.contains("Press Esc to clear the search"), "{shown}");

    press(&mut app, key(KeyCode::Esc));
    assert!(app.has_new_session_tile());
    assert_eq!(selected_id(&app).as_deref(), Some(WAITING_ID));
}

/// "All in tab" covers the sessions shown, so the dialogs say that the search limits them.
#[test]
fn bulk_dialogs_say_that_the_search_limits_them() {
    let mut app = app();
    type_search(&mut app, "game");
    press(&mut app, key(KeyCode::Enter));
    act(&mut app, Action::OpenRestartSession);
    press(&mut app, key(KeyCode::Right));
    let shown = render_screen(&mut app, 100, 30);
    assert!(
        shown.contains("All 2 eligible open sessions matching \"game\" in 'All'"),
        "{shown}"
    );
    let effects = press(&mut app, key(KeyCode::Enter));
    let restarted: Vec<&str> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::RestartSession { target, .. } => Some(target.session_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(restarted, [WAITING_ID, WORKING_ID]);

    act(&mut app, Action::Search("snake".into()));
    act(&mut app, Action::OpenRestartSession);
    press(&mut app, key(KeyCode::Right));
    let shown = render_screen(&mut app, 100, 30);
    assert!(
        shown.contains("No other open session matching \"snake\" in 'All' can be restarted"),
        "{shown}"
    );
}

// --- tab groups ---

#[test]
fn creating_a_tab_group_saves_and_reports_it() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('N')));
    type_text(&mut app, "Ops");
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(&effects[..], [Effect::SaveTabGroups(store)] if store.groups() == ["Ops"]));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(notice_text(&app), "Created group 'Ops'");
}

#[test]
fn invalid_tab_group_names_keep_the_dialog_open_with_the_error() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('N')));
    type_text(&mut app, "All");
    assert!(press(&mut app, key(KeyCode::Enter)).is_empty());
    let Modal::NewTabGroup(dialog) = &app.modal else {
        panic!("dialog closed");
    };
    assert!(dialog.error.as_deref().unwrap().contains("reserved"));
    assert!(press(&mut app, key(KeyCode::Esc)).is_empty());
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn assign_picker_creates_and_assigns_in_one_go() {
    let mut app = app();
    select(&mut app, 1);
    press(&mut app, key(KeyCode::Char('g')));
    press(&mut app, key(KeyCode::Char('N')));
    assert!(matches!(
        &app.modal,
        Modal::NewTabGroup(dialog) if dialog.assign_on_create.as_ref().unwrap().session_id == WORKING_ID
    ));
    type_text(&mut app, "Games");
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(effects.len(), 1);
    assert_eq!(
        app.tab_groups.group_for(AGENT_ID, WORKING_ID),
        Some("Games")
    );
    assert_eq!(
        notice_text(&app),
        "Created group 'Games' and assigned snake-c9"
    );
}

#[test]
fn assign_and_unassign_save_the_tab_groups() {
    let mut store = TabGroupStore::new_in_memory();
    store.create_group("Core").unwrap();
    let mut app = app_with_groups(store);
    select(&mut app, 1);
    press(&mut app, key(KeyCode::Char('g')));
    let effects = press(&mut app, key(KeyCode::Char('1')));
    assert!(matches!(&effects[..], [Effect::SaveTabGroups(_)]));
    assert_eq!(app.tab_groups.group_for(AGENT_ID, WORKING_ID), Some("Core"));
    assert_eq!(notice_text(&app), "Assigned snake-c9 to 'Core'");

    press(&mut app, key(KeyCode::Char('g')));
    let Modal::AssignTabGroup(picker) = &app.modal else {
        panic!("picker closed");
    };
    assert_eq!(picker.selected_idx, 1, "current tab group highlighted");
    press(&mut app, key(KeyCode::Char('u')));
    assert_eq!(app.tab_groups.group_for(AGENT_ID, WORKING_ID), None);
    assert_eq!(notice_text(&app), "Removed snake-c9 from group");
}

/// An app with the groups `Core` and `Ops`, on the `Core` tab, whose only tile (the working
/// session) has the group picker open with `Core` highlighted.
fn app_with_picker_on_core() -> App {
    let mut store = TabGroupStore::new_in_memory();
    store.create_group("Core").unwrap();
    store.create_group("Ops").unwrap();
    store
        .assign_session(AGENT_ID, WORKING_ID, Some("Core"))
        .unwrap();
    let mut app = app_with_groups(store);
    app.set_active_tab(ActiveTab::TabGroup("Core".into()));
    press(&mut app, key(KeyCode::Char('g')));
    app
}

#[test]
fn deleting_a_tab_group_from_the_picker_asks_first_and_returns_to_it() {
    let mut app = app_with_picker_on_core();
    assert!(press(&mut app, key(KeyCode::Char('D'))).is_empty());
    assert!(app.tab_groups.contains_group("Core"), "deleted unasked");
    assert!(matches!(
        &app.modal,
        Modal::ConfirmDeleteTabGroup(state) if state.name == "Core" && state.tile_count == 1
    ));

    let effects = press(&mut app, key(KeyCode::Char('y')));
    assert!(matches!(&effects[..], [Effect::SaveTabGroups(store)] if store.groups() == ["Ops"]));
    assert_eq!(
        notice_text(&app),
        "Deleted group 'Core' (1 moved to Ungrouped)"
    );
    assert_eq!(app.active_tab, ActiveTab::Ungrouped);
    let Modal::AssignTabGroup(picker) = &app.modal else {
        panic!("picker closed");
    };
    assert_eq!(picker.options, ["Ops"]);
    assert_eq!(picker.target.session_id, WORKING_ID);
}

#[test]
fn cancelling_a_delete_from_the_picker_returns_to_the_same_row() {
    for cancel in [KeyCode::Char('n'), KeyCode::Esc, KeyCode::Char('q')] {
        let mut app = app_with_picker_on_core();
        let Modal::AssignTabGroup(before) = app.modal.clone() else {
            panic!("no picker");
        };
        press(&mut app, key(KeyCode::Char('D')));
        assert!(matches!(app.modal, Modal::ConfirmDeleteTabGroup(_)));
        assert!(press(&mut app, key(cancel)).is_empty());
        assert!(
            matches!(&app.modal, Modal::AssignTabGroup(picker) if *picker == before),
            "after {cancel:?}"
        );
        assert!(app.tab_groups.contains_group("Core"));
        assert_eq!(app.active_tab, ActiveTab::TabGroup("Core".into()));
    }
}

#[test]
fn assign_without_a_selection_explains_itself() {
    let mut app = app();
    handle(&mut app, AppEvent::StateUpdated(DashboardState::default()));
    act(&mut app, Action::OpenAssignTabGroup);
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(notice_text(&app), "No session selected to assign");
}

#[test]
fn failed_tab_group_saves_are_reported() {
    let mut app = app();
    handle(&mut app, AppEvent::TabGroupsSaved(Ok(())));
    assert!(app.notice.is_none());
    handle(&mut app, AppEvent::TabGroupsSaved(Err("disk full".into())));
    assert_eq!(notice_text(&app), "Could not save tab groups: disk full");
    assert!(notice_is_error(&app));
}

#[test]
fn tab_actions_on_a_single_tab() {
    let mut app = app();
    act(&mut app, Action::NextTab);
    assert_eq!(app.active_tab, ActiveTab::Ungrouped);
    act(&mut app, Action::JumpToTab(1));
    assert_eq!(app.active_tab, ActiveTab::All);
}

// --- notices ---

#[test]
fn ticks_expire_notices_and_animate() {
    let mut app = app();
    app.notice = Some(Notice::info("hello", FIXED_NOW_MS, NOTICE_MS));
    app.handle_event(AppEvent::Tick, FIXED_NOW_MS + NOTICE_MS - 1);
    assert_eq!(notice_text(&app), "hello");
    assert_eq!(app.spinner_idx, 1);
    app.handle_event(AppEvent::Tick, FIXED_NOW_MS + NOTICE_MS);
    assert!(app.notice.is_none());
}

#[test]
fn notices_start_at_the_event_time() {
    let mut app = app();
    app.handle_event(
        AppEvent::DismissDone {
            label: "x".into(),
            result: Ok(()),
        },
        5_000,
    );
    assert_eq!(
        app.notice.as_ref().unwrap().expires_at_ms,
        5_000 + NOTICE_MS
    );
}

// --- errors ---

/// A failure too long for one row at 80 columns.
const PANE_GONE: &str = "could not focus the terminal: tmux: can't find pane %31 (tried tmux, \
                         iTerm2 and Terminal); is the session still attached to a client?";

fn switch_fails(app: &mut App) {
    let result = Err(PANE_GONE.to_string());
    let label = "snake-c9".to_string();
    assert!(handle(app, AppEvent::SwitchDone { label, result }).is_empty());
}

/// Everything on the screen, without the line breaks and borders.
fn read_screen(app: &mut App) -> String {
    let shown = render_screen(app, 80, 24);
    let words = shown.split([' ', '\n', '│', '║']).filter(|w| !w.is_empty());
    words.collect::<Vec<_>>().join(" ")
}

#[test]
fn a_failure_is_shown_in_full_and_can_be_read_again_later() {
    let mut app = app();
    switch_fails(&mut app);
    assert!(read_screen(&mut app).contains(PANE_GONE));

    app.handle_event(AppEvent::Tick, FIXED_NOW_MS + 14_999);
    assert!(app.notice.is_some(), "still there after 15 s at most");
    app.handle_event(AppEvent::Tick, FIXED_NOW_MS + 15_000);
    assert!(app.notice.is_none());
    assert!(!read_screen(&mut app).contains("can't find pane"));

    press(&mut app, key(KeyCode::Char('e')));
    assert!(read_screen(&mut app).contains(&format!("Switch failed: {PANE_GONE}")));
    press(&mut app, key(KeyCode::Esc));
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn a_failure_in_the_detail_view_is_shown_in_full_there() {
    let mut app = app();
    open_detail(&mut app, WORKING_ID);
    switch_fails(&mut app);
    insta::assert_snapshot!(render_screen(&mut app, 80, 24));

    press(&mut app, key(KeyCode::Char('e')));
    assert!(read_screen(&mut app).contains("Errors"));
    press(&mut app, key(KeyCode::Char('q')));
    assert_eq!(
        app.modal.detail().map(|d| d.target.session_id.as_str()),
        Some(WORKING_ID)
    );
}

#[test]
fn a_provider_error_can_be_read_after_it_is_over() {
    let mut app = app();
    let mut failing = sample_dashboard();
    failing.errors = vec!["ag: permission denied".into(), "beta: timed out".into()];
    handle(&mut app, AppEvent::StateUpdated(failing.clone()));
    act(&mut app, Action::OpenErrors);
    let shown = read_screen(&mut app);
    assert!(shown.contains("now ag: permission denied now beta: timed out"));

    failing.errors.remove(0);
    handle(&mut app, AppEvent::StateUpdated(failing));
    let shown = read_screen(&mut app);
    assert!(
        shown.contains("now beta: timed out just now ag: permission denied"),
        "{shown}"
    );
}

#[test]
fn a_provider_that_is_still_loading_is_not_an_error() {
    let mut app = app();
    let mut loading = sample_dashboard();
    loading.errors = vec![
        "claude-code: still loading sessions".into(),
        "ag: still loading links".into(),
    ];
    handle(&mut app, AppEvent::StateUpdated(loading));
    let footer = read_screen(&mut app);
    assert!(footer.contains("claude-code: still loading sessions"));
    assert!(!footer.contains("e: Errors"), "there is nothing to list");
    act(&mut app, Action::OpenErrors);
    let none = "No errors since the dashboard started";
    assert!(read_screen(&mut app).contains(none));

    handle(&mut app, AppEvent::StateUpdated(sample_dashboard()));
    assert!(app.error_log.is_empty());
    assert!(read_screen(&mut app).contains(none));
}

#[test]
fn a_loading_provider_does_not_hide_the_failure_of_another() {
    let mut app = app();
    let mut state = sample_dashboard();
    state.errors = vec![
        "claude-code: still loading sessions".into(),
        "ag: permission denied".into(),
    ];
    handle(&mut app, AppEvent::StateUpdated(state));
    assert_eq!(app.error_hints().len(), 1);
    act(&mut app, Action::OpenErrors);
    assert!(read_screen(&mut app).contains("now ag: permission denied"));
    handle(&mut app, AppEvent::StateUpdated(sample_dashboard()));
    let logged: Vec<&str> = app.error_log.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(logged, ["ag: permission denied"]);
}

#[test]
fn why_a_key_does_nothing_is_not_kept_as_an_error() {
    let mut app = app();
    act(&mut app, Action::RequestDeleteTabGroup);
    assert!(notice_is_error(&app));
    assert!(app.error_log.is_empty() && app.error_hints().is_empty());
    act(&mut app, Action::OpenErrors);
    assert!(read_screen(&mut app).contains("No errors since the dashboard started"));
}

#[test]
fn the_errors_key_is_offered_where_it_works() {
    let mut app = app();
    assert!(app.error_hints().is_empty(), "nothing to list");
    switch_fails(&mut app);
    assert_eq!(app.error_hints().len(), 1);
    open_detail(&mut app, WORKING_ID);
    assert_eq!(app.error_hints().len(), 1);
    act(&mut app, Action::OpenComposer);
    assert!(app.error_hints().is_empty(), "`e` is typed");
    app.modal = Modal::None;
    act(&mut app, Action::OpenSearch);
    assert!(app.error_hints().is_empty(), "`e` is typed");
}

// --- detail view and conversation loads ---

#[test]
fn opening_the_detail_view_loads_the_conversation() {
    let mut app = app();
    let effects = open_detail(&mut app, WORKING_ID);
    assert_eq!(
        loads(&effects),
        [(endpoint(WORKING_ID), LoadTicket(0), Duration::ZERO)]
    );
    assert_eq!(app.modal.detail().unwrap().target, endpoint(WORKING_ID));
    loaded(&mut app, &endpoint(WORKING_ID), LoadTicket(0), "hi");
    assert_eq!(shown_messages(&app), ["hi"]);
    assert!(press(&mut app, key(KeyCode::Esc)).is_empty());
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn enter_opens_the_selected_session_and_m_opens_its_composer() {
    let mut app = app();
    select(&mut app, 1);
    let effects = press(&mut app, key(KeyCode::Char('m')));
    assert_eq!(loads(&effects).len(), 1);
    assert!(app.modal.detail().unwrap().composer.is_some());
}

#[test]
fn composer_refuses_sessions_that_cannot_take_input() {
    let mut app = app();
    open_detail(&mut app, WAITING_ID);
    press(&mut app, key(KeyCode::Char('m')));
    assert!(app.modal.detail().unwrap().composer.is_none());
    assert!(notice_text(&app).starts_with("Cannot send message: session is waiting for input"));
}

#[test]
fn dashboard_updates_reload_the_open_conversation_one_at_a_time() {
    let mut app = app();
    open_detail(&mut app, WORKING_ID);
    // The first load is still in flight: updates queue one reload.
    for _ in 0..3 {
        let effects = handle(&mut app, AppEvent::StateUpdated(sample_dashboard()));
        assert!(loads(&effects).is_empty());
    }
    let effects = loaded(&mut app, &endpoint(WORKING_ID), LoadTicket(0), "first");
    assert_eq!(
        loads(&effects),
        [(endpoint(WORKING_ID), LoadTicket(1), Duration::ZERO)]
    );
    let effects = loaded(&mut app, &endpoint(WORKING_ID), LoadTicket(1), "second");
    assert!(effects.is_empty());
    assert_eq!(shown_messages(&app), ["second"]);
    // Nothing in flight: the next update reloads right away.
    let effects = handle(&mut app, AppEvent::StateUpdated(sample_dashboard()));
    assert_eq!(loads(&effects).len(), 1);
}

#[test]
fn stale_and_foreign_conversations_are_dropped() {
    let mut app = app();
    open_detail(&mut app, WORKING_ID); // ticket 0
    act(&mut app, Action::CloseModal);
    open_detail(&mut app, WORKING_ID); // ticket 1
    loaded(&mut app, &endpoint(WORKING_ID), LoadTicket(0), "old view");
    assert!(shown_messages(&app).is_empty());
    loaded(&mut app, &endpoint(IDLE_ID), LoadTicket(1), "other session");
    assert!(shown_messages(&app).is_empty());
    loaded(&mut app, &endpoint(WORKING_ID), LoadTicket(1), "current");
    assert_eq!(shown_messages(&app), ["current"]);
}

#[test]
fn load_errors_keep_the_last_conversation() {
    let mut app = app();
    open_detail(&mut app, WORKING_ID);
    loaded(&mut app, &endpoint(WORKING_ID), LoadTicket(0), "kept");
    handle(&mut app, AppEvent::StateUpdated(sample_dashboard()));
    handle(
        &mut app,
        AppEvent::ConversationLoaded {
            target: endpoint(WORKING_ID),
            ticket: LoadTicket(1),
            result: Err("provider down".into()),
        },
    );
    let detail = app.modal.detail().unwrap();
    assert_eq!(detail.error.as_deref(), Some("provider down"));
    assert_eq!(shown_messages(&app), ["kept"]);
}

#[test]
fn conversation_results_after_closing_are_ignored() {
    let mut app = app();
    open_detail(&mut app, WORKING_ID);
    act(&mut app, Action::CloseModal);
    assert!(loaded(&mut app, &endpoint(WORKING_ID), LoadTicket(0), "late").is_empty());
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn the_detail_view_keeps_showing_a_session_that_left() {
    let mut app = app();
    open_detail(&mut app, WORKING_ID);
    let mut sessions = sample_sessions();
    sessions[1].status = SessionStatus::Idle;
    handle(
        &mut app,
        AppEvent::StateUpdated(state_with(sessions.clone())),
    );
    assert_eq!(
        app.modal.detail().unwrap().last_seen.status,
        SessionStatus::Idle
    );
    sessions.remove(1);
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    let detail = app.modal.detail().unwrap();
    assert_eq!(detail.target, endpoint(WORKING_ID));
    assert_eq!(detail.last_seen.session_id, WORKING_ID);
}

#[test]
fn t_toggles_tool_calls() {
    let mut app = app();
    open_detail(&mut app, WORKING_ID);
    press(&mut app, key(KeyCode::Char('t')));
    assert!(!app.view.show_tools);
}

// --- composer ---

fn composing(app: &mut App, text: &str) {
    open_detail(app, WORKING_ID);
    press(app, key(KeyCode::Char('m')));
    type_text(app, text);
}

fn composer(app: &App) -> &ComposerState {
    app.modal.detail().unwrap().composer.as_ref().unwrap()
}

#[test]
fn composer_edits_and_pastes_into_the_draft() {
    let mut app = app();
    composing(&mut app, "Run");
    press(&mut app, key(KeyCode::Backspace));
    handle(
        &mut app,
        AppEvent::Paste("n tests\r\nthen\x1b[201~ report".into()),
    );
    assert_eq!(composer(&app).editor.text(), "Run tests\nthen[201~ report");
    press(&mut app, key(KeyCode::Esc));
    assert!(app.modal.detail().unwrap().composer.is_none());
    assert!(app.modal.detail().is_some(), "Esc closes only the composer");
}

#[test]
fn paste_goes_to_the_new_tab_group_name() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('N')));
    handle(&mut app, AppEvent::Paste("Back\nend".into()));
    let Modal::NewTabGroup(dialog) = &app.modal else {
        panic!("dialog closed");
    };
    assert_eq!(dialog.editor.text(), "Backend");
}

#[test]
fn sending_closes_the_composer_and_sends_to_the_detail_session() {
    let mut app = app();
    composing(&mut app, "Run tests");
    select(&mut app, 2);
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(
        effects,
        [Effect::SendMessage {
            target: endpoint(WORKING_ID),
            label: "snake-c9".into(),
            message: "Run tests".into(),
        }]
    );
    let detail = app.modal.detail().unwrap();
    assert!(detail.composer.is_none());
    assert_eq!(detail.unsent.as_deref(), Some("Run tests"));
    assert_eq!(notice_text(&app), "Sending message to snake-c9…");
}

#[test]
fn a_delivered_message_reloads_the_transcript_now_and_shortly_after() {
    let mut app = app();
    composing(&mut app, "Run tests");
    loaded(&mut app, &endpoint(WORKING_ID), LoadTicket(0), "before");
    press(&mut app, key(KeyCode::Enter));
    let effects = handle(
        &mut app,
        AppEvent::MessageSent {
            target: endpoint(WORKING_ID),
            label: "snake-c9".into(),
            result: Ok(Some("tmux %3".into())),
        },
    );
    assert_eq!(
        loads(&effects),
        [
            (endpoint(WORKING_ID), LoadTicket(1), Duration::ZERO),
            (endpoint(WORKING_ID), LoadTicket(2), RELOAD_AFTER_SEND),
        ]
    );
    assert_eq!(notice_text(&app), "Sent message to snake-c9 (tmux %3)");
    assert_eq!(
        app.notice.as_ref().unwrap().expires_at_ms,
        FIXED_NOW_MS + NOTICE_LONG_MS
    );
    assert_eq!(app.modal.detail().unwrap().unsent, None);
}

#[test]
fn a_failed_delivery_puts_the_message_back_into_the_composer() {
    let mut app = app();
    composing(&mut app, "Run tests");
    press(&mut app, key(KeyCode::Enter));
    let effects = handle(
        &mut app,
        AppEvent::MessageSent {
            target: endpoint(WORKING_ID),
            label: "snake-c9".into(),
            result: Err("delivery failed: pane not found".into()),
        },
    );
    assert!(effects.is_empty());
    assert_eq!(
        notice_text(&app),
        "Send failed: delivery failed: pane not found"
    );
    assert!(notice_is_error(&app));
    let composer = composer(&app);
    assert_eq!(composer.editor.text(), "Run tests");
    assert_eq!(
        composer.error.as_deref(),
        Some("delivery failed: pane not found")
    );
}

#[test]
fn a_failed_delivery_after_closing_the_detail_view_only_reports() {
    let mut app = app();
    composing(&mut app, "Run tests");
    press(&mut app, key(KeyCode::Enter));
    act(&mut app, Action::CloseModal);
    handle(
        &mut app,
        AppEvent::MessageSent {
            target: endpoint(WORKING_ID),
            label: "snake-c9".into(),
            result: Err("session is closed".into()),
        },
    );
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(notice_text(&app), "Send failed: session is closed");
}

#[test]
fn sending_to_a_session_that_left_fails_without_fallback() {
    let mut app = app();
    composing(&mut app, "Run tests");
    let mut sessions = sample_sessions();
    sessions.remove(1);
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(effects.is_empty(), "nothing is sent: {effects:?}");
    let composer = composer(&app);
    assert_eq!(composer.error.as_deref(), Some("session not found"));
    assert_eq!(composer.editor.text(), "Run tests");
}

#[test]
fn sending_to_a_session_that_closed_fails() {
    let mut app = app();
    composing(&mut app, "Run tests");
    let mut sessions = sample_sessions();
    sessions[1].status = SessionStatus::Close;
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    assert!(press(&mut app, key(KeyCode::Enter)).is_empty());
    assert_eq!(composer(&app).error.as_deref(), Some("session is closed"));
}

#[test]
fn blank_messages_are_refused_in_the_composer() {
    let mut app = app();
    composing(&mut app, "   ");
    assert!(press(&mut app, key(KeyCode::Enter)).is_empty());
    assert!(
        composer(&app)
            .error
            .as_deref()
            .unwrap()
            .starts_with("invalid message")
    );
}

#[test]
fn closed_sessions_cannot_be_composed_to() {
    let mut app = app();
    open_detail(&mut app, CLOSED_ID);
    act(&mut app, Action::OpenComposer);
    assert!(app.modal.detail().unwrap().composer.is_none());
    assert_eq!(notice_text(&app), "Cannot send message: session is closed");
}

#[test]
fn delivery_results_for_another_session_leave_the_open_view_alone() {
    let mut app = app();
    composing(&mut app, "Run tests");
    let effects = handle(
        &mut app,
        AppEvent::MessageSent {
            target: endpoint(IDLE_ID),
            label: "idle".into(),
            result: Ok(None),
        },
    );
    assert!(effects.is_empty());
    assert_eq!(composer(&app).editor.text(), "Run tests");
    assert_eq!(notice_text(&app), "Sent message to idle");
}

// --- "+" tile and start new session ---

#[test]
fn navigating_to_plus_tile_and_pressing_enter_opens_new_session_modal() {
    let mut app = app();
    // 2 columns x 2 rows of sessions (indices 0..4) + trailing `+` tile at index 4 (row 2 col 0).
    press(&mut app, key(KeyCode::Down)); // 0 -> 2
    press(&mut app, key(KeyCode::Down)); // 2 -> 4 (`+` tile)
    assert!(app.is_new_session_selected());
    assert!(app.selected_session().is_none());

    // Session actions on the `+` tile are safe no-ops / notices.
    assert!(press(&mut app, key(KeyCode::Char('x'))).is_empty());
    assert!(matches!(app.modal, Modal::None));
    assert!(press(&mut app, key(KeyCode::Char('s'))).is_empty());
    assert!(press(&mut app, key(KeyCode::Char('m'))).is_empty());

    // Enter activates the `+` tile and opens the New Session modal.
    assert!(press(&mut app, key(KeyCode::Enter)).is_empty());
    let Modal::NewSession(dialog) = &app.modal else {
        panic!("expected NewSession modal");
    };
    assert_eq!(dialog.providers.len(), 2);
    assert_eq!(dialog.providers[0].agent_id, "agent-alpha");
    assert_eq!(dialog.providers[1].agent_id, "agent-beta");
    assert_eq!(dialog.cwd.text(), "/tmp/default");
}

#[test]
fn plus_key_opens_new_session_modal_and_submits_selected_agent() {
    let mut app = app();
    // Selected session 0 has cwd `/tmp/minesweeper`, which pre-fills the Folder input.
    press(&mut app, key(KeyCode::Char('+')));
    let Modal::NewSession(dialog) = &app.modal else {
        panic!("expected NewSession modal");
    };
    assert_eq!(dialog.cwd.text(), "/tmp/minesweeper");

    // Pick Agent Beta, tab to Prompt, type an initial prompt, and submit.
    press(&mut app, key(KeyCode::Right));
    press(&mut app, key(KeyCode::Tab));
    press(&mut app, key(KeyCode::Tab));
    type_text(&mut app, "Audit docs");
    let effects = press(&mut app, key(KeyCode::Enter));

    assert!(matches!(app.modal, Modal::None));
    assert_eq!(
        effects,
        [Effect::StartSession {
            ticket: 0,
            agent_id: "agent-beta".into(),
            display_name: "Agent Beta".into(),
            params: panoptes_dash_protocol::StartSessionParams {
                cwd: Some("/tmp/minesweeper".into()),
                prompt: Some("Audit docs".into()),
                model: None,
            },
            co_locate_with: None,
        }]
    );
    assert!(notice_text(&app).contains("Starting Agent Beta session"));
}

#[test]
fn session_started_events_report_success_and_error() {
    let mut app = app();
    handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket: 0,
            agent_id: AGENT_ID.into(),
            display_name: "Agent Alpha".into(),
            result: Ok(panoptes_dash_protocol::StartSessionResult {
                ok: true,
                session_id: None,
                launch: Some("tmux main:2".into()),
            }),
        },
    );
    assert_eq!(
        notice_text(&app),
        "Started Agent Alpha session (tmux main:2)"
    );
    assert!(!notice_is_error(&app));

    handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket: 1,
            agent_id: "agent-beta".into(),
            display_name: "Agent Beta".into(),
            result: Err("launch failed: no terminal".into()),
        },
    );
    assert_eq!(
        notice_text(&app),
        "Start session failed: launch failed: no terminal"
    );
    assert!(notice_is_error(&app));
}

// --- auto-attach new sessions to active group tab ---

fn app_on_group_tab(group: &str, assigned_ids: &[&str]) -> App {
    let mut store = TabGroupStore::new_in_memory();
    store.create_group(group).unwrap();
    for id in assigned_ids {
        store.assign_session(AGENT_ID, id, Some(group)).unwrap();
    }
    let mut app = app_with_groups(store);
    app.set_active_tab(ActiveTab::TabGroup(group.into()));
    app
}

#[test]
fn starting_session_from_group_tab_auto_attaches_via_immediate_session_id() {
    let mut app = app_on_group_tab("Frontend", &[WAITING_ID]);
    press(&mut app, key(KeyCode::Char('+')));
    let Modal::NewSession(dialog) = &app.modal else {
        panic!("expected NewSession modal");
    };
    assert_eq!(dialog.target_group.as_deref(), Some("Frontend"));

    let effects = press(&mut app, key(KeyCode::Enter));
    let [
        Effect::StartSession {
            ticket, agent_id, ..
        },
    ] = &effects[..]
    else {
        panic!("unexpected {effects:?}");
    };
    let ticket = *ticket;
    let agent_id = agent_id.clone();

    let effects = handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket,
            agent_id: agent_id.clone(),
            display_name: "Agent Alpha".into(),
            result: Ok(panoptes_dash_protocol::StartSessionResult {
                ok: true,
                session_id: Some("brand-new-1".into()),
                launch: Some("tmux main:3".into()),
            }),
        },
    );
    assert!(matches!(
        &effects[..],
        [Effect::SaveTabGroups(store)] if store.group_for(&agent_id, "brand-new-1") == Some("Frontend")
    ));
    assert_eq!(
        app.tab_groups.group_for(&agent_id, "brand-new-1"),
        Some("Frontend")
    );
    assert!(app.pending_attachments.is_empty());
}

#[test]
fn starting_session_from_group_tab_auto_attaches_on_later_poll() {
    let mut app = app_on_group_tab("Frontend", &[]);
    // Empty group tab has only the `+ New Session` tile; pressing Enter activates it.
    assert!(app.is_new_session_selected());
    press(&mut app, key(KeyCode::Enter));
    let Modal::NewSession(dialog) = &app.modal else {
        panic!("expected NewSession modal");
    };
    assert_eq!(dialog.target_group.as_deref(), Some("Frontend"));

    let effects = press(&mut app, key(KeyCode::Enter));
    let [
        Effect::StartSession {
            ticket, agent_id, ..
        },
    ] = &effects[..]
    else {
        panic!("unexpected {effects:?}");
    };
    let ticket = *ticket;
    let agent_id = agent_id.clone();

    // Provider returns session_id: None (like built-in Claude Code / Antigravity).
    let effects = handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket,
            agent_id: agent_id.clone(),
            display_name: "Agent Alpha".into(),
            result: Ok(panoptes_dash_protocol::StartSessionResult {
                ok: true,
                session_id: None,
                launch: Some("iTerm2 tab".into()),
            }),
        },
    );
    assert!(effects.is_empty());
    assert_eq!(app.pending_attachments.len(), 1);

    // Next poll without any new session: pre-existing sessions must NOT be attached.
    let effects = app.handle_event(
        AppEvent::StateUpdated(sample_dashboard()),
        FIXED_NOW_MS + 1_000,
    );
    assert!(effects.is_empty());
    assert_eq!(app.tab_groups.group_for(AGENT_ID, WAITING_ID), None);
    assert_eq!(app.tab_groups.group_for(AGENT_ID, WORKING_ID), None);

    // Later poll discovers the newly started open session.
    let mut sessions = sample_sessions();
    sessions.push(
        SessionBuilder::new("polled-new")
            .cwd("/tmp/default")
            .build(),
    );
    let effects = app.handle_event(
        AppEvent::StateUpdated(state_with(sessions)),
        FIXED_NOW_MS + 2_000,
    );
    assert!(matches!(
        &effects[..],
        [Effect::SaveTabGroups(store)] if store.group_for(&agent_id, "polled-new") == Some("Frontend")
    ));
    assert_eq!(
        app.tab_groups.group_for(&agent_id, "polled-new"),
        Some("Frontend")
    );
    assert!(app.pending_attachments.is_empty());
}

#[test]
fn auto_attach_prefers_matching_cwd_when_multiple_new_sessions_appear() {
    let mut app = app_on_group_tab("Backend", &[]);
    press(&mut app, key(KeyCode::Char('+')));
    // Focus Directory, clear and type `/tmp/api/`.
    press(&mut app, key(KeyCode::Tab));
    press(&mut app, ctrl('u'));
    type_text(&mut app, "/tmp/api/");
    press(&mut app, key(KeyCode::Enter));

    let mut sessions = sample_sessions();
    let mut wrong_cwd = SessionBuilder::new("new-other").cwd("/tmp/other").build();
    wrong_cwd.started_at_ms = Some(FIXED_NOW_MS + 900);
    let mut right_cwd = SessionBuilder::new("new-api").cwd("/tmp/api").build();
    right_cwd.started_at_ms = Some(FIXED_NOW_MS + 100);
    sessions.push(wrong_cwd);
    sessions.push(right_cwd);

    let effects = app.handle_event(
        AppEvent::StateUpdated(state_with(sessions)),
        FIXED_NOW_MS + 2_000,
    );
    assert!(matches!(&effects[..], [Effect::SaveTabGroups(_)]));
    assert_eq!(
        app.tab_groups.group_for(AGENT_ID, "new-api"),
        Some("Backend")
    );
    assert_eq!(app.tab_groups.group_for(AGENT_ID, "new-other"), None);
}

#[test]
fn starting_session_from_all_or_ungrouped_does_not_auto_attach() {
    for tab in [ActiveTab::All, ActiveTab::Ungrouped] {
        let mut store = TabGroupStore::new_in_memory();
        store.create_group("Frontend").unwrap();
        let mut app = app_with_groups(store);
        app.set_active_tab(tab);
        press(&mut app, key(KeyCode::Char('+')));
        let Modal::NewSession(dialog) = &app.modal else {
            panic!("expected NewSession modal");
        };
        assert_eq!(dialog.target_group, None);
        let effects = press(&mut app, key(KeyCode::Enter));
        let [
            Effect::StartSession {
                ticket, agent_id, ..
            },
        ] = &effects[..]
        else {
            panic!("unexpected {effects:?}");
        };
        assert_eq!(app.pending_attachments.len(), 1);
        assert_eq!(app.pending_attachments.group_attachment_count(), 0);

        let effects = handle(
            &mut app,
            AppEvent::SessionStarted {
                ticket: *ticket,
                agent_id: agent_id.clone(),
                display_name: "Agent Alpha".into(),
                result: Ok(panoptes_dash_protocol::StartSessionResult {
                    ok: true,
                    session_id: Some("ungrouped-new".into()),
                    launch: None,
                }),
            },
        );
        assert!(effects.is_empty());
        assert_eq!(app.tab_groups.group_for(AGENT_ID, "ungrouped-new"), None);
        assert!(
            app.app_created_sessions
                .contains(&endpoint("ungrouped-new"))
        );
    }
}

#[test]
fn failed_session_start_drops_pending_attachment() {
    let mut app = app_on_group_tab("Frontend", &[]);
    press(&mut app, key(KeyCode::Char('+')));
    let effects = press(&mut app, key(KeyCode::Enter));
    let [
        Effect::StartSession {
            ticket, agent_id, ..
        },
    ] = &effects[..]
    else {
        panic!("unexpected {effects:?}");
    };
    assert_eq!(app.pending_attachments.len(), 1);

    let effects = handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket: *ticket,
            agent_id: agent_id.clone(),
            display_name: "Agent Alpha".into(),
            result: Err("launch failed".into()),
        },
    );
    assert!(effects.is_empty());
    assert!(app.pending_attachments.is_empty());

    // A later unrelated new session must not be attached.
    let mut sessions = sample_sessions();
    sessions.push(SessionBuilder::new("unrelated-new").build());
    let effects = app.handle_event(
        AppEvent::StateUpdated(state_with(sessions)),
        FIXED_NOW_MS + 1_000,
    );
    assert!(effects.is_empty());
    assert_eq!(app.tab_groups.group_for(AGENT_ID, "unrelated-new"), None);
}

#[test]
fn pending_attachment_expires_after_ttl() {
    let mut app = app_on_group_tab("Frontend", &[]);
    press(&mut app, key(KeyCode::Char('+')));
    press(&mut app, key(KeyCode::Enter));
    assert_eq!(app.pending_attachments.len(), 1);

    let mut sessions = sample_sessions();
    sessions.push(SessionBuilder::new("late-session").build());
    let effects = app.handle_event(
        AppEvent::StateUpdated(state_with(sessions)),
        FIXED_NOW_MS + PENDING_ATTACHMENT_TTL_MS,
    );
    assert!(effects.is_empty());
    assert!(app.pending_attachments.is_empty());
    assert_eq!(app.tab_groups.group_for(AGENT_ID, "late-session"), None);
}

#[test]
fn deleting_group_before_match_drops_pending_attachment() {
    let mut app = app_on_group_tab("Frontend", &[]);
    press(&mut app, key(KeyCode::Char('+')));
    let effects = press(&mut app, key(KeyCode::Enter));
    let [
        Effect::StartSession {
            ticket, agent_id, ..
        },
    ] = &effects[..]
    else {
        panic!("unexpected {effects:?}");
    };
    let ticket = *ticket;
    let agent_id = agent_id.clone();

    // Delete the group via `D` + `y` before the session starts.
    press(&mut app, key(KeyCode::Char('D')));
    press(&mut app, key(KeyCode::Char('y')));
    assert_eq!(app.pending_attachments.group_attachment_count(), 0);

    // Even if the provider replies with a session_id, nothing is assigned to the deleted group,
    // while the session is still remembered as app-created.
    let effects = handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket,
            agent_id: agent_id.clone(),
            display_name: "Agent Alpha".into(),
            result: Ok(panoptes_dash_protocol::StartSessionResult {
                ok: true,
                session_id: Some("orphan-new".into()),
                launch: None,
            }),
        },
    );
    assert!(effects.is_empty());
    assert_eq!(app.tab_groups.group_for(&agent_id, "orphan-new"), None);
    assert!(app.app_created_sessions.contains(&endpoint("orphan-new")));
}

// --- app-only mode (tiles created through the app) ---

#[test]
fn app_only_mode_hides_existing_sessions_and_shows_only_app_started_tiles() {
    let mut app = app();
    assert_eq!(app.visible_sessions().len(), 4);

    // Turn on app-only mode: all pre-existing sessions disappear, `+ New Session` is selected.
    press(&mut app, key(KeyCode::Char('a')));
    assert!(app.view.app_created_only);
    assert!(app.visible_sessions().is_empty());
    assert!(app.is_new_session_selected());
    assert_eq!(app.tab_summaries()[0].count, 0);

    // Start a new session via `+` (provider returns session_id: None, discovered on next poll).
    press(&mut app, key(KeyCode::Char('+')));
    let effects = press(&mut app, key(KeyCode::Enter));
    let [
        Effect::StartSession {
            ticket, agent_id, ..
        },
    ] = &effects[..]
    else {
        panic!("unexpected {effects:?}");
    };
    handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket: *ticket,
            agent_id: agent_id.clone(),
            display_name: "Agent Alpha".into(),
            result: Ok(panoptes_dash_protocol::StartSessionResult {
                ok: true,
                session_id: None,
                launch: Some("tmux main:2".into()),
            }),
        },
    );

    // Next poll brings the newly spawned session alongside all pre-existing sessions.
    let mut sessions = sample_sessions();
    sessions.push(
        SessionBuilder::new("spawned-here")
            .title("Created inside Panoptes")
            .build(),
    );
    app.handle_event(
        AppEvent::StateUpdated(state_with(sessions)),
        FIXED_NOW_MS + 1_000,
    );

    let visible: Vec<String> = app
        .visible_sessions()
        .into_iter()
        .map(|s| s.session_id)
        .collect();
    assert_eq!(visible, ["spawned-here"]);
    assert_eq!(app.tab_summaries()[0].count, 1);

    // Turn off app-only mode: every session is visible again.
    press(&mut app, key(KeyCode::Char('a')));
    assert!(!app.view.app_created_only);
    assert_eq!(app.visible_sessions().len(), 5);
    assert_eq!(app.tab_summaries()[0].count, 5);

    // Turn it back on: still only the app-created session is shown.
    press(&mut app, key(KeyCode::Char('a')));
    let visible: Vec<String> = app
        .visible_sessions()
        .into_iter()
        .map(|s| s.session_id)
        .collect();
    assert_eq!(visible, ["spawned-here"]);
}

#[test]
fn app_only_mode_tracks_immediate_session_id_and_control_plane_launches() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('a')));

    // 1. Immediate session_id from `+`.
    press(&mut app, key(KeyCode::Char('+')));
    let effects = press(&mut app, key(KeyCode::Enter));
    let [
        Effect::StartSession {
            ticket, agent_id, ..
        },
    ] = &effects[..]
    else {
        panic!("unexpected {effects:?}");
    };
    handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket: *ticket,
            agent_id: agent_id.clone(),
            display_name: "Agent Alpha".into(),
            result: Ok(panoptes_dash_protocol::StartSessionResult {
                ok: true,
                session_id: Some("immediate-1".into()),
                launch: None,
            }),
        },
    );

    // 2. Control-plane launch from `N` (New Group).
    press(&mut app, key(KeyCode::Char('N')));
    type_text(&mut app, "Squad");
    press(&mut app, key(KeyCode::Tab));
    press(&mut app, key(KeyCode::Char(' ')));
    let effects = press(&mut app, key(KeyCode::Enter));
    let cp_ticket = effects
        .iter()
        .find_map(|e| match e {
            Effect::StartSession { ticket, .. } => Some(*ticket),
            _ => None,
        })
        .expect("expected StartSession for control plane");
    handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket: cp_ticket,
            agent_id: AGENT_ID.into(),
            display_name: "Agent Alpha".into(),
            result: Ok(panoptes_dash_protocol::StartSessionResult {
                ok: true,
                session_id: None,
                launch: None,
            }),
        },
    );

    let mut sessions = sample_sessions();
    sessions.push(SessionBuilder::new("immediate-1").build());
    sessions.push(SessionBuilder::new("cp-spawned").build());
    app.handle_event(
        AppEvent::StateUpdated(state_with(sessions)),
        FIXED_NOW_MS + 1_000,
    );

    let visible: Vec<String> = app
        .visible_sessions()
        .into_iter()
        .map(|s| s.session_id)
        .collect();
    assert_eq!(visible, ["immediate-1", "cp-spawned"]);
}

#[test]
fn failed_launch_and_resumed_past_session_are_not_marked_app_created() {
    let mut app = app();

    // Failed start must not mark a subsequent external session as app-created.
    press(&mut app, key(KeyCode::Char('+')));
    let effects = press(&mut app, key(KeyCode::Enter));
    let [
        Effect::StartSession {
            ticket, agent_id, ..
        },
    ] = &effects[..]
    else {
        panic!("unexpected {effects:?}");
    };
    handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket: *ticket,
            agent_id: agent_id.clone(),
            display_name: "Agent Alpha".into(),
            result: Err("launch failed".into()),
        },
    );

    // Resuming a closed past session must not mark it as app-created either.
    select(&mut app, 3); // CLOSED_ID
    let effects = press(&mut app, key(KeyCode::Char('s')));
    assert!(matches!(&effects[..], [Effect::ResumeSession { .. }]));
    handle(
        &mut app,
        AppEvent::SessionResumed {
            label: "army".into(),
            result: Ok(panoptes_dash_protocol::ResumeSessionResult {
                ok: true,
                launch: Some("tmux".into()),
            }),
        },
    );

    let mut sessions = sample_sessions();
    sessions.push(SessionBuilder::new("external-new").build());
    app.handle_event(
        AppEvent::StateUpdated(state_with(sessions)),
        FIXED_NOW_MS + 1_000,
    );

    press(&mut app, key(KeyCode::Char('a')));
    assert!(app.visible_sessions().is_empty());
}

// --- deleting a tab group from the dashboard ---

#[test]
fn deleting_a_group_tab_moves_its_tiles_to_ungrouped_and_saves() {
    let mut app = app_on_group_tab("Frontend", &[WAITING_ID, WORKING_ID]);
    assert!(press(&mut app, key(KeyCode::Char('D'))).is_empty());
    assert!(matches!(
        &app.modal,
        Modal::ConfirmDeleteTabGroup(state) if state.name == "Frontend" && state.tile_count == 2
    ));

    let effects = press(&mut app, key(KeyCode::Char('y')));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.active_tab, ActiveTab::Ungrouped);
    assert!(!app.tab_groups.contains_group("Frontend"));
    assert_eq!(app.tab_groups.group_for(AGENT_ID, WAITING_ID), None);
    assert_eq!(app.tab_groups.group_for(AGENT_ID, WORKING_ID), None);
    assert!(matches!(
        &effects[..],
        [Effect::SaveTabGroups(store)]
            if store.groups().is_empty()
                && store.group_for(AGENT_ID, WAITING_ID).is_none()
                && store.group_for(AGENT_ID, WORKING_ID).is_none()
    ));
    assert_eq!(
        notice_text(&app),
        "Deleted group 'Frontend' (2 moved to Ungrouped)"
    );
    assert!(!notice_is_error(&app));
}

#[test]
fn deleting_an_empty_group_tab_works_with_only_plus_tile() {
    let mut app = app_on_group_tab("Empty", &[]);
    assert!(app.visible_sessions().is_empty());
    assert!(app.is_new_session_selected());

    press(&mut app, key(KeyCode::Char('D')));
    assert!(matches!(
        &app.modal,
        Modal::ConfirmDeleteTabGroup(state) if state.name == "Empty" && state.tile_count == 0
    ));

    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.active_tab, ActiveTab::Ungrouped);
    assert!(!app.tab_groups.contains_group("Empty"));
    assert!(matches!(&effects[..], [Effect::SaveTabGroups(_)]));
    assert_eq!(notice_text(&app), "Deleted group 'Empty'");
}

#[test]
fn cancelling_group_delete_keeps_group_and_assignments() {
    let mut app = app_on_group_tab("Frontend", &[WAITING_ID]);
    press(&mut app, key(KeyCode::Char('D')));
    assert!(press(&mut app, key(KeyCode::Char('n'))).is_empty());
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.active_tab, ActiveTab::TabGroup("Frontend".into()));
    assert!(app.tab_groups.contains_group("Frontend"));
    assert_eq!(
        app.tab_groups.group_for(AGENT_ID, WAITING_ID),
        Some("Frontend")
    );
}

#[test]
fn deleting_group_on_all_or_ungrouped_tab_warns_and_opens_nothing() {
    for tab in [ActiveTab::All, ActiveTab::Ungrouped] {
        let mut app = app();
        app.set_active_tab(tab);
        assert!(press(&mut app, key(KeyCode::Char('D'))).is_empty());
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(notice_text(&app), "Switch to a group tab to delete it");
        assert!(notice_is_error(&app));
    }
}

// --- group control plane ---

#[test]
fn creating_group_with_control_plane_launches_session_and_records_on_immediate_id() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('N')));
    type_text(&mut app, "ControlOps");
    // Move to ControlPlane toggle and enable it.
    press(&mut app, key(KeyCode::Tab));
    press(&mut app, key(KeyCode::Char(' ')));

    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(app.modal, Modal::None));
    assert!(app.tab_groups.contains_group("ControlOps"));
    assert_eq!(effects.len(), 2);
    assert!(matches!(&effects[0], Effect::SaveTabGroups(_)));
    let Effect::StartSession {
        ticket,
        agent_id,
        display_name,
        params,
        co_locate_with,
    } = &effects[1]
    else {
        panic!("expected StartSession effect, got {effects:?}");
    };
    assert_eq!(*co_locate_with, None);
    let ticket = *ticket;
    let agent_id = agent_id.clone();
    let display_name = display_name.clone();
    let prompt = params.prompt.as_deref().expect("control plane prompt");
    assert!(prompt.contains("Control Plane"));
    assert!(prompt.contains("\"ControlOps\""));
    assert!(prompt.contains("panoptes send"));
    assert!(notice_text(&app).contains("starting Agent Alpha control plane"));

    // Immediate session_id from provider assigns AND registers as control plane.
    let effects = handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket,
            agent_id: agent_id.clone(),
            display_name,
            result: Ok(panoptes_dash_protocol::StartSessionResult {
                ok: true,
                session_id: Some("cp-immediate".into()),
                launch: Some("tmux %9".into()),
            }),
        },
    );
    assert!(matches!(&effects[..], [Effect::SaveTabGroups(_)]));
    assert_eq!(
        app.tab_groups.group_for(&agent_id, "cp-immediate"),
        Some("ControlOps")
    );
    assert!(app.tab_groups.is_control_plane(&agent_id, "cp-immediate"));
    assert_eq!(
        app.tab_groups
            .control_plane_for("ControlOps")
            .map(|ep| ep.session_id.as_str()),
        Some("cp-immediate")
    );
}

#[test]
fn creating_group_with_control_plane_records_session_when_discovered_on_poll() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('N')));
    type_text(&mut app, "Mesh");
    press(&mut app, key(KeyCode::Tab));
    press(&mut app, key(KeyCode::Char(' ')));
    // Switch to Folder field and set a specific cwd.
    press(&mut app, key(KeyCode::Tab)); // Agent
    press(&mut app, key(KeyCode::Tab)); // Directory
    press(&mut app, ctrl('u'));
    type_text(&mut app, "/tmp/mesh");
    let effects = press(&mut app, key(KeyCode::Enter));
    let Effect::StartSession {
        ticket,
        agent_id,
        params,
        ..
    } = &effects[1]
    else {
        panic!("expected StartSession effect, got {effects:?}");
    };
    assert_eq!(params.cwd.as_deref(), Some("/tmp/mesh"));
    let ticket = *ticket;
    let agent_id = agent_id.clone();

    // Provider returns session_id: None (like Claude / Antigravity).
    let effects = handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket,
            agent_id: agent_id.clone(),
            display_name: "Agent Alpha".into(),
            result: Ok(panoptes_dash_protocol::StartSessionResult {
                ok: true,
                session_id: None,
                launch: None,
            }),
        },
    );
    assert!(effects.is_empty());
    assert_eq!(app.tab_groups.control_plane_for("Mesh"), None);

    // Next poll discovers the new open session in `/tmp/mesh`.
    let mut sessions = sample_sessions();
    sessions.push(SessionBuilder::new("cp-polled").cwd("/tmp/mesh").build());
    let effects = app.handle_event(
        AppEvent::StateUpdated(state_with(sessions)),
        FIXED_NOW_MS + 1_000,
    );
    assert!(matches!(&effects[..], [Effect::SaveTabGroups(_)]));
    assert_eq!(
        app.tab_groups.group_for(&agent_id, "cp-polled"),
        Some("Mesh")
    );
    assert!(app.tab_groups.is_control_plane(&agent_id, "cp-polled"));
}

#[test]
fn starting_worker_session_in_group_with_control_plane_appends_registration_prompt() {
    let mut store = TabGroupStore::new_in_memory();
    store.create_group("Ops").unwrap();
    store
        .set_control_plane(
            "Ops",
            Some(panoptes_dash_protocol::SessionEndpoint {
                agent_id: AGENT_ID.into(),
                session_id: "cp-42".into(),
            }),
        )
        .unwrap();
    let mut app = app_with_groups(store);
    app.set_active_tab(ActiveTab::TabGroup("Ops".into()));

    // Open New Session modal with no user prompt -> auto-populates registration prompt.
    press(&mut app, key(KeyCode::Char('+')));
    let Modal::NewSession(dialog) = &app.modal else {
        panic!("expected NewSession modal");
    };
    assert_eq!(
        dialog
            .control_plane
            .as_ref()
            .map(|ep| ep.session_id.as_str()),
        Some("cp-42")
    );
    let effects = press(&mut app, key(KeyCode::Enter));
    let [Effect::StartSession { params, .. }] = &effects[..] else {
        panic!("unexpected {effects:?}");
    };
    let prompt = params
        .prompt
        .as_deref()
        .expect("worker registration prompt");
    assert!(prompt.contains("REGISTER:"));
    assert!(prompt.contains("cp-42"));
    assert!(prompt.contains("\"Ops\""));

    // Open New Session modal WITH a user prompt -> preserves user prompt + appends registration.
    press(&mut app, key(KeyCode::Char('+')));
    press(&mut app, key(KeyCode::Tab)); // Directory
    press(&mut app, key(KeyCode::Tab)); // Prompt
    type_text(&mut app, "Audit auth middleware");
    let effects = press(&mut app, key(KeyCode::Enter));
    let [Effect::StartSession { params, .. }] = &effects[..] else {
        panic!("unexpected {effects:?}");
    };
    let prompt = params.prompt.as_deref().expect("combined prompt");
    assert!(prompt.starts_with("Audit auth middleware\n\n[Group Control Plane]"));
    assert!(prompt.contains("cp-42"));
}

// --- restart and model selection ---

#[test]
fn restart_modal_supports_single_and_bulk_scope_with_optional_model() {
    let mut app = app();
    let effects = press(&mut app, key(KeyCode::Char('R')));
    assert_eq!(
        effects,
        [Effect::LoadModels {
            agent_id: AGENT_ID.into(),
        }]
    );
    assert!(matches!(app.modal, Modal::RestartSession(_)));

    // Populate loaded models.
    handle(
        &mut app,
        AppEvent::ModelsLoaded {
            agent_id: AGENT_ID.into(),
            result: Ok(vec![panoptes_dash_protocol::ModelOption {
                id: "opus".into(),
                display_name: Some("Opus".into()),
            }]),
        },
    );

    // Toggle scope to AllInTab, then pick model "opus" and submit.
    press(&mut app, key(KeyCode::Char(' ')));
    press(&mut app, key(KeyCode::Down));
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(acted_on(&effects), [WAITING_ID, WORKING_ID, IDLE_ID]);
    assert!(effects.iter().all(|e| matches!(
        e,
        Effect::RestartSession { model, .. } if model.as_deref() == Some("opus")
    )));
}

#[test]
fn select_model_modal_switches_live_or_restarts_for_single_or_all() {
    let mut app = app();
    select(&mut app, 2); // idle session on agent-alpha
    let effects = press(&mut app, key(KeyCode::Char('M')));
    assert_eq!(
        effects,
        [Effect::LoadModels {
            agent_id: AGENT_ID.into(),
        }]
    );
    assert!(matches!(app.modal, Modal::SelectModel(_)));

    // Type a custom model, keep Selected scope and Live mode -> emits SetModel.
    type_text(&mut app, "claude-opus-5-5");
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(
        effects,
        [Effect::SetModel {
            target: endpoint(IDLE_ID),
            label: "sess-idl".into(),
            model: "claude-opus-5-5".into(),
        }]
    );

    // Open again, type custom model, toggle scope to AllInTab and mode to Restart.
    press(&mut app, key(KeyCode::Char('M')));
    type_text(&mut app, "opus");
    press(&mut app, key(KeyCode::Tab)); // Scope
    press(&mut app, key(KeyCode::Char(' '))); // AllInTab
    press(&mut app, key(KeyCode::Tab)); // Mode
    press(&mut app, key(KeyCode::Char(' '))); // Restart
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(acted_on(&effects), [WAITING_ID, WORKING_ID, IDLE_ID]);
    assert!(effects.iter().all(|e| matches!(
        e,
        Effect::RestartSession { model, .. } if model.as_deref() == Some("opus")
    )));
}

#[test]
fn a_bulk_restart_leaves_closed_sessions_closed_and_shows_how_many_it_restarts() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('R')));
    press(&mut app, key(KeyCode::Char(' ')));
    let shown = render_screen(&mut app, 120, 40);
    assert!(
        shown.contains("All 3 eligible open sessions in 'All'"),
        "{shown}"
    );
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(acted_on(&effects), [WAITING_ID, WORKING_ID, IDLE_ID]);
}

#[test]
fn restarting_one_selected_closed_session_still_reopens_it() {
    let mut app = app();
    select(&mut app, 3);
    assert_eq!(selected_id(&app).as_deref(), Some(CLOSED_ID));
    press(&mut app, key(KeyCode::Char('R')));
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(acted_on(&effects), [CLOSED_ID]);
}

/// With the closed session selected, "all in tab" covers the open ones and not the selected one,
/// even when only one is open.
#[test]
fn a_bulk_restart_from_a_closed_session_covers_the_open_one_only() {
    let sessions = sample_sessions().split_off(2);
    let mut app = app_with(state_with(sessions), TabGroupStore::new_in_memory());
    select(&mut app, 1);
    assert_eq!(selected_id(&app).as_deref(), Some(CLOSED_ID));
    press(&mut app, key(KeyCode::Char('R')));
    press(&mut app, key(KeyCode::Char(' ')));
    let shown = render_screen(&mut app, 120, 40);
    assert!(
        shown.contains("1 eligible open session in 'All'"),
        "{shown}"
    );
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(acted_on(&effects), [IDLE_ID]);
}

#[test]
fn the_scope_stays_on_the_selected_session_when_no_other_one_can_be_restarted() {
    let closed = sample_sessions().split_off(3);
    let mut app = app_with(state_with(closed), TabGroupStore::new_in_memory());
    press(&mut app, key(KeyCode::Char('R')));
    let shown = render_screen(&mut app, 120, 40);
    assert!(!shown.contains("[←/→/Space]"), "{shown}");

    press(&mut app, key(KeyCode::Char(' ')));
    let shown = render_screen(&mut app, 120, 40);
    assert!(shown.contains("Selected session (sess-clo)"), "{shown}");
    assert!(
        shown.contains("No other open session in 'All' can be restarted"),
        "{shown}"
    );
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(acted_on(&effects), [CLOSED_ID]);
}

/// Sessions close and appear while the dialog is open: its number follows, and it is what the
/// restart covers.
#[test]
fn the_bulk_count_follows_the_dashboard_while_the_dialog_is_open() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('R')));
    press(&mut app, key(KeyCode::Char(' ')));
    let mut sessions = sample_sessions();
    sessions[1].status = SessionStatus::Close;
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    let shown = render_screen(&mut app, 120, 40);
    assert!(
        shown.contains("All 2 eligible open sessions in 'All'"),
        "{shown}"
    );

    // Once none is left, nothing is restarted, not even the selected session: the scope the user
    // chose never changes by itself.
    let mut sessions = sample_sessions();
    for session in &mut sessions {
        session.status = SessionStatus::Close;
    }
    handle(&mut app, AppEvent::StateUpdated(state_with(sessions)));
    let shown = render_screen(&mut app, 120, 40);
    assert!(
        shown.contains("No eligible open session in 'All'"),
        "{shown}"
    );
    assert!(press(&mut app, key(KeyCode::Enter)).is_empty());
    let shown = render_screen(&mut app, 120, 40);
    assert!(
        shown.contains("No other open session in 'All' can be restarted"),
        "{shown}"
    );

    // Back to the selected session, which can be reopened.
    press(&mut app, key(KeyCode::Char(' ')));
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(acted_on(&effects), [WAITING_ID]);
}

#[test]
fn the_model_dialog_counts_the_sessions_of_its_mode() {
    // Agent Beta switches models live but cannot restart.
    let beta = |id: &str| SessionBuilder::new(id).agent("agent-beta", "Agent Beta");
    let mut sessions = sample_sessions();
    sessions.push(beta("beta-1").build());
    sessions.push(beta("beta-closed").status(SessionStatus::Close).build());
    let mut state = state_with(sessions);
    state.providers[1].supports_model_selection = true;
    let mut app = app_with(state, TabGroupStore::new_in_memory());

    let open_on_all = |app: &mut App| {
        press(app, key(KeyCode::Char('M')));
        type_text(app, "opus");
        press(app, key(KeyCode::Tab)); // Scope
        press(app, key(KeyCode::Char(' '))); // AllInTab
    };

    open_on_all(&mut app);
    let shown = render_screen(&mut app, 120, 40);
    assert!(shown.contains("Live switch"), "{shown}");
    assert!(
        shown.contains("All 4 eligible open sessions in 'All'"),
        "{shown}"
    );
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(
        acted_on(&effects),
        [WAITING_ID, WORKING_ID, IDLE_ID, "beta-1"]
    );

    open_on_all(&mut app);
    press(&mut app, key(KeyCode::Tab)); // Mode
    press(&mut app, key(KeyCode::Char(' '))); // Restart
    let shown = render_screen(&mut app, 120, 40);
    assert!(shown.contains("Restart session(s)"), "{shown}");
    assert!(
        shown.contains("All 3 eligible open sessions in 'All'"),
        "{shown}"
    );
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(acted_on(&effects), [WAITING_ID, WORKING_ID, IDLE_ID]);
}

/// "All in tab" chosen in one mode can cover nothing in the other one: the dialog says so and
/// stays open.
#[test]
fn the_model_dialog_refuses_a_mode_that_covers_no_open_session() {
    let mut state = state_with(vec![
        SessionBuilder::new(CLOSED_ID)
            .status(SessionStatus::Close)
            .build(),
        SessionBuilder::new("beta-1")
            .agent("agent-beta", "Agent Beta")
            .build(),
    ]);
    state.providers[1].supports_model_selection = true;
    let mut app = app_with(state, TabGroupStore::new_in_memory());
    select(&mut app, 0);
    press(&mut app, key(KeyCode::Char('M')));
    type_text(&mut app, "opus");
    press(&mut app, key(KeyCode::Tab)); // Scope, in Restart mode as the session is closed
    press(&mut app, key(KeyCode::Char(' ')));
    let shown = render_screen(&mut app, 120, 40);
    assert!(
        shown.contains("No other open session in 'All' can be restarted"),
        "{shown}"
    );

    press(&mut app, key(KeyCode::Tab)); // Mode
    press(&mut app, key(KeyCode::Char(' '))); // Live
    press(&mut app, key(KeyCode::BackTab)); // Scope
    press(&mut app, key(KeyCode::Char(' ')));
    let shown = render_screen(&mut app, 120, 40);
    assert!(
        shown.contains("1 eligible open session in 'All'"),
        "{shown}"
    );

    press(&mut app, key(KeyCode::Tab)); // Mode
    press(&mut app, key(KeyCode::Char(' '))); // Restart
    assert!(press(&mut app, key(KeyCode::Enter)).is_empty());
    assert!(matches!(app.modal, Modal::SelectModel(_)));

    press(&mut app, key(KeyCode::Char(' '))); // Live
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(acted_on(&effects), ["beta-1"]);
}

#[test]
fn lowercase_d_does_not_delete_tiles_or_groups() {
    let mut store = TabGroupStore::new_in_memory();
    store.create_group("Ops").unwrap();
    let mut app = app_with_groups(store);
    app.set_active_tab(ActiveTab::TabGroup("Ops".into()));
    assert!(press(&mut app, key(KeyCode::Char('d'))).is_empty());
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn group_session_start_resume_and_restart_co_locate_with_open_control_plane_excluding_self() {
    let mut store = TabGroupStore::new_in_memory();
    store.create_group("Ops").unwrap();
    // WORKING_ID is open -> Control Plane; IDLE_ID (open) and CLOSED_ID (closed) are workers.
    store
        .assign_session(AGENT_ID, WORKING_ID, Some("Ops"))
        .unwrap();
    store
        .set_control_plane("Ops", Some(endpoint(WORKING_ID)))
        .unwrap();
    store
        .assign_session(AGENT_ID, IDLE_ID, Some("Ops"))
        .unwrap();
    store
        .assign_session(AGENT_ID, CLOSED_ID, Some("Ops"))
        .unwrap();

    let mut app = app_with_groups(store);
    app.view.hide_closed = false;
    app.set_active_tab(ActiveTab::TabGroup("Ops".into()));

    // 1. Starting a new session in the group tab co-locates with the open Control Plane.
    press(&mut app, key(KeyCode::Char('+')));
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(
        &effects[..],
        [Effect::StartSession { co_locate_with, .. }]
            if co_locate_with.as_ref() == Some(&endpoint(WORKING_ID))
    ));

    // 2. Resuming a closed worker in the group co-locates with the open Control Plane.
    let effects = act(&mut app, Action::SwitchTo(endpoint(CLOSED_ID)));
    assert!(matches!(
        &effects[..],
        [Effect::ResumeSession { target, co_locate_with, .. }]
            if *target == endpoint(CLOSED_ID)
                && co_locate_with.as_ref() == Some(&endpoint(WORKING_ID))
    ));

    // 3. Restarting all sessions in the tab co-locates workers with the CP, but excludes CP itself.
    press(&mut app, key(KeyCode::Char('R')));
    press(&mut app, key(KeyCode::Char(' '))); // BulkScope::AllInTab
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(acted_on(&effects), [WORKING_ID, IDLE_ID]);
    for effect in &effects {
        let Effect::RestartSession {
            target,
            co_locate_with,
            ..
        } = effect
        else {
            panic!("expected RestartSession, got {effect:?}");
        };
        if *target == endpoint(WORKING_ID) {
            assert_eq!(*co_locate_with, None, "CP must not co-locate with itself");
        } else {
            assert_eq!(
                co_locate_with.as_ref(),
                Some(&endpoint(WORKING_ID)),
                "worker {target:?} must co-locate with open CP"
            );
        }
    }

    // 4. When the Control Plane is closed, new sessions do not co-locate with it.
    app.tab_groups
        .set_control_plane("Ops", Some(endpoint(CLOSED_ID)))
        .unwrap();
    press(&mut app, key(KeyCode::Char('+')));
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(
        &effects[..],
        [Effect::StartSession {
            co_locate_with: None,
            ..
        }]
    ));
}
