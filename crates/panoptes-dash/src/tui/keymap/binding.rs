//! Bindings: the keys that produce a command, and how to look up the command of a pressed key.

use super::chord::KeySpec;
use super::hint::{Hint, HintLabel, Placement};
use crate::tui::theme::HintTone;
use crossterm::event::{KeyCode, KeyEvent};

/// What a binding produces when one of its keys is pressed.
#[derive(Debug, Clone, Copy)]
pub enum Target<C: 'static> {
    /// A fixed command.
    Fixed(C),
    /// A command built from the pressed digit (`1`..`9` → `1`..`9`).
    Digit(fn(usize) -> C),
}

/// Keys bound to a command, and how the binding is advertised.
#[derive(Debug, Clone, Copy)]
pub struct Binding<C: 'static> {
    /// Chords that trigger the command.
    pub keys: &'static [KeySpec],
    /// The command produced.
    pub target: Target<C>,
    /// Optional hint advertising the binding.
    pub hint: Option<Hint>,
}

const ALL_KEYS: usize = usize::MAX;

impl<C: Copy> Binding<C> {
    /// Binds `keys` to a fixed command, without a hint.
    pub const fn new(keys: &'static [KeySpec], command: C) -> Self {
        Self {
            keys,
            target: Target::Fixed(command),
            hint: None,
        }
    }

    /// Binds digit `keys` to a command built from the pressed digit.
    pub const fn digit(keys: &'static [KeySpec], command: fn(usize) -> C) -> Self {
        Self {
            keys,
            target: Target::Digit(command),
            hint: None,
        }
    }

    /// Advertises the binding in hints with a fixed label.
    pub const fn hint(self, label: &'static str) -> Self {
        self.with_label(HintLabel::Text(label))
    }

    /// Advertises the binding with a label that reflects a toggle's state.
    pub const fn toggle_hint(self, on: &'static str, off: &'static str) -> Self {
        self.with_label(HintLabel::Toggle { on, off })
    }

    const fn with_label(mut self, label: HintLabel) -> Self {
        self.hint = Some(Hint {
            label,
            shown_keys: ALL_KEYS,
            tone: HintTone::Normal,
            placement: Placement::Footer,
            pinned: false,
        });
        self
    }

    /// Shows only the first `count` keys in the hint.
    pub const fn show_keys(mut self, count: usize) -> Self {
        if let Some(hint) = &mut self.hint {
            hint.shown_keys = count;
        }
        self
    }

    /// Sets the emphasis of the hint's key label.
    pub const fn tone(mut self, tone: HintTone) -> Self {
        if let Some(hint) = &mut self.hint {
            hint.tone = tone;
        }
        self
    }

    /// Sets where the hint is shown.
    pub const fn placement(mut self, placement: Placement) -> Self {
        if let Some(hint) = &mut self.hint {
            hint.placement = placement;
        }
        self
    }

    /// Keeps the hint when there is no room for all of them.
    pub const fn pinned(mut self) -> Self {
        if let Some(hint) = &mut self.hint {
            hint.pinned = true;
        }
        self
    }

    fn command_for(&self, key: &KeyEvent) -> C {
        match self.target {
            Target::Fixed(command) => command,
            Target::Digit(build) => {
                let digit = match key.code {
                    KeyCode::Char(c) => c.to_digit(10).unwrap_or(0),
                    _ => 0,
                };
                build(usize::try_from(digit).unwrap_or(0))
            }
        }
    }
}

/// Resolves `key` against a binding table.
pub fn resolve<C: Copy>(bindings: &[Binding<C>], key: &KeyEvent) -> Option<C> {
    bindings
        .iter()
        .find(|binding| binding.keys.iter().any(|spec| spec.matches(key)))
        .map(|binding| binding.command_for(key))
}
