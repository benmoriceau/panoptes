//! [`App::update`]: applying a user [`Action`].

use super::App;
use crate::control_plane::{control_plane_prompt, worker_registration_prompt};
use crate::factories::{DefaultFactoryBackend, FactoryBackend, FactoryBlueprint};
use crate::pending::PendingAttachment;
use crate::tui::action::{Action, Effect};
use crate::tui::layout::navigation::{SpatialDir, move_spatial};
use crate::tui::layout::scene::{build_scene, grid_columns};
use crate::tui::peers::short_peer_label;
use crate::tui::state::{
    ActiveTab, AssignTabGroupState, AssignTarget, BulkScope, ComposerState, ConfirmDeleteState,
    ConfirmDeleteTabGroupState, DetailState, FactoryModalState, FactoryModalView, Modal,
    ModelApplyMode, NOTICE_LONG_MS, NOTICE_MS, NOTICE_SHORT_MS, NewSessionState, NewTabGroupState,
    RestartSessionState, SelectModelState, StatusFilter, endpoint_of, find_session, neighbour_tab,
    numbered_tab, resumes_on_switch,
};
use panoptes_dash_core::adapter::ModelChoice;
use panoptes_dash_core::error::SendError;
use panoptes_dash_core::terminal::{ensure_sendable, sanitize_message};
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot, SessionStatus, StartSessionParams};
use std::convert::identity;
use std::time::Duration;

/// Grid width assumed for spatial navigation before the first frame is laid out.
const DEFAULT_GRID_WIDTH: u16 = 120;

impl App {
    /// Applies a user action and returns the effects to perform.
    pub fn update(&mut self, action: Action) -> Vec<Effect> {
        match action {
            Action::Quit => return vec![Effect::Quit],
            Action::MoveSelection(dir) => self.move_selection(dir),
            Action::PrevTab | Action::NextTab => {
                let forward = action == Action::NextTab;
                self.ensure_valid_active_tab();
                let tab = neighbour_tab(&self.tab_groups, &self.active_tab, forward);
                self.set_active_tab(tab);
            }
            Action::JumpToTab(number) => {
                if let Some(tab) = numbered_tab(&self.tab_groups, number) {
                    self.set_active_tab(tab);
                }
            }
            Action::ToggleClosed => self.view.hide_closed = !self.view.hide_closed,
            Action::CycleFilter => {
                self.view.filter = self.view.filter.next();
                if self.view.filter == StatusFilter::Close {
                    self.view.hide_closed = false;
                }
            }
            Action::ToggleSort => self.view.sort = self.view.sort.toggle(),
            Action::ToggleAppCreated => {
                self.view.app_created_only = !self.view.app_created_only;
                self.sync_selection();
                if self.view.app_created_only {
                    self.inform(
                        "App-only mode: showing sessions created here",
                        NOTICE_SHORT_MS,
                    );
                } else {
                    self.inform("App-only mode off: showing all sessions", NOTICE_SHORT_MS);
                }
            }
            Action::Refresh => self.advance_spinner(),
            Action::OpenDetail => return self.open_detail_on_selection(false),
            Action::ComposeToSelected => {
                if self.active_factory_name().is_some() {
                    self.factory_input.focused = true;
                    return Vec::new();
                }
                return self.open_detail_on_selection(true);
            }
            Action::SwitchToSelected => return self.switch_to_selection(),
            Action::SwitchTo(endpoint) => return self.switch_to(&endpoint),
            Action::RequestDelete => {
                if let Some(session) = self.selected_session() {
                    self.modal = Modal::ConfirmDelete(Box::new(ConfirmDeleteState { session }));
                }
            }
            Action::ConfirmDelete => return self.confirm_delete(),
            Action::OpenNewTabGroup => self.open_new_tab_group(None),
            Action::OpenNewSession => self.open_new_session(),
            Action::SubmitNewSession => return self.submit_new_session(),
            Action::OpenAssignTabGroup => self.open_assign_picker(),
            Action::CloseModal => self.modal = Modal::None,
            Action::SubmitNewTabGroup => return self.submit_new_tab_group(),
            Action::NewTabGroupForTarget => {
                if let Modal::AssignTabGroup(picker) = &self.modal {
                    let target = picker.target.clone();
                    self.open_new_tab_group(Some(target));
                }
            }
            Action::AssignTabGroup(group) => return self.assign_tab_group(group.as_deref()),
            Action::DeleteTabGroup(name) => return self.delete_tab_group(&name),
            Action::RequestDeleteTabGroup => self.request_delete_tab_group(),
            Action::ConfirmDeleteTabGroup => return self.confirm_delete_tab_group(),
            Action::ToggleTools => self.view.show_tools = !self.view.show_tools,
            Action::OpenComposer => self.open_composer(),
            Action::CloseComposer => {
                if let Some(detail) = self.modal.detail_mut() {
                    detail.composer = None;
                }
            }
            Action::SubmitMessage => return self.submit_message(),
            Action::OpenRestartSession => return self.open_restart_session(),
            Action::SubmitRestartSession => return self.submit_restart_session(),
            Action::OpenSelectModel => return self.open_select_model(),
            Action::SubmitSelectModel => return self.submit_select_model(),
            Action::OpenFactories => self.open_factories(),
            Action::SaveFactoryBlueprint { start_after } => {
                return self.save_factory_blueprint(start_after);
            }
            Action::OpenFactoryModelPicker => return self.open_factory_model_picker(),
            Action::LoadFactoryModels => return self.load_factory_models(),
            Action::StartFactory(name) => return self.start_factory(&name),
            Action::DeleteFactoryBlueprint(name) => return self.delete_factory_blueprint(&name),
            Action::BlurFactoryInput => self.factory_input.focused = false,
            Action::SubmitFactoryMessage => return self.submit_factory_message(),
        }
        Vec::new()
    }

