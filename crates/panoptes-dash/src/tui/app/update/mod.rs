//! [`App::update`]: applying a user [`Action`].
//!
//! The actions that change little are applied here. The others are grouped by what they are about:
//!
//! - [`selection`]: moving the selection in the tile grid.
//! - [`conversation`]: the detail view, and sending a message from it.
//! - [`session`]: switching to a session or resuming it, and hiding one.
//! - [`launch`]: starting a session, and where sessions are launched.
//! - [`tab_groups`]: creating, assigning and deleting tab groups.
//! - [`restart_model`]: restarting sessions and changing their model, one or a whole tab.

mod conversation;
mod launch;
mod restart_model;
mod selection;
mod session;
mod tab_groups;

use super::App;
use crate::tui::action::{Action, Effect};
use crate::tui::layout::navigation::move_page;
use crate::tui::peers::short_peer_label;
use crate::tui::state::{
    AssignTarget, ConfirmHideState, HelpPage, HelpState, Modal, NOTICE_SHORT_MS, SearchState,
    StatusFilter, neighbour_tab, numbered_tab,
};
use panoptes_dash_protocol::SessionSnapshot;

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
}

/// `session` as the target of a dialog.
fn assign_target(session: &SessionSnapshot) -> AssignTarget {
    AssignTarget {
        agent_id: session.agent_id.clone(),
        session_id: session.session_id.clone(),
        peer_label: short_peer_label(session),
    }
}
