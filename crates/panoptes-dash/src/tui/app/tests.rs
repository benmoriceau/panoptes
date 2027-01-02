//! Behaviour of [`App::handle_event`] and [`App::update`], without a terminal.

use super::App;
use super::events::RELOAD_AFTER_SEND;
use crate::pending::PENDING_ATTACHMENT_TTL_MS;
use crate::tab_groups::TabGroupStore;
use crate::tui::action::{Action, AppEvent, Effect};
use crate::tui::state::{
    ActiveTab, ComposerState, LoadTicket, Modal, ModelApplyMode, NOTICE_LONG_MS, NOTICE_MS, Notice,
};
use crate::tui::test_support::{
    AGENT_ID, CLOSED_ID, FIXED_NOW_MS, IDLE_ID, SessionBuilder, WAITING_ID, WORKING_ID, act, app,
    app_with_groups, conversation, ctrl, dashboard, endpoint, key, message, model_option,
    open_detail, press, sample_dashboard, sample_sessions, select, selected_id, type_text,
};
use crossterm::event::KeyCode;
use panoptes_dash_core::adapter::ModelChoice;
use panoptes_dash_protocol::{
    DashboardState, MessageRole, SessionConversation, SessionEndpoint, SessionStatus,
};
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
        .map(|c: &SessionConversation| c.messages.iter().map(|m| m.content.clone()).collect())
        .unwrap_or_default()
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

// --- delete (dismiss) ---

#[test]
fn delete_asks_for_confirmation_and_cancel_keeps_the_session() {
    let mut app = app();
    select(&mut app, 2);
    assert!(press(&mut app, key(KeyCode::Char('x'))).is_empty());
    assert!(matches!(
        &app.modal,
        Modal::ConfirmDelete(confirm) if confirm.session.session_id == IDLE_ID
    ));
    assert!(press(&mut app, key(KeyCode::Char('n'))).is_empty());
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn confirming_delete_dismisses_the_session_it_was_asked_about() {
    let mut app = app();
    select(&mut app, 2);
    press(&mut app, key(KeyCode::Char('x')));
    // The grid changes under the dialog: the dialog's session is still the one removed.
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
    assert_eq!(notice_text(&app), "Removed snake-c9 from dashboard");
    handle(
        &mut app,
        AppEvent::DismissDone {
            label: "snake-c9".into(),
            result: Err("the dashboard engine stopped".into()),
        },
    );
    assert_eq!(
        notice_text(&app),
        "Remove failed: the dashboard engine stopped"
    );
    assert!(notice_is_error(&app));
}

#[test]
fn delete_without_sessions_opens_nothing() {
    let mut app = app();
    handle(&mut app, AppEvent::StateUpdated(DashboardState::default()));
    act(&mut app, Action::RequestDelete);
    assert!(matches!(app.modal, Modal::None));
}

// --- tab groups ---

#[test]
fn creating_a_tab_group_saves_and_reports_it() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('n')));
    type_text(&mut app, "Ops");
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(&effects[..], [Effect::SaveTabGroups(store)] if store.groups() == ["Ops"]));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(notice_text(&app), "Created group 'Ops'");
}

#[test]
fn invalid_tab_group_names_keep_the_dialog_open_with_the_error() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('n')));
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
    press(&mut app, key(KeyCode::Char('n')));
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

#[test]
fn deleting_a_tab_group_from_the_picker_keeps_it_open() {
    let mut store = TabGroupStore::new_in_memory();
    store.create_group("Core").unwrap();
    store.create_group("Ops").unwrap();
    store
        .assign_session(AGENT_ID, WORKING_ID, Some("Core"))
        .unwrap();
    let mut app = app_with_groups(store);
    app.set_active_tab(ActiveTab::TabGroup("Core".into()));
    press(&mut app, key(KeyCode::Char('g')));
    let effects = press(&mut app, key(KeyCode::Char('D')));
    assert!(matches!(&effects[..], [Effect::SaveTabGroups(store)] if store.groups() == ["Ops"]));
    assert_eq!(notice_text(&app), "Deleted group 'Core' (1 unassigned)");
    assert_eq!(app.active_tab, ActiveTab::Ungrouped);
    let Modal::AssignTabGroup(picker) = &app.modal else {
        panic!("picker closed");
    };
    assert_eq!(picker.options, ["Ops"]);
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
    handle(
        &mut app,
        AppEvent::TabGroupsSaved(Ok(TabGroupStore::new_in_memory())),
    );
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
    press(&mut app, key(KeyCode::Char('n')));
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
                ..Default::default()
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
            folder: None,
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
            folder: None,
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
            folder: None,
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
            folder: None,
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
                folder: None,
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
            folder: None,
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
            folder: None,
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
            folder: None,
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
            folder: None,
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

    // 2. Control-plane launch from `n` (New Group).
    press(&mut app, key(KeyCode::Char('n')));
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
            folder: None,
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
            folder: None,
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
    press(&mut app, key(KeyCode::Char('n')));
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
            folder: None,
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
    press(&mut app, key(KeyCode::Char('n')));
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
            folder: None,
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
                effort_levels: Vec::new(),
            }]),
        },
    );

    // Toggle scope to AllInTab, then pick model "opus" and submit.
    press(&mut app, key(KeyCode::Char(' ')));
    press(&mut app, key(KeyCode::Down));
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(effects.len(), 4);
    assert!(effects.iter().all(|e| matches!(
        e,
        Effect::RestartSession { reopen, .. } if reopen.model.model.as_deref() == Some("opus")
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
            effort: None,
        }]
    );

    // Open again, type custom model, toggle scope to AllInTab and mode to Restart.
    press(&mut app, key(KeyCode::Char('M')));
    type_text(&mut app, "opus");
    press(&mut app, key(KeyCode::Tab)); // Effort
    press(&mut app, key(KeyCode::Tab)); // Scope
    press(&mut app, key(KeyCode::Char(' '))); // AllInTab
    press(&mut app, key(KeyCode::Tab)); // Mode
    press(&mut app, key(KeyCode::Char(' '))); // Restart
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(effects.len(), 4);
    assert!(effects.iter().all(|e| matches!(
        e,
        Effect::RestartSession { reopen, .. } if reopen.model.model.as_deref() == Some("opus")
    )));
}

fn load_models(app: &mut App) {
    let models = vec![
        model_option("opus", &["low", "high"]),
        model_option("sonnet", &["low"]),
        model_option("haiku", &[]),
    ];
    handle(
        app,
        AppEvent::ModelsLoaded {
            agent_id: AGENT_ID.into(),
            result: Ok(models),
        },
    );
}

#[test]
fn restart_dialog_passes_the_effort_and_drops_it_for_a_model_without_that_level() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('R')));
    load_models(&mut app);
    press(&mut app, key(KeyCode::Down)); // opus
    press(&mut app, key(KeyCode::Tab)); // Effort
    press(&mut app, key(KeyCode::Right)); // low
    press(&mut app, key(KeyCode::Down)); // sonnet keeps low
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(
        &effects[..],
        [Effect::RestartSession { reopen, .. }]
            if reopen.model == ModelChoice::new(Some("sonnet"), Some("low"))
    ));

    press(&mut app, key(KeyCode::Char('R')));
    load_models(&mut app);
    press(&mut app, key(KeyCode::Down)); // opus
    press(&mut app, key(KeyCode::Tab)); // Effort
    press(&mut app, key(KeyCode::Right)); // low
    press(&mut app, key(KeyCode::Up)); // no choice
    press(&mut app, key(KeyCode::Up)); // haiku has no levels
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(
        &effects[..],
        [Effect::RestartSession { reopen, .. }] if reopen.model == ModelChoice::new(Some("haiku"), None)
    ));
}

#[test]
fn picking_an_effort_moves_the_model_dialog_to_restart_and_back_on_request() {
    let mut app = app();
    select(&mut app, 2); // idle session on agent-alpha
    press(&mut app, key(KeyCode::Char('M')));
    load_models(&mut app);
    press(&mut app, key(KeyCode::Tab)); // Effort
    press(&mut app, key(KeyCode::Left)); // wraps to high
    let Modal::SelectModel(dialog) = &app.modal else {
        panic!("expected the model dialog");
    };
    assert_eq!(dialog.mode, ModelApplyMode::Restart);

    press(&mut app, key(KeyCode::Tab)); // Scope
    press(&mut app, key(KeyCode::Tab)); // Mode
    press(&mut app, key(KeyCode::Char(' '))); // back to Live
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(
        &effects[..],
        [Effect::SetModel { model, effort, .. }]
            if model == "opus" && effort.as_deref() == Some("high")
    ));
}