    /// Moves the selection to the nearest tile in `dir`; left/right fall back to the
    /// previous/next tile when no tile lies in that direction.
    fn move_selection(&mut self, dir: SpatialDir) {
        let visible = self.visible_sessions();
        let has_new = self.has_new_session_tile();
        let total = visible.len() + usize::from(has_new);
        let Some(last) = total.checked_sub(1) else {
            return;
        };
        self.selection.sync(&visible, has_new);
        let current = self.selection.index();
        let rects = match self.grid.rects_for(&visible, has_new) {
            Some(rects) => rects.to_vec(),
            None => {
                let width = self.grid.width.unwrap_or(DEFAULT_GRID_WIDTH);
                build_scene(
                    &self.state,
                    &visible,
                    grid_columns(width),
                    width,
                    current,
                    has_new,
                )
                .tile_rects
            }
        };
        let fallback = match dir {
            SpatialDir::Left => current.saturating_sub(1),
            SpatialDir::Right => (current + 1).min(last),
            SpatialDir::Up | SpatialDir::Down => current,
        };
        let next = move_spatial(&rects, current, dir).unwrap_or(fallback);
        self.selection.select_index(&visible, has_new, next);
    }

    /// Opens the detail view on the selected session tile (or the "start new session" dialog
    /// when the `+` tile is selected and `!compose`), loading the conversation.
    fn open_detail_on_selection(&mut self, compose: bool) -> Vec<Effect> {
        if !compose && self.is_new_session_selected() {
            self.open_new_session();
            return Vec::new();
        }
        let Some(session) = self.selected_session() else {
            return Vec::new();
        };
        self.modal = Modal::Detail(Box::new(DetailState::new(&session, self.peek_ticket())));
        let effects = self
            .load_conversation(Duration::ZERO, false)
            .into_iter()
            .collect();
        if compose {
            self.open_composer();
        }
        effects
    }

    /// Default working directory for launching a new session: the selected session's cwd, or
    /// the directory the dashboard was launched from.
    fn default_launch_cwd(&self) -> Option<String> {
        self.selected_session()
            .and_then(|s| s.cwd)
            .or_else(|| self.info.default_cwd.clone())
    }

    /// Opens the "new tab group" dialog, pre-filling launchable providers and working directory
    /// for its optional control-plane session.
    fn open_new_tab_group(&mut self, assign_on_create: Option<AssignTarget>) {
        let providers = self.launchable_providers();
        let default_cwd = self.default_launch_cwd();
        self.modal = Modal::NewTabGroup(NewTabGroupState::new(
            assign_on_create,
            providers,
            default_cwd.as_deref(),
        ));
    }

    /// Opens the "start new session" dialog, or on a Factory tab opens the unit editor to add
    /// a new Unit to that factory's blueprint.
    fn open_new_session(&mut self) {
        if let Some(factory_name) = self.active_factory_name()
            && let Some(bp) = self.factories.blueprint(factory_name).cloned().or_else(|| {
                self.factories
                    .instance(factory_name)
                    .map(FactoryBlueprint::from_instance)
            })
        {
            self.modal = Modal::Factory(FactoryModalState::add_unit_to(&bp));
            return;
        }
        let providers = self.launchable_providers();
        if providers.is_empty() {
            self.warn(
                "No registered provider supports starting sessions",
                NOTICE_MS,
            );
            return;
        }
        let default_cwd = self.default_launch_cwd();
        let target_group = match &self.active_tab {
            ActiveTab::TabGroup(name) => Some(name.clone()),
            ActiveTab::All | ActiveTab::Ungrouped => None,
        };
        let control_plane = target_group
            .as_deref()
            .and_then(|group| self.tab_groups.control_plane_for(group).cloned());
        self.modal = Modal::NewSession(NewSessionState::new(
            providers,
            default_cwd.as_deref(),
            target_group,
            control_plane,
        ));
    }

    /// Validates the "start new session" dialog and emits [`Effect::StartSession`].
    fn submit_new_session(&mut self) -> Vec<Effect> {
        let Modal::NewSession(dialog) = &mut self.modal else {
            return Vec::new();
        };
        let Some(provider) = dialog.provider().cloned() else {
            dialog.error = Some("No provider selected".into());
            return Vec::new();
        };
        let cwd = match dialog.cwd.text().trim() {
            "" => None,
            dir if dir.chars().any(char::is_control) => {
                dialog.error = Some("Folder must not contain control characters".into());
                return Vec::new();
            }
            dir => Some(dir.to_string()),
        };
        let live_control_plane = dialog
            .target_group
            .as_deref()
            .and_then(|group| self.tab_groups.control_plane_for(group).cloned());
        let raw_user_prompt = dialog.prompt.text();
        let combined_prompt = match (&dialog.target_group, &live_control_plane) {
            (Some(group), Some(cp)) => {
                Some(worker_registration_prompt(group, cp, Some(raw_user_prompt)))
            }
            _ => {
                if raw_user_prompt.trim().is_empty() {
                    None
                } else {
                    Some(raw_user_prompt.to_string())
                }
            }
        };
        let prompt = match combined_prompt {
            None => None,
            Some(raw) => match sanitize_message(&raw) {
                Ok(clean) => Some(clean.into_string()),
                Err(err) => {
                    dialog.error = Some(err.to_string());
                    return Vec::new();
                }
            },
        };
        let target_group = dialog.target_group.take();
        let display_name = provider.display_name;
        let agent_id = provider.agent_id;
        let co_locate_with = target_group
            .as_deref()
            .and_then(|group| self.open_control_plane_for_group(group, None));
        let ticket = self.take_launch_ticket();
        let known = self
            .state
            .sessions
            .iter()
            .filter(|s| s.agent_id == agent_id)
            .map(|s| s.session_id.clone())
            .collect();
        self.pending_attachments.push(PendingAttachment {
            ticket,
            agent_id: agent_id.clone(),
            group: target_group,
            cwd: cwd.clone().or_else(|| self.info.default_cwd.clone()),
            resolved_cwd: None,
            factory_model: ModelChoice::default(),
            known,
            created_ms: self.now_ms,
            is_control_plane: false,
            expected_title: None,
            factory_unit: None,
        });
        self.modal = Modal::None;
        self.inform(format!("Starting {display_name} session…"), NOTICE_MS);
        vec![Effect::StartSession {
            ticket,
            agent_id,
            display_name,
            params: StartSessionParams {
                cwd,
                prompt,
                ..StartSessionParams::default()
            },
            co_locate_with,
        }]
    }

