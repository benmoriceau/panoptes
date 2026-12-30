//! Keys of the tile grid, and of the search typed above it.

use super::binding::Binding;
use super::chord::KeySpec;
use super::hint::Placement;
use super::text_input::EditCommand;
use crate::tui::theme::HintTone;
use crossterm::event::{KeyCode, KeyModifiers};

/// Commands of the tile grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardCommand {
    /// Previous tab.
    PrevTab,
    /// Next tab.
    NextTab,
    /// Jump to the tab with this one-based number.
    JumpToTab(usize),
    /// Quit the dashboard.
    Quit,
    /// Move the selection left.
    MoveLeft,
    /// Move the selection down.
    MoveDown,
    /// Move the selection up.
    MoveUp,
    /// Move the selection right.
    MoveRight,
    /// Select the first tile.
    First,
    /// Select the last tile.
    Last,
    /// Move the selection one screen up.
    PageUp,
    /// Move the selection one screen down.
    PageDown,
    /// Open the selected session's conversation.
    OpenDetail,
    /// Open the conversation with the message composer.
    ComposeMessage,
    /// Assign the selected tile to a tab group.
    AssignTabGroup,
    /// Create a new tab group.
    NewTabGroup,
    /// Delete the active tab group (asks first).
    DeleteTabGroup,
    /// Open the "start new session" dialog.
    NewSession,
    /// Focus the terminal running the selected session, or resume it if it is closed.
    SwitchTo,
    /// Open the restart-session dialog (single or all in tab).
    RestartSession,
    /// Open the select-model dialog (single or all in tab).
    SelectModel,
    /// Hide the selected session until the dashboard ends (asks first).
    Hide,
    /// Show or hide closed sessions.
    ToggleClosed,
    /// Cycle the status filter.
    CycleFilter,
    /// Toggle stable/priority sort.
    ToggleSort,
    /// Toggle showing only sessions created through the app.
    ToggleAppCreated,
    /// Search the sessions.
    Search,
    /// Show all sessions again.
    ClearSearch,
    /// Show the errors of this run.
    Errors,
    /// Open the help overlay.
    Help,
}

/// Tile grid bindings; table order is hint order, the most useful first: those that do not fit
/// the footer are only in the help overlay.
pub static DASHBOARD: &[Binding<DashboardCommand>] = {
    use DashboardCommand as C;
    use KeySpec as K;
    &[
        Binding::new(
            &[K::key(KeyCode::BackTab), K::ch('['), K::shift(KeyCode::Tab)],
            C::PrevTab,
        )
        .hint("Tabs")
        .show_keys(2)
        .placement(Placement::TabBar),
        Binding::new(
            &[
                K::key(KeyCode::Tab).without(KeyModifiers::SHIFT),
                K::ch(']'),
            ],
            C::NextTab,
        )
        .hint("Tabs")
        .show_keys(2)
        .placement(Placement::TabBar),
        Binding::digit(&[K::digits('1', '9')], C::JumpToTab)
            .hint("Jump")
            .placement(Placement::TabBar),
        Binding::new(&[K::key(KeyCode::Enter), K::ch(' ')], C::OpenDetail)
            .hint("Open")
            .show_keys(1),
        Binding::new(&[K::ch('m'), K::ch('i')], C::ComposeMessage)
            .hint("Msg")
            .show_keys(1),
        Binding::new(&[K::ch('s')], C::SwitchTo).toggle_hint("Resume", "Switch"),
        Binding::new(&[K::ch('n'), K::ch('+')], C::NewSession)
            .hint("New")
            .show_keys(1),
        Binding::new(&[K::ch('/')], C::Search).hint("Search"),
        Binding::new(&[K::key(KeyCode::Esc)], C::ClearSearch)
            .hint("Clear search")
            .placement(Placement::SearchBar),
        Binding::new(&[K::ch('h'), K::key(KeyCode::Left)], C::MoveLeft)
            .hint("Move")
            .show_keys(1),
        Binding::new(&[K::ch('j'), K::key(KeyCode::Down)], C::MoveDown)
            .hint("Move")
            .show_keys(1),
        Binding::new(&[K::ch('k'), K::key(KeyCode::Up)], C::MoveUp)
            .hint("Move")
            .show_keys(1),
        Binding::new(&[K::ch('l'), K::key(KeyCode::Right)], C::MoveRight)
            .hint("Move")
            .show_keys(1),
        Binding::new(&[K::key(KeyCode::Home)], C::First),
        Binding::new(&[K::key(KeyCode::End)], C::Last),
        Binding::new(&[K::key(KeyCode::PageUp)], C::PageUp),
        Binding::new(&[K::key(KeyCode::PageDown)], C::PageDown),
        Binding::new(&[K::ch('x')], C::Hide).hint("Hide"),
        Binding::new(&[K::ch('f')], C::CycleFilter).hint("Filter"),
        Binding::new(&[K::ch('o')], C::ToggleSort).hint("Sort"),
        Binding::new(&[K::ch('a')], C::ToggleAppCreated).toggle_hint("All", "App-only"),
        Binding::new(&[K::ch('c')], C::ToggleClosed).toggle_hint("Show closed", "Hide closed"),
        Binding::new(&[K::ch('R')], C::RestartSession).hint("Restart"),
        Binding::new(&[K::ch('M')], C::SelectModel).hint("Model"),
        Binding::new(&[K::ch('g')], C::AssignTabGroup)
            .hint("Grp")
            .placement(Placement::TabBar),
        Binding::new(&[K::ch('N')], C::NewTabGroup)
            .hint("New grp")
            .placement(Placement::TabBar),
        Binding::new(&[K::ch('D')], C::DeleteTabGroup)
            .hint("Del grp")
            .placement(Placement::TabBar),
        Binding::new(&[K::ch('e')], C::Errors)
            .hint("Errors")
            .placement(Placement::Message),
        // Not `Esc`: it closes dialogs, and one press too many would end the dashboard.
        Binding::new(&[K::ch('q')], C::Quit).hint("Quit").pinned(),
        Binding::new(&[K::ch('?')], C::Help).hint("Help").pinned(),
    ]
};

/// Commands of the search while it is being typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchCommand {
    /// Keep the search and return to the grid.
    Keep,
    /// Clear the search and return to the grid.
    Clear,
    /// Edit the text.
    Edit(EditCommand),
}

/// Search input bindings. Plain characters are inserted when no binding matches.
pub static SEARCH: &[Binding<SearchCommand>] = {
    use EditCommand as E;
    use KeySpec as K;
    use SearchCommand as C;
    &[
        Binding::new(&[K::edit(KeyCode::Enter)], C::Keep)
            .hint("Keep")
            .tone(HintTone::Primary),
        Binding::new(&[K::edit(KeyCode::Esc)], C::Clear).hint("Clear search"),
        Binding::new(&[K::edit(KeyCode::Backspace)], C::Edit(E::DeleteBack)),
        Binding::new(&[K::edit(KeyCode::Delete)], C::Edit(E::DeleteForward)),
        Binding::new(&[K::edit(KeyCode::Left)], C::Edit(E::Left)),
        Binding::new(&[K::edit(KeyCode::Right)], C::Edit(E::Right)),
        Binding::new(
            &[K::edit(KeyCode::Home), K::ctrl('a')],
            C::Edit(E::LineStart),
        ),
        Binding::new(&[K::edit(KeyCode::End), K::ctrl('e')], C::Edit(E::LineEnd)),
        Binding::new(&[K::ctrl('u')], C::Edit(E::Clear)),
        Binding::new(&[K::ctrl('w')], C::Edit(E::DeleteWord)),
    ]
};
