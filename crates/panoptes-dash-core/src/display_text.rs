//! Strips terminal control codes, and invisible characters that make text look like something
//! else, from text that will be shown in a terminal.
//!
//! Transcripts, plugins and external commands produce text `panoptes` does not control: web
//! pages, files and command output that agents read. Printed raw, an escape sequence in it can
//! write the clipboard (OSC 52), rename the window (OSC 0) or redraw the screen. The engine
//! cleans every displayed string with this module as it enters; see `engine/display.rs`.
//!
//! - [`clean_text`] keeps newlines and tabs, for multi-line text such as messages.
//! - [`clean_line`] turns them into spaces and cuts text that is very long, for text shown on one
//!   line such as titles.
//! - [`is_usable_id`] tells identifiers that can be shown from those that cannot, which must not
//!   be altered.
//! - [`is_unsafe_char`] is the rule for one character, for code that filters text itself.
//!
//! The invisible characters ([`is_deceptive`]) change the order in which text is displayed, or
//! hide between its letters: with them a command can read as another one, and two different
//! names can look the same. Two others are kept, because text needs them: U+200D ZERO WIDTH
//! JOINER, which holds emoji such as families and flags together, and U+200C ZERO WIDTH
//! NON-JOINER, which Persian and several Indic scripts are spelled with. Right-to-left text
//! stays readable without those removed, because its letters carry their own direction.
//!
//! Whole escape sequences are removed, not only their ESC byte: colored `ok` becomes `ok`, not
//! `[32mok[0m`. Text that is already clean is borrowed, not copied: transcripts can be tens of
//! megabytes.

use std::borrow::Cow;

/// Longest OSC, DCS, SOS, PM or APC sequence removed together with its payload, in bytes.
///
/// It fits the 4096-byte payload chunks of the kitty graphics protocol. A longer sequence, or
/// one that is never terminated, only loses its introducer: its payload stays visible instead
/// of silently taking the rest of the message with it.
const MAX_STRING_SEQUENCE: usize = 8 * 1024;

/// Longest CSI sequence removed together with its parameters, in bytes.
const MAX_CSI: usize = 64;

/// Longest text [`clean_line`] returns, in bytes. More than anyone reads on one line, and little
/// enough to keep some for each of thousands of sessions.
const MAX_LINE: usize = 4 * 1024;

/// Longest identifier that [`is_usable_id`] accepts, in bytes. Agents use UUIDs and file names.
const MAX_ID: usize = 512;

/// How many bytes [`first_dirty`] checks at a time.
const SCAN_CHUNK: usize = 64;

/// What newlines and tabs mean in the text being cleaned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// They are kept; CRLF and lone CR become a newline.
    MultiLine,
    /// They become a space, as do CRLF and lone CR.
    SingleLine,
}

/// `text` without terminal escape sequences or unsafe characters ([`is_unsafe_char`]) other
/// than `\n` and `\t`.
///
/// CRLF and lone CR become `\n`.
pub fn clean_text(text: &str) -> Cow<'_, str> {
    clean(text, Layout::MultiLine)
}

/// `text` without terminal escape sequences or unsafe characters ([`is_unsafe_char`]), on a
/// single line: newlines and tabs become spaces. More than 4 KiB of it is cut, and ends in `…`.
pub fn clean_line(text: &str) -> Cow<'_, str> {
    let line = clean(text, Layout::SingleLine);
    if line.len() <= MAX_LINE {
        return line;
    }
    Cow::Owned(format!("{}…", start_of(&line, MAX_LINE - '…'.len_utf8())))
}