    /// Opens the composer if the detail view's session can receive messages, otherwise
    /// explains why not. In a factory, direct messaging to non-manager units is refused so all
    /// user instructions flow through the Factory Manager.
    fn open_composer(&mut self) {
        let Some(detail) = self.modal.detail() else {
            return;
        };
        if let Some(group) = self
            .tab_groups
            .group_for(&detail.target.agent_id, &detail.target.session_id)
            && self.factories.is_factory(group)
            && !self
                .tab_groups
                .is_control_plane(&detail.target.agent_id, &detail.target.session_id)
        {
            self.warn(
                "In a factory, send instructions to the Factory Manager instead",
                NOTICE_LONG_MS,
            );
            return;
        }
        let check = find_session(&self.state, &detail.target)
            .ok_or(SendError::NotFound)
            .and_then(ensure_sendable);
        match check {
            Ok(()) => {
                if let Some(detail) = self.modal.detail_mut() {
                    detail.composer = Some(ComposerState::default());
                }
            }
            Err(err) => self.warn(format!("Cannot send message: {err}"), NOTICE_LONG_MS),
        }
    }

    /// Validates the composer's message and its recipient; on success the composer closes and
    /// the message is sent. A recipient that left the dashboard is an error: the message never
    /// goes to another session.
    fn submit_message(&mut self) -> Vec<Effect> {
        let Some(detail) = self.modal.detail_mut() else {
            return Vec::new();
        };
        let Some(composer) = detail.composer.as_mut() else {
            return Vec::new();
        };
        let session = find_session(&self.state, &detail.target);
        let checked = sanitize_message(composer.editor.text()).and_then(|message| {
            let session = session.ok_or(SendError::NotFound)?;
            ensure_sendable(session)?;
            Ok((message, short_peer_label(session)))
        });
        let (message, label) = match checked {
            Ok(checked) => checked,
            Err(err) => {
                composer.error = Some(err.to_string());
                return Vec::new();
            }
        };
        detail.unsent = Some(composer.editor.text().to_string());
        detail.composer = None;
        detail.follow_tail = true;
        let target = detail.target.clone();
        self.inform(format!("Sending message to {label}…"), NOTICE_MS);
        vec![Effect::SendMessage {
            target,
            label,
            message: message.into_string(),
        }]
    }

    fn switch_to_selection(&mut self) -> Vec<Effect> {
        match self.selected_session() {
            Some(session) => self.switch_effect(session),
            None => Vec::new(),
        }
    }

    /// Focuses `endpoint`'s terminal (or resumes it), if the session is still on the dashboard.
    fn switch_to(&mut self, endpoint: &SessionEndpoint) -> Vec<Effect> {
        match find_session(&self.state, endpoint).cloned() {
            Some(session) => self.switch_effect(session),
            None => {
                self.warn("Switch failed: session not found", NOTICE_MS);
                Vec::new()
            }
        }
    }

    /// Focuses an open session's terminal; resumes a closed one when its provider can.
    fn switch_effect(&mut self, session: SessionSnapshot) -> Vec<Effect> {
        let label = short_peer_label(&session);
        if resumes_on_switch(&self.state, &session) {
            let target = endpoint_of(&session);
            let co_locate_with = self.co_location_target_for_session(&target);
            self.inform(format!("Resuming {label}…"), NOTICE_MS);
            let reopen =
                self.factories
                    .reopen_options(&self.tab_groups, &target, &ModelChoice::default());
            return vec![Effect::ResumeSession {
                target,
                label,
                reopen,
                co_locate_with,
            }];
        }
        if session.status == SessionStatus::Close {
            self.warn(
                format!(
                    "Switch failed: {label} is closed and {} cannot resume sessions",
                    session.agent_display_name
                ),
                NOTICE_MS,
            );
            return Vec::new();
        }
        self.inform(format!("Switching to {label}…"), NOTICE_MS);
        vec![Effect::SwitchSession {
            session: Box::new(session),
            label,
        }]
    }

    fn confirm_delete(&mut self) -> Vec<Effect> {
        let Modal::ConfirmDelete(confirm) = &self.modal else {
            return Vec::new();
        };
        let effect = Effect::DismissSession {
            endpoint: endpoint_of(&confirm.session),
            label: short_peer_label(&confirm.session),
        };
        self.modal = Modal::None;
        vec![effect]
    }

    /// Opens the tab group picker on the selected tile, highlighting its current tab group
    /// (or "create new" when there is none yet).
    fn open_assign_picker(&mut self) {
        let Some(session) = self.selected_session() else {
            self.warn("No session selected to assign", NOTICE_SHORT_MS);
            return;
        };
        let groups = &self.tab_groups;
        let selected_idx = groups
            .group_for(&session.agent_id, &session.session_id)
            .and_then(|name| groups.group_index(name))
            .map_or_else(|| usize::from(groups.groups().is_empty()), |idx| idx + 1);
        self.modal = Modal::AssignTabGroup(AssignTabGroupState {
            target: AssignTarget {
                agent_id: session.agent_id.clone(),
                session_id: session.session_id.clone(),
                peer_label: short_peer_label(&session),
            },
            session_title: session.title.clone(),
            options: groups.groups().to_vec(),
            selected_idx,
        });
    }