#[test]
fn the_model_dialog_preselects_the_model_and_level_of_a_slug() {
    let mut app = app();
    select(&mut app, 2);
    press(&mut app, key(KeyCode::Char('M')));
    let Modal::SelectModel(dialog) = &mut app.modal else {
        panic!("expected the model dialog");
    };
    dialog.current_model = Some("opus-high".into());
    load_models(&mut app);
    let Modal::SelectModel(dialog) = &app.modal else {
        panic!("expected the model dialog");
    };
    assert_eq!(
        dialog.picker.choice(),
        ModelChoice::new(Some("opus"), Some("high"))
    );
    assert_eq!(dialog.mode, ModelApplyMode::Live, "nothing was picked yet");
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
    assert_eq!(effects.len(), 3);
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

// --- factories ---

fn factory_ready_app() -> App {
    let mut state = sample_dashboard();
    state
        .providers
        .push(panoptes_dash_protocol::ProviderManifest {
            agent_id: "claude-code".into(),
            display_name: "Claude Code".into(),
            protocol_version: panoptes_dash_protocol::PROTOCOL_VERSION.into(),
            supports_poll: true,
            supports_push: false,
            supports_send_message: true,
            supports_start_session: true,
            supports_resume_session: true,
            supports_restart_session: true,
            supports_model_selection: true,
            supports_set_title: false,
            supports_subagent_block: true,
        });
    let mut app = App::new(
        crate::tui::state::AppInfo {
            interval_ms: 1000,
            startup_warnings: Vec::new(),
            default_cwd: Some("/tmp/acme".into()),
        },
        state,
        TabGroupStore::new_in_memory(),
    );
    app.now_ms = FIXED_NOW_MS;
    app
}

#[test]
fn factory_blueprint_create_save_start_and_message_manager_lifecycle() {
    let mut app = factory_ready_app();

    // Open Factories modal -> New Blueprint.
    press(&mut app, key(KeyCode::Char('F')));
    assert!(matches!(app.modal, Modal::Factory(_)));
    press(&mut app, key(KeyCode::Char('n')));

    // Enter name "Acme" and folder stays "/tmp/acme".
    type_text(&mut app, "Acme");
    // Open Add Unit with Ctrl+A.
    press(&mut app, ctrl('a'));
    type_text(&mut app, "Backend API");
    press(&mut app, key(KeyCode::Tab)); // Role
    type_text(&mut app, "Builds HTTP endpoints");
    press(&mut app, key(KeyCode::Tab)); // RunsOn
    choose_unit_model(&mut app, "sonnet");
    press(&mut app, key(KeyCode::Tab)); // DocumentInput
    type_text(&mut app, "/docs/api.md");
    press(&mut app, key(KeyCode::Enter)); // attach doc
    press(&mut app, key(KeyCode::Tab)); // DocumentList
    press(&mut app, key(KeyCode::Tab)); // WorkInSubUnit
    press(&mut app, key(KeyCode::Char(' '))); // toggle on
    press(&mut app, ctrl('s')); // save unit back to blueprint

    // Save blueprint (Ctrl+S).
    let effects = press(&mut app, ctrl('s'));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::SaveFactories(_)))
    );
    let saved = app.factories.blueprint("Acme").expect("blueprint saved");
    assert_eq!(saved.units.len(), 1);
    assert_eq!(saved.units[0].title, "Backend API");
    assert_eq!(saved.units[0].attached_documents, ["/docs/api.md"]);
    assert!(saved.units[0].work_in_sub_unit);

    // Start factory from the list (Enter).
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.active_tab, ActiveTab::TabGroup("Acme".into()));
    assert_eq!(app.active_factory_name(), Some("Acme"));

    let starts: Vec<_> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::StartSession {
                agent_id, params, ..
            } => Some((agent_id.as_str(), params)),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0].0, "claude-code");
    assert_eq!(starts[0].1.title.as_deref(), Some("Acme: Factory Manager"));
    assert_eq!(starts[0].1.allow_subagents, Some(false));
    assert!(
        starts[0]
            .1
            .prompt
            .as_deref()
            .unwrap()
            .contains("this factory is not able to perform it")
    );
    assert_eq!(starts[1].0, "claude-code");
    assert_eq!(starts[1].1.title.as_deref(), Some("Acme: Backend API"));
    assert_eq!(starts[1].1.allow_subagents, Some(true));
    assert_eq!(starts[1].1.context_files, ["/docs/api.md"]);

    // Simulate out-of-order discovery: unit appears first, then manager.
    let unit_sess = SessionBuilder::new("u-backend-1")
        .agent("claude-code", "Claude Code")
        .cwd("/tmp/acme")
        .title("Acme: Backend API")
        .status(SessionStatus::Idle)
        .build();
    let mgr_sess = SessionBuilder::new("mgr-acme-1")
        .agent("claude-code", "Claude Code")
        .cwd("/tmp/acme")
        .title("Auto prompt title")
        .peer("Acme: Factory Manager")
        .status(SessionStatus::Idle)
        .build();
    let mut state = app.state.clone();
    state.sessions.push(unit_sess);
    // The session has given its own tile a title already.
    let early = SessionEndpoint {
        agent_id: "claude-code".into(),
        session_id: "u-backend-1".into(),
    };
    app.session_titles.set(&early, "Backend").unwrap();
    handle(&mut app, AppEvent::StateUpdated(state.clone()));
    assert!(app.tab_groups.control_plane_for("Acme").is_none());
    assert!(
        app.factories
            .open_unit_session("Acme", "Backend API", &app.state.sessions)
            .is_some()
    );
    assert_eq!(app.state.sessions.last().unwrap().title, "Backend API");

    state.sessions.push(mgr_sess);
    handle(&mut app, AppEvent::StateUpdated(state));
    assert_eq!(
        app.tab_groups
            .control_plane_for("Acme")
            .map(|e| e.session_id.as_str()),
        Some("mgr-acme-1")
    );
    let launched = &app.factories.instance("Acme").unwrap().manager_sessions;
    assert_eq!(launched[0].session_id, "mgr-acme-1");

    // Direct messaging to a non-manager factory unit from detail modal is refused.
    open_detail(&mut app, "u-backend-1");
    press(&mut app, key(KeyCode::Char('m')));
    assert!(app.modal.detail().unwrap().composer.is_none());
    assert!(notice_text(&app).contains("Factory Manager"));
    press(&mut app, key(KeyCode::Esc));

    // Pressing `m` on the Factory tab focuses the inline Manager input bar.
    press(&mut app, key(KeyCode::Char('m')));
    assert!(app.factory_input.focused);
    type_text(&mut app, "Build login route");
    let send_effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(
        send_effects,
        [Effect::SendMessage {
            target: SessionEndpoint {
                agent_id: "claude-code".into(),
                session_id: "mgr-acme-1".into(),
            },
            label: "Acme: Factory Manager".into(),
            message: "Build login route".into(),
        }]
    );

    // Send failure restores draft and error into the Manager input bar.
    handle(
        &mut app,
        AppEvent::MessageSent {
            target: SessionEndpoint {
                agent_id: "claude-code".into(),
                session_id: "mgr-acme-1".into(),
            },
            label: "Acme: Factory Manager".into(),
            result: Err("tmux unavailable".into()),
        },
    );
    assert_eq!(app.factory_input.editor.text(), "Build login route");
    assert_eq!(app.factory_input.error.as_deref(), Some("tmux unavailable"));
    assert!(app.factory_input.focused);

    // Deleting the factory tab group removes the active instance while keeping the blueprint.
    press(&mut app, key(KeyCode::Esc)); // unfocus input
    press(&mut app, key(KeyCode::Char('D')));
    press(&mut app, key(KeyCode::Char('y')));
    assert!(!app.factories.is_factory("Acme"));
    assert!(app.factories.blueprint("Acme").is_some());
}

fn models_loaded(app: &mut App, agent_id: &str, id: &str, levels: &[&str]) {
    let result = Ok(vec![crate::tui::test_support::model_option(id, levels)]);
    let agent_id = agent_id.to_string();
    handle(app, AppEvent::ModelsLoaded { agent_id, result });
}

/// From "Runs on" of a unit without an agent: keeps the agent offered and types the model `id`.
fn choose_unit_model(app: &mut App, id: &str) {
    press(app, key(KeyCode::Enter));
    press(app, key(KeyCode::Tab));
    type_text(app, id);
    press(app, key(KeyCode::Enter));
}

fn model_load(agent_id: &str) -> [Effect; 1] {
    [Effect::LoadModels {
        agent_id: agent_id.into(),
    }]
}

#[test]
fn factory_editors_choose_what_the_manager_and_each_unit_run_on() {
    let mut app = factory_ready_app();
    press(&mut app, key(KeyCode::Char('F')));
    press(&mut app, key(KeyCode::Char('n')));
    type_text(&mut app, "Acme");

    // The blueprint: a model and level of the default agent.
    press(&mut app, key(KeyCode::Tab));
    press(&mut app, key(KeyCode::Tab));
    assert_eq!(
        press(&mut app, key(KeyCode::Enter)),
        model_load("claude-code")
    );
    models_loaded(&mut app, "claude-code", "opus", &["low", "high"]);
    press(&mut app, key(KeyCode::Down));
    press(&mut app, key(KeyCode::Tab));
    press(&mut app, key(KeyCode::Right));
    press(&mut app, key(KeyCode::Enter));

    // A unit on another agent. A list that arrives for an agent left behind is ignored.
    press(&mut app, ctrl('a'));
    type_text(&mut app, "API");
    press(&mut app, key(KeyCode::Tab));
    type_text(&mut app, "Builds");
    press(&mut app, key(KeyCode::Tab));
    assert_eq!(
        press(&mut app, key(KeyCode::Enter)),
        model_load("claude-code")
    );
    assert_eq!(press(&mut app, key(KeyCode::Right)), model_load(AGENT_ID));
    models_loaded(&mut app, "claude-code", "opus", &["low", "high"]);
    models_loaded(&mut app, AGENT_ID, "alpha-1", &[]);
    press(&mut app, key(KeyCode::Down));
    press(&mut app, key(KeyCode::Enter));
    press(&mut app, ctrl('s'));

    let starts: Vec<_> = press(&mut app, ctrl('r'))
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::StartSession {
                agent_id, params, ..
            } => Some((agent_id, params.model, params.effort)),
            _ => None,
        })
        .collect();
    let some = |text: &str| Some(text.to_string());
    assert_eq!(
        starts,
        [
            ("claude-code".into(), some("opus"), some("low")),
            (AGENT_ID.into(), some("alpha-1"), None),
        ]
    );
    let instance = app.factories.instance("Acme").unwrap();
    assert_eq!(instance.model.as_deref(), Some("opus"));
}

