//! Behaviour of the restart and model dialogs in [`App`]: when they open, what they refuse, the
//! models they are given, and how the outcome is reported. Which sessions they act on is in
//! `tests`.

use super::App;
use crate::tab_groups::TabGroupStore;
use crate::tui::action::{AppEvent, Effect};
use crate::tui::state::{Modal, ModelList, Notice, RestartSessionState, SelectModelState};
use crate::tui::test_support::{
    AGENT_ID, FIXED_NOW_MS, SessionBuilder, app, app_with, dashboard, key, models, press,
    type_text, usage,
};
use crossterm::event::KeyCode;
use panoptes_dash_protocol::{ModelOption, RestartSessionResult, SetModelResult};
use rstest::rstest;

fn handle(app: &mut App, event: AppEvent) -> Vec<Effect> {
    app.handle_event(event, FIXED_NOW_MS)
}

/// The text of the notice shown, and whether it is an error.
fn notice(app: &App) -> (&str, bool) {
    let notice = app.notice.as_ref().expect("a notice is shown");
    (&notice.text, Notice::is_error(notice))
}

fn restart_dialog(app: &App) -> &RestartSessionState {
    match &app.modal {
        Modal::RestartSession(dialog) => dialog,
        other => panic!("expected the restart dialog, got {other:?}"),
    }
}

fn model_dialog(app: &App) -> &SelectModelState {
    match &app.modal {
        Modal::SelectModel(dialog) => dialog,
        other => panic!("expected the model dialog, got {other:?}"),
    }
}

/// An app whose first session, which is selected, uses model `demo-model-pro`, with the dialog
/// that `open` opens and the answer to its request for models.
fn with_models(open: char, agent_id: &str, result: Result<Vec<ModelOption>, String>) -> App {
    let mut app = app();
    press(&mut app, key(KeyCode::Char(open)));
    let agent_id = agent_id.into();
    handle(&mut app, AppEvent::ModelsLoaded { agent_id, result });
    app
}

#[rstest]
#[case::restart('R', "No session selected to restart")]
#[case::model('M', "No session selected")]
fn without_a_session_nothing_opens(#[case] open: char, #[case] warning: &str) {
    let mut app = app_with(dashboard(Vec::new()), TabGroupStore::new_in_memory());
    assert!(press(&mut app, key(KeyCode::Char(open))).is_empty());
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(notice(&app), (warning, true));
}

#[rstest]
#[case::restart('R', "Agent Beta does not support restarting sessions")]
#[case::model('M', "Agent Beta does not support selecting models")]
fn a_provider_that_cannot_do_it_opens_nothing(#[case] open: char, #[case] warning: &str) {
    let session = SessionBuilder::new("beta-1")
        .agent("agent-beta", "Agent Beta")
        .build();
    let mut app = app_with(dashboard(vec![session]), TabGroupStore::new_in_memory());
    assert!(press(&mut app, key(KeyCode::Char(open))).is_empty());
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(notice(&app), (warning, true));
}

#[test]
fn an_invalid_model_name_keeps_the_restart_dialog_open() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('R')));
    press(&mut app, key(KeyCode::Tab));
    type_text(&mut app, "opus 4");
    assert!(press(&mut app, key(KeyCode::Enter)).is_empty());
    let error = restart_dialog(&app).error.as_deref();
    assert!(error.unwrap().contains("must not contain whitespace"));
}

#[test]
fn a_missing_or_invalid_model_name_keeps_the_model_dialog_open() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('M')));
    assert!(press(&mut app, key(KeyCode::Enter)).is_empty());
    assert_eq!(
        model_dialog(&app).error.as_deref(),
        Some("Pick a model or type a model id")
    );

    type_text(&mut app, "-opus");
    assert!(press(&mut app, key(KeyCode::Enter)).is_empty());
    let error = model_dialog(&app).error.as_deref();
    assert!(error.unwrap().contains("must not start with '-'"));
}

#[rstest]
#[case::restart('R', "Restarting minesweeper-b0…")]
#[case::model('M', "Switching model to opus on minesweeper-b0…")]
fn a_pasted_model_is_used(#[case] open: char, #[case] progress: &str) {
    let mut app = app();
    press(&mut app, key(KeyCode::Char(open)));
    if open == 'R' {
        press(&mut app, key(KeyCode::Tab)); // Model
    }
    handle(&mut app, AppEvent::Paste("opus\n".into()));
    let effects = press(&mut app, key(KeyCode::Enter));
    assert!(
        matches!(
            &effects[..],
            [Effect::RestartSession { model: Some(model), .. } | Effect::SetModel { model, .. }]
                if model == "opus"
        ),
        "{effects:?}"
    );
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(notice(&app), (progress, false));
}

