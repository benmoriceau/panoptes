//! Key chords: which key events a [`KeySpec`] matches, and how it is written in hints.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// What part of a key event a [`KeySpec`] compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyMatch {
    /// An exact key code.
    Code(KeyCode),
    /// A character, compared case-insensitively.
    AnyCase(char),
    /// Any character in an inclusive range (used for digit shortcuts).
    Range(char, char),
}

/// A key chord: a key plus required and forbidden modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySpec {
    matcher: KeyMatch,
    pub(super) require: KeyModifiers,
    forbid: KeyModifiers,
}

/// Modifiers that make another chord of a key. `Shift` is not one of them: terminals report `D`,
/// `?` and `+` with it.
const CHORD_MODIFIERS: KeyModifiers = KeyModifiers::CONTROL.union(KeyModifiers::ALT);

impl KeySpec {
    /// A key code, without `Ctrl` or `Alt`.
    pub const fn key(code: KeyCode) -> Self {
        Self {
            matcher: KeyMatch::Code(code),
            require: KeyModifiers::NONE,
            forbid: CHORD_MODIFIERS,
        }
    }

    /// A key code in a dialog with a text input, with any modifiers: `Ctrl+Enter` submits there,
    /// and `Alt+Bksp` deletes.
    pub const fn edit(code: KeyCode) -> Self {
        Self {
            forbid: KeyModifiers::NONE,
            ..Self::key(code)
        }
    }

    /// A character key, without `Ctrl` or `Alt`.
    pub const fn ch(c: char) -> Self {
        Self::key(KeyCode::Char(c))
    }

    /// A letter in either case, without `Ctrl` or `Alt`.
    pub const fn any_case(c: char) -> Self {
        Self {
            matcher: KeyMatch::AnyCase(c),
            ..Self::ch(c)
        }
    }

    /// `Ctrl` + a character.
    pub const fn ctrl(c: char) -> Self {
        Self {
            require: KeyModifiers::CONTROL,
            ..Self::edit(KeyCode::Char(c))
        }
    }

    /// `Shift` + a key code.
    pub const fn shift(code: KeyCode) -> Self {
        Self {
            require: KeyModifiers::SHIFT,
            ..Self::edit(code)
        }
    }

    /// `Alt` + a key code.
    pub const fn alt(code: KeyCode) -> Self {
        Self {
            require: KeyModifiers::ALT,
            ..Self::edit(code)
        }
    }

    /// Any digit between `first` and `last` (inclusive), without `Ctrl` or `Alt`.
    pub const fn digits(first: char, last: char) -> Self {
        Self {
            matcher: KeyMatch::Range(first, last),
            ..Self::ch(first)
        }
    }

    /// The same chord, but not matching either while any of `modifiers` is held.
    pub const fn without(self, modifiers: KeyModifiers) -> Self {
        Self {
            forbid: self.forbid.union(modifiers),
            ..self
        }
    }

    /// Whether `key` triggers this chord.
    pub fn matches(&self, key: &KeyEvent) -> bool {
        if !key.modifiers.contains(self.require) || key.modifiers.intersects(self.forbid) {
            return false;
        }
        match self.matcher {
            KeyMatch::Code(code) => key.code == code,
            KeyMatch::AnyCase(c) => {
                matches!(key.code, KeyCode::Char(k) if k.eq_ignore_ascii_case(&c))
            }
            KeyMatch::Range(first, last) => {
                matches!(key.code, KeyCode::Char(k) if (first..=last).contains(&k))
            }
        }
    }

    /// Human-readable label used in hints: `q`, `Enter`, `Ctrl+J`, `S-Tab`, `1-9`…
    pub fn label(&self) -> String {
        let base = match self.matcher {
            KeyMatch::Code(code) => code_label(code),
            KeyMatch::AnyCase(c) => c.to_ascii_lowercase().to_string(),
            KeyMatch::Range(first, last) => format!("{first}-{last}"),
        };
        if self.require.contains(KeyModifiers::CONTROL) {
            format!("Ctrl+{}", base.to_uppercase())
        } else if self.require.contains(KeyModifiers::SHIFT) {
            if self.matcher == KeyMatch::Code(KeyCode::Tab) {
                code_label(KeyCode::BackTab)
            } else {
                format!("Shift+{base}")
            }
        } else if self.require.contains(KeyModifiers::ALT) {
            format!("Alt+{base}")
        } else {
            base
        }
    }
}

fn code_label(code: KeyCode) -> String {
    let label = match code {
        KeyCode::Char(' ') => "Space",
        KeyCode::Char(c) => return c.to_string(),
        KeyCode::Enter => "Enter",
        KeyCode::Esc => "Esc",
        KeyCode::Tab => "Tab",
        KeyCode::BackTab => "S-Tab",
        KeyCode::Backspace => "Bksp",
        KeyCode::Delete => "Del",
        KeyCode::Left => "←",
        KeyCode::Right => "→",
        KeyCode::Up => "↑",
        KeyCode::Down => "↓",
        KeyCode::Home => "Home",
        KeyCode::End => "End",
        KeyCode::PageUp => "PgUp",
        KeyCode::PageDown => "PgDn",
        other => return format!("{other:?}"),
    };
    label.to_string()
}
