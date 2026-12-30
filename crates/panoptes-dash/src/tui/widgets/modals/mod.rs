//! Dialogs drawn over the dashboard.

pub mod assign_tab_group;
pub mod confirm_delete_tab_group;
pub mod confirm_hide;
pub mod help;
pub mod new_session;
pub mod new_tab_group;
pub mod restart_session;
pub mod select_model;

pub use assign_tab_group::AssignTabGroupModal;
pub use confirm_delete_tab_group::ConfirmDeleteTabGroupModal;
pub use confirm_hide::ConfirmHideModal;
pub use help::HelpModal;
pub use new_session::NewSessionModal;
pub use new_tab_group::NewTabGroupModal;
pub use restart_session::RestartSessionModal;
pub use select_model::SelectModelModal;
