//! Parsing `<appDataDir>/annotations/<id>.pbtxt` text-protobuf annotation files.

use super::discovery::hex_val;

/// Parsed fields from `<appDataDir>/annotations/<id>.pbtxt`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct AnnotationData {
    pub title: Option<String>,
    pub archived: bool,
    pub plan_execute: bool,
    pub last_user_view_ms: Option<u64>,
}

/// Parses Antigravity's `.pbtxt` annotation text format.
pub(super) fn parse_annotation_pbtxt(raw: &str) -> AnnotationData {
    let mut data = AnnotationData::default();
    let bytes = raw.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        skip_ws_and_comments(bytes, &mut pos);
        if pos >= bytes.len() {
            break;
        }
        let Some(field) = read_ident(bytes, &mut pos) else {
            pos += 1;
            continue;
        };
        skip_ws_and_comments(bytes, &mut pos);
        if pos < bytes.len() && bytes[pos] == b':' {
            pos += 1;
            skip_ws_and_comments(bytes, &mut pos);
        }
        if pos >= bytes.len() {
            break;
        }
        match bytes[pos] {
            b'{' => {
                let block = read_braced_block(bytes, &mut pos);
                if field == "last_user_view_time" {
                    data.last_user_view_ms = parse_proto_timestamp_block(&block);
                }
            }
            b'"' | b'\'' => {
                let quote = bytes[pos];
                let value = read_quoted_string(bytes, &mut pos, quote);
                if field == "title" {
                    data.title = Some(value);
                }
            }
            _ => {
                let token = read_bare_token(bytes, &mut pos);
                if field == "archived" {
                    data.archived = token == "true";
                } else if field == "plan_execute" {
                    data.plan_execute = token == "true";
                }
            }
        }
    }
    data
}

fn skip_ws_and_comments(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() {
        if bytes[*pos].is_ascii_whitespace() {
            *pos += 1;
        } else if bytes[*pos] == b'#' {
            while *pos < bytes.len() && bytes[*pos] != b'\n' {
                *pos += 1;
            }
        } else {
            break;
        }
    }
}

fn read_ident(bytes: &[u8], pos: &mut usize) -> Option<String> {
    let start = *pos;
    while *pos < bytes.len() && (bytes[*pos].is_ascii_alphanumeric() || bytes[*pos] == b'_') {
        *pos += 1;
    }
    if *pos > start {
        Some(String::from_utf8_lossy(&bytes[start..*pos]).into_owned())
    } else {
        None
    }
}

fn read_bare_token(bytes: &[u8], pos: &mut usize) -> String {
    let start = *pos;
    while *pos < bytes.len()
        && !bytes[*pos].is_ascii_whitespace()
        && !matches!(bytes[*pos], b'{' | b'}' | b'#' | b',' | b';')
    {
        *pos += 1;
    }
    String::from_utf8_lossy(&bytes[start..*pos]).into_owned()
}

fn read_braced_block(bytes: &[u8], pos: &mut usize) -> String {
    if *pos >= bytes.len() || bytes[*pos] != b'{' {
        return String::new();
    }
    *pos += 1;
    let start = *pos;
    let mut depth = 1usize;
    let mut in_quote: Option<u8> = None;
    while *pos < bytes.len() && depth > 0 {
        let ch = bytes[*pos];
        if let Some(q) = in_quote {
            if ch == b'\\' && *pos + 1 < bytes.len() {
                *pos += 2;
                continue;
            }
            if ch == q {
                in_quote = None;
            }
            *pos += 1;
        } else if ch == b'"' || ch == b'\'' {
            in_quote = Some(ch);
            *pos += 1;
        } else if ch == b'{' {
            depth += 1;
            *pos += 1;
        } else if ch == b'}' {
            depth -= 1;
            if depth == 0 {
                let block = String::from_utf8_lossy(&bytes[start..*pos]).into_owned();
                *pos += 1;
                return block;
            }
            *pos += 1;
        } else {
            *pos += 1;
        }
    }
    String::from_utf8_lossy(&bytes[start..*pos]).into_owned()
}

fn read_quoted_string(bytes: &[u8], pos: &mut usize, quote: u8) -> String {
    *pos += 1;
    let mut out = Vec::new();
    while *pos < bytes.len() {
        let ch = bytes[*pos];
        if ch == quote {
            *pos += 1;
            break;
        }
        if ch != b'\\' {
            out.push(ch);
            *pos += 1;
            continue;
        }
        *pos += 1;
        if *pos >= bytes.len() {
            break;
        }
        let esc = bytes[*pos];
        *pos += 1;
        match esc {
            b'"' => out.push(b'"'),
            b'\'' => out.push(b'\''),
            b'\\' => out.push(b'\\'),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'a' => out.push(0x07),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'v' => out.push(0x0b),
            b'x' => {
                if *pos + 1 < bytes.len()
                    && let (Some(hi), Some(lo)) = (hex_val(bytes[*pos]), hex_val(bytes[*pos + 1]))
                {
                    out.push((hi << 4) | lo);
                    *pos += 2;
                }
            }
            b'0'..=b'7' => {
                let mut val = esc - b'0';
                for _ in 0..2 {
                    if *pos < bytes.len() && (b'0'..=b'7').contains(&bytes[*pos]) {
                        val = val.wrapping_mul(8).wrapping_add(bytes[*pos] - b'0');
                        *pos += 1;
                    } else {
                        break;
                    }
                }
                out.push(val);
            }
            other => out.push(other),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_proto_timestamp_block(block: &str) -> Option<u64> {
    let bytes = block.as_bytes();
    let mut pos = 0;
    let mut seconds: Option<i64> = None;
    let mut nanos: i64 = 0;
    while pos < bytes.len() {
        skip_ws_and_comments(bytes, &mut pos);
        let Some(field) = read_ident(bytes, &mut pos) else {
            if pos < bytes.len() {
                pos += 1;
            }
            continue;
        };
        skip_ws_and_comments(bytes, &mut pos);
        if pos < bytes.len() && bytes[pos] == b':' {
            pos += 1;
            skip_ws_and_comments(bytes, &mut pos);
        }
        let val = read_bare_token(bytes, &mut pos);
        if field == "seconds" {
            seconds = val.parse().ok();
        } else if field == "nanos" {
            nanos = val.parse().unwrap_or(0);
        }
    }
    let secs = seconds?;
    let total_ms = secs.checked_mul(1_000)?.checked_add(nanos / 1_000_000)?;
    u64::try_from(total_ms).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pbtxt_with_octal_utf8_and_timestamp() {
        let raw = r#"title:"Fix \342\200\234auth\342\200\235"  last_user_view_time:{seconds:1796883981  nanos:906000000}  plan_execute:true  archived:false"#;
        let parsed = parse_annotation_pbtxt(raw);
        assert_eq!(parsed.title.as_deref(), Some("Fix “auth”"));
        assert!(parsed.plan_execute);
        assert!(!parsed.archived);
        assert_eq!(parsed.last_user_view_ms, Some(1_796_883_981_906));
    }

    #[test]
    fn parses_pbtxt_without_colons_and_ignores_nested_titles() {
        let raw = r#"nested { title: "ignored" } title: "Real Title" archived: true"#;
        let parsed = parse_annotation_pbtxt(raw);
        assert_eq!(parsed.title.as_deref(), Some("Real Title"));
        assert!(parsed.archived);
    }
}
