//! Shared text normalization, truncation, and XML tag helpers used across providers.

/// Maximum number of characters kept for titles and prompt-derived labels.
pub use panoptes_dash_protocol::title::MAX_TITLE_CHARS;

/// Collapses every run of whitespace (newlines included) into one space and trims both ends.
pub fn normalize_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Truncates `text` to at most `max_chars` characters.
///
/// When text is cut, the last kept character is replaced by `…`, unless `max_chars <= 1`
/// leaves no room for it.
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        None => text.to_string(),
        Some((cut, _)) if max_chars > 1 => {
            let prefix: String = text[..cut].chars().take(max_chars - 1).collect();
            format!("{prefix}…")
        }
        Some((cut, _)) => text[..cut].to_string(),
    }
}

/// Whitespace-normalized text truncated to [`MAX_TITLE_CHARS`], or `None` when blank.
pub fn clean_non_empty(raw: &str) -> Option<String> {
    let cleaned = normalize_whitespace(raw);
    if cleaned.is_empty() {
        None
    } else {
        Some(truncate_chars(&cleaned, MAX_TITLE_CHARS))
    }
}

/// Like [`clean_non_empty`], but also rejects slash commands and local-command markup,
/// which make poor session titles.
pub fn clean_prompt_text(raw: &str) -> Option<String> {
    let cleaned = normalize_whitespace(raw);
    if cleaned.is_empty()
        || cleaned.starts_with('/')
        || cleaned.starts_with("<command-name>")
        || cleaned.starts_with("<local-command")
    {
        return None;
    }
    Some(truncate_chars(&cleaned, MAX_TITLE_CHARS))
}

/// Returns the trimmed inner text of the first `<tag>…</tag>` in `raw`, or `None` when the
/// element is missing, unterminated or blank.
pub fn extract_xml_tag(raw: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = raw.find(&open)? + open.len();
    let end = raw[start..].find(&close)? + start;
    non_blank(&raw[start..end])
}

/// Returns the trimmed value of `attr="…"` inside an XML start-tag `header`, or `None` when
/// the attribute is missing, unterminated or blank.
pub fn extract_xml_attr(header: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = header.find(&needle)? + needle.len();
    let end = header[start..].find('"')? + start;
    non_blank(&header[start..end])
}

fn non_blank(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rstest::rstest;

    #[test]
    fn normalize_whitespace_collapses_runs_and_trims() {
        assert_eq!(normalize_whitespace("  hello \n\t world  "), "hello world");
    }

    #[rstest]
    #[case::fits("abcdef", 6, "abcdef")]
    #[case::cut_with_ellipsis("abcdef", 4, "abc…")]
    #[case::no_room_for_ellipsis("abcdef", 1, "a")]
    #[case::zero("abcdef", 0, "")]
    #[case::multibyte("héllo🚀world", 7, "héllo🚀…")]
    fn truncate_chars_cases(#[case] text: &str, #[case] max: usize, #[case] expected: &str) {
        assert_eq!(truncate_chars(text, max), expected);
    }

    #[rstest]
    #[case::blank("   \n ", None)]
    #[case::normalized("  hello   world ", Some("hello world"))]
    fn clean_non_empty_cases(#[case] raw: &str, #[case] expected: Option<&str>) {
        assert_eq!(clean_non_empty(raw).as_deref(), expected);
    }

    #[test]
    fn clean_non_empty_truncates_to_title_length() {
        let long = "x".repeat(MAX_TITLE_CHARS + 10);
        let cleaned = clean_non_empty(&long).unwrap();
        assert_eq!(cleaned.chars().count(), MAX_TITLE_CHARS);
        assert!(cleaned.ends_with('…'));
    }

    #[rstest]
    #[case::empty("", None)]
    #[case::slash_command("/help", None)]
    #[case::command_markup("<command-name>/clear</command-name>", None)]
    #[case::command_output("<local-command-stdout>ok</local-command-stdout>", None)]
    #[case::plain_prompt("  build   cli  ", Some("build cli"))]
    fn clean_prompt_text_cases(#[case] raw: &str, #[case] expected: Option<&str>) {
        assert_eq!(clean_prompt_text(raw).as_deref(), expected);
    }

    #[rstest]
    #[case::trimmed("<a>  hi  </a>", Some("hi"))]
    #[case::blank("<a>   </a>", None)]
    #[case::unterminated("<a>hi", None)]
    #[case::missing("hi", None)]
    fn extract_xml_tag_cases(#[case] raw: &str, #[case] expected: Option<&str>) {
        assert_eq!(extract_xml_tag(raw, "a").as_deref(), expected);
    }

    #[rstest]
    #[case::present("from", Some("abc"))]
    #[case::blank("empty", None)]
    #[case::missing("other", None)]
    fn extract_xml_attr_cases(#[case] attr: &str, #[case] expected: Option<&str>) {
        let header = "<tag from=\"abc\" empty=\"  \">";
        assert_eq!(extract_xml_attr(header, attr).as_deref(), expected);
    }

    proptest! {
        #[test]
        fn truncate_never_exceeds_the_limit(text in ".*", max in 0usize..40) {
            prop_assert!(truncate_chars(&text, max).chars().count() <= max);
        }

        #[test]
        fn truncate_keeps_text_that_fits(text in ".{0,20}") {
            prop_assert_eq!(truncate_chars(&text, 20), text);
        }

        #[test]
        fn normalize_whitespace_is_idempotent(text in "\\PC*") {
            let once = normalize_whitespace(&text);
            prop_assert_eq!(normalize_whitespace(&once), once.clone());
            prop_assert!(!once.contains("  "));
        }

        #[test]
        fn xml_helpers_never_panic(raw in ".*", tag in "[a-z-]{0,8}") {
            let _ = extract_xml_tag(&raw, &tag);
            let _ = extract_xml_attr(&raw, &tag);
        }
    }
}