#[test]
fn a_unit_without_a_model_is_not_saved_in_its_blueprint() {
    let mut app = factory_ready_app();
    press(&mut app, key(KeyCode::Char('F')));
    press(&mut app, key(KeyCode::Char('n')));
    type_text(&mut app, "Acme");
    press(&mut app, ctrl('a'));
    type_text(&mut app, "API");
    press(&mut app, key(KeyCode::Tab));
    type_text(&mut app, "Builds");
    assert_eq!(press(&mut app, ctrl('s')), []);

    let Modal::Factory(modal) = &app.modal else {
        panic!("dialog closed");
    };
    let crate::tui::state::FactoryModalView::UnitEditor { blueprint, unit } = &modal.view else {
        panic!("unit editor left");
    };
    assert!(blueprint.units.is_empty());
    let refused = crate::factories::FactoryError::UnitWithoutModel.to_string();
    assert_eq!(unit.error, Some(refused));
    assert!(app.factories.blueprints().is_empty());
}

#[test]
fn the_subagent_warning_follows_the_checkbox_and_the_agent_and_shows_at_start() {
    const WARNING: &str = "can't block sub-agents";
    let mut app = factory_ready_app();
    let mut bp = crate::factories::FactoryBlueprint::new("Acme", None);
    bp.units.push(crate::factories::UnitSpec {
        title: "API".into(),
        role: "Builds".into(),
        agent_id: Some(AGENT_ID.into()),
        model: Some("big".into()),
        ..Default::default()
    });
    app.factories.save_blueprint(&bp, None).unwrap();
    press(&mut app, key(KeyCode::Char('F')));
    press(&mut app, key(KeyCode::Char('e')));
    for _ in 0..3 {
        press(&mut app, key(KeyCode::Tab));
    }
    press(&mut app, key(KeyCode::Enter));

    let shown =
        |app: &mut App| crate::tui::test_support::render_screen(app, 100, 30).contains(WARNING);
    assert!(shown(&mut app));
    press(&mut app, key(KeyCode::BackTab)); // Save
    press(&mut app, key(KeyCode::BackTab)); // WorkInSubUnit
    press(&mut app, key(KeyCode::Char(' ')));
    assert!(!shown(&mut app));
    press(&mut app, key(KeyCode::Char(' ')));
    assert!(shown(&mut app));

    // Claude Code, the entry before the first agent, blocks them.
    act(&mut app, Action::OpenFactoryModelPicker);
    press(&mut app, key(KeyCode::BackTab));
    press(&mut app, key(KeyCode::Left));
    press(&mut app, key(KeyCode::Tab));
    type_text(&mut app, "sonnet");
    press(&mut app, key(KeyCode::Enter));
    assert!(!shown(&mut app));

    act(&mut app, Action::StartBlueprint("Acme".into()));
    assert!(notice_is_error(&app));
    assert!(notice_text(&app).contains("Starting factory"));
    assert!(notice_text(&app).contains("in the prompt (API)"));
}

#[test]
fn restarting_and_resuming_a_unit_keep_the_effort_of_its_factory() {
    let mut app = factory_ready_app();
    let blueprint = crate::factories::FactoryBlueprint {
        agent_id: AGENT_ID.into(),
        model: Some("opus".into()),
        effort: Some("high".into()),
        units: vec![crate::factories::UnitSpec {
            title: "API".into(),
            role: "r".into(),
            ..Default::default()
        }],
        ..crate::factories::FactoryBlueprint::new("Acme", None)
    };
    let instance = crate::factories::FactoryInstance::started(&blueprint, "Acme");
    app.factories.upsert_instance(instance);
    app.tab_groups.create_group("Acme").unwrap();
    app.tab_groups
        .assign_session(AGENT_ID, CLOSED_ID, Some("Acme"))
        .unwrap();
    app.factories
        .bind_unit_session("Acme", "API", endpoint(CLOSED_ID));
    let launched = ModelChoice::new(Some("opus"), Some("high"));
    app.factories
        .record_model("Acme", &endpoint(CLOSED_ID), &launched);
    let kept = ModelChoice::new(None, Some("high"));

    let effects = act(&mut app, Action::SwitchTo(endpoint(CLOSED_ID)));
    assert!(
        matches!(&effects[..], [Effect::ResumeSession { reopen, .. }] if reopen.model == kept),
        "{effects:?}"
    );

    open_detail(&mut app, CLOSED_ID);
    act(&mut app, Action::OpenRestartSession);
    let effects = act(&mut app, Action::SubmitRestartSession);
    assert!(
        matches!(&effects[..], [Effect::RestartSession { reopen, .. }] if reopen.model == kept),
        "{effects:?}"
    );

    // Asking for another model does not end that effort, as it may be refused.
    for (model, picked) in [("haiku", true), ("", false)] {
        open_detail(&mut app, CLOSED_ID);
        act(&mut app, Action::OpenRestartSession);
        let Modal::RestartSession(dialog) = &mut app.modal else {
            panic!("no restart dialog");
        };
        dialog.picker.insert(model);
        let effects = act(&mut app, Action::SubmitRestartSession);
        let [Effect::RestartSession { reopen, .. }] = &effects[..] else {
            panic!("{effects:?}");
        };
        let effort = (!picked).then_some("high");
        assert_eq!(reopen.model.effort.as_deref(), effort);
    }
}

#[test]
fn leaving_the_factory_model_dialog_keeps_the_saved_choice() {
    let mut app = factory_ready_app();
    let blueprint = crate::factories::FactoryBlueprint {
        agent_id: "gone".into(),
        model: Some("m".into()),
        effort: Some("high".into()),
        ..crate::factories::FactoryBlueprint::new("Acme", None)
    };
    app.factories.save_blueprint(&blueprint, None).unwrap();
    press(&mut app, key(KeyCode::Char('F')));
    press(&mut app, key(KeyCode::Char('e')));

    // Confirmed before any model list arrives, then left with Esc after changing the agent.
    for leave in [KeyCode::Enter, KeyCode::Esc] {
        act(&mut app, Action::OpenFactoryModelPicker);
        if leave == KeyCode::Esc {
            press(&mut app, ctrl('u'));
            press(&mut app, key(KeyCode::BackTab));
            press(&mut app, key(KeyCode::Right));
        }
        press(&mut app, key(leave));
        let Modal::Factory(modal) = &app.modal else {
            panic!("the factory editor is closed");
        };
        let crate::tui::state::FactoryModalView::BlueprintEditor(editor) = &modal.view else {
            panic!("not back in the editor");
        };
        assert_eq!(editor.to_blueprint(), blueprint);
    }
}

/// The blueprint "Acme" on claude-code, opus and high, whose unit "API" has no agent of its own.
fn blueprint_from_an_earlier_version() -> crate::factories::FactoryBlueprint {
    crate::factories::FactoryBlueprint {
        model: Some("opus".into()),
        effort: Some("high".into()),
        units: vec![crate::factories::UnitSpec {
            title: "API".into(),
            role: "r".into(),
            ..Default::default()
        }],
        ..crate::factories::FactoryBlueprint::new("Acme", None)
    }
}

#[test]
fn a_blueprint_with_a_unit_without_a_model_is_saved_but_not_started() {
    const REFUSED: &str =
        "Units without a model: API. Every unit of 'Acme' needs an agent and a model";
    let mut app = factory_ready_app();
    let blueprint = blueprint_from_an_earlier_version();
    app.factories.save_blueprint(&blueprint, None).unwrap();
    press(&mut app, key(KeyCode::Char('F')));
    assert_eq!(press(&mut app, key(KeyCode::Enter)), []);
    assert_eq!(notice_text(&app), REFUSED);
    let shown = |app: &mut App| crate::tui::test_support::render_screen(app, 160, 30);
    // In the list, and at the start of the footer's notice.
    let screen = shown(&mut app);
    assert!(
        screen.contains("without a model: API. Every unit of"),
        "{screen}"
    );
    assert!(
        screen.lines().last().unwrap().contains("model: API"),
        "{screen}"
    );
    // The next key clears it from the list.
    press(&mut app, key(KeyCode::Down));
    assert!(!shown(&mut app).contains("Every unit of 'Acme' needs"));

    press(&mut app, key(KeyCode::Char('e')));
    press(&mut app, ctrl('u'));
    type_text(&mut app, "Acme");
    let effects = press(&mut app, ctrl('r'));
    assert!(matches!(&effects[..], [Effect::SaveFactories(_)]));
    let Modal::Factory(modal) = &app.modal else {
        panic!("dialog closed");
    };
    let crate::tui::state::FactoryModalView::BlueprintEditor(editor) = &modal.view else {
        panic!("blueprint editor left");
    };
    assert_eq!(editor.error.as_deref(), Some(REFUSED));
    assert_eq!(app.factories.blueprint("Acme"), Some(&blueprint));
    assert!(app.factories.instance("Acme").is_none());
    assert!(app.tab_groups.groups().is_empty());
}