    /// Creates the tab group named in the dialog (assigning the dialog's tile and/or launching a
    /// control-plane session if requested), or shows why the input is refused.
    fn submit_new_tab_group(&mut self) -> Vec<Effect> {
        let Modal::NewTabGroup(dialog) = &mut self.modal else {
            return Vec::new();
        };
        let control_plane_launch = if dialog.start_control_plane {
            let Some(provider) = dialog.provider().cloned() else {
                dialog.error = Some("No provider selected".into());
                return Vec::new();
            };
            let cwd = match dialog.cwd.text().trim() {
                "" => None,
                dir if dir.chars().any(char::is_control) => {
                    dialog.error = Some("Folder must not contain control characters".into());
                    return Vec::new();
                }
                dir => Some(dir.to_string()),
            };
            Some((provider, cwd))
        } else {
            None
        };

        let created = match self.tab_groups.create_group(dialog.editor.text()) {
            Ok(created) => created,
            Err(err) => {
                dialog.error = Some(err.to_string());
                return Vec::new();
            }
        };
        let assign = dialog.assign_on_create.take();
        self.modal = Modal::None;

        let mut assigned_label = None;
        let mut assign_error = None;
        if let Some(target) = assign {
            match self.tab_groups.assign_session(
                &target.agent_id,
                &target.session_id,
                Some(&created),
            ) {
                Ok(()) => assigned_label = Some(target.peer_label),
                Err(err) => assign_error = Some(err),
            }
        }

        let mut effects = vec![self.save_tab_groups()];

        if let Some((provider, cwd)) = control_plane_launch {
            let display_name = provider.display_name;
            let agent_id = provider.agent_id;
            let ticket = self.take_launch_ticket();
            let known = self
                .state
                .sessions
                .iter()
                .filter(|s| s.agent_id == agent_id)
                .map(|s| s.session_id.clone())
                .collect();
            self.pending_attachments.push(PendingAttachment {
                ticket,
                agent_id: agent_id.clone(),
                group: Some(created.clone()),
                cwd: cwd.clone().or_else(|| self.info.default_cwd.clone()),
                resolved_cwd: None,
                factory_model: ModelChoice::default(),
                known,
                created_ms: self.now_ms,
                is_control_plane: true,
                expected_title: None,
                factory_unit: None,
            });
            let prompt = control_plane_prompt(&created);
            effects.push(Effect::StartSession {
                ticket,
                agent_id,
                display_name: display_name.clone(),
                params: StartSessionParams {
                    cwd,
                    prompt: Some(prompt),
                    ..StartSessionParams::default()
                },
                co_locate_with: None,
            });
            if let Some(err) = assign_error {
                self.warn(
                    format!("Assign failed: {err}; starting {display_name} control plane…"),
                    NOTICE_LONG_MS,
                );
            } else if let Some(peer_label) = assigned_label {
                self.inform(
                    format!(
                        "Created group '{created}', assigned {peer_label}, starting {display_name} control plane…"
                    ),
                    NOTICE_LONG_MS,
                );
            } else {
                self.inform(
                    format!("Created group '{created}' and starting {display_name} control plane…"),
                    NOTICE_LONG_MS,
                );
            }
        } else if let Some(err) = assign_error {
            self.warn(format!("Assign failed: {err}"), NOTICE_MS);
        } else if let Some(peer_label) = assigned_label {
            self.inform(
                format!("Created group '{created}' and assigned {peer_label}"),
                NOTICE_MS,
            );
        } else {
            self.inform(format!("Created group '{created}'"), NOTICE_MS);
        }

        effects
    }

    /// Assigns the picker's tile to `group` (or unassigns it) and closes the picker.
    fn assign_tab_group(&mut self, group: Option<&str>) -> Vec<Effect> {
        let Modal::AssignTabGroup(picker) = &self.modal else {
            return Vec::new();
        };
        let target = picker.target.clone();
        self.modal = Modal::None;
        let label = &target.peer_label;
        let result = self
            .tab_groups
            .assign_session(&target.agent_id, &target.session_id, group);
        match (result, group) {
            (Ok(()), Some(name)) => {
                self.inform(format!("Assigned {label} to '{name}'"), NOTICE_MS);
            }
            (Ok(()), None) => self.inform(format!("Removed {label} from group"), NOTICE_MS),
            (Err(err), Some(_)) => {
                self.warn(format!("Assign failed: {err}"), NOTICE_MS);
                return Vec::new();
            }
            (Err(err), None) => {
                self.warn(format!("Unassign failed: {err}"), NOTICE_MS);
                return Vec::new();
            }
        }
        self.sync_selection();
        vec![self.save_tab_groups()]
    }

    /// Deletes a tab group from the picker, which stays open.
    fn delete_tab_group(&mut self, name: &str) -> Vec<Effect> {
        match self.tab_groups.delete_group(name) {
            Ok(unassigned) => {
                self.pending_attachments.remove_group(name);
                self.ensure_valid_active_tab();
                self.sync_selection();
                let options = self.tab_groups.groups().to_vec();
                if let Modal::AssignTabGroup(picker) = &mut self.modal {
                    picker.set_options(options);
                }
                let text = if unassigned == 0 {
                    format!("Deleted group '{name}'")
                } else {
                    format!("Deleted group '{name}' ({unassigned} unassigned)")
                };
                self.inform(text, NOTICE_MS);
                self.group_summaries.remove_in_memory(name);
                let mut effects = vec![self.save_tab_groups()];
                if self.factories.remove_instance(name) {
                    effects.push(self.save_factories());
                }
                if let Some(dir) = self.group_summaries.persist_dir() {
                    effects.push(Effect::DeleteGroupSummary {
                        dir: dir.to_path_buf(),
                        group: name.to_string(),
                    });
                }
                effects
            }
            Err(err) => {
                self.warn(format!("Delete group failed: {err}"), NOTICE_MS);
                Vec::new()
            }
        }
    }

