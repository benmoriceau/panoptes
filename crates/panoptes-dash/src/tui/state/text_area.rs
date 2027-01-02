//! The one text editor of the dashboard: single-line (tab group name) or multi-line (message
//! composer), with a character cursor and a length limit.

use crate::text::{byte_index_for_char, char_width};
use crate::tui::keymap::EditCommand;
use crate::tui::widgets::detail::composer::MIN_WIDTH as MIN_WRAP_WIDTH;

/// What kind of text a [`TextArea`] holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextMode {
    /// One line: inserted text loses every control character, newlines and tabs included.
    SingleLine,
    /// Several lines: `\r\n` and `\r` become `\n`; control characters other than `\n` and `\t`
    /// are dropped.
    MultiLine,
}

impl TextMode {
    /// `raw` with the characters this mode cannot hold removed.
    fn normalize(self, raw: &str) -> String {
        match self {
            TextMode::SingleLine => raw.chars().filter(|ch| !ch.is_control()).collect(),
            TextMode::MultiLine => raw
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .chars()
                .filter(|&ch| !ch.is_control() || ch == '\n' || ch == '\t')
                .collect(),
        }
    }
}

/// Outcome of inserting text into a [`TextArea`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InsertOutcome {
    /// Characters inserted.
    pub inserted: usize,
    /// Valid characters dropped because the length limit was reached.
    pub dropped: usize,
}

/// Editable text with a cursor measured in characters and a maximum length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextArea {
    text: String,
    /// Cursor, in characters from the start (`0..=chars`).
    cursor: usize,
    /// Number of characters in `text`, kept so length checks never rescan the text.
    chars: usize,
    max_chars: usize,
    mode: TextMode,
    /// Bumped by every change of the text or the cursor, so views can cache derived layout.
    revision: u64,
}

impl TextArea {
    /// An empty single-line editor accepting at most `max_chars` characters.
    pub fn single_line(max_chars: usize) -> Self {
        Self::new(TextMode::SingleLine, max_chars)
    }

    /// An empty multi-line editor accepting at most `max_chars` characters.
    pub fn multi_line(max_chars: usize) -> Self {
        Self::new(TextMode::MultiLine, max_chars)
    }

