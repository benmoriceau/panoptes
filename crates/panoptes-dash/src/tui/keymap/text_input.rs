//! What the modes with a text input share: the editing commands, and the characters typed when no
//! binding matches.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Cursor movement and deletion shared by the text inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditCommand {
    /// Delete the character before the cursor.
    DeleteBack,
    /// Delete the character under the cursor.
    DeleteForward,
    /// Move one character left.
    Left,
    /// Move one character right.
    Right,
    /// Move to the previous line.
    Up,
    /// Move to the next line.
    Down,
    /// Move to the start of the line.
    LineStart,
    /// Move to the end of the line.
    LineEnd,
    /// Clear the whole input.
    Clear,
    /// Delete the word before the cursor.
    DeleteWord,
}

/// Whether `key` is a printable character typed without `Ctrl`/`Alt` (text-input fallback).
pub fn typed_char(key: &KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(ch)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && !ch.is_control() =>
        {
            Some(ch)
        }
        _ => None,
    }
}