#[test]
fn a_running_factory_still_starts_a_unit_without_an_agent_on_its_managers_choice() {
    let mut app = factory_ready_app();
    let blueprint = blueprint_from_an_earlier_version();
    app.factories.create_factory(&blueprint, "Acme", None, 0);
    app.tab_groups.create_group("Acme").unwrap();
    let launched: Vec<_> = app
        .start_missing("Acme")
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::StartSession {
                agent_id, params, ..
            } => Some((agent_id, params.model, params.effort)),
            _ => None,
        })
        .collect();
    let choice = (
        "claude-code".to_string(),
        Some("opus".to_string()),
        Some("high".to_string()),
    );
    assert_eq!(launched, [choice.clone(), choice]);
    assert_eq!(
        app.factories.instance("Acme").unwrap().units,
        blueprint.units
    );
}

#[test]
fn factory_refuses_starting_empty_blueprint() {
    let mut app = factory_ready_app();
    let empty_bp = crate::factories::FactoryBlueprint::new("Empty", Some("/tmp/acme".into()));
    app.factories.save_blueprint(&empty_bp, None).unwrap();
    let effects = act(&mut app, Action::StartBlueprint("Empty".into()));
    assert!(effects.is_empty());
    assert!(notice_is_error(&app));
    assert!(notice_text(&app).contains("no units"));
}

/// The dialog that names another factory: its name, folder and error.
fn new_factory_dialog(app: &App) -> Option<(&str, &str, Option<&str>)> {
    let Modal::Factory(modal) = &app.modal else {
        return None;
    };
    let crate::tui::state::FactoryModalView::NewFactory(dialog) = &modal.view else {
        return None;
    };
    Some((
        dialog.name.text(),
        dialog.folder.text(),
        dialog.error.as_deref(),
    ))
}

#[test]
fn a_second_factory_from_one_blueprint_gets_its_own_tab_folder_and_sessions() {
    let mut app = factory_ready_app();
    run_two_units(&mut app, "claude-code", false);
    let first = app.factories.instance("Acme").cloned();
    app.group_summaries
        .set("Acme 2", "An old tab", 1, None)
        .unwrap();

    press(&mut app, key(KeyCode::Char('F')));
    assert_eq!(press(&mut app, key(KeyCode::Enter)), []);
    assert_eq!(new_factory_dialog(&app), Some(("Acme 2", "", None)));
    // Esc goes back to the list, and the dialog opens again.
    press(&mut app, key(KeyCode::Esc));
    assert!(new_factory_dialog(&app).is_none());
    assert!(matches!(app.modal, Modal::Factory(_)));
    press(&mut app, key(KeyCode::Enter));
    press(&mut app, key(KeyCode::Tab));
    app.paste("/tmp/other");
    let effects = press(&mut app, key(KeyCode::Enter));

    assert_eq!(
        launched_titles(&effects),
        ["Acme 2: Factory Manager", "Acme 2: API", "Acme 2: UI"]
    );
    for effect in &effects {
        if let Effect::StartSession {
            params,
            co_locate_with,
            ..
        } = effect
        {
            assert_eq!(params.cwd.as_deref(), Some("/tmp/other"));
            assert_eq!(co_locate_with, &None);
        }
    }
    assert!(matches!(
        effects[..2],
        [Effect::SaveTabGroups(_), Effect::SaveFactories(_)]
    ));
    assert_eq!(app.active_tab, ActiveTab::TabGroup("Acme 2".into()));
    assert!(app.group_summaries.get("Acme 2").is_none());
    let second = app.factories.instance("Acme 2").unwrap();
    assert_eq!(second.blueprint_name, "Acme");
    assert!(second.unit_sessions.is_empty());
    assert_eq!(app.factories.instance("Acme").cloned(), first);

    // On its tab, `F` highlights the new factory, and the next one would be the third.
    press(&mut app, key(KeyCode::Char('F')));
    assert!(matches!(
        &app.modal,
        Modal::Factory(modal)
            if *modal == crate::tui::state::FactoryModalState::list(2)
    ));
    act(&mut app, Action::StartBlueprint("Acme".into()));
    assert_eq!(new_factory_dialog(&app).unwrap().0, "Acme 3");
}

#[rstest::rstest]
#[case::its_factory("acme", "", "already exists")]
#[case::an_ordinary_tab("Plain", "", "already exists")]
#[case::blank("  ", "", "empty")]
#[case::control_character_in_the_folder("New", "/tmp\u{7}", "control")]
fn the_dialog_refuses_what_it_cannot_start(
    #[case] name: &str,
    #[case] folder: &str,
    #[case] error: &str,
) {
    let mut app = factory_ready_app();
    run_two_units(&mut app, "claude-code", false);
    app.tab_groups.create_group("Plain").unwrap();
    let before = (app.tab_groups.groups().to_vec(), app.factories.clone());
    act(&mut app, Action::OpenFactories);
    act(&mut app, Action::StartBlueprint("Acme".into()));
    let create = Action::CreateFactory {
        blueprint: "Acme".into(),
        name: name.into(),
        folder: folder.into(),
    };
    assert_eq!(act(&mut app, create), []);
    let shown = new_factory_dialog(&app).unwrap().2.unwrap();
    assert!(shown.contains(error), "{shown}");
    assert_eq!(app.tab_groups.groups(), before.0);
    assert_eq!(app.factories, before.1);

    // Typing takes the error away.
    press(&mut app, key(KeyCode::Char('x')));
    assert_eq!(new_factory_dialog(&app).unwrap().2, None);
}

#[test]
fn an_ordinary_tab_with_the_blueprints_name_makes_the_dialog_open() {
    let mut app = factory_ready_app();
    run_two_units(&mut app, "claude-code", false);
    app.factories.remove_instance("Acme");
    act(&mut app, Action::OpenFactories);
    assert_eq!(press(&mut app, key(KeyCode::Enter)), []);
    assert_eq!(new_factory_dialog(&app).unwrap().0, "Acme 2");
}

#[test]
fn save_and_start_asks_for_a_name_when_the_blueprint_has_a_factory() {
    let mut app = factory_ready_app();
    run_two_units(&mut app, "claude-code", false);
    act(&mut app, Action::OpenFactories);
    press(&mut app, key(KeyCode::Char('e')));
    let effects = press(&mut app, ctrl('r'));
    assert!(matches!(&effects[..], [Effect::SaveFactories(_)]));
    assert_eq!(new_factory_dialog(&app).unwrap().0, "Acme 2");
    press(&mut app, key(KeyCode::Esc));
    assert!(matches!(
        &app.modal,
        Modal::Factory(modal)
            if matches!(modal.view, crate::tui::state::FactoryModalView::BlueprintEditor(_))
    ));
}

/// What a command that runs beside the dashboard saves: a second factory "Acme 0".
fn saved_by_a_command(app: &App) -> (TabGroupStore, crate::factories::FactoryStore) {
    let (mut groups, mut factories) = (app.tab_groups.clone(), app.factories.clone());
    let blueprint = factories.blueprint("Acme").unwrap().clone();
    factories.create_factory(&blueprint, "Acme 0", None, 0);
    groups.create_group("Acme 0").unwrap();
    let manager = Some(endpoint(IDLE_ID));
    groups.set_control_plane("Acme 0", manager).unwrap();
    (groups, factories)
}

#[test]
fn the_dashboard_takes_over_what_a_command_saved_and_keeps_its_own_changes() {
    use crate::changes::SharedStore;
    let dir = tempfile::tempdir().unwrap();
    let (groups_path, factories_path) = (dir.path().join("g.json"), dir.path().join("f.json"));
    let mut app = factory_ready_app();
    app.tab_groups = TabGroupStore::load_from_path(groups_path.clone()).0;
    app.factories = crate::factories::FactoryStore::load_from_path(factories_path.clone()).0;
    run_two_units(&mut app, AGENT_ID, false);
    app.tab_groups.save().unwrap();
    app.factories.save().unwrap();
    act(&mut app, Action::OpenFactories);
    press(&mut app, key(KeyCode::Down));

    let (mut groups, mut factories) = saved_by_a_command(&app);
    groups.save().unwrap();
    factories.save().unwrap();

    // Not saved yet when the file is read again.
    app.tab_groups.create_group("Mine").unwrap();
    let state = app.state.clone();
    let effects = handle(&mut app, AppEvent::StateUpdated(state));
    assert!(effects.contains(&Effect::ReloadTabGroups(groups_path.clone())));
    assert!(effects.contains(&Effect::ReloadFactories(factories_path.clone())));
    let groups = TabGroupStore::reload(groups_path).unwrap();
    let factories = crate::factories::FactoryStore::reload(factories_path).unwrap();
    handle(&mut app, AppEvent::TabGroupsLoaded(groups));
    handle(&mut app, AppEvent::FactoriesLoaded(factories));

    assert_eq!(app.tab_groups.groups(), ["Acme", "Mine", "Acme 0"]);
    assert_eq!(
        app.tab_groups.control_plane_for("Acme 0"),
        Some(&endpoint(IDLE_ID))
    );
    assert!(app.factories.is_factory("Acme 0"));
    // "Acme" is still highlighted, one row further down if the new factory came before it.
    let row = app.highlighted_factory_row();
    assert_eq!(row, Some((true, "Acme".to_string())));
}