    /// Opens the delete confirmation dialog for the active tab group, or explains why the
    /// active tab cannot be deleted.
    fn request_delete_tab_group(&mut self) {
        let ActiveTab::TabGroup(name) = &self.active_tab else {
            self.warn("Switch to a group tab to delete it", NOTICE_SHORT_MS);
            return;
        };
        let tile_count = self
            .state
            .sessions
            .iter()
            .filter(|s| {
                self.tab_groups.group_for(&s.agent_id, &s.session_id) == Some(name.as_str())
            })
            .count();
        self.modal = Modal::ConfirmDeleteTabGroup(ConfirmDeleteTabGroupState {
            name: name.clone(),
            tile_count,
        });
    }

    /// Deletes the tab group confirmed in the dialog, moves its tiles to `Ungrouped`, and
    /// switches to the `Ungrouped` tab.
    fn confirm_delete_tab_group(&mut self) -> Vec<Effect> {
        let Modal::ConfirmDeleteTabGroup(confirm) = &self.modal else {
            return Vec::new();
        };
        let name = confirm.name.clone();
        self.modal = Modal::None;
        match self.tab_groups.delete_group(&name) {
            Ok(unassigned) => {
                self.pending_attachments.remove_group(&name);
                self.set_active_tab(ActiveTab::Ungrouped);
                let text = if unassigned == 0 {
                    format!("Deleted group '{name}'")
                } else {
                    format!("Deleted group '{name}' ({unassigned} moved to Ungrouped)")
                };
                self.inform(text, NOTICE_MS);
                self.group_summaries.remove_in_memory(&name);
                let mut effects = vec![self.save_tab_groups()];
                if self.factories.remove_instance(&name) {
                    effects.push(self.save_factories());
                }
                if let Some(dir) = self.group_summaries.persist_dir() {
                    effects.push(Effect::DeleteGroupSummary {
                        dir: dir.to_path_buf(),
                        group: name,
                    });
                }
                effects
            }
            Err(err) => {
                self.warn(format!("Delete group failed: {err}"), NOTICE_MS);
                Vec::new()
            }
        }
    }

    fn active_session_for_modal(&self) -> Option<SessionSnapshot> {
        if let Some(detail) = self.modal.detail() {
            return find_session(&self.state, &detail.target)
                .cloned()
                .or_else(|| Some(detail.last_seen.clone()));
        }
        self.selected_session()
    }

    fn active_tab_label(&self) -> String {
        match &self.active_tab {
            ActiveTab::All => "All".to_string(),
            ActiveTab::Ungrouped => "Ungrouped".to_string(),
            ActiveTab::TabGroup(name) => name.clone(),
        }
    }

    fn restart_capable(&self, agent_id: &str) -> bool {
        self.state
            .providers
            .iter()
            .any(|p| p.agent_id == agent_id && p.supports_restart_session)
    }

    /// Returns the active, open Control Plane endpoint for `group` (if any), excluding
    /// `exclude` so a Control Plane session never co-locates with itself.
    fn open_control_plane_for_group(
        &self,
        group: &str,
        exclude: Option<&SessionEndpoint>,
    ) -> Option<SessionEndpoint> {
        let cp = self.tab_groups.control_plane_for(group)?;
        if exclude == Some(cp) {
            return None;
        }
        let session = find_session(&self.state, cp)?;
        session.status.is_open().then(|| cp.clone())
    }

    /// Returns the active, open Control Plane endpoint for the tab group containing
    /// `endpoint`, excluding `endpoint` itself.
    fn co_location_target_for_session(
        &self,
        endpoint: &SessionEndpoint,
    ) -> Option<SessionEndpoint> {
        let group = self
            .tab_groups
            .group_for(&endpoint.agent_id, &endpoint.session_id)?;
        self.open_control_plane_for_group(group, Some(endpoint))
    }

    fn model_capable(&self, agent_id: &str) -> bool {
        self.state
            .providers
            .iter()
            .any(|p| p.agent_id == agent_id && p.supports_model_selection)
    }

    /// Opens the "restart session(s)" dialog and loads the provider's model catalog.
    fn open_restart_session(&mut self) -> Vec<Effect> {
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
        let eligible_count = self
            .visible_sessions()
            .into_iter()
            .filter(|s| self.restart_capable(&s.agent_id))
            .count()
            .max(1);
        let agent_id = session.agent_id.clone();
        let (of_agent, _) =
            self.targets_in_tab(Some(&agent_id), |s| self.restart_capable(&s.agent_id));
        let target = AssignTarget {
            agent_id: session.agent_id.clone(),
            session_id: session.session_id.clone(),
            peer_label: short_peer_label(&session),
        };
        self.modal = Modal::RestartSession(RestartSessionState::new(
            target,
            self.active_tab_label(),
            eligible_count,
            of_agent.len().max(1),
        ));
        vec![Effect::LoadModels { agent_id }]
    }

