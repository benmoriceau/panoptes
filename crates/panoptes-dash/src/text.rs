//! Display-width aware text measuring, truncation and wrapping.
//!
//! Text is measured in terminal columns, one [cluster](clusters) at a time: a character as a
//! reader sees it, which can be several `char`s (an emoji with its modifiers, a letter with its
//! accents). The width of a cluster is not the sum of theirs: `❤` takes one column and `❤️`, the
//! same with an invisible variation selector, takes two. ratatui draws cluster by cluster too, and
//! [`cluster_width`] asks it, so what is fitted here takes the room that was planned for it.
//! Control characters count as zero columns.

use ratatui::buffer::CellWidth;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// Ellipsis appended to shortened text (one column wide).
pub const ELLIPSIS: char = '…';

/// Terminal column width of one cluster; one with a control character counts as zero.
fn cluster_width(cluster: &str) -> usize {
    if cluster.contains(char::is_control) {
        return 0;
    }
    usize::from(cluster.cell_width())
}

/// The clusters of `text`, each with its width.
pub fn clusters(text: &str) -> impl DoubleEndedIterator<Item = (&str, usize)> {
    text.graphemes(true)
        .map(|cluster| (cluster, cluster_width(cluster)))
}

/// Terminal column width of `text`.
pub fn display_width(text: &str) -> usize {
    if text.is_ascii() {
        // Much faster, for the text that nearly all of it is.
        return text.bytes().filter(|byte| !byte.is_ascii_control()).count();
    }
    clusters(text).map(|(_, width)| width).sum()
}

/// Which characters of `text` make up the cluster holding the `char_idx`-th one. Empty past the
/// end.
pub fn cluster_at(text: &str, char_idx: usize) -> Range<usize> {
    let mut start = 0;
    for cluster in text.graphemes(true) {
        let end = start + cluster.chars().count();
        if char_idx < end {
            return start..end;
        }
        start = end;
    }
    start..start
}

/// Splits `text` into what is before a cursor on the `char_idx`-th character, the cluster under it
/// (empty past the end), and the rest.
pub fn split_at_cursor(text: &str, char_idx: usize) -> (&str, &str, &str) {
    let under = cluster_at(text, char_idx);
    let (before, rest) = text.split_at(byte_index_for_char(text, under.start));
    let (cluster, after) = rest.split_at(byte_index_for_char(rest, under.len()));
    (before, cluster, after)
}

/// Byte offset of the `char_idx`-th character of `s` (or `s.len()` past the end).
pub fn byte_index_for_char(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(idx, _)| idx)
}

/// Longest prefix of `text` whose width does not exceed `max_width`, with its width.
fn take_prefix(text: &str, max_width: usize) -> (String, usize) {
    let mut out = String::new();
    let mut used = 0;
    for (cluster, w) in clusters(text) {
        if used + w > max_width {
            break;
        }
        used += w;
        out.push_str(cluster);
    }
    (out, used)
}