#[test]
fn a_change_made_while_the_dashboard_saves_is_kept() {
    let mut app = factory_ready_app();
    app.tab_groups.create_group("One").unwrap();
    let Effect::SaveTabGroups(saved) = app.save_tab_groups() else {
        panic!("not a save");
    };
    app.tab_groups.delete_group("One").unwrap();
    app.tab_groups.create_group("Two").unwrap();
    handle(&mut app, AppEvent::TabGroupsSaved(Ok(saved)));
    assert_eq!(app.tab_groups.groups(), ["Two"]);
}

#[test]
fn a_factory_row_starts_what_is_missing_and_explains_the_rest() {
    let mut app = factory_ready_app();
    run_two_units(&mut app, AGENT_ID, false);
    app.state.providers[0].supports_start_session = true;
    app.state.providers[0].supports_send_message = true;
    act(&mut app, Action::OpenFactories);
    press(&mut app, key(KeyCode::Down));
    for (letter, explained) in [('e', "cannot be edited"), ('D', "delete its tab")] {
        assert_eq!(press(&mut app, key(KeyCode::Char(letter))), []);
        assert!(notice_text(&app).contains(explained));
        assert!(matches!(app.modal, Modal::Factory(_)));
    }
    assert_eq!(app.factories.blueprints().len(), 1);
    // The unit UI is open.
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(
        launched_titles(&effects),
        ["Acme: Factory Manager", "Acme: API"]
    );
}

#[test]
fn the_factory_list_and_the_dialog_for_another_factory() {
    let mut app = factory_ready_app();
    run_two_units(&mut app, AGENT_ID, false);
    let blueprint = app.factories.blueprint("Acme").unwrap().clone();
    let mut old = blueprint.clone();
    old.units.pop();
    app.factories
        .create_factory(&old, "Acme 2", Some("/srv/other".into()), 0);
    let gone = crate::factories::FactoryBlueprint::new("Gone", None);
    app.factories.create_factory(&gone, "Website", None, 0);
    for name in ["Acme 2", "Website"] {
        app.tab_groups.create_group(name).unwrap();
    }
    act(&mut app, Action::OpenFactories);
    insta::assert_snapshot!(
        "factory_list",
        crate::tui::test_support::render_screen(&mut app, 80, 24)
    );
    press(&mut app, key(KeyCode::Enter));
    insta::assert_snapshot!(
        "new_factory_dialog",
        crate::tui::test_support::render_screen(&mut app, 80, 24)
    );
}

#[test]
fn plus_on_factory_tab_adds_a_unit_to_that_factory_only() {
    let mut app = factory_ready_app();
    run_two_units(&mut app, "claude-code", false);
    let blueprint = app.factories.blueprint("Acme").cloned();
    app.set_active_tab(ActiveTab::TabGroup("Acme".into()));

    press(&mut app, key(KeyCode::Char('+')));
    let screen = crate::tui::test_support::render_screen(&mut app, 100, 30);
    assert!(screen.contains("(choose an agent and a model)"), "{screen}");
    // A title that is taken is refused, and can be corrected.
    type_text(&mut app, "ui");
    press(&mut app, key(KeyCode::Tab));
    type_text(&mut app, "Runs tests");
    // So is a unit without a model.
    assert_eq!(press(&mut app, ctrl('s')), []);
    let screen = crate::tui::test_support::render_screen(&mut app, 100, 30);
    assert!(screen.contains("needs an agent and a model"), "{screen}");
    assert_eq!(app.factories.instance("Acme").unwrap().units.len(), 2);
    press(&mut app, key(KeyCode::Tab));
    choose_unit_model(&mut app, "sonnet");
    assert_eq!(press(&mut app, ctrl('s')), []);
    let screen = crate::tui::test_support::render_screen(&mut app, 100, 30);
    assert!(screen.contains("Unit 'UI' already exists"), "{screen}");
    press(&mut app, key(KeyCode::BackTab));
    press(&mut app, key(KeyCode::BackTab));
    press(&mut app, ctrl('u'));
    type_text(&mut app, "QA");
    let effects = press(&mut app, ctrl('s'));
    assert!(matches!(&effects[..], [Effect::SaveFactories(_)]));
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(
        notice_text(&app),
        "Added 'QA' to 'Acme' only. Press F, then Enter, to start it."
    );
    assert_eq!(app.factories.instance("Acme").unwrap().units.len(), 3);
    assert_eq!(app.factories.blueprint("Acme").cloned(), blueprint);

    press(&mut app, key(KeyCode::Char('F')));
    let effects = press(&mut app, key(KeyCode::Enter));
    let launched = effects.iter().find_map(|effect| match effect {
        Effect::StartSession {
            agent_id, params, ..
        } if params.title.as_deref() == Some("Acme: QA") => {
            Some((agent_id.as_str(), params.model.as_deref(), &params.effort))
        }
        _ => None,
    });
    assert_eq!(
        launched,
        Some(("claude-code", Some("sonnet"), &None)),
        "{effects:?}"
    );
}

#[test]
fn factory_tab_renders_summary_manager_input_and_tiles() {
    use crate::tui::test_support::render_screen;

    let mut app = factory_ready_app();
    let mut bp = crate::factories::FactoryBlueprint::new("Acme", Some("/tmp/acme".into()));
    bp.units.push(crate::factories::UnitSpec {
        title: "Backend API".into(),
        role: "Builds API".into(),
        attached_documents: Vec::new(),
        work_in_sub_unit: false,
        agent_id: None,
        model: None,
        effort: None,
    });
    app.factories.save_blueprint(&bp, None).unwrap();
    app.tab_groups.create_group("Acme").unwrap();
    let mgr_ep = SessionEndpoint {
        agent_id: "claude-code".into(),
        session_id: "mgr-1".into(),
    };
    let unit_ep = SessionEndpoint {
        agent_id: "claude-code".into(),
        session_id: "u-1".into(),
    };
    app.tab_groups
        .set_control_plane("Acme", Some(mgr_ep))
        .unwrap();
    app.tab_groups
        .assign_session("claude-code", "u-1", Some("Acme"))
        .unwrap();
    app.factories
        .upsert_instance(crate::factories::FactoryInstance {
            group: "Acme".into(),
            blueprint_name: "Acme".into(),
            agent_id: "claude-code".into(),
            model: None,
            effort: None,
            cwd: Some("/tmp/acme".into()),
            units: bp.units.clone(),
            started: true,
            created_at_ms: None,
            unit_sessions: Vec::new(),
            manager_sessions: Vec::new(),
            launched_models: Vec::new(),
        });
    app.factories
        .bind_unit_session("Acme", "Backend API", unit_ep);
    app.state.sessions = vec![
        SessionBuilder::new("mgr-1")
            .agent("claude-code", "Claude Code")
            .title("Factory Manager")
            .status(SessionStatus::Idle)
            .build(),
        SessionBuilder::new("u-1")
            .agent("claude-code", "Claude Code")
            .title("Backend API")
            .status(SessionStatus::Working)
            .build(),
    ];
    app.set_active_tab(ActiveTab::TabGroup("Acme".into()));

    let screen = render_screen(&mut app, 120, 32);
    assert!(screen.contains("❖ Acme"), "{screen}");
    assert!(screen.contains("Summary · ❖ Acme"), "{screen}");
    assert!(screen.contains("Manager Input · ❖ Acme"), "{screen}");
    assert!(screen.contains("Factory Manager"), "{screen}");
    assert!(screen.contains("Backend API"), "{screen}");
    let summary_pos = screen.find("Summary · ❖ Acme").unwrap();
    let input_pos = screen.find("Manager Input · ❖ Acme").unwrap();
    assert!(
        summary_pos < input_pos,
        "Manager input must appear below Summary"
    );
}

#[test]
fn a_factory_offers_only_agents_that_can_receive_messages() {
    let mut app = factory_ready_app();
    let mut deaf = app.state.providers[0].clone();
    deaf.agent_id = "deaf".into();
    deaf.supports_send_message = false;
    app.state.providers.push(deaf);
    let offered = |providers: Vec<panoptes_dash_protocol::ProviderManifest>| {
        providers.iter().any(|provider| provider.agent_id == "deaf")
    };
    assert!(offered(app.launchable_providers()));
    assert!(!offered(app.factory_providers()));
}

/// The sample tab with one more session, of an agent whose models are not loaded.
fn mixed_tab() -> App {
    let mut app = app();
    for provider in &mut app.state.providers {
        provider.supports_restart_session = true;
        provider.supports_model_selection = true;
    }
    let mut other = app.state.sessions[0].clone();
    other.agent_id = "agent-beta".into();
    other.session_id = "beta-1".into();
    app.state.sessions.push(other);
    app
}

/// The agents that `effects` restart or switch, without repeats.
fn agents_changed(effects: &[Effect]) -> Vec<&str> {
    let mut agents: Vec<&str> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::RestartSession { target, .. } | Effect::SetModel { target, .. } => {
                Some(target.agent_id.as_str())
            }
            _ => None,
        })
        .collect();
    agents.sort_unstable();
    agents.dedup();
    agents
}