    /// Executes the restart dialog for either the selected session or all eligible sessions
    /// in the active tab.
    fn submit_restart_session(&mut self) -> Vec<Effect> {
        let Modal::RestartSession(dialog) = &mut self.modal else {
            return Vec::new();
        };
        let choice = match dialog.picker.choice().validated(identity, identity) {
            Ok(choice) => choice,
            Err(err) => {
                dialog.error = Some(err);
                return Vec::new();
            }
        };
        let scope = dialog.scope;
        let target = dialog.target.clone();
        self.modal = Modal::None;

        let mut left_out = 0;
        let targets: Vec<(SessionEndpoint, String)> = match scope {
            BulkScope::Selected => vec![(
                SessionEndpoint {
                    agent_id: target.agent_id,
                    session_id: target.session_id,
                },
                target.peer_label,
            )],
            BulkScope::AllInTab => {
                let agent = (choice != ModelChoice::default()).then_some(&*target.agent_id);
                let found = self.targets_in_tab(agent, |s| self.restart_capable(&s.agent_id));
                left_out = found.1;
                found.0
            }
        };
        if targets.is_empty() {
            self.warn("No eligible sessions to restart", NOTICE_MS);
            return Vec::new();
        }
        let msg = if targets.len() == 1 {
            format!("Restarting {}…", targets[0].1)
        } else {
            format!("Restarting {} sessions…", targets.len())
        };
        self.inform(with_left_out(msg, left_out), NOTICE_LONG_MS);
        let forgotten = self.forget_launched_models(&targets, &choice);
        targets
            .into_iter()
            .map(|(target, label)| {
                let co_locate_with = self.co_location_target_for_session(&target);
                let reopen = self
                    .factories
                    .reopen_options(&self.tab_groups, &target, &choice);
                Effect::RestartSession {
                    target,
                    label,
                    reopen,
                    co_locate_with,
                }
            })
            .chain(forgotten)
            .collect()
    }

    /// Once the user picks a model for `targets`, the effort their factory launched them with
    /// must not follow them to it. Returns the save this needs, if any.
    fn forget_launched_models(
        &mut self,
        targets: &[(SessionEndpoint, String)],
        picked: &ModelChoice,
    ) -> Option<Effect> {
        let mut forgotten = false;
        if *picked != ModelChoice::default() {
            for (session, _) in targets {
                forgotten |= self.factories.forget_model(session);
            }
        }
        forgotten.then(|| self.save_factories())
    }

    /// The sessions of the active tab that pass `eligible`, and how many of them were left out
    /// for not belonging to `agent`: a model is only known to the agent it was picked for.
    fn targets_in_tab(
        &self,
        agent: Option<&str>,
        eligible: impl Fn(&SessionSnapshot) -> bool,
    ) -> (Vec<(SessionEndpoint, String)>, usize) {
        let mut sessions = self.visible_sessions();
        sessions.retain(eligible);
        let all = sessions.len();
        sessions.retain(|s| agent.is_none_or(|agent| s.agent_id == agent));
        let left_out = all - sessions.len();
        let targets = sessions
            .iter()
            .map(|s| (endpoint_of(s), short_peer_label(s)))
            .collect();
        (targets, left_out)
    }

    /// Opens the "select model" dialog and loads the provider's model catalog.
    fn open_select_model(&mut self) -> Vec<Effect> {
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
        let eligible_count = self
            .visible_sessions()
            .into_iter()
            .filter(|s| s.agent_id == session.agent_id)
            .count()
            .max(1);
        let agent_id = session.agent_id.clone();
        let current_model = session.usage.as_ref().and_then(|u| u.model.clone());
        let target = AssignTarget {
            agent_id: session.agent_id.clone(),
            session_id: session.session_id.clone(),
            peer_label: short_peer_label(&session),
        };
        self.modal = Modal::SelectModel(SelectModelState::new(
            target,
            current_model,
            self.active_tab_label(),
            eligible_count,
            default_mode,
            can_restart,
        ));
        vec![Effect::LoadModels { agent_id }]
    }

    /// Applies the chosen model (either live via `/model` or by restarting with `--model`) to
    /// the selected session or all eligible sessions in the active tab.
    fn submit_select_model(&mut self) -> Vec<Effect> {
        let Modal::SelectModel(dialog) = &mut self.modal else {
            return Vec::new();
        };
        let choice = match dialog.picker.choice().validated(identity, identity) {
            Ok(choice) => choice,
            Err(err) => {
                dialog.error = Some(err);
                return Vec::new();
            }
        };
        let Some(model) = choice.model.clone() else {
            dialog.error = Some("Pick a model or type a model id".into());
            return Vec::new();
        };
        let scope = dialog.scope;
        let mode = dialog.mode;
        let target = dialog.target.clone();
        self.modal = Modal::None;

        let mut left_out = 0;
        let targets: Vec<(SessionEndpoint, String)> = match scope {
            BulkScope::Selected => vec![(
                SessionEndpoint {
                    agent_id: target.agent_id,
                    session_id: target.session_id,
                },
                target.peer_label,
            )],
            BulkScope::AllInTab => {
                let found = self.targets_in_tab(Some(&target.agent_id), |s| match mode {
                    ModelApplyMode::Live => s.status.is_open() && self.model_capable(&s.agent_id),
                    ModelApplyMode::Restart => self.restart_capable(&s.agent_id),
                });
                left_out = found.1;
                found.0
            }
        };
        if targets.is_empty() {
            self.warn("No eligible sessions for model switch", NOTICE_MS);
            return Vec::new();
        }
        let action_verb = match mode {
            ModelApplyMode::Live => "Switching model to",
            ModelApplyMode::Restart => "Restarting with model",
        };
        let model_label = match &choice.effort {
            Some(effort) => format!("{model} ({effort})"),
            None => model.clone(),
        };
        let msg = if targets.len() == 1 {
            format!("{action_verb} {model_label} on {}…", targets[0].1)
        } else {
            format!("{action_verb} {model_label} on {} sessions…", targets.len())
        };
        self.inform(with_left_out(msg, left_out), NOTICE_LONG_MS);
        let forgotten = self.forget_launched_models(&targets, &choice);
        targets
            .into_iter()
            .map(|(target, label)| match mode {
                ModelApplyMode::Live => Effect::SetModel {
                    target,
                    label,
                    model: model.clone(),
                    effort: choice.effort.clone(),
                },
                ModelApplyMode::Restart => {
                    let co_locate_with = self.co_location_target_for_session(&target);
                    let reopen = self
                        .factories
                        .reopen_options(&self.tab_groups, &target, &choice);
                    Effect::RestartSession {
                        target,
                        label,
                        reopen,
                        co_locate_with,
                    }
                }
            })
            .chain(forgotten)
            .collect()
    }

