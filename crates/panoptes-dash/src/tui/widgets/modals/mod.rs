//! Dialogs drawn over the dashboard.

pub mod assign_tab_group;
pub mod blueprint_file;
pub mod confirm_delete;
pub mod confirm_delete_tab_group;
pub mod factory;
pub mod factory_model;
pub mod new_factory;
pub mod new_session;
pub mod new_tab_group;
pub mod restart_session;
pub mod select_model;

pub use assign_tab_group::AssignTabGroupModal;
pub use blueprint_file::BlueprintFileModal;
pub use confirm_delete::ConfirmDeleteModal;
pub use confirm_delete_tab_group::ConfirmDeleteTabGroupModal;
pub use factory::FactoryModal;
pub use factory_model::FactoryModelModal;
pub use new_factory::NewFactoryModal;
pub use new_session::NewSessionModal;
pub use new_tab_group::NewTabGroupModal;
pub use restart_session::RestartSessionModal;
pub use select_model::SelectModelModal;