    fn new(mode: TextMode, max_chars: usize) -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            chars: 0,
            max_chars,
            mode,
            revision: 0,
        }
    }

    /// The current text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Cursor position, in characters from the start.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Number of characters in the text.
    pub fn char_count(&self) -> usize {
        self.chars
    }

    /// Maximum number of characters this editor accepts.
    pub fn max_chars(&self) -> usize {
        self.max_chars
    }

    /// Changes whenever the text or the cursor changes.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Inserts `raw` at the cursor after normalizing for [`TextMode`] and truncating to the room
    /// left under the length limit. Returns how many characters were inserted.
    pub fn insert_str(&mut self, raw: &str) -> usize {
        self.insert_str_checked(raw).inserted
    }

    /// Like [`Self::insert_str`], also reporting how many normalized characters were dropped
    /// because the length limit was reached.
    pub fn insert_str_checked(&mut self, raw: &str) -> InsertOutcome {
        if raw.is_empty() {
            return InsertOutcome {
                inserted: 0,
                dropped: 0,
            };
        }
        let normalized = self.mode.normalize(raw);
        let total = normalized.chars().count();
        let room = self.max_chars.saturating_sub(self.chars);
        if room == 0 {
            return InsertOutcome {
                inserted: 0,
                dropped: total,
            };
        }
        let accepted = match normalized.char_indices().nth(room) {
            Some((end, _)) => &normalized[..end],
            None => normalized.as_str(),
        };
        let inserted = accepted.chars().count();
        if inserted > 0 {
            let idx = byte_index_for_char(&self.text, self.cursor);
            self.text.insert_str(idx, accepted);
            self.cursor += inserted;
            self.chars += inserted;
            self.touch();
        }
        InsertOutcome {
            inserted,
            dropped: total - inserted,
        }
    }

    /// The character just before the cursor.
    pub fn prev_char(&self) -> Option<char> {
        let idx = self.cursor.checked_sub(1)?;
        self.text[byte_index_for_char(&self.text, idx)..]
            .chars()
            .next()
    }

    /// Replaces the character before the cursor with `ch`, keeping the cursor after it.
    pub fn replace_prev_char(&mut self, ch: char) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let start = byte_index_for_char(&self.text, self.cursor - 1);
        let end = byte_index_for_char(&self.text, self.cursor);
        let mut buf = [0u8; 4];
        self.text
            .replace_range(start..end, ch.encode_utf8(&mut buf));
        self.touch();
        true
    }

    /// Applies an editing command. Returns whether the text changed (clearing always counts
    /// as a change, so callers reset validation errors on it).
    pub fn apply(&mut self, command: EditCommand) -> bool {
        let changed = match command {
            EditCommand::DeleteBack => self.delete_back(),
            EditCommand::DeleteForward => self.delete_forward(),
            EditCommand::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                false
            }
            EditCommand::Right => {
                self.cursor = (self.cursor + 1).min(self.chars);
                false
            }
            EditCommand::Up => {
                self.move_vertical(true);
                false
            }
            EditCommand::Down => {
                self.move_vertical(false);
                false
            }
            EditCommand::LineStart => {
                self.cursor = self.line_bounds().start;
                false
            }
            EditCommand::LineEnd => {
                self.cursor = self.line_bounds().end;
                false
            }
            EditCommand::Clear => {
                self.text.clear();
                self.cursor = 0;
                self.chars = 0;
                true
            }
            EditCommand::DeleteWord => self.delete_prev_word(),
        };
        self.touch();
        changed
    }

    fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Removes the characters `start..end` (character indices).
    fn remove_chars(&mut self, start: usize, end: usize) {
        let from = byte_index_for_char(&self.text, start);
        let to = byte_index_for_char(&self.text, end);
        self.text.replace_range(from..to, "");
        self.chars -= end - start;
    }

    fn delete_back(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.remove_chars(self.cursor - 1, self.cursor);
        self.cursor -= 1;
        true
    }

    fn delete_forward(&mut self) -> bool {
        if self.cursor >= self.chars {
            return false;
        }
        self.remove_chars(self.cursor, self.cursor + 1);
        true
    }

    fn delete_prev_word(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let before: Vec<char> = self.text.chars().take(self.cursor).collect();
        let mut start = before.len();
        while start > 0 && before[start - 1].is_whitespace() {
            start -= 1;
        }
        while start > 0 && !before[start - 1].is_whitespace() {
            start -= 1;
        }
        self.remove_chars(start, self.cursor);
        self.cursor = start;
        true
    }

    /// Bounds of the line holding the cursor, in characters.
    fn line_bounds(&self) -> LineBounds {
        let chars: Vec<char> = self.text.chars().collect();
        let cursor = self.cursor.min(chars.len());
        let mut start = cursor;
        while start > 0 && chars[start - 1] != '\n' {
            start -= 1;
        }
        let mut end = cursor;
        while end < chars.len() && chars[end] != '\n' {
            end += 1;
        }
        LineBounds {
            start,
            end,
            column: cursor - start,
            total: chars.len(),
        }
    }

    /// Moves the cursor up or down by one displayed row when wrapped to `width` columns
    /// (matching [`composer_rows`](crate::tui::widgets::detail::composer::composer_rows)).
    pub fn move_vertical_wrapped(&mut self, up: bool, width: usize) {
        let width = width.max(MIN_WRAP_WIDTH);
        let mut rows: Vec<Vec<(usize, usize)>> = Vec::new();
        let mut row: Vec<(usize, usize)> = Vec::new();
        let mut col = 0usize;
        let mut cursor_row = 0usize;
        let mut cursor_col = 0usize;
        let mut cursor_placed = false;

        for (idx, ch) in self.text.chars().enumerate() {
            let at_cursor = idx == self.cursor;
            if ch == '\n' {
                if at_cursor {
                    if col >= width {
                        rows.push(std::mem::take(&mut row));
                        col = 0;
                    }
                    cursor_row = rows.len();
                    cursor_col = col;
                    cursor_placed = true;
                }
                row.push((idx, col));
                rows.push(std::mem::take(&mut row));
                col = 0;
                continue;
            }
            let w = if ch == '\t' { 1 } else { char_width(ch) };
            if col > 0 && col + w > width {
                rows.push(std::mem::take(&mut row));
                col = 0;
            }
            if at_cursor {
                cursor_row = rows.len();
                cursor_col = col;
                cursor_placed = true;
            }
            row.push((idx, col));
            col += w;
        }

        if !cursor_placed {
            if col >= width {
                rows.push(std::mem::take(&mut row));
                col = 0;
            }
            cursor_row = rows.len();
            cursor_col = col;
            row.push((self.chars, col));
        } else if col < width {
            row.push((self.chars, col));
        }
        rows.push(row);

        let target_row = if up {
            let Some(prev) = cursor_row.checked_sub(1) else {
                self.cursor = 0;
                self.touch();
                return;
            };
            prev
        } else {
            let next = cursor_row + 1;
            if next >= rows.len() {
                self.cursor = self.chars;
                self.touch();
                return;
            }
            next
        };

        if let Some(&(idx, _)) = rows[target_row]
            .iter()
            .rfind(|&&(_, c)| c <= cursor_col)
            .or_else(|| rows[target_row].first())
        {
            self.cursor = idx;
        }
        self.touch();
    }

    /// Moves to the same column of the previous/next line (clamped to its length), or to the
    /// start/end of the text from the first/last line.
    fn move_vertical(&mut self, up: bool) {
        let chars: Vec<char> = self.text.chars().collect();
        let LineBounds {
            start,
            end,
            column,
            total,
        } = self.line_bounds();
        if up {
            if start == 0 {
                self.cursor = 0;
                return;
            }
            let prev_end = start - 1;
            let mut prev_start = prev_end;
            while prev_start > 0 && chars[prev_start - 1] != '\n' {
                prev_start -= 1;
            }
            self.cursor = prev_start + column.min(prev_end - prev_start);
        } else {
            if end >= total {
                self.cursor = total;
                return;
            }
            let next_start = end + 1;
            let mut next_end = next_start;
            while next_end < total && chars[next_end] != '\n' {
                next_end += 1;
            }
            self.cursor = next_start + column.min(next_end - next_start);
        }
    }
}

