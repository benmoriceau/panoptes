//! Single source of truth for key bindings.
//!
//! Every interaction mode (dashboard grid, detail view, message composer, the dialogs) has one
//! static table of [`Binding`]s. Key dispatch resolves a [`KeyEvent`](crossterm::event::KeyEvent)
//! against that table, and every on-screen hint (footer, tab bar, modal hint lines, empty-state
//! prose) is derived from the same table, so hints can no longer drift from the actual bindings.
//!
//! - The tables: [`GLOBAL`] below, [`dashboard`] (the grid and its search), [`detail`] (the detail
//!   view and its composer) and [`dialogs`]. [`text_input`] has what those with a text input share.
//! - What they are made of: [`binding`] ties keys to a command, [`chord`] describes the keys, and
//!   [`hint`] derives the text shown for them.

mod binding;
mod chord;
mod dashboard;
mod detail;
mod dialogs;
mod hint;
#[cfg(test)]
mod tests;
mod text_input;

pub use binding::{Binding, Target, resolve};
pub use chord::KeySpec;
pub use dashboard::{DASHBOARD, DashboardCommand, SEARCH, SearchCommand};
pub use detail::{COMPOSER, ComposerCommand, DETAIL, DetailCommand};
pub use dialogs::{
    ASSIGN_TAB_GROUP, AssignCommand, CONFIRM, ConfirmCommand, HELP, HelpCommand,
    ModelActionCommand, NEW_SESSION, NEW_TAB_GROUP, NewSessionCommand, NewTabGroupCommand,
    RESTART_SESSION, SELECT_MODEL,
};
pub use hint::{HintEntry, Placement, hint_keys, hints, keys_for, merged_label, primary_key};
pub use text_input::{EditCommand, typed_char};

/// Bindings active in every mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalCommand {
    /// Quit immediately, even from inside a modal or text input.
    ForceQuit,
}

/// Bindings active in every mode, checked first.
pub static GLOBAL: &[Binding<GlobalCommand>] = &[Binding::new(
    &[KeySpec::ctrl('c')],
    GlobalCommand::ForceQuit,
)];
