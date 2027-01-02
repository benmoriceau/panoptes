//! Visual elements of the dashboard. Each element is a ratatui [`Widget`] that renders from
//! borrowed state without mutating it.
//!
//! [`Widget`]: ratatui::widgets::Widget

pub mod cluster_frame;
pub mod control_guard;
pub mod detail;
pub mod empty_state;
pub mod factory_input;
pub mod footer;
pub mod header;
pub mod key_hints;
pub mod modals;
pub mod model_label;
pub mod model_picker;
pub mod new_session_tile;
pub mod popup;
pub mod session_tile;
pub mod status_badge;
pub mod summary_bar;
pub mod tab_bar;
pub mod text_box;
pub mod text_input;
pub mod tile_grid;
pub mod usage_line;