struct LineBounds {
    start: usize,
    end: usize,
    column: usize,
    total: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rstest::rstest;

    fn editor(text: &str, cursor: usize) -> TextArea {
        let mut e = TextArea::multi_line(100);
        e.insert_str(text);
        e.cursor = cursor;
        e
    }

    #[test]
    fn insert_str_respects_the_length_limit() {
        let mut e = TextArea::multi_line(5);
        assert_eq!(e.insert_str("abc"), 3);
        assert_eq!(e.insert_str("defgh"), 2);
        assert_eq!(e.text(), "abcde");
        assert_eq!(e.insert_str("x"), 0);
        assert_eq!(e.char_count(), 5);
    }

    #[test]
    fn insert_str_checked_reports_dropped_characters() {
        let mut e = TextArea::single_line(5);
        assert_eq!(
            e.insert_str_checked("abc"),
            InsertOutcome {
                inserted: 3,
                dropped: 0,
            }
        );
        // Exactly at the limit: nothing dropped.
        assert_eq!(
            e.insert_str_checked("de"),
            InsertOutcome {
                inserted: 2,
                dropped: 0,
            }
        );
        // Into a full field: valid chars are reported dropped; stripped controls are not.
        assert_eq!(
            e.insert_str_checked("fg\n\th"),
            InsertOutcome {
                inserted: 0,
                dropped: 3,
            }
        );

        let mut e2 = TextArea::multi_line(5);
        assert_eq!(
            e2.insert_str_checked("ééééééé"),
            InsertOutcome {
                inserted: 5,
                dropped: 2,
            }
        );
    }