/// Longest suffix of `text` whose width does not exceed `max_width`.
fn take_suffix(text: &str, max_width: usize) -> String {
    let mut taken = Vec::new();
    let mut used = 0;
    for (cluster, w) in clusters(text).rev() {
        if used + w > max_width {
            break;
        }
        used += w;
        taken.push(cluster);
    }
    taken.into_iter().rev().collect()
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

/// Fits a session id into `max_width` columns, eliding the middle (`abcd…wxyz`) when there is
/// room for a meaningful head and tail, otherwise truncating the end.
pub fn fit_session_id(id: &str, max_width: usize) -> String {
    if display_width(id) <= max_width || max_width < 10 {
        return truncate_end(id, max_width);
    }
    let head_width = (max_width - 1) / 2;
    let tail_width = max_width - 1 - head_width;
    let (head, _) = take_prefix(id, head_width);
    let tail = take_suffix(id, tail_width);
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
    for (cluster, w) in clusters(word) {
        if chunk_width + w > width && !chunk.is_empty() {
            pieces.push(std::mem::take(&mut chunk));
            chunk_width = 0;
        }
        chunk.push_str(cluster);
        chunk_width += w;
    }
    (pieces, chunk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::style::Style;
    use rstest::rstest;

    /// How many columns ratatui draws `text` in.
    fn drawn_width(text: &str) -> usize {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 400, 1));
        let (end, _) = buffer.set_stringn(0, 0, text, 400, Style::default());
        usize::from(end)
    }

    #[rstest]
    #[case::ascii("hello", 5)]
    #[case::cjk("日本語", 6)]
    #[case::emoji("🔗 link", 7)]
    #[case::combining("e\u{301}", 1)]
    #[case::control("a\tb", 2)]
    #[case::halfwidth_sound_marks("ｶﾞﾊﾟ", 4)]
    #[case::heart_as_text("❤", 1)]
    #[case::heart_as_emoji("❤\u{fe0f}", 2)]
    #[case::keycap("1\u{fe0f}\u{20e3}", 2)]
    #[case::joined_emoji("👩\u{200d}💻", 2)]
    #[case::skin_tone("👍🏽", 2)]
    #[case::flag("🇫🇷", 2)]
    fn display_width_counts_terminal_columns(#[case] text: &str, #[case] expected: usize) {
        assert_eq!(display_width(text), expected);
    }

    #[test]
    fn every_character_is_as_wide_as_ratatui_draws_it() {
        let mut differing = Vec::new();
        for ch in '\0'..=char::MAX {
            let text = ch.to_string();
            if display_width(&text) != drawn_width(&text) {
                differing.push(ch);
            }
        }
        assert_eq!(differing, []);
    }

    #[rstest]
    #[case::ascii("abc", 1, ("a", "b", "c"))]
    #[case::end("ab", 2, ("ab", "", ""))]
    #[case::past_the_end("ab", 9, ("ab", "", ""))]
    #[case::empty("", 0, ("", "", ""))]
    #[case::start_of_an_emoji("a👩\u{200d}💻b", 1, ("a", "👩\u{200d}💻", "b"))]
    #[case::inside_an_emoji("a👩\u{200d}💻b", 3, ("a", "👩\u{200d}💻", "b"))]
    #[case::after_an_emoji("a👩\u{200d}💻b", 4, ("a👩\u{200d}💻", "b", ""))]
    fn split_at_cursor_never_cuts_a_cluster(
        #[case] text: &str,
        #[case] cursor: usize,
        #[case] expected: (&str, &str, &str),
    ) {
        assert_eq!(split_at_cursor(text, cursor), expected);
    }

    #[rstest]
    #[case::zero_width("hello", 0, "")]
    #[case::only_ellipsis("hello", 1, "…")]
    #[case::fits("hello", 5, "hello")]
    #[case::multibyte("héllo world", 5, "héll…")]
    #[case::cjk_does_not_split_a_wide_char("日本語テキスト", 6, "日本…")]
    #[case::emoji("🔗🔗🔗", 4, "🔗…")]
    #[case::emoji_with_a_selector("❤\u{fe0f}❤\u{fe0f}", 3, "❤\u{fe0f}…")]
    #[case::joined_emoji_is_not_cut("👩\u{200d}💻👩\u{200d}💻", 3, "👩\u{200d}💻…")]
    fn truncate_end_cases(#[case] text: &str, #[case] width: usize, #[case] expected: &str) {
        assert_eq!(truncate_end(text, width), expected);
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
    #[case::emoji_with_a_selector(
        "❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}",
        8,
        &["❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}", "❤\u{fe0f}"]
    )]
    fn wrap_text_lines_cases(#[case] text: &str, #[case] width: usize, #[case] expected: &[&str]) {
        assert_eq!(wrap_text_lines(text, width), expected);
    }

    #[test]
    fn byte_index_for_char_handles_multibyte_and_past_end() {
        assert_eq!(byte_index_for_char("héllo", 2), 3);
        assert_eq!(byte_index_for_char("héllo", 99), "héllo".len());
    }

    /// Strings mixing ASCII, accented, CJK, emoji, combining and whitespace characters, and those
    /// that change the width of what is before them.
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
                Just('❤'),
                Just('1'),
                Just('\u{fe0f}'),
                Just('\u{20e3}'),
                Just('\u{200d}'),
                Just('🇫'),
                Just('क'),
                Just('\u{94d}'),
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
        fn text_is_as_wide_as_ratatui_draws_it(text in mixed_text()) {
            prop_assert_eq!(display_width(&text), drawn_width(&text));
        }

        #[test]
        fn truncate_end_never_exceeds_width(text in mixed_text(), width in 0usize..40) {
            let out = truncate_end(&text, width);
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
