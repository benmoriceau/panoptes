//! [`App::update`]: applying a user [`Action`].

use super::App;
use crate::control_plane::{control_plane_prompt, worker_registration_prompt};
use crate::text::truncate_end;
use crate::tui::action::{Action, Effect};
use crate::tui::layout::grid_rect::GridRect;
use crate::tui::layout::navigation::{SpatialDir, move_page, move_spatial};
use crate::tui::layout::scene::{build_scene, grid_columns};
use crate::tui::peers::short_peer_label;
use crate::tui::state::{
    ActiveTab, AssignTabGroupState, AssignTarget, ComposerState, ConfirmDeleteTabGroupState,
    ConfirmHideState, DetailState, HelpPage, HelpState, Modal, ModelApplyMode, NOTICE_LONG_MS,
    NOTICE_MS, NOTICE_SHORT_MS, NewSessionState, NewTabGroupState, PendingAttachment,
    RestartSessionState, SearchState, SelectModelState, StatusFilter, endpoint_of, find_session,
    neighbour_tab, numbered_tab, resumes_on_switch,
};
use panoptes_dash_core::error::SendError;
use panoptes_dash_core::provider_support::process::validate_model_name;
use panoptes_dash_core::terminal::{ensure_sendable, sanitize_message};
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot, SessionStatus, StartSessionParams};
use std::time::Duration;

/// Grid width assumed for spatial navigation before the first frame is laid out.
const DEFAULT_GRID_WIDTH: u16 = 120;

/// Columns of the search text in the scope of a restart or model dialog.
const SEARCH_IN_DIALOG_WIDTH: usize = 16;

impl App {
    /// Applies a user action and returns the effects to perform.
    pub fn update(&mut self, action: Action) -> Vec<Effect> {
        match action {
            Action::Quit => return vec![Effect::Quit],
            Action::MoveSelection(dir) => self.move_selection(dir),
            Action::SelectFirst => self.select_tile(|_, _, _| 0),
            Action::SelectLast => self.select_tile(|_, _, last| last),
            Action::SelectPageUp | Action::SelectPageDown => {
                let down = action == Action::SelectPageDown;
                let page = self.grid.height;
                self.select_tile(|rects, current, _| {
                    move_page(rects, current, down, page).unwrap_or(current)
                });
            }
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
            Action::OpenDetail => return self.open_detail_on_selection(false),
            Action::ComposeToSelected => return self.open_detail_on_selection(true),
            Action::SwitchToSelected => return self.switch_to_selection(),
            Action::SwitchTo(endpoint) => return self.switch_to(&endpoint),
            Action::RequestHide => {
                if let Some(session) = self.selected_session() {
                    self.modal = Modal::ConfirmHide(Box::new(ConfirmHideState { session }));
                }
            }
            Action::ConfirmHide => return self.confirm_hide(),
            Action::OpenNewTabGroup => self.open_new_tab_group(None),
            Action::OpenNewSession => self.open_new_session(),
            Action::SubmitNewSession => return self.submit_new_session(),
            Action::OpenAssignTabGroup => self.open_assign_picker(),
            Action::CloseModal => self.modal = Modal::None,
            Action::OpenSearch => {
                self.modal = Modal::Search(SearchState::new(&self.view.search));
            }
            Action::Search(text) => self.search(&text),
            Action::ClearSearch => {
                self.modal = Modal::None;
                self.search("");
            }
            Action::OpenHelp => self.open_help(HelpPage::Keys),
            Action::OpenErrors => self.open_help(HelpPage::Errors),
            Action::CloseHelp => {
                if let Modal::Help(help) = &mut self.modal {
                    let behind = std::mem::take(&mut help.behind);
                    self.modal = behind;
                }
            }
            Action::SubmitNewTabGroup => return self.submit_new_tab_group(),
            Action::NewTabGroupForTarget => {
                if let Modal::AssignTabGroup(picker) = &self.modal {
                    let target = picker.target.clone();
                    self.open_new_tab_group(Some(target));
                }
            }
            Action::AssignTabGroup(group) => return self.assign_tab_group(group.as_deref()),
            Action::RequestDeleteListedTabGroup(name) => self.request_delete_listed_tab_group(name),
            Action::RequestDeleteTabGroup => self.request_delete_tab_group(),
            Action::ConfirmDeleteTabGroup => return self.confirm_delete_tab_group(),
            Action::CancelDeleteTabGroup => {
                self.leave_delete_confirmation();
            }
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
        }
        Vec::new()
    }