    #[test]
    fn insert_str_inserts_at_the_cursor() {
        let mut e = editor("APs", 2);
        e.insert_str("I");
        assert_eq!((e.text(), e.cursor()), ("APIs", 3));
    }

    #[test]
    fn multi_line_insert_normalises_line_endings_and_drops_controls() {
        let mut e = TextArea::multi_line(100);
        e.insert_str("Line four\r\nLine five\x1b[201~\rend\t!");
        assert_eq!(e.text(), "Line four\nLine five[201~\nend\t!");
    }

    #[test]
    fn single_line_insert_drops_every_control_character() {
        let mut e = TextArea::single_line(32);
        e.insert_str("Core\tTeam\n");
        assert_eq!(e.text(), "CoreTeam");
    }

    #[test]
    fn a_large_paste_is_truncated_to_the_limit_by_characters() {
        let mut e = TextArea::multi_line(10);
        assert_eq!(e.insert_str(&"é".repeat(10_000)), 10);
        assert_eq!(e.text(), "é".repeat(10));
    }

    #[test]
    fn every_change_bumps_the_revision() {
        let mut e = TextArea::multi_line(10);
        let start = e.revision();
        e.insert_str("ab");
        let after_insert = e.revision();
        e.apply(EditCommand::Left);
        assert!(start != after_insert && after_insert != e.revision());
    }

