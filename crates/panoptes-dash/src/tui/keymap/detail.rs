//! Keys of the conversation detail view, and of its message composer.

use super::binding::Binding;
use super::chord::KeySpec;
use super::hint::Placement;
use super::text_input::EditCommand;
use crate::tui::theme::HintTone;
use crossterm::event::{KeyCode, KeyModifiers};

/// Commands of the conversation detail view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailCommand {
    /// Scroll one line down.
    ScrollDown,
    /// Scroll one line up.
    ScrollUp,
    /// Scroll half a page up.
    PageUp,
    /// Scroll half a page down.
    PageDown,
    /// Jump to the first line.
    Top,
    /// Jump to the end and follow new messages.
    Bottom,
    /// Show or hide tool calls.
    ToggleTools,
    /// Open the message composer.
    ComposeMessage,
    /// Focus the session's terminal.
    SwitchTo,
    /// Restart the session.
    RestartSession,
    /// Select a model for the session.
    SelectModel,
    /// Show the errors of this run.
    Errors,
    /// Open the help overlay.
    Help,
    /// Close the detail view.
    Close,
}

/// Detail view bindings; table order is hint order, the most useful first.
pub static DETAIL: &[Binding<DetailCommand>] = {
    use DetailCommand as C;
    use KeySpec as K;
    &[
        Binding::new(&[K::ch('i'), K::ch('m')], C::ComposeMessage)
            .hint("Message")
            .tone(HintTone::Primary),
        Binding::new(&[K::ch('j'), K::key(KeyCode::Down)], C::ScrollDown)
            .hint("Scroll")
            .show_keys(1),
        Binding::new(&[K::ch('k'), K::key(KeyCode::Up)], C::ScrollUp)
            .hint("Scroll")
            .show_keys(1),
        Binding::new(&[K::ch('s')], C::SwitchTo).toggle_hint("Resume", "Switch"),
        Binding::new(&[K::ch('u'), K::key(KeyCode::PageUp)], C::PageUp)
            .hint("Page")
            .show_keys(1),
        Binding::new(&[K::ch('d'), K::key(KeyCode::PageDown)], C::PageDown)
            .hint("Page")
            .show_keys(1),
        Binding::new(&[K::ch('g'), K::key(KeyCode::Home)], C::Top)
            .hint("Top/End")
            .show_keys(1),
        Binding::new(&[K::ch('G'), K::key(KeyCode::End)], C::Bottom)
            .hint("Top/End")
            .show_keys(1),
        Binding::new(&[K::ch('t')], C::ToggleTools).toggle_hint("Tools(on)", "Tools(off)"),
        Binding::new(&[K::ch('R')], C::RestartSession).hint("Restart"),
        Binding::new(&[K::ch('M')], C::SelectModel).hint("Model"),
        Binding::new(&[K::ch('e')], C::Errors)
            .hint("Errors")
            .placement(Placement::Message),
        Binding::new(&[K::ch('?')], C::Help).hint("Help").pinned(),
        Binding::new(
            &[K::key(KeyCode::Esc), K::key(KeyCode::Enter), K::ch('q')],
            C::Close,
        )
        .hint("Close")
        .show_keys(1)
        .pinned(),
    ]
};

/// Commands of the message composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerCommand {
    /// Send the message (or turn a trailing `\` into a newline).
    Submit,
    /// Insert a newline.
    Newline,
    /// Insert four spaces.
    Indent,
    /// Close the composer.
    Cancel,
    /// Edit the text.
    Edit(EditCommand),
}

/// Message composer bindings. Plain characters are inserted when no binding matches.
pub static COMPOSER: &[Binding<ComposerCommand>] = {
    use ComposerCommand as C;
    use EditCommand as E;
    use KeySpec as K;
    &[
        Binding::new(
            &[K::edit(KeyCode::Enter).without(KeyModifiers::SHIFT.union(KeyModifiers::ALT))],
            C::Submit,
        )
        .hint("Send")
        .tone(HintTone::Primary)
        .pinned(),
        Binding::new(
            &[
                K::ctrl('j'),
                K::shift(KeyCode::Enter),
                K::alt(KeyCode::Enter),
            ],
            C::Newline,
        )
        .hint("Newline (or \\+Enter)")
        .show_keys(1),
        Binding::new(&[K::ctrl('u')], C::Edit(E::Clear)).hint("Clear"),
        Binding::new(&[K::edit(KeyCode::Esc)], C::Cancel)
            .hint("Cancel")
            .pinned(),
        Binding::new(&[K::edit(KeyCode::Backspace)], C::Edit(E::DeleteBack)),
        Binding::new(&[K::edit(KeyCode::Delete)], C::Edit(E::DeleteForward)),
        Binding::new(&[K::edit(KeyCode::Left)], C::Edit(E::Left)),
        Binding::new(&[K::edit(KeyCode::Right)], C::Edit(E::Right)),
        Binding::new(&[K::edit(KeyCode::Up)], C::Edit(E::Up)),
        Binding::new(&[K::edit(KeyCode::Down)], C::Edit(E::Down)),
        Binding::new(
            &[K::edit(KeyCode::Home), K::ctrl('a')],
            C::Edit(E::LineStart),
        ),
        Binding::new(&[K::edit(KeyCode::End), K::ctrl('e')], C::Edit(E::LineEnd)),
        Binding::new(&[K::ctrl('w')], C::Edit(E::DeleteWord)),
        Binding::new(&[K::edit(KeyCode::Tab)], C::Indent),
    ]
};
