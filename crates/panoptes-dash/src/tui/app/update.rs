//! [`App::update`]: applying a user [`Action`].

use super::App;
use crate::tui::action::{Action, Effect};
use crate::tui::layout::navigation::{SpatialDir, move_spatial};
use crate::tui::layout::scene::{build_scene, grid_columns};
use crate::tui::peers::short_peer_label;
use crate::tui::state::{
    ActiveTab, AssignTabGroupState, AssignTarget, ComposerState, ConfirmDeleteState,
    ConfirmDeleteTabGroupState, DetailState, Modal, NOTICE_LONG_MS, NOTICE_MS, NOTICE_SHORT_MS,
    NewSessionState, NewTabGroupState, PendingAttachment, StatusFilter, endpoint_of, find_session,
    neighbour_tab, numbered_tab, resumes_on_switch,
};
use panoptes_dash_core::error::SendError;
use panoptes_dash_core::terminal::{ensure_sendable, sanitize_message};
use panoptes_dash_protocol::{SessionEndpoint, SessionSnapshot, SessionStatus, StartSessionParams};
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
            Action::Refresh => self.advance_spinner(),
            Action::OpenDetail => return self.open_detail_on_selection(false),
            Action::ComposeToSelected => return self.open_detail_on_selection(true),
            Action::SwitchToSelected => return self.switch_to_selection(),
            Action::SwitchTo(endpoint) => return self.switch_to(&endpoint),
            Action::RequestDelete => {
                if let Some(session) = self.selected_session() {
                    self.modal = Modal::ConfirmDelete(Box::new(ConfirmDeleteState { session }));
                }
            }
            Action::ConfirmDelete => return self.confirm_delete(),
            Action::OpenNewTabGroup => self.modal = Modal::NewTabGroup(NewTabGroupState::new(None)),
            Action::OpenNewSession => self.open_new_session(),
            Action::SubmitNewSession => return self.submit_new_session(),
            Action::OpenAssignTabGroup => self.open_assign_picker(),
            Action::CloseModal => self.modal = Modal::None,
            Action::SubmitNewTabGroup => return self.submit_new_tab_group(),
            Action::NewTabGroupForTarget => {
                if let Modal::AssignTabGroup(picker) = &self.modal {
                    let target = picker.target.clone();
                    self.modal = Modal::NewTabGroup(NewTabGroupState::new(Some(target)));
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

    /// Opens the "start new session" dialog, pre-filling the folder from the selected session
    /// or the dashboard's launch directory, and capturing the active group tab if any.
    fn open_new_session(&mut self) {
        let providers = self.launchable_providers();
        if providers.is_empty() {
            self.warn(
                "No registered provider supports starting sessions",
                NOTICE_MS,
            );
            return;
        }
        let default_cwd = self
            .selected_session()
            .and_then(|s| s.cwd)
            .or_else(|| self.info.default_cwd.clone());
        let target_group = match &self.active_tab {
            ActiveTab::TabGroup(name) => Some(name.clone()),
            ActiveTab::All | ActiveTab::Ungrouped => None,
        };
        self.modal = Modal::NewSession(NewSessionState::new(
            providers,
            default_cwd.as_deref(),
            target_group,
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
        let prompt = match dialog.prompt.text() {
            raw if raw.trim().is_empty() => None,
            raw => match sanitize_message(raw) {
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
        let ticket = self.take_launch_ticket();
        if let Some(group) = target_group {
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
                group,
                cwd: cwd.clone().or_else(|| self.info.default_cwd.clone()),
                known,
                created_ms: self.now_ms,
            });
        }
        self.modal = Modal::None;
        self.inform(format!("Starting {display_name} session…"), NOTICE_MS);
        vec![Effect::StartSession {
            ticket,
            agent_id,
            display_name,
            params: StartSessionParams { cwd, prompt },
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
            self.inform(format!("Resuming {label}…"), NOTICE_MS);
            return vec![Effect::ResumeSession {
                target: endpoint_of(&session),
                label,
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

    /// Creates the tab group named in the dialog (assigning the dialog's tile to it), or shows
    /// why the name is refused.
    fn submit_new_tab_group(&mut self) -> Vec<Effect> {
        let Modal::NewTabGroup(dialog) = &mut self.modal else {
            return Vec::new();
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
        match assign {
            Some(target) => {
                match self.tab_groups.assign_session(
                    &target.agent_id,
                    &target.session_id,
                    Some(&created),
                ) {
                    Ok(()) => self.inform(
                        format!(
                            "Created group '{created}' and assigned {}",
                            target.peer_label
                        ),
                        NOTICE_MS,
                    ),
                    Err(err) => self.warn(format!("Assign failed: {err}"), NOTICE_MS),
                }
            }
            None => self.inform(format!("Created group '{created}'"), NOTICE_MS),
        }
        vec![self.save_tab_groups()]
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
                vec![self.save_tab_groups()]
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
                vec![self.save_tab_groups()]
            }
            Err(err) => {
                self.warn(format!("Delete group failed: {err}"), NOTICE_MS);
                Vec::new()
            }
        }
    }
}