    #[rstest]
    #[case::backspace(EditCommand::DeleteBack, "héllo", 2, "hllo", 1, true)]
    #[case::backspace_at_start(EditCommand::DeleteBack, "abc", 0, "abc", 0, false)]
    #[case::delete(EditCommand::DeleteForward, "abc", 1, "ac", 1, true)]
    #[case::delete_at_end(EditCommand::DeleteForward, "abc", 3, "abc", 3, false)]
    #[case::left(EditCommand::Left, "abc", 0, "abc", 0, false)]
    #[case::right_clamps(EditCommand::Right, "abc", 3, "abc", 3, false)]
    #[case::line_start(EditCommand::LineStart, "ab\ncd", 4, "ab\ncd", 3, false)]
    #[case::line_end(EditCommand::LineEnd, "ab\ncd", 0, "ab\ncd", 2, false)]
    #[case::clear(EditCommand::Clear, "abc", 2, "", 0, true)]
    #[case::clear_empty_still_counts(EditCommand::Clear, "", 0, "", 0, true)]
    #[case::delete_word(
        EditCommand::DeleteWord,
        "Run cargo test now",
        18,
        "Run cargo test ",
        15,
        true
    )]
    #[case::delete_word_skips_trailing_space(
        EditCommand::DeleteWord,
        "Run cargo ",
        10,
        "Run ",
        4,
        true
    )]
    #[case::delete_word_at_start(EditCommand::DeleteWord, "abc", 0, "abc", 0, false)]
    #[case::up_keeps_column(EditCommand::Up, "abcd\nxy", 7, "abcd\nxy", 2, false)]
    #[case::up_clamps_column(EditCommand::Up, "ab\nwxyz", 7, "ab\nwxyz", 2, false)]
    #[case::up_from_first_line(EditCommand::Up, "abc", 2, "abc", 0, false)]
    #[case::down_keeps_column(EditCommand::Down, "abcd\nxy", 1, "abcd\nxy", 6, false)]
    #[case::down_from_last_line(EditCommand::Down, "ab\ncd", 3, "ab\ncd", 5, false)]
    fn apply_cases(
        #[case] command: EditCommand,
        #[case] text: &str,
        #[case] cursor: usize,
        #[case] expected_text: &str,
        #[case] expected_cursor: usize,
        #[case] changed: bool,
    ) {
        let mut e = editor(text, cursor);
        assert_eq!(e.apply(command), changed);
        assert_eq!((e.text(), e.cursor()), (expected_text, expected_cursor));
        assert_eq!(e.char_count(), expected_text.chars().count());
    }

    #[test]
    fn move_vertical_wrapped_steps_by_displayed_row() {
        // "abcdefghij" at width 4 wraps into "abcd", "efgh", "ij".
        let mut e = editor("abcdefghij", 9);
        e.move_vertical_wrapped(true, 4);
        assert_eq!(e.cursor(), 5);
        e.move_vertical_wrapped(true, 4);
        assert_eq!(e.cursor(), 1);
        e.move_vertical_wrapped(true, 4);
        assert_eq!(e.cursor(), 0);
        e.move_vertical_wrapped(false, 4);
        assert_eq!(e.cursor(), 4);
        e.move_vertical_wrapped(false, 4);
        assert_eq!(e.cursor(), 8);
        e.move_vertical_wrapped(false, 4);
        assert_eq!(e.cursor(), 10);

        // Wide characters at width 6 wrap into "日本語", "テキス", "ト".
        let mut wide = editor("日本語テキスト", 4);
        wide.move_vertical_wrapped(true, 6);
        assert_eq!(wide.cursor(), 1);
        wide.move_vertical_wrapped(false, 6);
        assert_eq!(wide.cursor(), 4);
        wide.move_vertical_wrapped(false, 6);
        assert_eq!(wide.cursor(), 7);

        // Tabs count as 1 column (matching composer_rows) while stored text keeps '\t'.
        let mut tabbed = editor("a\tb\ncd", 5);
        tabbed.move_vertical_wrapped(true, 10);
        assert_eq!(tabbed.cursor(), 1);
        assert_eq!(tabbed.text(), "a\tb\ncd");
        let mut wrapped_tab = editor("ab\tcd", 5);
        wrapped_tab.move_vertical_wrapped(true, 4);
        assert_eq!(wrapped_tab.cursor(), 1);
    }

    #[test]
    fn replace_prev_char_keeps_cursor() {
        let mut e = editor("two\\", 4);
        assert_eq!(e.prev_char(), Some('\\'));
        assert!(e.replace_prev_char('\n'));
        assert_eq!((e.text(), e.cursor()), ("two\n", 4));
        assert!(!editor("x", 0).replace_prev_char('y'));
        assert_eq!(editor("x", 0).prev_char(), None);
    }

    fn edit_command() -> impl Strategy<Value = EditCommand> {
        prop_oneof![
            Just(EditCommand::DeleteBack),
            Just(EditCommand::DeleteForward),
            Just(EditCommand::Left),
            Just(EditCommand::Right),
            Just(EditCommand::Up),
            Just(EditCommand::Down),
            Just(EditCommand::LineStart),
            Just(EditCommand::LineEnd),
            Just(EditCommand::Clear),
            Just(EditCommand::DeleteWord),
        ]
    }

    proptest! {
        #[test]
        fn cursor_stays_within_text_and_limit_holds(
            inserts in proptest::collection::vec("[a-z é日\n\r\t]{0,6}", 0..8),
            commands in proptest::collection::vec(edit_command(), 0..20),
            single_line in any::<bool>(),
        ) {
            let mut e = if single_line {
                TextArea::single_line(12)
            } else {
                TextArea::multi_line(12)
            };
            for (s, c) in inserts.iter().zip(commands.iter().cycle()) {
                e.insert_str(s);
                e.apply(*c);
                prop_assert!(e.cursor() <= e.char_count());
                prop_assert!(e.char_count() <= 12);
                prop_assert_eq!(e.char_count(), e.text().chars().count());
                prop_assert!(!e.text().contains('\r'));
                if single_line {
                    prop_assert!(!e.text().contains('\n'));
                }
            }
        }
    }
}
