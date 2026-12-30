//! Keys of the dialogs: the confirmations, the tab group picker, the dialogs that start or restart
//! sessions or select a model, and the help overlay.

use super::binding::Binding;
use super::chord::KeySpec;
use super::text_input::EditCommand;
use crate::tui::theme::HintTone;
use crossterm::event::{KeyCode, KeyModifiers};

/// Commands of the confirmation dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmCommand {
    /// Do what the dialog asks about.
    Confirm,
    /// Leave everything as it is.
    Cancel,
}

/// Bindings of the confirmation dialogs (hiding a session, deleting a tab group).
pub static CONFIRM: &[Binding<ConfirmCommand>] = {
    use ConfirmCommand as C;
    use KeySpec as K;
    &[
        Binding::new(&[K::any_case('y'), K::key(KeyCode::Enter)], C::Confirm)
            .hint("Confirm")
            .tone(HintTone::Danger),
        Binding::new(
            &[K::any_case('n'), K::key(KeyCode::Esc), K::ch('q')],
            C::Cancel,
        )
        .hint("Cancel"),
    ]
};

/// Commands of the assign-to-tab-group picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignCommand {
    /// Highlight the next option.
    SelectNext,
    /// Highlight the previous option.
    SelectPrev,
    /// Apply the highlighted option.
    Apply,
    /// Create a new tab group and assign the tile to it.
    NewTabGroup,
    /// Delete the highlighted tab group.
    DeleteTabGroup,
    /// Close the picker.
    Cancel,
    /// Remove the tile from its tab group.
    Unassign,
    /// Assign the tile to the tab group with this one-based number.
    AssignNumber(usize),
}

/// Assign-to-tab-group picker bindings.
pub static ASSIGN_TAB_GROUP: &[Binding<AssignCommand>] = {
    use AssignCommand as C;
    use KeySpec as K;
    &[
        Binding::new(&[K::ch('j'), K::key(KeyCode::Down)], C::SelectNext).hint("Select"),
        Binding::new(&[K::ch('k'), K::key(KeyCode::Up)], C::SelectPrev).hint("Select"),
        Binding::new(&[K::key(KeyCode::Enter), K::ch(' ')], C::Apply)
            .hint("Apply")
            .show_keys(1)
            .tone(HintTone::Primary),
        Binding::new(&[K::ch('N')], C::NewTabGroup).hint("New"),
        Binding::new(
            &[
                K::ch('D'),
                K::key(KeyCode::Delete),
                K::key(KeyCode::Backspace),
            ],
            C::DeleteTabGroup,
        )
        .hint("Del")
        .show_keys(1),
        Binding::new(&[K::key(KeyCode::Esc), K::ch('q')], C::Cancel)
            .hint("Cancel")
            .show_keys(1),
        Binding::new(&[K::ch('0'), K::ch('u')], C::Unassign),
        Binding::digit(&[K::digits('1', '9')], C::AssignNumber),
    ]
};

/// Commands of the new-tab-group dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewTabGroupCommand {
    /// Create the tab group (and optionally start its control plane).
    Create,
    /// Focus the next field.
    NextField,
    /// Focus the previous field.
    PrevField,
    /// Close the dialog.
    Cancel,
    /// Edit the focused text field (or toggle/cycle the focused control).
    Edit(EditCommand),
}