    /// Opens the Factory blueprints modal, highlighting the active factory when on one.
    fn open_factories(&mut self) {
        let selected_idx = self
            .active_factory_name()
            .and_then(|name| {
                self.factories
                    .blueprints()
                    .iter()
                    .position(|bp| bp.name.eq_ignore_ascii_case(name))
            })
            .unwrap_or(0);
        self.modal = Modal::Factory(FactoryModalState::list(selected_idx));
    }

    /// Saves the blueprint currently open in [`Modal::Factory`] and optionally starts it.
    fn save_factory_blueprint(&mut self, start_after: bool) -> Vec<Effect> {
        let (candidate, original_name, edits) = match &self.modal {
            Modal::Factory(factory_modal) => match &factory_modal.view {
                FactoryModalView::BlueprintEditor(bp)
                | FactoryModalView::UnitEditor { blueprint: bp, .. } => (
                    bp.to_blueprint(),
                    bp.original_name.clone(),
                    bp.edits.clone(),
                ),
                FactoryModalView::List { .. } | FactoryModalView::ModelPicker(_) => {
                    return Vec::new();
                }
            },
            _ => return Vec::new(),
        };

        let saved = match self
            .factories
            .save_blueprint(&candidate, original_name.as_deref())
        {
            Ok(saved) => saved,
            Err(err) => {
                if let Modal::Factory(factory_modal) = &mut self.modal {
                    match &mut factory_modal.view {
                        FactoryModalView::BlueprintEditor(bp) => bp.error = Some(err.to_string()),
                        FactoryModalView::UnitEditor { unit, .. } => {
                            unit.error = Some(err.to_string());
                        }
                        FactoryModalView::List { .. } | FactoryModalView::ModelPicker(_) => {}
                    }
                }
                return Vec::new();
            }
        };

        // Keep any existing instance's unit list synced when saving updates to an active factory.
        let mut effects = Vec::new();
        if let Some(mut instance) = self.factories.instance(&saved.name).cloned() {
            instance.adopt(&saved, &edits);
            self.factories.upsert_instance(instance);
        }
        effects.push(self.save_factories());

        // The editor stays open if the start is refused, and may save again.
        if let Modal::Factory(factory_modal) = &mut self.modal
            && let FactoryModalView::BlueprintEditor(bp)
            | FactoryModalView::UnitEditor { blueprint: bp, .. } = &mut factory_modal.view
        {
            bp.original_name = Some(saved.name.clone());
            bp.edits.clear();
        }

        if start_after {
            let mut start_effects = self.start_factory(&saved.name);
            effects.append(&mut start_effects);
        } else {
            let idx = self
                .factories
                .blueprints()
                .iter()
                .position(|bp| bp.name.eq_ignore_ascii_case(&saved.name))
                .unwrap_or(0);
            self.modal = Modal::Factory(FactoryModalState::list(idx));
            self.inform(
                format!("Saved factory blueprint '{}'", saved.name),
                NOTICE_MS,
            );
        }
        effects
    }

    /// Deletes a saved factory blueprint (leaving any active instance untouched).
    fn delete_factory_blueprint(&mut self, name: &str) -> Vec<Effect> {
        match self.factories.delete_blueprint(name) {
            Ok(deleted) => {
                if let Modal::Factory(factory_modal) = &mut self.modal
                    && let FactoryModalView::List { selected_idx } = &mut factory_modal.view
                {
                    let len = self.factories.blueprints().len();
                    *selected_idx = if len == 0 {
                        0
                    } else {
                        (*selected_idx).min(len - 1)
                    };
                }
                self.inform(
                    format!("Deleted factory blueprint '{}'", deleted.name),
                    NOTICE_MS,
                );
                vec![self.save_factories()]
            }
            Err(err) => {
                self.warn(format!("Delete factory failed: {err}"), NOTICE_MS);
                Vec::new()
            }
        }
    }

