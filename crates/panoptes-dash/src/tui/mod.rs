//! Ratatui monitoring dashboard for coding-agent sessions, in the Elm architecture:
//!
//! - [`state`] holds the model's parts; [`app::App`] is the model. [`app::App::handle_event`]
//!   and [`app::App::update`] change it purely and return [`action::Effect`]s.
//! - [`input`]: each component turns keys into [`action::Action`]s through [`keymap`], the
//!   single source of truth for key bindings and their hints; [`help`] describes them all for
//!   the help overlay.
//! - [`effects`] performs effects in the background and reports their results as
//!   [`action::AppEvent`]s; [`event_loop`] ties input, dashboard updates, results and the
//!   animation tick together; [`terminal`] owns terminal setup and teardown.
//! - [`layout`] computes the geometry of a frame before drawing.
//! - [`view`] and [`widgets`] draw the frame without mutating state; [`theme`] holds colours.

pub(crate) mod action;
pub(crate) mod app;
pub(crate) mod effects;
pub(crate) mod event_loop;
pub(crate) mod help;
pub(crate) mod input;
pub(crate) mod keymap;
pub(crate) mod layout;
pub(crate) mod peers;
pub(crate) mod state;
pub(crate) mod terminal;
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) mod theme;
pub(crate) mod view;
pub(crate) mod widgets;

pub use crate::format::{format_usage_plain, format_usd, shorten_home_path};
pub use event_loop::{DashboardStores, run_tui};
pub use terminal::restore_within;