#[test]
fn a_model_picked_for_the_whole_tab_goes_to_one_agent_only() {
    for (dialog, scope_first) in [('R', true), ('M', false)] {
        let mut app = mixed_tab();
        press(&mut app, key(KeyCode::Char(dialog)));
        load_models(&mut app);
        if scope_first {
            press(&mut app, key(KeyCode::Char(' ')));
            press(&mut app, key(KeyCode::Down)); // opus
        } else if let Modal::SelectModel(dialog) = &mut app.modal {
            dialog.scope = crate::tui::state::BulkScope::AllInTab;
        }
        let effects = press(&mut app, key(KeyCode::Enter));
        assert!(!effects.is_empty(), "{dialog}");
        assert_eq!(agents_changed(&effects), [AGENT_ID], "{dialog}");
        let notice = app.notice.as_ref().unwrap();
        assert!(
            notice.text.contains("1 of another agent left out"),
            "{notice:?}"
        );
    }
}

#[test]
fn restarting_a_whole_tab_without_a_model_reaches_every_agent() {
    let mut app = mixed_tab();
    press(&mut app, key(KeyCode::Char('R')));
    load_models(&mut app);
    press(&mut app, key(KeyCode::Char(' ')));
    let effects = press(&mut app, key(KeyCode::Enter));
    assert_eq!(agents_changed(&effects), [AGENT_ID, "agent-beta"]);
}

/// The titles of the sessions that `effects` start.
fn launched_titles(effects: &[Effect]) -> Vec<&str> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::StartSession { params, .. } => params.title.as_deref(),
            _ => None,
        })
        .collect()
}

/// Runs the factory "Acme" on `agent`, with the units API (no sub-agents) and UI.
fn run_two_units(app: &mut App, agent: &str, ui_sub_agents: bool) {
    let unit = |title: &str, work_in_sub_unit| crate::factories::UnitSpec {
        title: title.into(),
        role: "r".into(),
        work_in_sub_unit,
        agent_id: Some(agent.into()),
        model: Some("big".into()),
        ..Default::default()
    };
    let blueprint = crate::factories::FactoryBlueprint {
        agent_id: agent.into(),
        units: vec![unit("API", false), unit("UI", ui_sub_agents)],
        ..crate::factories::FactoryBlueprint::new("Acme", None)
    };
    app.factories.save_blueprint(&blueprint, None).unwrap();
    app.factories.create_factory(&blueprint, "Acme", None, 0);
    app.tab_groups.create_group("Acme").unwrap();
    for (title, id) in [("API", CLOSED_ID), ("UI", WORKING_ID)] {
        app.tab_groups
            .assign_session(AGENT_ID, id, Some("Acme"))
            .unwrap();
        app.factories.bind_unit_session("Acme", title, endpoint(id));
    }
}

#[test]
fn an_edited_blueprint_leaves_its_factory_and_later_launches_as_they_were() {
    let mut app = factory_ready_app();
    run_two_units(&mut app, AGENT_ID, false);
    let before = app.factories.instance("Acme").unwrap().clone();
    let edited = crate::factories::FactoryBlueprint {
        model: Some("new".into()),
        units: vec![crate::factories::UnitSpec {
            title: "API".into(),
            role: "new".into(),
            attached_documents: vec!["/new.md".into()],
            work_in_sub_unit: true,
            ..Default::default()
        }],
        ..crate::factories::FactoryBlueprint::new("Acme", None)
    };
    let mut editor = crate::tui::state::BlueprintEditorState::from_blueprint(&edited);
    editor.original_name = Some("Acme".into());
    app.modal = Modal::Factory(crate::tui::state::FactoryModalState {
        view: crate::tui::state::FactoryModalView::BlueprintEditor(Box::new(editor)),
    });
    let save = Action::SaveFactoryBlueprint { start_after: false };
    act(&mut app, save);
    assert_eq!(
        notice_text(&app),
        "Saved. 1 running factory keeps the version it started with."
    );
    assert_eq!(app.factories.blueprint("Acme"), Some(&edited));
    assert_eq!(app.factories.instance("Acme"), Some(&before));

    // The closed unit is launched again, from the factory's own definition.
    app.state.providers[0].supports_start_session = true;
    app.state.providers[0].supports_send_message = true;
    let effects = act(&mut app, Action::StartMissing("Acme".into()));
    assert_eq!(
        launched_titles(&effects),
        ["Acme: Factory Manager", "Acme: API"]
    );
    let Some(Effect::StartSession { params, .. }) = effects.last() else {
        panic!("{effects:?}");
    };
    assert_eq!(params.model.as_deref(), Some("big"));
    assert_eq!(params.allow_subagents, Some(false));
    assert!(params.context_files.is_empty());
    assert!(!params.prompt.as_ref().unwrap().contains("new"));

    act(&mut app, Action::OpenFactories);
    act(&mut app, Action::DeleteFactoryBlueprint("Acme".into()));
    assert_eq!(app.factories.instance("Acme"), Some(&before));
}

/// Runs "Acme" with both units and an open Manager, which is `IDLE_ID`. `recorded` is whether
/// the factory itself knows it, which one started by an earlier version does not.
fn run_acme_with_manager(recorded: bool) -> App {
    let mut app = factory_ready_app();
    run_two_units(&mut app, AGENT_ID, false);
    app.state.providers[0].supports_start_session = true;
    app.state.providers[0].supports_send_message = true;
    let manager = endpoint(IDLE_ID);
    if recorded {
        app.factories.bind_manager("Acme", &manager);
    }
    app.tab_groups
        .set_control_plane("Acme", Some(manager))
        .unwrap();
    for name in ["Plain", "Other"] {
        app.tab_groups.create_group(name).unwrap();
    }
    let blueprint = app.factories.blueprint("Acme").unwrap().clone();
    app.factories.create_factory(&blueprint, "Other", None, 0);
    app
}

/// Moves `IDLE_ID` to the tab `to` as the user does, or to no tab.
fn move_manager(app: &mut App, to: Option<&str>) -> Vec<Effect> {
    app.set_active_tab(ActiveTab::All);
    open_detail(app, IDLE_ID);
    act(app, Action::OpenAssignTabGroup);
    let effects = act(app, Action::AssignTabGroup(to.map(str::to_string)));
    app.modal = Modal::None;
    assert_eq!(app.tab_groups.group_for(AGENT_ID, IDLE_ID), to);
    effects
}

#[rstest::rstest]
fn a_moved_manager_stays_the_manager_of_its_factory(
    #[values(true, false)] recorded: bool,
    #[values(&[Some("Plain")], &[Some("Other")], &[None], &[Some("Other"), Some("Acme")])]
    moves: &[Option<&str>],
) {
    let mut app = run_acme_with_manager(recorded);
    for to in moves {
        move_manager(&mut app, *to);
    }

    // Only the closed unit is launched, next to the Manager.
    let effects = act(&mut app, Action::StartMissing("Acme".into()));
    assert_eq!(launched_titles(&effects), ["Acme: API"]);
    let back = moves.last() == Some(&Some("Acme"));
    assert_eq!(
        crate::tui::test_support::render_screen(&mut app, 120, 40).contains("★ Acme"),
        back
    );
    let Some(Effect::StartSession { co_locate_with, .. }) = effects.last() else {
        panic!("{effects:?}");
    };
    assert_eq!(co_locate_with.as_ref(), Some(&endpoint(IDLE_ID)));

    // The input bar of the factory's tab is online and reaches it.
    let screen = crate::tui::test_support::render_screen(&mut app, 120, 40);
    assert!(!screen.contains("no orchestrator"), "{screen}");
    press(&mut app, key(KeyCode::Char('m')));
    type_text(&mut app, "Go on");
    let effects = press(&mut app, key(KeyCode::Enter));
    let [Effect::SendMessage { target, label, .. }] = &effects[..] else {
        panic!("{effects:?}");
    };
    assert_eq!(*target, endpoint(IDLE_ID));
    let (target, label) = (target.clone(), label.clone());
    let result = Err("busy".to_string());
    handle(
        &mut app,
        AppEvent::MessageSent {
            target,
            label,
            result,
        },
    );
    assert_eq!(app.factory_input.editor.text(), "Go on");
    press(&mut app, key(KeyCode::Esc));

    // The user can also write to it directly, wherever it is.
    app.set_active_tab(ActiveTab::All);
    open_detail(&mut app, IDLE_ID);
    press(&mut app, key(KeyCode::Char('m')));
    assert!(app.modal.detail().unwrap().composer.is_some());
}

#[test]
fn a_moved_manager_counts_as_open_and_manages_no_other_factory() {
    let mut app = run_acme_with_manager(true);
    move_manager(&mut app, Some("Other"));
    let counts = |name: &str| {
        let factory = app.factories.instance(name).unwrap();
        crate::tui::state::open_sessions(
            factory,
            &app.factories,
            &app.tab_groups,
            &app.state.sessions,
        )
    };
    assert_eq!(counts("Acme"), (2, 3));
    assert_eq!(counts("Other"), (0, 3));
    let effects = act(&mut app, Action::StartMissing("Other".into()));
    assert!(launched_titles(&effects).contains(&"Other: Factory Manager"));
}

#[test]
fn a_new_manager_is_launched_once_the_moved_one_has_closed() {
    let mut app = run_acme_with_manager(true);
    move_manager(&mut app, Some("Plain"));
    let sessions = &mut app.state.sessions;
    let manager = sessions.iter_mut().find(|s| s.session_id == IDLE_ID);
    manager.unwrap().status = SessionStatus::Close;
    let effects = act(&mut app, Action::StartMissing("Acme".into()));
    assert!(launched_titles(&effects).contains(&"Acme: Factory Manager"));
}

