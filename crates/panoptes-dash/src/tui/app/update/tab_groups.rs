//! Creating tab groups (with their Control Plane), assigning sessions to them, and deleting them.

use super::assign_target;
use crate::control_plane::control_plane_prompt;
use crate::tui::action::Effect;
use crate::tui::app::App;
use crate::tui::state::{
    ActiveTab, AssignTabGroupState, AssignTarget, ConfirmDeleteTabGroupState, Modal,
    NOTICE_LONG_MS, NOTICE_MS, NOTICE_SHORT_MS, NewTabGroupState, PendingAttachment,
};
use panoptes_dash_protocol::StartSessionParams;

impl App {
    /// Opens the "new tab group" dialog, pre-filling launchable providers and working directory
    /// for its optional control-plane session.
    pub(super) fn open_new_tab_group(&mut self, assign_on_create: Option<AssignTarget>) {
        let providers = self.launchable_providers();
        let default_cwd = self.default_launch_cwd();
        self.modal = Modal::NewTabGroup(NewTabGroupState::new(
            assign_on_create,
            providers,
            default_cwd.as_deref(),
        ));
    }

    /// Opens the tab group picker on the selected tile, highlighting its current tab group
    /// (or "create new" when there is none yet).
    pub(super) fn open_assign_picker(&mut self) {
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
    pub(super) fn submit_new_tab_group(&mut self) -> Vec<Effect> {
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
    pub(super) fn assign_tab_group(&mut self, group: Option<&str>) -> Vec<Effect> {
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
    pub(super) fn request_delete_listed_tab_group(&mut self, name: String) {
        if let Modal::AssignTabGroup(picker) = &self.modal {
            let picker = picker.clone();
            self.confirm_deleting(name, Some(picker));
        }
    }

    /// Asks to delete the active tab group, or explains why the active tab cannot be deleted.
    pub(super) fn request_delete_tab_group(&mut self) {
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
    pub(super) fn leave_delete_confirmation(&mut self) -> Option<String> {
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
    pub(super) fn confirm_delete_tab_group(&mut self) -> Vec<Effect> {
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
}