/// The start of `text`: as many of its characters as fit in `max_bytes`.
pub(crate) fn start_of(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Replaces `text` with [`clean_text`] of it, without touching it when it is already clean.
pub fn clean_text_in_place(text: &mut String) {
    if let Cow::Owned(cleaned) = clean_text(text) {
        *text = cleaned;
    }
}

/// Replaces `text` with [`clean_line`] of it, without touching it when it is already clean.
pub fn clean_line_in_place(text: &mut String) {
    if let Cow::Owned(cleaned) = clean_line(text) {
        *text = cleaned;
    }
}

/// Whether the identifier `id` can be shown as it is: it has at most 512 bytes, and no unsafe
/// character ([`has_unsafe_chars`]).
///
/// Identifiers are compared and passed on verbatim. One that cannot be shown is refused instead
/// of cleaned or cut, because either could make it equal to another identifier.
pub fn is_usable_id(id: &str) -> bool {
    id.len() <= MAX_ID && !has_unsafe_chars(id)
}

/// Whether `text` contains any unsafe character ([`is_unsafe_char`]), newlines and tabs included.
pub fn has_unsafe_chars(text: &str) -> bool {
    first_dirty(text, Layout::SingleLine).is_some()
}

/// Whether `ch` is a control character, newline and tab included, or [`is_deceptive`].
pub fn is_unsafe_char(ch: char) -> bool {
    ch.is_control() || is_deceptive(ch)
}

/// Whether `ch` is an invisible character that reorders the text around it, or one that only
/// serves to make it differ from what it looks like. The module documentation names two that
/// are not included.
pub fn is_deceptive(ch: char) -> bool {
    matches!(
        ch,
        // Direction marks: Arabic letter, left-to-right and right-to-left.
        '\u{061C}' | '\u{200E}' | '\u{200F}'
        // Embeddings, overrides and isolates, which reorder what follows, and their ends.
        | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        // Zero-width space, word joiner and zero-width no-break space (byte order mark).
        | '\u{200B}' | '\u{2060}' | '\u{FEFF}'
    )
}

fn clean(text: &str, layout: Layout) -> Cow<'_, str> {
    let Some(mut at) = first_dirty(text, layout) else {
        return Cow::Borrowed(text);
    };
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let (consumed, replacement) = strip_leading_control(rest, layout);
        out.extend(replacement);
        rest = &rest[consumed..];
        match first_dirty(rest, layout) {
            Some(next) => at = next,
            None => break,
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Byte offset of the first character [`clean`] would remove or replace.
///
/// C0 controls and DEL are single bytes. For the others, the first byte tells where one can be:
/// `0xC2` for C1 controls (U+0080 to U+009F), and `0xD8`, `0xE2` or `0xEF` for the characters of
/// [`is_deceptive`]. The per-chunk test has no early exit so that the compiler can vectorize it.
fn first_dirty(text: &str, layout: Layout) -> Option<usize> {
    let bytes = text.as_bytes();
    let keeps_breaks = layout == Layout::MultiLine;
    let is_suspect = |b: u8| {
        let kept = keeps_breaks & ((b == b'\n') | (b == b'\t'));
        let leads_unsafe = (b == 0xC2) | (b == 0xD8) | (b == 0xE2) | (b == 0xEF);
        ((b < 0x20) & !kept) | (b == 0x7F) | leads_unsafe
    };
    for (index, chunk) in bytes.chunks(SCAN_CHUNK).enumerate() {
        if !chunk.iter().fold(false, |any, &b| any | is_suspect(b)) {
            continue;
        }
        let start = index * SCAN_CHUNK;
        let found = (start..start + chunk.len()).find(|&i| {
            is_suspect(bytes[i]) && (bytes[i].is_ascii() || text[i..].starts_with(is_unsafe_char))
        });
        if found.is_some() {
            return found;
        }
    }
    None
}

/// How many bytes to drop from the start of `text`, which begins with a character reported by
/// [`first_dirty`], and what to put in their place.
fn strip_leading_control(text: &str, layout: Layout) -> (usize, Option<char>) {
    let line_break = match layout {
        Layout::MultiLine => '\n',
        Layout::SingleLine => ' ',
    };
    let bytes = text.as_bytes();
    let consumed = match (bytes[0], bytes.get(1)) {
        (b'\r', Some(b'\n')) => return (2, Some(line_break)),
        (b'\r' | b'\n', _) => return (1, Some(line_break)),
        (b'\t', _) => return (1, Some(' ')),
        (0x1B, Some(b'[')) => csi(bytes),
        (0x1B, Some(b']' | b'P' | b'X' | b'^' | b'_')) => string_sequence(bytes),
        (0x1B, Some(0x20..=0x2F)) => short_escape_with_intermediates(bytes),
        (0x1B, Some(0x30..=0x7E)) => 2,
        (0xC2, Some(0x9B)) => csi(bytes),
        (0xC2, Some(0x90 | 0x98 | 0x9D..=0x9F)) => string_sequence(bytes),
        // Any other control character, an ESC that introduces nothing, or a deceptive character.
        _ => text.chars().next().map_or(1, char::len_utf8),
    };
    (consumed, None)
}

/// Length of the CSI sequence starting `bytes` with a two-byte introducer: parameters,
/// intermediates, and a final byte. Without a final byte, the malformed part is dropped.
fn csi(bytes: &[u8]) -> usize {
    let body = &bytes[2..];
    let is_param = |b: &u8| matches!(b, 0x30..=0x3F);
    let is_intermediate = |b: &u8| matches!(b, 0x20..=0x2F);
    let limit = body.len().min(MAX_CSI);
    let params = body[..limit].iter().take_while(|b| is_param(b)).count();
    let intermediates = body[params..limit]
        .iter()
        .take_while(|b| is_intermediate(b))
        .count();
    let len = params + intermediates;
    match body.get(len) {
        _ if len == MAX_CSI => 2,
        Some(0x40..=0x7E) => 2 + len + 1,
        _ => 2 + len,
    }
}

/// Length of the OSC, DCS, SOS, PM or APC sequence starting `bytes` with a two-byte introducer,
/// up to and including its terminator: BEL or ST (`ESC \` or U+009C).
///
/// The payload holds no other control character, so one that comes first means the sequence was
/// never terminated. Then, and past [`MAX_STRING_SEQUENCE`], only the introducer is dropped.
fn string_sequence(bytes: &[u8]) -> usize {
    let end = bytes.len().min(MAX_STRING_SEQUENCE);
    let terminator = (2..end).find(|&i| {
        bytes[i] < 0x20
            || bytes[i] == 0x7F
            || (bytes[i] == 0xC2 && bytes.get(i + 1).is_some_and(|next| *next < 0xA0))
    });
    match terminator.map(|i| (i, bytes[i], bytes.get(i + 1))) {
        Some((i, 0x07, _)) => i + 1,
        Some((i, 0x1B, Some(b'\\')) | (i, 0xC2, Some(0x9C))) => i + 2,
        _ => 2,
    }
}

/// Length of an escape such as `ESC ( B` (select charset): ESC, intermediates, a final byte.
/// Without a final byte, only the ESC is dropped.
fn short_escape_with_intermediates(bytes: &[u8]) -> usize {
    let intermediates = bytes[1..]
        .iter()
        .take(MAX_CSI)
        .take_while(|b| matches!(b, 0x20..=0x2F))
        .count();
    match bytes.get(1 + intermediates) {
        Some(0x30..=0x7E) => 1 + intermediates + 1,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rstest::rstest;

    #[rstest]
    #[case::plain("hello", "hello")]
    #[case::empty("", "")]
    #[case::multi_line("a\n\tb", "a\n\tb")]
    #[case::unicode("héllo « 日本語 » 🔗 \u{a0}", "héllo « 日本語 » 🔗 \u{a0}")]
    #[case::colour("\x1b[32mok\x1b[0m", "ok")]
    #[case::colour_256("\x1b[38;5;196;1mred\x1b[m", "red")]
    #[case::colour_subparameters("\x1b[38:2::1:2:3mred", "red")]
    #[case::private_mode("\x1b[?1049hx\x1b[?25l", "x")]
    #[case::bracketed_paste("\x1b[201~x", "x")]
    #[case::csi_with_intermediate("\x1b[2 qx", "x")]
    #[case::osc_52_bel("a\x1b]52;c;ZXZpbA==\x07b", "ab")]
    #[case::osc_0_st("a\x1b]0;OWNED\x1b\\b", "ab")]
    #[case::osc_8_link("\x1b]8;;https://e.x\x1b\\text\x1b]8;;\x1b\\", "text")]
    #[case::osc_unicode_payload("\x1b]0;é日\x07x", "x")]
    #[case::dcs("a\x1bP1$r0m\x1b\\b", "ab")]
    #[case::sos_pm_apc("\x1bXa\x1b\\\x1b^b\x1b\\\x1b_c\x1b\\x", "x")]
    #[case::two_byte_escapes("\x1b7a\x1b8\x1bcb\x1b=", "ab")]
    #[case::charset("\x1b(Bx\x1b)0y", "xy")]
    #[case::c1_csi("\u{9b}31mred\u{9b}0m", "red")]
    #[case::c1_osc_c1_st("a\u{9d}52;c;eA==\u{9c}b", "ab")]
    #[case::c1_osc_bel("a\u{9d}0;t\x07b", "ab")]
    #[case::c1_dcs("a\u{90}q\u{9c}b", "ab")]
    #[case::other_c1("a\u{80}\u{85}\u{84}\u{9c}b", "ab")]
    #[case::bare_controls("a\0\x07\x08\x0b\x0c\x7fb", "ab")]
    #[case::crlf("a\r\nb\rc", "a\nb\nc")]
    #[case::trailing_escape("a\x1b", "a")]
    #[case::doubled_escape("\x1b\x1b[31mred", "red")]
    #[case::escape_before_unicode("\x1bé", "é")]
    #[case::unterminated_osc_keeps_the_text("a\x1b]0;title and text", "a0;title and text")]
    #[case::unterminated_osc_stops_at_newline("\x1b]0;x\ny\x07z", "0;x\nyz")]
    #[case::unterminated_osc_before_a_colour("\x1b]0;x\x1b[1my", "0;xy")]
    #[case::truncated_csi("a\x1b[31", "a")]
    #[case::csi_cut_by_newline("a\x1b[31\nb", "a\nb")]
    #[case::csi_cut_by_unicode("a\x1b[31…", "a…")]
    #[case::charset_without_final("a\x1b(", "a(")]
    #[case::right_to_left_override("run \u{202E}fdp.exe\u{202C} now", "run fdp.exe now")]
    #[case::isolates("a\u{2066}b\u{2067}c\u{2068}d\u{2069}e", "abcde")]
    #[case::direction_marks("a\u{200E}b\u{200F}c\u{061C}d", "abcd")]
    #[case::zero_width("pan\u{200B}op\u{2060}tes\u{FEFF}", "panoptes")]
    #[case::emoji_joiner_is_kept(
        "👩\u{200D}💻 🏳\u{FE0F}\u{200D}🌈",
        "👩\u{200D}💻 🏳\u{FE0F}\u{200D}🌈"
    )]
    #[case::non_joiner_is_kept("می\u{200C}خواهم", "می\u{200C}خواهم")]
    #[case::same_lead_bytes_are_kept("“é” … → ۰؛ ｆｕｌｌ ﬁ", "“é” … → ۰؛ ｆｕｌｌ ﬁ")]
    #[case::deceptive_inside_an_escape("\x1b\u{200B}[31mx\x1b[\u{202E}1my", "[31mx1my")]
    #[case::deceptive_in_an_osc_payload("a\x1b]0;x\u{202E}y\x07b", "ab")]
    #[case::nested_tmux_passthrough("\x1bPtmux;\x1b\x1b]52;c;eA==\x07\x1b\\x", "tmux;x")]
    fn clean_text_cases(#[case] raw: &str, #[case] expected: &str) {
        assert_eq!(clean_text(raw), expected);
    }

    #[rstest]
    #[case::plain("Fix the bug", "Fix the bug")]
    #[case::osc_0("Fix\x1b]0;OWNED\x07 it", "Fix it")]
    #[case::newline("one\ntwo", "one two")]
    #[case::crlf_is_one_space("one\r\ntwo\rthree", "one two three")]
    #[case::tab("one\ttwo", "one two")]
    #[case::deceptive("one\u{202E}\u{200B} two", "one two")]
    fn clean_line_cases(#[case] raw: &str, #[case] expected: &str) {
        assert_eq!(clean_line(raw), expected);
    }

    #[rstest]
    #[case::plain("0a1b-é«", false)]
    #[case::escape("a\x1b", true)]
    #[case::newline("a\nb", true)]
    #[case::tab("a\tb", true)]
    #[case::delete("a\x7f", true)]
    #[case::c1("a\u{9b}", true)]
    #[case::nbsp_is_not_a_control("a\u{a0}b", false)]
    #[case::override_("a\u{202E}b", true)]
    #[case::zero_width_space("a\u{200B}b", true)]
    #[case::joiners("a\u{200C}b\u{200D}c", false)]
    fn has_unsafe_chars_cases(#[case] text: &str, #[case] expected: bool) {
        assert_eq!(has_unsafe_chars(text), expected);
    }

    #[rstest]
    #[case::uuid("0b6c1a52-7f0e-4b7e-9d53-1f2f0c8f7a11", true)]
    #[case::as_long_as_allowed(&"é".repeat(MAX_ID / 2), true)]
    #[case::too_long(&"x".repeat(MAX_ID + 1), false)]
    #[case::escape("a\x1b", false)]
    #[case::looks_like_another("claude\u{200B}-code", false)]
    fn is_usable_id_cases(#[case] id: &str, #[case] expected: bool) {
        assert_eq!(is_usable_id(id), expected);
    }

    #[rstest]
    #[case::fits(&"x".repeat(MAX_LINE), &"x".repeat(MAX_LINE))]
    #[case::one_byte_too_long(&"x".repeat(MAX_LINE + 1), &format!("{}…", "x".repeat(MAX_LINE - 3)))]
    #[case::inside_a_character(&"é".repeat(MAX_LINE), &format!("{}…", "é".repeat(MAX_LINE / 2 - 2)))]
    #[case::fits_once_clean(&format!("{}\x1b[0m", "x".repeat(MAX_LINE)), &"x".repeat(MAX_LINE))]
    fn a_line_is_cut_where_it_gets_too_long(#[case] raw: &str, #[case] expected: &str) {
        let line = clean_line(raw);
        assert!(
            line == expected,
            "{} bytes ending in {:?}",
            line.len(),
            line.chars().last()
        );
        assert_eq!(
            clean_line(&line),
            line,
            "cutting twice changes nothing more"
        );
        assert_eq!(
            clean_text(raw).len() > MAX_LINE,
            raw.len() > MAX_LINE && !raw.contains('\x1b')
        );
    }

    #[test]
    fn cutting_a_line_gives_its_memory_back() {
        let mut text = "x".repeat(MAX_LINE * 100);
        clean_line_in_place(&mut text);
        assert!(text.capacity() <= MAX_LINE * 2, "{}", text.capacity());
    }

    #[test]
    fn exactly_the_listed_invisible_characters_are_deceptive() {
        let deceptive: Vec<u32> = (char::MIN..=char::MAX)
            .filter(|&ch| is_deceptive(ch))
            .map(u32::from)
            .collect();
        assert_eq!(
            deceptive,
            [
                0x061C, 0x200B, 0x200E, 0x200F, 0x202A, 0x202B, 0x202C, 0x202D, 0x202E, 0x2060,
                0x2066, 0x2067, 0x2068, 0x2069, 0xFEFF
            ]
        );
    }

    /// The scan decides by the first byte of a character, so this checks that it misses none.
    #[test]
    fn every_unsafe_character_is_found_and_no_other() {
        let mut text = String::new();
        for ch in char::MIN..=char::MAX {
            text.clear();
            text.push(ch);
            assert_eq!(has_unsafe_chars(&text), is_unsafe_char(ch), "{ch:?}");
        }
    }

    #[test]
    fn an_overlong_osc_loses_only_its_introducer() {
        let payload = "x".repeat(MAX_STRING_SEQUENCE);
        let raw = format!("a\x1b]{payload}\x07b");
        assert_eq!(clean_text(&raw), format!("a{payload}b"));
    }

    #[test]
    fn overlong_csi_parameters_stay_visible() {
        let digits = "1".repeat(MAX_CSI * 4);
        assert_eq!(clean_text(&format!("\x1b[{digits}m")), format!("{digits}m"));
    }

    #[test]
    fn a_control_is_found_wherever_it_falls_in_a_scan_chunk() {
        for control in [
            "\x1b", "\x07", "\x7f", "\u{80}", "\u{9f}", "\u{61C}", "\u{202E}", "\u{FEFF}",
        ] {
            for before in 0..SCAN_CHUNK * 2 + 2 {
                let raw = format!("{}{control}", "a".repeat(before));
                assert_eq!(
                    clean_text(&raw),
                    "a".repeat(before),
                    "{control:?} at {before}"
                );
            }
        }
    }

    #[test]
    fn in_place_cleaning_keeps_the_allocation_of_clean_text() {
        let mut text = String::from("line one\nline two");
        let before = text.as_ptr();
        clean_text_in_place(&mut text);
        assert_eq!(text.as_ptr(), before);

        let mut dirty = String::from("a\x1b[1mb\nc");
        clean_text_in_place(&mut dirty);
        assert_eq!(dirty, "ab\nc");
        clean_line_in_place(&mut dirty);
        assert_eq!(dirty, "ab c");
    }

    /// Text dense in escape sequences, their pieces, and multi-byte characters.
    fn hostile_text() -> impl Strategy<Value = String> {
        let piece = prop_oneof![
            Just("\x1b".to_string()),
            Just("\x1b[".to_string()),
            Just("\x1b]52;c;".to_string()),
            Just("\x1b\\".to_string()),
            Just("\x07".to_string()),
            Just("\u{9b}".to_string()),
            Just("\u{9d}".to_string()),
            Just("\u{9c}".to_string()),
            Just("\r".to_string()),
            Just("\n".to_string()),
            Just("\t".to_string()),
            Just("©".to_string()),
            Just("\u{202E}".to_string()),
            Just("\u{200B}".to_string()),
            Just("\u{200D}".to_string()),
            "[ -~]{0,6}",
            any::<char>().prop_map(String::from),
        ];
        proptest::collection::vec(piece, 0..40).prop_map(|pieces| pieces.concat())
    }

    proptest! {
        #[test]
        fn output_has_no_unsafe_character(raw in hostile_text()) {
            let text = clean_text(&raw);
            prop_assert!(!text.chars().any(|c| is_unsafe_char(c) && c != '\n' && c != '\t'), "{text:?}");
            let line = clean_line(&raw);
            prop_assert!(!line.chars().any(is_unsafe_char), "{line:?}");
        }

        #[test]
        fn cleaning_is_idempotent_and_borrows_clean_text(raw in hostile_text()) {
            let text = clean_text(&raw).into_owned();
            prop_assert!(matches!(clean_text(&text), Cow::Borrowed(same) if same == text));
            let line = clean_line(&raw).into_owned();
            prop_assert!(matches!(clean_line(&line), Cow::Borrowed(same) if same == line));
        }

        #[test]
        fn text_without_unsafe_characters_is_unchanged(raw in "[^\\p{Cc}]{0,200}") {
            let raw = raw.replace(is_deceptive, "");
            prop_assert!(matches!(clean_text(&raw), Cow::Borrowed(same) if same == raw));
            prop_assert!(matches!(clean_line(&raw), Cow::Borrowed(same) if same == raw));
        }

        #[test]
        fn has_unsafe_chars_agrees_with_is_unsafe_char(raw in hostile_text()) {
            prop_assert_eq!(has_unsafe_chars(&raw), raw.chars().any(is_unsafe_char));
        }
    }
}