#[test]
fn a_manager_named_by_its_provider_is_recorded_with_its_factory() {
    let mut app = factory_ready_app();
    run_two_units(&mut app, "claude-code", false);
    let effects = act(&mut app, Action::StartMissing("Acme".into()));
    let ticket = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::StartSession { ticket, .. } => Some(*ticket),
            _ => None,
        })
        .unwrap();
    let effects = handle(
        &mut app,
        AppEvent::SessionStarted {
            ticket,
            agent_id: "claude-code".into(),
            display_name: "Claude Code".into(),
            folder: None,
            result: Ok(panoptes_dash_protocol::StartSessionResult {
                ok: true,
                session_id: Some("m".into()),
                launch: None,
            }),
        },
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::SaveFactories(_)))
    );
    let launched = &app.factories.instance("Acme").unwrap().manager_sessions;
    assert_eq!(launched[0].session_id, "m");
}

#[test]
fn starting_where_an_earlier_factory_left_a_record_takes_over_no_session() {
    let mut app = factory_ready_app();
    run_two_units(&mut app, "claude-code", false);
    app.tab_groups.delete_group("Acme").unwrap();
    let effects = act(&mut app, Action::StartBlueprint("Acme".into()));
    assert_eq!(
        launched_titles(&effects),
        ["Acme: Factory Manager", "Acme: API", "Acme: UI"]
    );
    let factory = app.factories.instance("Acme").unwrap();
    assert!(factory.unit_sessions.is_empty());
}

#[test]
fn a_new_blueprint_can_be_saved_again_after_a_refused_start() {
    use crate::tui::state::FactoryModalView;
    let mut app = factory_ready_app();
    act(&mut app, Action::OpenFactories);
    press(&mut app, key(KeyCode::Char('n')));
    let Modal::Factory(modal) = &mut app.modal else {
        panic!("no factory dialog");
    };
    let FactoryModalView::BlueprintEditor(blueprint) = &mut modal.view else {
        panic!("no blueprint editor");
    };
    blueprint.name.insert_str("Fresh");
    // Without a unit, the start is refused.
    act(&mut app, Action::SaveFactoryBlueprint { start_after: true });
    act(
        &mut app,
        Action::SaveFactoryBlueprint { start_after: false },
    );
    assert!(notice_text(&app).contains("Saved factory blueprint"));
    assert_eq!(app.factories.blueprints().len(), 1);
}

#[rstest::rstest]
#[case::restart(false)]
#[case::live_model_change(true)]
fn only_a_successful_model_change_ends_the_launch_record(#[case] live: bool) {
    let mut app = factory_ready_app();
    run_two_units(&mut app, AGENT_ID, false);
    let target = endpoint(WORKING_ID);
    let launched = ModelChoice::new(Some("opus"), Some("high"));
    app.factories.record_model("Acme", &target, &launched);
    let finished = |ok: Option<bool>, picked: bool| {
        let refused = || "refused".to_string();
        if live {
            AppEvent::ModelSet {
                target: endpoint(WORKING_ID),
                label: "x".into(),
                model: "haiku".into(),
                result: ok
                    .map(|ok| panoptes_dash_protocol::SetModelResult { ok, detail: None })
                    .ok_or_else(refused),
            }
        } else {
            AppEvent::SessionRestarted {
                target: endpoint(WORKING_ID),
                label: "x".into(),
                picked,
                result: ok
                    .map(|ok| panoptes_dash_protocol::RestartSessionResult { ok, launch: None })
                    .ok_or_else(refused),
            }
        }
    };
    for (ok, picked) in [(None, true), (Some(false), true), (Some(true), false)] {
        // A model change always has a model that was picked.
        if picked || !live {
            assert!(handle(&mut app, finished(ok, picked)).is_empty());
            assert!(app.factories.launched_model(&target).is_some());
        }
    }
    let effects = handle(&mut app, finished(Some(true), true));
    assert!(matches!(&effects[..], [Effect::SaveFactories(_)]));
    assert!(app.factories.launched_model(&target).is_none());
}

#[test]
fn unit_editor_role_moves_by_displayed_row_and_saves_multiline_unchanged() {
    use crate::tui::layout;
    use crate::tui::state::{FactoryModalView, UnitField};
    use ratatui::layout::Rect;

    let mut app = factory_ready_app();
    act(&mut app, Action::OpenFactories);
    press(&mut app, key(KeyCode::Char('n')));
    type_text(&mut app, "Acme");
    // Open Add Unit (Ctrl+A).
    press(&mut app, ctrl('a'));
    type_text(&mut app, "Implementor");
    press(&mut app, key(KeyCode::Tab));

    // Type one long paragraph (no newlines) that wraps across 3 displayed rows at width 74.
    let paragraph = format!("{}{}{}", "a".repeat(74), "b".repeat(74), "cccc");
    app.handle_event(AppEvent::Paste(paragraph.clone()), 1);

    // Lay out once so the unit editor records the role box's wrap width (74).
    layout::update(&mut app, Rect::new(0, 0, 80, 24));

    let role_cursor = |app: &App| {
        let Modal::Factory(modal) = &app.modal else {
            panic!("factory modal closed");
        };
        let FactoryModalView::UnitEditor { unit, .. } = &modal.view else {
            panic!("unit editor closed");
        };
        (unit.focus, unit.role.cursor(), unit.role_wrap_width)
    };
    assert_eq!(role_cursor(&app), (UnitField::Role, 152, Some(74)));

    // Up moves one displayed row up (row 2 col 4 -> row 1 col 4 = 78), not to 0.
    press(&mut app, key(KeyCode::Up));
    assert_eq!(role_cursor(&app).1, 78);
    // Up again -> row 0 col 4 = 4.
    press(&mut app, key(KeyCode::Up));
    assert_eq!(role_cursor(&app).1, 4);
    // Down -> back to row 1 col 4 = 78, then row 2 col 4 = 152.
    press(&mut app, key(KeyCode::Down));
    assert_eq!(role_cursor(&app).1, 78);
    press(&mut app, key(KeyCode::Down));
    assert_eq!(role_cursor(&app).1, 152);

    // Enter and Ctrl+J add newlines; Tab / Shift+Tab still leave the field.
    press(&mut app, key(KeyCode::Enter));
    type_text(&mut app, "Line 2");
    press(&mut app, ctrl('j'));
    type_text(&mut app, "Line 3");
    press(&mut app, key(KeyCode::Tab));
    assert_eq!(role_cursor(&app).0, UnitField::RunsOn);
    press(&mut app, key(KeyCode::BackTab));
    assert_eq!(role_cursor(&app).0, UnitField::Role);

    // Pick an agent/model on the unit and save it; role keeps exact newlines.
    if let Modal::Factory(modal) = &mut app.modal
        && let FactoryModalView::UnitEditor { unit, .. } = &mut modal.view
    {
        unit.agent_id = Some(AGENT_ID.into());
        unit.model.model = Some("opus".into());
    }
    press(&mut app, ctrl('s'));
    let Modal::Factory(modal) = &app.modal else {
        panic!("expected blueprint editor");
    };
    let FactoryModalView::BlueprintEditor(bp) = &modal.view else {
        panic!("expected blueprint editor");
    };
    let expected_role = format!("{paragraph}\nLine 2\nLine 3");
    assert_eq!(bp.units.len(), 1);
    assert_eq!(bp.units[0].role, expected_role);
}

#[test]
fn blueprint_export_delete_and_import_round_trip_through_tui_dialogs() {
    use crate::factories::{FactoryBlueprint, UnitSpec, export_blueprint, read_blueprint};
    use crate::tui::state::{BlueprintFileMode, FactoryModalView};
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let export_dir = dir.path().join("exports");
    std::fs::create_dir(&export_dir).unwrap();

    let mut app = factory_ready_app();
    let mut bp = FactoryBlueprint::new("Acme", Some("/tmp/acme".into()));
    bp.model = Some("opus".into());
    bp.effort = Some("high".into());
    bp.units.push(UnitSpec {
        title: "Implementor".into(),
        role: "Build features.\n\tKeep tests passing.".into(),
        attached_documents: vec!["/docs/spec.md".into()],
        work_in_sub_unit: true,
        agent_id: Some(AGENT_ID.into()),
        model: Some("opus".into()),
        effort: Some("high".into()),
    });
    let original = app.factories.save_blueprint(&bp, None).unwrap();

    // Open Factories list, press E -> export dialog.
    act(&mut app, Action::OpenFactories);
    press(&mut app, key(KeyCode::Char('E')));
    assert!(matches!(
        &app.modal,
        Modal::Factory(m) if matches!(
            &m.view,
            FactoryModalView::BlueprintFile(d)
                if matches!(&d.mode, BlueprintFileMode::Export { blueprint } if blueprint == "Acme")
        )
    ));

    // Replace default folder with temp export dir and submit.
    press(&mut app, ctrl('u'));
    type_text(&mut app, &export_dir.display().to_string());
    let effects = press(&mut app, key(KeyCode::Enter));
    let (export_ticket, export_bp, target_folder) = match &effects[..] {
        [
            Effect::ExportBlueprint {
                ticket,
                blueprint,
                folder,
            },
        ] => (*ticket, blueprint.clone(), folder.clone()),
        other => panic!("expected ExportBlueprint effect, got {other:?}"),
    };
    // Second Enter while busy is ignored.
    assert!(press(&mut app, key(KeyCode::Enter)).is_empty());

    // Execute real export and feed result back.
    let written = export_blueprint(&export_bp, &target_folder, false, None).unwrap();
    handle(
        &mut app,
        AppEvent::BlueprintExported {
            ticket: export_ticket,
            blueprint: "Acme".into(),
            result: Ok(written.clone()),
        },
    );
    assert!(notice_text(&app).contains(&written.display().to_string()));
    assert!(matches!(
        &app.modal,
        Modal::Factory(m) if matches!(&m.view, FactoryModalView::List { .. })
    ));

    // Delete blueprint from the list.
    press(&mut app, key(KeyCode::Char('D')));
    assert!(app.factories.blueprint("Acme").is_none());

    // Press I -> import dialog, enter file path, submit.
    press(&mut app, key(KeyCode::Char('I')));
    type_text(&mut app, &written.display().to_string());
    let effects = press(&mut app, key(KeyCode::Enter));
    let (read_ticket, read_path, override_name) = match &effects[..] {
        [Effect::ReadBlueprint { ticket, file, name }] => (*ticket, file.clone(), name.clone()),
        other => panic!("expected ReadBlueprint effect, got {other:?}"),
    };
    assert_eq!(override_name, None);
    assert!(press(&mut app, key(KeyCode::Enter)).is_empty());

    // Execute real read and feed result back.
    let decoded = read_blueprint(&read_path, None).unwrap();
    let effects = handle(
        &mut app,
        AppEvent::BlueprintRead {
            ticket: read_ticket,
            name: None,
            result: Ok(decoded),
        },
    );
    assert!(matches!(&effects[..], [Effect::SaveFactories(_)]));
    assert_eq!(app.factories.blueprint("Acme"), Some(&original));
    assert_eq!(
        app.highlighted_factory_row(),
        Some((false, "Acme".to_string()))
    );
}

