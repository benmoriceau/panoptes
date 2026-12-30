//! The restart and model dialogs: which sessions they can act on, opening them, and restarting
//! those sessions or changing their model.

use super::assign_target;
use crate::text::truncate_end;
use crate::tui::action::Effect;
use crate::tui::app::App;
use crate::tui::state::{
    AssignTarget, Modal, ModelApplyMode, NOTICE_LONG_MS, NOTICE_MS, NOTICE_SHORT_MS,
    RestartSessionState, SelectModelState, find_session,
};
use panoptes_dash_core::provider_support::process::validate_model_name;
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot};

/// Columns of the search text in the scope of a restart or model dialog.
const SEARCH_IN_DIALOG_WIDTH: usize = 16;

impl App {
    fn active_session_for_modal(&self) -> Option<SessionSnapshot> {
        if let Some(detail) = self.modal.detail() {
            return find_session(&self.state, &detail.target)
                .cloned()
                .or_else(|| Some(detail.last_seen.clone()));
        }
        self.selected_session()
    }

    /// Where the whole-tab scope of a restart or a model change finds its sessions: those that
    /// the active tab shows, so a search limits them. The search comes first, as a dialog cuts
    /// the end of a long text.
    fn tab_place(&self) -> String {
        let tab = self.active_tab.label();
        let search = &self.view.search;
        if search.is_active() {
            let text = truncate_end(search.text(), SEARCH_IN_DIALOG_WIDTH);
            format!("matching \"{text}\" in '{tab}'")
        } else {
            format!("in '{tab}'")
        }
    }

    fn restart_capable(&self, agent_id: &str) -> bool {
        self.state
            .providers
            .iter()
            .any(|p| p.agent_id == agent_id && p.supports_restart_session)
    }

    fn model_capable(&self, agent_id: &str) -> bool {
        self.state
            .providers
            .iter()
            .any(|p| p.agent_id == agent_id && p.supports_model_selection)
    }

    /// Open sessions on the active tab that `mode` can be applied to: what a restart (with or
    /// without a new model) or a live model switch of the whole tab covers. Closed sessions are
    /// left out, as restarting one would reopen it.
    fn tab_targets(&self, mode: ModelApplyMode) -> Vec<AssignTarget> {
        self.visible_sessions()
            .iter()
            .filter(|s| s.status.is_open())
            .filter(|s| match mode {
                ModelApplyMode::Live => self.model_capable(&s.agent_id),
                ModelApplyMode::Restart => self.restart_capable(&s.agent_id),
            })
            .map(assign_target)
            .collect()
    }

    /// Brings the whole-tab targets of an open restart or model dialog up to date, so that the
    /// number it shows is the number of sessions it acts on.
    pub(in crate::tui::app) fn refresh_dialog_targets(&mut self) {
        match &self.modal {
            Modal::RestartSession(_) => {
                let targets = self.tab_targets(ModelApplyMode::Restart);
                if let Modal::RestartSession(dialog) = &mut self.modal {
                    dialog.tab_targets = targets;
                }
            }
            Modal::SelectModel(_) => {
                let live = self.tab_targets(ModelApplyMode::Live);
                let restart = self.tab_targets(ModelApplyMode::Restart);
                if let Modal::SelectModel(dialog) = &mut self.modal {
                    dialog.tab_live_targets = live;
                    dialog.tab_restart_targets = restart;
                }
            }
            _ => {}
        }
    }

    /// Opens the "restart session(s)" dialog and loads the provider's model catalog.
    pub(super) fn open_restart_session(&mut self) -> Vec<Effect> {
        let Some(session) = self.active_session_for_modal() else {
            self.warn("No session selected to restart", NOTICE_SHORT_MS);
            return Vec::new();
        };
        if !self.restart_capable(&session.agent_id) {
            self.warn(
                format!(
                    "{} does not support restarting sessions",
                    session.agent_display_name
                ),
                NOTICE_MS,
            );
            return Vec::new();
        }
        let agent_id = session.agent_id.clone();
        self.modal = Modal::RestartSession(RestartSessionState::new(
            assign_target(&session),
            self.tab_place(),
            self.tab_targets(ModelApplyMode::Restart),
        ));
        vec![Effect::LoadModels { agent_id }]
    }