/// New-tab-group dialog bindings. Plain characters are inserted when no binding matches.
pub static NEW_TAB_GROUP: &[Binding<NewTabGroupCommand>] = {
    use EditCommand as E;
    use KeySpec as K;
    use NewTabGroupCommand as C;
    &[
        Binding::new(&[K::edit(KeyCode::Enter)], C::Create)
            .hint("Create")
            .tone(HintTone::Primary),
        Binding::new(
            &[
                K::edit(KeyCode::Tab).without(KeyModifiers::SHIFT),
                K::edit(KeyCode::Down),
            ],
            C::NextField,
        )
        .hint("Field")
        .show_keys(1),
        Binding::new(
            &[
                K::edit(KeyCode::BackTab),
                K::shift(KeyCode::Tab),
                K::edit(KeyCode::Up),
            ],
            C::PrevField,
        ),
        Binding::new(&[K::edit(KeyCode::Esc)], C::Cancel).hint("Cancel"),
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

/// Commands of the "restart session" / "select model" dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelActionCommand {
    /// Execute the restart or model change.
    Submit,
    /// Focus the next field (or cycle scope/mode).
    NextField,
    /// Focus the previous field.
    PrevField,
    /// Highlight the next model in the list.
    SelectNext,
    /// Highlight the previous model in the list.
    SelectPrev,
    /// Close the dialog.
    Cancel,
    /// Edit the custom model input (or toggle scope/mode when focused).
    Edit(EditCommand),
}

/// Restart-session dialog bindings.
pub static RESTART_SESSION: &[Binding<ModelActionCommand>] = {
    use EditCommand as E;
    use KeySpec as K;
    use ModelActionCommand as C;
    &[
        Binding::new(&[K::edit(KeyCode::Enter)], C::Submit)
            .hint("Restart")
            .tone(HintTone::Primary),
        Binding::new(
            &[K::edit(KeyCode::Tab).without(KeyModifiers::SHIFT)],
            C::NextField,
        )
        .hint("Field"),
        Binding::new(
            &[K::edit(KeyCode::BackTab), K::shift(KeyCode::Tab)],
            C::PrevField,
        ),
        Binding::new(&[K::edit(KeyCode::Down)], C::SelectNext).hint("Select"),
        Binding::new(&[K::edit(KeyCode::Up)], C::SelectPrev),
        Binding::new(&[K::edit(KeyCode::Esc)], C::Cancel).hint("Cancel"),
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

/// Select-model dialog bindings.
pub static SELECT_MODEL: &[Binding<ModelActionCommand>] = {
    use EditCommand as E;
    use KeySpec as K;
    use ModelActionCommand as C;
    &[
        Binding::new(&[K::edit(KeyCode::Enter)], C::Submit)
            .hint("Apply")
            .tone(HintTone::Primary),
        Binding::new(
            &[K::edit(KeyCode::Tab).without(KeyModifiers::SHIFT)],
            C::NextField,
        )
        .hint("Field"),
        Binding::new(
            &[K::edit(KeyCode::BackTab), K::shift(KeyCode::Tab)],
            C::PrevField,
        ),
        Binding::new(&[K::edit(KeyCode::Down)], C::SelectNext).hint("Select"),
        Binding::new(&[K::edit(KeyCode::Up)], C::SelectPrev),
        Binding::new(&[K::edit(KeyCode::Esc)], C::Cancel).hint("Cancel"),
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

/// Commands of the "start new session" dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewSessionCommand {
    /// Start the session.
    Submit,
    /// Focus the next field.
    NextField,
    /// Focus the previous field.
    PrevField,
    /// Close the dialog.
    Cancel,
    /// Edit the active text field (or cycle the agent when the Agent field is focused).
    Edit(EditCommand),
}

/// Start-new-session dialog bindings. Plain characters go to the focused input (or select an
/// agent when the Agent field has focus).
pub static NEW_SESSION: &[Binding<NewSessionCommand>] = {
    use EditCommand as E;
    use KeySpec as K;
    use NewSessionCommand as C;
    &[
        Binding::new(&[K::edit(KeyCode::Enter)], C::Submit)
            .hint("Start")
            .tone(HintTone::Primary),
        Binding::new(
            &[
                K::edit(KeyCode::Tab).without(KeyModifiers::SHIFT),
                K::edit(KeyCode::Down),
            ],
            C::NextField,
        )
        .hint("Field")
        .show_keys(1),
        Binding::new(
            &[
                K::edit(KeyCode::BackTab),
                K::shift(KeyCode::Tab),
                K::edit(KeyCode::Up),
            ],
            C::PrevField,
        ),
        Binding::new(&[K::edit(KeyCode::Esc)], C::Cancel).hint("Cancel"),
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

/// Commands of the help overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpCommand {
    /// Scroll one line down.
    ScrollDown,
    /// Scroll one line up.
    ScrollUp,
    /// Scroll half a page up.
    PageUp,
    /// Scroll half a page down.
    PageDown,
    /// Go to the first line.
    Top,
    /// Go to the last line.
    Bottom,
    /// Close the overlay.
    Close,
}

/// Help overlay bindings; they scroll like the detail view.
pub static HELP: &[Binding<HelpCommand>] = {
    use HelpCommand as C;
    use KeySpec as K;
    &[
        Binding::new(&[K::ch('j'), K::key(KeyCode::Down)], C::ScrollDown).hint("Scroll"),
        Binding::new(&[K::ch('k'), K::key(KeyCode::Up)], C::ScrollUp).hint("Scroll"),
        Binding::new(&[K::ch('u'), K::key(KeyCode::PageUp)], C::PageUp).hint("Page"),
        Binding::new(&[K::ch('d'), K::key(KeyCode::PageDown)], C::PageDown).hint("Page"),
        Binding::new(&[K::ch('g'), K::key(KeyCode::Home)], C::Top),
        Binding::new(&[K::ch('G'), K::key(KeyCode::End)], C::Bottom),
        Binding::new(&[K::ch('?'), K::key(KeyCode::Esc), K::ch('q')], C::Close).hint("Close"),
    ]
};
