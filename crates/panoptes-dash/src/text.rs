//! Display-width aware text measuring, truncation and wrapping.
//!
//! Every function here measures text in terminal columns (via `unicode-width`), not in
//! `char`s, so CJK characters and emoji (two columns each) never overflow the space they
//! are fitted into. Control characters count as zero columns.

use unicode_width::UnicodeWidthChar;

/// Ellipsis appended to shortened text (one column wide).
pub const ELLIPSIS: char = '…';

/// Terminal column width of a single character; control characters count as zero.
pub fn char_width(ch: char) -> usize {
    ch.width().unwrap_or(0)
}

/// Terminal column width of `text`, summing per-character widths.
pub fn display_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// Byte offset of the `char_idx`-th character of `s` (or `s.len()` past the end).
pub fn byte_index_for_char(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(idx, _)| idx)
}

/// Longest prefix of `text` whose width does not exceed `max_width`, with its width.
pub(crate) fn take_prefix(text: &str, max_width: usize) -> (String, usize) {
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let w = char_width(ch);
        if used + w > max_width {
            break;
        }
        used += w;
        out.push(ch);
    }
    (out, used)
}

/// Longest suffix of `text` whose width does not exceed `max_width`, with its width.
pub(crate) fn take_suffix(text: &str, max_width: usize) -> (String, usize) {
    let mut chars = Vec::new();
    let mut used = 0;
    for ch in text.chars().rev() {
        let w = char_width(ch);
        if used + w > max_width {
            break;
        }
        used += w;
        chars.push(ch);
    }
    (chars.into_iter().rev().collect(), used)
}

/// Shortens `text` to at most `max_width` columns, ending with `…` when it had to be cut.
pub fn truncate_end(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width(text) <= max_width {
        return text.to_string();
    }
    let (mut out, _) = take_prefix(text, max_width - 1);
    out.push(ELLIPSIS);
    out
}

/// Shortens `text` to at most `max_width` columns, starting with `…` when it had to be cut.
pub fn truncate_start(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width(text) <= max_width {
        return text.to_string();
    }
    let (tail, _) = take_suffix(text, max_width - 1);
    format!("{ELLIPSIS}{tail}")
}

/// Fits a session id into `max_width` columns, eliding the middle (`abcd…wxyz`) when there is
/// room for a meaningful head and tail, otherwise truncating the end.
pub fn fit_session_id(id: &str, max_width: usize) -> String {
    if display_width(id) <= max_width || max_width < 10 {
        return truncate_end(id, max_width);
    }
    let head_width = (max_width - 1) / 2;
    let tail_width = max_width - 1 - head_width;
    let (head, _) = take_prefix(id, head_width);
    let (tail, _) = take_suffix(id, tail_width);
    format!("{head}{ELLIPSIS}{tail}")
}

/// Word-wraps `text` into at most two lines of `width` columns; the second line ends with `…`
/// when the text does not fit.
pub fn wrap_two_lines(text: &str, width: usize) -> (String, String) {
    if width == 0 {
        return (String::new(), String::new());
    }
    let mut line1 = String::new();
    let mut line2 = String::new();
    let mut on_second = false;

    for word in text.split_whitespace() {
        if !on_second {
            let needed = if line1.is_empty() {
                display_width(word)
            } else {
                display_width(&line1) + 1 + display_width(word)
            };
            if needed <= width {
                if !line1.is_empty() {
                    line1.push(' ');
                }
                line1.push_str(word);
                continue;
            } else if line1.is_empty() {
                line1 = truncate_end(word, width);
                on_second = true;
                continue;
            }
            on_second = true;
        }

        let needed = if line2.is_empty() {
            display_width(word)
        } else {
            display_width(&line2) + 1 + display_width(word)
        };
        if needed <= width {
            if !line2.is_empty() {
                line2.push(' ');
            }
            line2.push_str(word);
        } else {
            let candidate = if line2.is_empty() {
                word.to_string()
            } else {
                format!("{line2} {word}")
            };
            line2 = truncate_end(&candidate, width);
            break;
        }
    }

    (line1, line2)
}

