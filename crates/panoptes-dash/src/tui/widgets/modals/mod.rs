//! Dialogs drawn over the dashboard.

pub mod assign_tab_group;
pub mod confirm_delete;
pub mod confirm_delete_tab_group;
pub mod new_session;
pub mod new_tab_group;

pub use assign_tab_group::AssignTabGroupModal;
pub use confirm_delete::ConfirmDeleteModal;
pub use confirm_delete_tab_group::ConfirmDeleteTabGroupModal;
pub use new_session::NewSessionModal;
pub use new_tab_group::NewTabGroupModal;