    /// Starts the factory described by `blueprint_name`: creates its tab group if needed,
    /// launches a restricted Factory Manager if none is open, and launches every defined Unit
    /// that does not already have an open session.
    fn start_factory(&mut self, blueprint_name: &str) -> Vec<Effect> {
        let Some(blueprint) = self.factories.blueprint(blueprint_name).cloned() else {
            self.warn(
                format!("Factory blueprint '{blueprint_name}' does not exist"),
                NOTICE_MS,
            );
            return Vec::new();
        };
        if blueprint.units.is_empty() {
            let msg = format!(
                "Factory '{}' has no units; add at least one unit before starting",
                blueprint.name
            );
            if let Modal::Factory(factory_modal) = &mut self.modal
                && let FactoryModalView::BlueprintEditor(bp) = &mut factory_modal.view
            {
                bp.error = Some(msg.clone());
            }
            self.warn(msg, NOTICE_LONG_MS);
            return Vec::new();
        }

        // Refuse colliding with an existing non-factory tab group.
        if let Some(existing_group) = self.tab_groups.canonical_group_name(&blueprint.name)
            && !self.factories.is_factory(existing_group)
        {
            self.warn(
                format!("Tab group '{existing_group}' already exists and is not a factory"),
                NOTICE_LONG_MS,
            );
            return Vec::new();
        }

        // Ensure the required provider(s) are registered and capable of starting sessions.
        if let Some(agent_id) = blueprint.missing_agent(&self.state.providers) {
            self.warn(
                format!("Provider '{agent_id}' is not available, or cannot start sessions and receive messages"),
                NOTICE_LONG_MS,
            );
            return Vec::new();
        }

        let group_name = match self.tab_groups.canonical_group_name(&blueprint.name) {
            Some(existing) => existing.to_string(),
            None => match self.tab_groups.create_group(&blueprint.name) {
                Ok(created) => created,
                Err(err) => {
                    self.warn(format!("Cannot create factory tab: {err}"), NOTICE_LONG_MS);
                    return Vec::new();
                }
            },
        };

        self.factories.start_instance(&blueprint, &group_name);

        let mut effects = vec![self.save_tab_groups(), self.save_factories()];
        let backend = DefaultFactoryBackend;
        let open_manager = self.open_control_plane_for_group(&group_name, None);
        let mut launched_count = 0usize;

        if open_manager.is_none() {
            let mgr_spec = backend.manager_launch(&blueprint);
            let display_name = self.provider_display_name(&mgr_spec.agent_id);
            let ticket = self.take_launch_ticket();
            let known = self.known_session_ids(&mgr_spec.agent_id);
            self.pending_attachments.push(PendingAttachment {
                ticket,
                agent_id: mgr_spec.agent_id.clone(),
                group: Some(group_name.clone()),
                cwd: mgr_spec
                    .params
                    .cwd
                    .clone()
                    .or_else(|| self.info.default_cwd.clone()),
                resolved_cwd: None,
                factory_model: mgr_spec.model_choice(),
                known,
                created_ms: self.now_ms,
                is_control_plane: true,
                expected_title: Some(mgr_spec.expected_title),
                factory_unit: None,
            });
            effects.push(Effect::StartSession {
                ticket,
                agent_id: mgr_spec.agent_id,
                display_name,
                params: mgr_spec.params,
                co_locate_with: None,
            });
            launched_count += 1;
        }

        for unit in &blueprint.units {
            if self
                .factories
                .open_unit_session(&group_name, &unit.title, &self.state.sessions)
                .is_some()
            {
                continue;
            }
            let unit_spec = backend.unit_launch(&blueprint, unit, open_manager.as_ref());
            let display_name = self.provider_display_name(&unit_spec.agent_id);
            let ticket = self.take_launch_ticket();
            let known = self.known_session_ids(&unit_spec.agent_id);
            self.pending_attachments.push(PendingAttachment {
                ticket,
                agent_id: unit_spec.agent_id.clone(),
                group: Some(group_name.clone()),
                cwd: unit_spec
                    .params
                    .cwd
                    .clone()
                    .or_else(|| self.info.default_cwd.clone()),
                resolved_cwd: None,
                factory_model: unit_spec.model_choice(),
                known,
                created_ms: self.now_ms,
                is_control_plane: false,
                expected_title: Some(unit_spec.expected_title),
                factory_unit: Some(unit.title.clone()),
            });
            effects.push(Effect::StartSession {
                ticket,
                agent_id: unit_spec.agent_id,
                display_name,
                params: unit_spec.params,
                co_locate_with: open_manager.clone(),
            });
            launched_count += 1;
        }

        self.modal = Modal::None;
        self.set_active_tab(ActiveTab::TabGroup(group_name.clone()));
        if launched_count == 0 {
            self.inform(
                format!("Factory '{group_name}' is already running"),
                NOTICE_MS,
            );
        } else {
            let starting =
                format!("Starting factory '{group_name}' ({launched_count} session(s))…");
            let warnings = blueprint.subagent_warnings(&self.state.providers);
            if warnings.is_empty() {
                self.inform(starting, NOTICE_LONG_MS);
            } else {
                self.warn(
                    format!("{starting} {}", warnings.join("; ")),
                    NOTICE_LONG_MS,
                );
            }
        }
        effects
    }

    /// Sends the message typed in the Factory Manager input bar directly to the active factory's
    /// manager session.
    fn submit_factory_message(&mut self) -> Vec<Effect> {
        let Some(factory_name) = self.active_factory_name().map(str::to_string) else {
            return Vec::new();
        };
        let Some(manager_ep) = self.tab_groups.control_plane_for(&factory_name).cloned() else {
            self.factory_input.error =
                Some("Factory Manager is not running yet — start the factory first".into());
            return Vec::new();
        };
        let raw = self.factory_input.editor.text().to_string();
        let checked = sanitize_message(&raw).and_then(|message| {
            let session = find_session(&self.state, &manager_ep).ok_or(SendError::NotFound)?;
            ensure_sendable(session)?;
            Ok((message, short_peer_label(session)))
        });
        let (message, label) = match checked {
            Ok(ok) => ok,
            Err(err) => {
                self.factory_input.error = Some(err.to_string());
                return Vec::new();
            }
        };
        self.factory_input.unsent = Some(raw);
        self.factory_input.editor = crate::tui::state::TextArea::multi_line(
            panoptes_dash_core::terminal::MAX_MESSAGE_CHARS,
        );
        self.factory_input.error = None;
        self.inform("Sending instruction to Factory Manager…", NOTICE_MS);
        vec![Effect::SendMessage {
            target: manager_ep,
            label,
            message: message.into_string(),
        }]
    }

    fn provider_display_name(&self, agent_id: &str) -> String {
        self.state
            .providers
            .iter()
            .find(|p| p.agent_id == agent_id)
            .map_or_else(|| agent_id.to_string(), |p| p.display_name.clone())
    }

    fn known_session_ids(&self, agent_id: &str) -> std::collections::HashSet<String> {
        self.state
            .sessions
            .iter()
            .filter(|s| s.agent_id == agent_id)
            .map(|s| s.session_id.clone())
            .collect()
    }
}

/// `message`, with how many sessions a picked model was not meant for.
fn with_left_out(message: String, left_out: usize) -> String {
    match left_out {
        0 => message,
        1 => format!("{message} 1 of another agent left out"),
        _ => format!("{message} {left_out} of other agents left out"),
    }
}