#[test]
fn the_model_dialog_highlights_the_current_model() {
    let mut catalog = models(3);
    catalog[2].id = "Demo-Model-Pro".into();
    let app = with_models('M', AGENT_ID, Ok(catalog));
    let dialog = model_dialog(&app);
    assert_eq!(dialog.current_model.as_deref(), Some("demo-model-pro"));
    assert_eq!(dialog.chosen_model().as_deref(), Some("Demo-Model-Pro"));
}

#[test]
fn the_model_dialog_highlights_the_first_model_when_the_current_one_is_not_listed() {
    let app = with_models('M', AGENT_ID, Ok(models(3)));
    assert_eq!(
        model_dialog(&app).chosen_model().as_deref(),
        Some("demo-model-1")
    );
}

#[test]
fn models_of_another_provider_are_ignored() {
    let app = with_models('M', "agent-beta", Ok(models(3)));
    assert_eq!(model_dialog(&app).models, ModelList::Loading);
    let app = with_models('R', "agent-beta", Ok(models(3)));
    assert_eq!(restart_dialog(&app).models, ModelList::Loading);
}

/// A failure must not look like a provider without models, and a model can still be typed.
#[rstest]
#[case::restart('R')]
#[case::model('M')]
fn a_catalog_that_cannot_be_loaded_says_why(#[case] open: char) {
    let mut app = with_models(open, AGENT_ID, Err("plugin exited".into()));
    let models = match &app.modal {
        Modal::RestartSession(dialog) => &dialog.models,
        Modal::SelectModel(dialog) => &dialog.models,
        other => panic!("expected a dialog, got {other:?}"),
    };
    assert_eq!(*models, ModelList::Failed);
    let error = "Cannot load the models: plugin exited";
    assert_eq!(notice(&app), (error, true));

    if open == 'R' {
        press(&mut app, key(KeyCode::Tab));
    }
    type_text(&mut app, "opus");
    assert_eq!(press(&mut app, key(KeyCode::Enter)).len(), 1);
}

#[test]
fn a_failure_after_the_dialog_is_closed_is_not_shown() {
    let mut app = app();
    press(&mut app, key(KeyCode::Char('M')));
    press(&mut app, key(KeyCode::Esc));
    let (agent_id, result) = (AGENT_ID.into(), Err("plugin exited".into()));
    handle(&mut app, AppEvent::ModelsLoaded { agent_id, result });
    assert!(app.notice.is_none());
}

#[rstest]
#[case::how_it_was_launched(
    Ok(RestartSessionResult { ok: true, launch: Some("tmux dev:3".into()) }),
    ("Restarted api (tmux dev:3)", false)
)]
#[case::no_description(
    Ok(RestartSessionResult { ok: true, launch: None }),
    ("Restarted api", false)
)]
#[case::failure(
    Err("session is waiting for input".to_string()),
    ("Restart failed (api): session is waiting for input", true)
)]
fn the_outcome_of_a_restart_is_reported(
    #[case] result: Result<RestartSessionResult, String>,
    #[case] expected: (&str, bool),
) {
    let mut app = app();
    let label = "api".into();
    handle(&mut app, AppEvent::SessionRestarted { label, result });
    assert_eq!(notice(&app), expected);
}

#[rstest]
#[case::how_it_was_delivered(
    Ok(SetModelResult { ok: true, detail: Some("tmux %3".into()) }),
    ("Switched api to opus (tmux %3)", false)
)]
#[case::no_description(
    Ok(SetModelResult { ok: true, detail: None }),
    ("Switched api to opus", false)
)]
#[case::failure(
    Err("session is closed".to_string()),
    ("Model switch failed (api): session is closed", true)
)]
fn the_outcome_of_a_model_switch_is_reported(
    #[case] result: Result<SetModelResult, String>,
    #[case] expected: (&str, bool),
) {
    let mut app = app();
    let event = AppEvent::ModelSet {
        label: "api".into(),
        model: "opus".into(),
        result,
    };
    handle(&mut app, event);
    assert_eq!(notice(&app), expected);
}

/// A session that ran without a known model has none to highlight.
#[test]
fn a_session_without_usage_has_no_current_model() {
    let with_model = SessionBuilder::new("s1").usage(usage(1, 2, 3, 0.1)).build();
    for (session, expected) in [
        (with_model, Some("demo-model-pro")),
        (SessionBuilder::new("s1").build(), None),
    ] {
        let mut app = app_with(dashboard(vec![session]), TabGroupStore::new_in_memory());
        press(&mut app, key(KeyCode::Char('M')));
        assert_eq!(model_dialog(&app).current_model.as_deref(), expected);
    }
}