    /// Executes the restart dialog for either the selected session or all eligible open sessions
    /// in the active tab.
    pub(super) fn submit_restart_session(&mut self) -> Vec<Effect> {
        let Modal::RestartSession(dialog) = &mut self.modal else {
            return Vec::new();
        };
        let model = match dialog.chosen_model() {
            Some(raw) => match validate_model_name(&raw) {
                Ok(clean) => Some(clean),
                Err(err) => {
                    dialog.error = Some(err.to_string());
                    return Vec::new();
                }
            },
            None => None,
        };
        let targets = dialog.targets().to_vec();
        if targets.is_empty() {
            dialog.error = Some(dialog.nothing_in_tab());
            return Vec::new();
        }
        self.modal = Modal::None;

        let msg = if let [only] = &targets[..] {
            format!("Restarting {}…", only.peer_label)
        } else {
            format!("Restarting {} sessions…", targets.len())
        };
        self.inform(msg, NOTICE_LONG_MS);
        targets
            .into_iter()
            .map(|target| {
                let (target, label) = endpoint_and_label(target);
                let co_locate_with = self.co_location_target_for_session(&target);
                Effect::RestartSession {
                    target,
                    label,
                    model: model.clone(),
                    co_locate_with,
                }
            })
            .collect()
    }

    /// Opens the "select model" dialog and loads the provider's model catalog.
    pub(super) fn open_select_model(&mut self) -> Vec<Effect> {
        let Some(session) = self.active_session_for_modal() else {
            self.warn("No session selected", NOTICE_SHORT_MS);
            return Vec::new();
        };
        let can_live = self.model_capable(&session.agent_id);
        let can_restart = self.restart_capable(&session.agent_id);
        if !can_live && !can_restart {
            self.warn(
                format!(
                    "{} does not support selecting models",
                    session.agent_display_name
                ),
                NOTICE_MS,
            );
            return Vec::new();
        }
        let default_mode = if session.status.is_open() && can_live {
            ModelApplyMode::Live
        } else {
            ModelApplyMode::Restart
        };
        let agent_id = session.agent_id.clone();
        let current_model = session.usage.as_ref().and_then(|u| u.model.clone());
        self.modal = Modal::SelectModel(SelectModelState::new(
            assign_target(&session),
            current_model,
            self.tab_place(),
            self.tab_targets(ModelApplyMode::Live),
            self.tab_targets(ModelApplyMode::Restart),
            default_mode,
        ));
        vec![Effect::LoadModels { agent_id }]
    }

    /// Applies the chosen model (either live via `/model` or by restarting with `--model`) to
    /// the selected session or all eligible open sessions in the active tab.
    pub(super) fn submit_select_model(&mut self) -> Vec<Effect> {
        let Modal::SelectModel(dialog) = &mut self.modal else {
            return Vec::new();
        };
        let Some(raw_model) = dialog.chosen_model() else {
            dialog.error = Some("Pick a model or type a model id".into());
            return Vec::new();
        };
        let model = match validate_model_name(&raw_model) {
            Ok(clean) => clean,
            Err(err) => {
                dialog.error = Some(err.to_string());
                return Vec::new();
            }
        };
        let mode = dialog.mode;
        let targets = dialog.targets().to_vec();
        if targets.is_empty() {
            dialog.error = Some(dialog.nothing_in_tab());
            return Vec::new();
        }
        self.modal = Modal::None;

        let action_verb = match mode {
            ModelApplyMode::Live => "Switching model to",
            ModelApplyMode::Restart => "Restarting with model",
        };
        let msg = if let [only] = &targets[..] {
            format!("{action_verb} {model} on {}…", only.peer_label)
        } else {
            format!("{action_verb} {model} on {} sessions…", targets.len())
        };
        self.inform(msg, NOTICE_LONG_MS);
        targets
            .into_iter()
            .map(|target| {
                let (target, label) = endpoint_and_label(target);
                match mode {
                    ModelApplyMode::Live => Effect::SetModel {
                        target,
                        label,
                        model: model.clone(),
                    },
                    ModelApplyMode::Restart => {
                        let co_locate_with = self.co_location_target_for_session(&target);
                        Effect::RestartSession {
                            target,
                            label,
                            model: Some(model.clone()),
                            co_locate_with,
                        }
                    }
                }
            })
            .collect()
    }
}

/// The session a dialog target stands for, and the label its notices use.
fn endpoint_and_label(target: AssignTarget) -> (SessionEndpoint, String) {
    let endpoint = SessionEndpoint {
        agent_id: target.agent_id,
        session_id: target.session_id,
    };
    (endpoint, target.peer_label)
}