    /// Opens a page of the help overlay over the grid or the detail view.
    fn open_help(&mut self, page: HelpPage) {
        let behind = std::mem::take(&mut self.modal);
        self.modal = Modal::Help(Box::new(HelpState::over(behind, page)));
    }

    /// Moves the selection to the nearest tile in `dir`; left/right fall back to the
    /// previous/next tile when no tile lies in that direction.
    fn move_selection(&mut self, dir: SpatialDir) {
        self.select_tile(|rects, current, last| {
            let fallback = match dir {
                SpatialDir::Left => current.saturating_sub(1),
                SpatialDir::Right => (current + 1).min(last),
                SpatialDir::Up | SpatialDir::Down => current,
            };
            move_spatial(rects, current, dir).unwrap_or(fallback)
        });
    }

    /// Selects the tile that `choose` returns for the tile rectangles, the index of the selected
    /// tile and the last index.
    fn select_tile(&mut self, choose: impl FnOnce(&[GridRect], usize, usize) -> usize) {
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
        let next = choose(&rects, current, last);
        // A key that moves nowhere chooses nothing, not even a `+` tile that is alone in the grid.
        if next != current {
            self.selection.select_index(&visible, has_new, next);
        }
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

    /// Opens the "start new session" dialog, pre-filling the folder from the selected session
    /// or the dashboard's launch directory, and capturing the active group tab (and its control
    /// plane, if any).
    fn open_new_session(&mut self) {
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
            known,
            created_ms: self.now_ms,
            is_control_plane: false,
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
                model: None,
            },
            co_locate_with,
        }]
    }

    /// Opens the composer if the detail view's session can receive messages, otherwise
    /// explains why not.
    fn open_composer(&mut self) {
        let Some(detail) = self.modal.detail() else {
            return;
        };
        let check = find_session(&self.state, &detail.target)
            .ok_or(SendError::NotFound)
            .and_then(ensure_sendable);
        match check {
            Ok(()) => {
                if let Some(detail) = self.modal.detail_mut() {
                    detail.composer = Some(ComposerState::default());
                }
            }
            Err(err) => self.fail(format!("Cannot send message: {err}")),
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
                self.fail("Switch failed: session not found");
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
            return vec![Effect::ResumeSession {
                target,
                label,
                co_locate_with,
            }];
        }
        if session.status == SessionStatus::Close {
            self.fail(format!(
                "Switch failed: {label} is closed and {} cannot resume sessions",
                session.agent_display_name
            ));
            return Vec::new();
        }
        self.inform(format!("Switching to {label}…"), NOTICE_MS);
        vec![Effect::SwitchSession {
            session: Box::new(session),
            label,
        }]
    }

    fn confirm_hide(&mut self) -> Vec<Effect> {
        let Modal::ConfirmHide(confirm) = &self.modal else {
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
            target: assign_target(&session),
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
                known,
                created_ms: self.now_ms,
                is_control_plane: true,
            });
            let prompt = control_plane_prompt(&created);
            effects.push(Effect::StartSession {
                ticket,
                agent_id,
                display_name: display_name.clone(),
                params: StartSessionParams {
                    cwd,
                    prompt: Some(prompt),
                    model: None,
                },
                co_locate_with: None,
            });
            if let Some(err) = assign_error {
                self.fail(format!(
                    "Assign failed: {err}; starting {display_name} control plane…"
                ));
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
            self.fail(format!("Assign failed: {err}"));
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
                self.fail(format!("Assign failed: {err}"));
                return Vec::new();
            }
            (Err(err), None) => {
                self.fail(format!("Unassign failed: {err}"));
                return Vec::new();
            }
        }
        self.sync_selection();
        vec![self.save_tab_groups()]
    }

    /// Asks to delete a tab group listed by the picker, which comes back afterwards.
    fn request_delete_listed_tab_group(&mut self, name: String) {
        if let Modal::AssignTabGroup(picker) = &self.modal {
            let picker = picker.clone();
            self.confirm_deleting(name, Some(picker));
        }
    }

    /// Asks to delete the active tab group, or explains why the active tab cannot be deleted.
    fn request_delete_tab_group(&mut self) {
        match &self.active_tab {
            ActiveTab::TabGroup(name) => self.confirm_deleting(name.clone(), None),
            ActiveTab::All | ActiveTab::Ungrouped => {
                self.warn("Switch to a group tab to delete it", NOTICE_SHORT_MS);
            }
        }
    }

    /// Opens the delete confirmation dialog for the tab group `name`.
    fn confirm_deleting(&mut self, name: String, picker: Option<AssignTabGroupState>) {
        let tile_count = self
            .state
            .sessions
            .iter()
            .filter(|s| {
                self.tab_groups.group_for(&s.agent_id, &s.session_id) == Some(name.as_str())
            })
            .count();
        self.modal = Modal::ConfirmDeleteTabGroup(ConfirmDeleteTabGroupState {
            name,
            tile_count,
            picker,
        });
    }

    /// Closes the delete confirmation, showing the picker it was asked from again, and returns
    /// the name of its tab group.
    fn leave_delete_confirmation(&mut self) -> Option<String> {
        let Modal::ConfirmDeleteTabGroup(confirm) = &mut self.modal else {
            return None;
        };
        let name = std::mem::take(&mut confirm.name);
        let picker = confirm.picker.take();
        self.modal = picker.map_or(Modal::None, Modal::AssignTabGroup);
        Some(name)
    }

    /// Deletes the tab group confirmed in the dialog, which moves its tiles (and the dashboard,
    /// if it shows that group) to `Ungrouped`.
    fn confirm_delete_tab_group(&mut self) -> Vec<Effect> {
        let Some(name) = self.leave_delete_confirmation() else {
            return Vec::new();
        };
        match self.tab_groups.delete_group(&name) {
            Ok(unassigned) => {
                self.pending_attachments.remove_group(&name);
                self.ensure_valid_active_tab();
                self.sync_selection();
                if let Modal::AssignTabGroup(picker) = &mut self.modal {
                    picker.set_options(self.tab_groups.groups().to_vec());
                }
                let text = if unassigned == 0 {
                    format!("Deleted group '{name}'")
                } else {
                    format!("Deleted group '{name}' ({unassigned} moved to Ungrouped)")
                };
                self.inform(text, NOTICE_MS);
                self.group_summaries.remove_in_memory(&name);
                let mut effects = vec![self.save_tab_groups()];
                if let Some(dir) = self.group_summaries.persist_dir() {
                    effects.push(Effect::DeleteGroupSummary {
                        dir: dir.to_path_buf(),
                        group: name,
                    });
                }
                effects
            }
            Err(err) => {
                self.fail(format!("Delete group failed: {err}"));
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
    pub(super) fn refresh_dialog_targets(&mut self) {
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
    fn submit_restart_session(&mut self) -> Vec<Effect> {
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
    fn submit_select_model(&mut self) -> Vec<Effect> {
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

/// `session` as the target of a dialog.
fn assign_target(session: &SessionSnapshot) -> AssignTarget {
    AssignTarget {
        agent_id: session.agent_id.clone(),
        session_id: session.session_id.clone(),
        peer_label: short_peer_label(session),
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