/// Minimum width [`wrap_text_lines`] wraps to.
pub const MIN_WRAP_WIDTH: usize = 8;

/// What [`wrap_text_lines`] shows for a tab.
const TAB: &str = "    ";

/// Word-wraps every `\n`-separated line of `text` to `width` columns (at least
/// [`MIN_WRAP_WIDTH`]). Words wider than a line are split; empty lines are preserved. Tabs
/// become [`TAB`]: sent raw, one would move the cursor away from the cell the layout expects.
pub fn wrap_text_lines(text: &str, width: usize) -> Vec<String> {
    let width = width.max(MIN_WRAP_WIDTH);
    let mut out = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.replace('\t', TAB);
        if display_width(&line) <= width {
            out.push(line);
        } else {
            wrap_words(&line, width, &mut out);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Greedy word wrap of a single line that is known to be wider than `width`.
fn wrap_words(line: &str, width: usize, out: &mut Vec<String>) {
    let mut current = String::new();
    let mut current_width = 0;
    for word in line.split_whitespace() {
        let word_width = display_width(word);
        if word_width > width {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            let (pieces, last) = split_word(word, width);
            out.extend(pieces);
            current_width = display_width(&last);
            current = last;
            continue;
        }
        let needed = if current.is_empty() {
            word_width
        } else {
            current_width + 1 + word_width
        };
        if needed <= width {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
            current_width = needed;
        } else {
            out.push(std::mem::replace(&mut current, word.to_string()));
            current_width = word_width;
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
}

/// Splits an over-long word into full-width pieces plus the trailing remainder.
fn split_word(word: &str, width: usize) -> (Vec<String>, String) {
    let mut pieces = Vec::new();
    let mut chunk = String::new();
    let mut chunk_width = 0;
    for ch in word.chars() {
        let w = char_width(ch);
        if chunk_width + w > width && !chunk.is_empty() {
            pieces.push(std::mem::take(&mut chunk));
            chunk_width = 0;
        }
        chunk.push(ch);
        chunk_width += w;
    }
    (pieces, chunk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rstest::rstest;

    #[rstest]
    #[case::ascii("hello", 5)]
    #[case::cjk("日本語", 6)]
    #[case::emoji("🔗 link", 7)]
    #[case::combining("e\u{301}", 1)]
    #[case::control("a\tb", 2)]
    fn display_width_counts_terminal_columns(#[case] text: &str, #[case] expected: usize) {
        assert_eq!(display_width(text), expected);
    }

    #[rstest]
    #[case::zero_width("hello", 0, "")]
    #[case::only_ellipsis("hello", 1, "…")]
    #[case::fits("hello", 5, "hello")]
    #[case::multibyte("héllo world", 5, "héll…")]
    #[case::cjk_does_not_split_a_wide_char("日本語テキスト", 6, "日本…")]
    #[case::emoji("🔗🔗🔗", 4, "🔗…")]
    fn truncate_end_cases(#[case] text: &str, #[case] width: usize, #[case] expected: &str) {
        assert_eq!(truncate_end(text, width), expected);
    }

    #[rstest]
    #[case::zero_width("hello", 0, "")]
    #[case::only_ellipsis("hello", 1, "…")]
    #[case::fits("hello", 5, "hello")]
    #[case::multibyte("hello wörld", 5, "…örld")]
    #[case::cjk_does_not_split_a_wide_char("日本語テキスト", 6, "…スト")]
    #[case::emoji("🔗🔗🔗", 4, "…🔗")]
    fn truncate_start_cases(#[case] text: &str, #[case] width: usize, #[case] expected: &str) {
        assert_eq!(truncate_start(text, width), expected);
    }

    #[rstest]
    #[case::fits("short-id", 12, "short-id")]
    #[case::too_narrow_for_middle_elision("abcdefghijkl", 8, "abcdefg…")]
    #[case::middle_elision("0123456789abcdef", 11, "01234…bcdef")]
    fn fit_session_id_cases(#[case] id: &str, #[case] width: usize, #[case] expected: &str) {
        assert_eq!(fit_session_id(id, width), expected);
    }

    #[rstest]
    #[case::zero_width("hello", 0, ("", ""))]
    #[case::single_line("one two", 20, ("one two", ""))]
    #[case::long_first_word("superlongfirstword rest", 8, ("superlo…", "rest"))]
    #[case::overflowing_second_line("alpha beta gamma delta epsilon", 10, ("alpha beta", "gamma del…"))]
    #[case::cjk("日本 語テキスト です", 6, ("日本", "語テ…"))]
    fn wrap_two_lines_cases(
        #[case] text: &str,
        #[case] width: usize,
        #[case] expected: (&str, &str),
    ) {
        let (a, b) = wrap_two_lines(text, width);
        assert_eq!((a.as_str(), b.as_str()), expected);
    }

    #[rstest]
    #[case::empty("", 20, &[""])]
    #[case::keeps_blank_lines("a\n\nb", 20, &["a", "", "b"])]
    #[case::tabs_keep_the_indentation("if x\n\treturn", 20, &["if x", "    return"])]
    #[case::clamps_to_min_width("abcdefghijklmno", 4, &["abcdefgh", "ijklmno"])]
    #[case::word_wrap("the quick brown fox jumps", 10, &["the quick", "brown fox", "jumps"])]
    #[case::splits_long_word_then_continues("ab abcdefghijkl cd", 8, &["ab", "abcdefgh", "ijkl cd"])]
    #[case::cjk_wide_chars("日本語日本語日本語", 8, &["日本語日", "本語日本", "語"])]
    fn wrap_text_lines_cases(#[case] text: &str, #[case] width: usize, #[case] expected: &[&str]) {
        assert_eq!(wrap_text_lines(text, width), expected);
    }

    #[test]
    fn byte_index_for_char_handles_multibyte_and_past_end() {
        assert_eq!(byte_index_for_char("héllo", 2), 3);
        assert_eq!(byte_index_for_char("héllo", 99), "héllo".len());
    }

    /// Strings mixing ASCII, accented, CJK, emoji, combining and whitespace characters.
    fn mixed_text() -> impl Strategy<Value = String> {
        proptest::collection::vec(
            prop_oneof![
                Just('a'),
                Just('Z'),
                Just('é'),
                Just('日'),
                Just('語'),
                Just('🔗'),
                Just('🦀'),
                Just('\u{301}'),
                Just(' '),
                Just('\n'),
                any::<char>(),
            ],
            0..60,
        )
        .prop_map(|chars| chars.into_iter().collect())
    }

    proptest! {
        #[test]
        fn truncate_end_never_exceeds_width(text in mixed_text(), width in 0usize..40) {
            let out = truncate_end(&text, width);
            prop_assert!(display_width(&out) <= width, "{out:?} wider than {width}");
        }

        #[test]
        fn truncate_start_never_exceeds_width(text in mixed_text(), width in 0usize..40) {
            let out = truncate_start(&text, width);
            prop_assert!(display_width(&out) <= width, "{out:?} wider than {width}");
        }

        #[test]
        fn fit_session_id_never_exceeds_width(text in mixed_text(), width in 0usize..40) {
            let out = fit_session_id(&text, width);
            prop_assert!(display_width(&out) <= width, "{out:?} wider than {width}");
        }

        #[test]
        fn wrap_two_lines_never_exceeds_width(text in mixed_text(), width in 0usize..40) {
            let (a, b) = wrap_two_lines(&text, width);
            prop_assert!(display_width(&a) <= width, "{a:?} wider than {width}");
            prop_assert!(display_width(&b) <= width, "{b:?} wider than {width}");
        }

        #[test]
        fn wrap_text_lines_never_exceeds_width(text in mixed_text(), width in 0usize..40) {
            let limit = width.max(MIN_WRAP_WIDTH);
            for line in wrap_text_lines(&text, width) {
                prop_assert!(display_width(&line) <= limit, "{line:?} wider than {limit}");
            }
        }
    }
}