#[test]
fn blueprint_export_and_import_refusals_name_taken_and_stale_tickets() {
    use crate::factories::FactoryBlueprint;
    use crate::tui::state::FactoryModalView;

    let mut app = factory_ready_app();
    run_two_units(&mut app, AGENT_ID, false);

    // E on a running factory row explains that only its blueprint can be exported.
    act(&mut app, Action::OpenFactories);
    press(&mut app, key(KeyCode::Down));
    assert_eq!(app.highlighted_factory_row(), Some((true, "Acme".into())));
    assert!(press(&mut app, key(KeyCode::Char('E'))).is_empty());
    assert!(notice_text(&app).contains("Export its blueprint instead"));

    // Export failure stays in the dialog with error shown.
    press(&mut app, key(KeyCode::Up));
    press(&mut app, key(KeyCode::Char('E')));
    press(&mut app, ctrl('u'));
    type_text(&mut app, "/nope");
    let export_t1 = match &press(&mut app, key(KeyCode::Enter))[..] {
        [Effect::ExportBlueprint { ticket, .. }] => *ticket,
        other => panic!("expected ExportBlueprint, got {other:?}"),
    };
    handle(
        &mut app,
        AppEvent::BlueprintExported {
            ticket: export_t1,
            blueprint: "Acme".into(),
            result: Err("File already exists: /nope/Acme.blueprint.json".into()),
        },
    );
    let Modal::Factory(modal) = &app.modal else {
        panic!("modal closed");
    };
    let FactoryModalView::BlueprintFile(dialog) = &modal.view else {
        panic!("expected export dialog");
    };
    assert!(!dialog.is_busy());
    assert!(dialog.error.as_deref().unwrap().contains("already exists"));

    // Cancel export #2, reopen export #3; stale results for #2 must not close or error #3.
    let export_t2 = match &press(&mut app, key(KeyCode::Enter))[..] {
        [Effect::ExportBlueprint { ticket, .. }] => *ticket,
        other => panic!("expected ExportBlueprint, got {other:?}"),
    };
    press(&mut app, key(KeyCode::Esc));
    press(&mut app, key(KeyCode::Char('E')));
    handle(
        &mut app,
        AppEvent::BlueprintExported {
            ticket: export_t2,
            blueprint: "Acme".into(),
            result: Ok(std::path::PathBuf::from("/nope/Acme.blueprint.json")),
        },
    );
    handle(
        &mut app,
        AppEvent::BlueprintExported {
            ticket: export_t2,
            blueprint: "Acme".into(),
            result: Err("stale export error".into()),
        },
    );
    let Modal::Factory(modal) = &app.modal else {
        panic!("stale export closed the reopened dialog");
    };
    let FactoryModalView::BlueprintFile(dialog) = &modal.view else {
        panic!("stale export switched away from the reopened dialog");
    };
    assert_eq!(dialog.error, None);

    // Esc back to list, open import dialog, check read error and name-taken refusal.
    press(&mut app, key(KeyCode::Esc));
    press(&mut app, key(KeyCode::Char('I')));
    type_text(&mut app, "/tmp/acme.blueprint.json");
    let read_t1 = match &press(&mut app, key(KeyCode::Enter))[..] {
        [Effect::ReadBlueprint { ticket, .. }] => *ticket,
        other => panic!("expected ReadBlueprint, got {other:?}"),
    };
    handle(
        &mut app,
        AppEvent::BlueprintRead {
            ticket: read_t1,
            name: None,
            result: Err("Not a valid blueprint file".into()),
        },
    );
    let Modal::Factory(modal) = &app.modal else {
        panic!("modal closed");
    };
    let FactoryModalView::BlueprintFile(dialog) = &modal.view else {
        panic!("expected import dialog");
    };
    assert!(!dialog.is_busy());
    assert!(
        dialog
            .error
            .as_deref()
            .unwrap()
            .contains("Not a valid blueprint file")
    );

    // Name taken keeps dialog open so user can provide a new name.
    let read_t2 = match &press(&mut app, key(KeyCode::Enter))[..] {
        [Effect::ReadBlueprint { ticket, .. }] => *ticket,
        other => panic!("expected ReadBlueprint, got {other:?}"),
    };
    let effects = handle(
        &mut app,
        AppEvent::BlueprintRead {
            ticket: read_t2,
            name: None,
            result: Ok(FactoryBlueprint::new("Acme", None)),
        },
    );
    assert!(effects.is_empty());
    let Modal::Factory(modal) = &app.modal else {
        panic!("modal closed");
    };
    let FactoryModalView::BlueprintFile(dialog) = &modal.view else {
        panic!("expected import dialog");
    };
    assert!(!dialog.is_busy());
    assert!(dialog.error.as_deref().unwrap().contains("already exists"));

    // Cancel import #3, reopen import #4 and submit it -> stale #3 result must be dropped.
    press(&mut app, key(KeyCode::Tab));
    type_text(&mut app, "Stale Copy");
    let read_t3 = match &press(&mut app, key(KeyCode::Enter))[..] {
        [Effect::ReadBlueprint { ticket, name, .. }] => {
            assert_eq!(name.as_deref(), Some("Stale Copy"));
            *ticket
        }
        other => panic!("expected ReadBlueprint, got {other:?}"),
    };
    press(&mut app, key(KeyCode::Esc));
    press(&mut app, key(KeyCode::Char('I')));
    type_text(&mut app, "/tmp/fresh.blueprint.json");
    press(&mut app, key(KeyCode::Tab));
    type_text(&mut app, "Fresh Copy");
    let read_t4 = match &press(&mut app, key(KeyCode::Enter))[..] {
        [Effect::ReadBlueprint { ticket, name, .. }] => {
            assert_eq!(name.as_deref(), Some("Fresh Copy"));
            *ticket
        }
        other => panic!("expected ReadBlueprint, got {other:?}"),
    };
    assert_ne!(read_t3, read_t4);

    // Late result for cancelled #3 is ignored even though #4 is also busy.
    let stale = handle(
        &mut app,
        AppEvent::BlueprintRead {
            ticket: read_t3,
            name: Some("Stale Copy".into()),
            result: Ok(FactoryBlueprint::new("Acme", None)),
        },
    );
    assert!(stale.is_empty());
    assert!(app.factories.blueprint("Stale Copy").is_none());

    // Result for #4 succeeds.
    let applied = handle(
        &mut app,
        AppEvent::BlueprintRead {
            ticket: read_t4,
            name: Some("Fresh Copy".into()),
            result: Ok(FactoryBlueprint::new("Acme", None)),
        },
    );
    assert!(matches!(&applied[..], [Effect::SaveFactories(_)]));
    assert!(app.factories.blueprint("Fresh Copy").is_some());
}

#[test]
fn blueprint_export_and_import_dialog_snapshots_at_80x24() {
    let mut app = factory_ready_app();
    run_two_units(&mut app, AGENT_ID, false);
    act(&mut app, Action::OpenFactories);

    // Export dialog at 80x24.
    press(&mut app, key(KeyCode::Char('E')));
    insta::assert_snapshot!(
        "blueprint_export_dialog_80x24",
        crate::tui::test_support::render_screen(&mut app, 80, 24)
    );

    // Esc back to list, open Import dialog at 80x24.
    press(&mut app, key(KeyCode::Esc));
    press(&mut app, key(KeyCode::Char('I')));
    insta::assert_snapshot!(
        "blueprint_import_dialog_80x24",
        crate::tui::test_support::render_screen(&mut app, 80, 24)
    );
}
