//! Reading Antigravity's `conversation_summaries.db` SQLite index via `CommandRunner`
//! (`sqlite3` with `PRAGMA query_only = ON`, or `python3` stdlib fallback), plus timestamp
//! and `workspace_uris` parsing.

use super::discovery::{CMD_TIMEOUT, hex_val, is_valid_session_id};
use chrono::{DateTime, NaiveDateTime};
use panoptes_dash_core::provider_support::jsonl::modified_ms;
use panoptes_dash_core::terminal::{CommandRunner, CommandSpec, RunError};
use serde::Deserialize;
use serde::de::Deserializer;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// How a `conversation_summaries` column is read.
#[derive(Debug, Clone, Copy)]
enum ColumnKind {
    /// Cast to TEXT.
    Text,
    /// Cast to a non-negative INTEGER.
    Count,
    /// Left as stored: [`deserialize_flex_bool`] accepts every SQLite type.
    Flag,
}

/// The columns read into [`DbSummaryRow`], in order.
const SUMMARY_COLUMNS: &[(&str, ColumnKind)] = &[
    ("conversation_id", ColumnKind::Text),
    ("title", ColumnKind::Text),
    ("preview", ColumnKind::Text),
    ("step_count", ColumnKind::Count),
    ("last_modified_time", ColumnKind::Text),
    ("workspace_uris", ColumnKind::Text),
    ("status", ColumnKind::Text),
    ("source", ColumnKind::Text),
    ("project_id", ColumnKind::Text),
    ("agent_name", ColumnKind::Text),
    ("parent_conversation_id", ColumnKind::Text),
    ("nesting_depth", ColumnKind::Count),
    ("not_fully_idle", ColumnKind::Flag),
    ("killed", ColumnKind::Flag),
    ("last_user_input_time", ColumnKind::Text),
    ("app_data_dir", ColumnKind::Text),
    ("group_id", ColumnKind::Text),
    ("has_waiting_steps", ColumnKind::Flag),
];

/// The select expression for `col`, or its default when the table has no such column.
///
/// SQLite is dynamically typed: a column can hold a value of any type whatever its declared
/// type (an integer in a DATETIME column, a REAL in an INTEGER one). Casting every value to
/// the type [`DbSummaryRow`] expects keeps one odd value from failing the read.
fn select_expr(col: &str, kind: ColumnKind, present: bool) -> String {
    match (kind, present) {
        (ColumnKind::Text, true) => format!("CAST(COALESCE({col}, '') AS TEXT) AS {col}"),
        (ColumnKind::Count, true) => {
            format!("MAX(CAST(COALESCE({col}, 0) AS INTEGER), 0) AS {col}")
        }
        (ColumnKind::Flag, true) => format!("COALESCE({col}, 0) AS {col}"),
        (ColumnKind::Text, false) => format!("'' AS {col}"),
        (ColumnKind::Count | ColumnKind::Flag, false) => format!("0 AS {col}"),
    }
}

/// `SELECT` over `conversation_summaries`, where `has_column` says which columns exist.
fn summary_sql(has_column: impl Fn(&str) -> bool) -> String {
    let select_list: Vec<String> = SUMMARY_COLUMNS
        .iter()
        .map(|&(col, kind)| select_expr(col, kind, has_column(col)))
        .collect();
    format!(
        "SELECT {} FROM conversation_summaries;",
        select_list.join(", ")
    )
}

/// `[column, expression if present, expression if missing]` for every column, as JSON for
/// [`PYTHON_SQLITE_READER`], so that both readers use the same expressions.
fn python_column_spec() -> String {
    let spec: Vec<serde_json::Value> = SUMMARY_COLUMNS
        .iter()
        .map(|&(col, kind)| {
            serde_json::json!([
                col,
                select_expr(col, kind, true),
                select_expr(col, kind, false)
            ])
        })
        .collect();
    serde_json::Value::from(spec).to_string()
}

const TABLE_INFO_SQL: &str = "PRAGMA table_info(conversation_summaries);";

/// Reads the table with `sys.argv[2]` from [`python_column_spec`].
const PYTHON_SQLITE_READER: &str = r#"import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1], timeout=0.1)
conn.execute("PRAGMA query_only = ON")
cols = {r[1] for r in conn.execute("PRAGMA table_info(conversation_summaries)")}
if "conversation_id" not in cols:
    print("[]")
    sys.exit(0)
spec = json.loads(sys.argv[2])
sel = ", ".join(present if c in cols else missing for c, present, missing in spec)
cur = conn.execute(f"SELECT {sel} FROM conversation_summaries")
names = [d[0] for d in cur.description]
print(json.dumps([dict(zip(names, row)) for row in cur]))"#;

/// File stamp for `conversation_summaries.db` and its `-wal` journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct DbStamp {
    pub db_len: u64,
    pub db_mtime_ms: u64,
    pub wal_len: u64,
    pub wal_mtime_ms: u64,
}

impl DbStamp {
    pub fn of(db_path: &Path) -> Self {
        let (db_len, db_mtime_ms) = file_len_mtime(db_path);
        let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
        let (wal_len, wal_mtime_ms) = file_len_mtime(&wal_path);
        Self {
            db_len,
            db_mtime_ms,
            wal_len,
            wal_mtime_ms,
        }
    }
}

fn file_len_mtime(path: &Path) -> (u64, u64) {
    match fs::metadata(path) {
        Ok(meta) => (meta.len(), modified_ms(&meta)),
        Err(_) => (0, 0),
    }
}

/// Deserialized row from `conversation_summaries`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct DbSummaryRow {
    pub conversation_id: String,
    pub title: String,
    pub preview: String,
    pub step_count: u64,
    pub last_modified_time: String,
    pub workspace_uris: String,
    pub status: String,
    pub source: String,
    pub project_id: String,
    pub agent_name: String,
    pub parent_conversation_id: String,
    pub nesting_depth: u64,
    #[serde(deserialize_with = "deserialize_flex_bool")]
    pub not_fully_idle: bool,
    #[serde(deserialize_with = "deserialize_flex_bool")]
    pub killed: bool,
    pub last_user_input_time: String,
    pub app_data_dir: String,
    pub group_id: String,
    #[serde(deserialize_with = "deserialize_flex_bool")]
    pub has_waiting_steps: bool,
}

fn deserialize_flex_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum FlexBool {
        Bool(bool),
        Int(i64),
        Float(f64),
        Str(String),
        Null,
    }
    match Option::<FlexBool>::deserialize(deserializer)? {
        Some(FlexBool::Bool(b)) => Ok(b),
        Some(FlexBool::Int(n)) => Ok(n != 0),
        Some(FlexBool::Float(n)) => Ok(n != 0.0),
        Some(FlexBool::Str(s)) => {
            let trimmed = s.trim();
            Ok(trimmed == "1" || trimmed.eq_ignore_ascii_case("true"))
        }
        Some(FlexBool::Null) | None => Ok(false),
    }
}

#[derive(Debug, Deserialize)]
struct TableInfoRow {
    name: String,
}

/// Queries `conversation_summaries` from `db_path` via `runner`, returning `None` if querying
/// fails so callers can fall back to filesystem discovery.
pub(super) fn read_summary_db(
    runner: &dyn CommandRunner,
    db_path: &Path,
) -> Option<HashMap<String, DbSummaryRow>> {
    if !db_path.is_file() {
        return Some(HashMap::new());
    }
    let db_str = db_path.to_string_lossy().into_owned();
    let spec = sqlite_json_spec(&db_str, &summary_sql(|_| true));
    match runner.run(&spec) {
        Ok(out) if out.success => parse_summary_rows(&out.stdout_text(), db_path),
        Ok(out) => {
            let stderr = out.stderr_text();
            let lower = stderr.to_ascii_lowercase();
            if lower.contains("no such column") {
                return read_summary_db_dynamic_columns(runner, &db_str, db_path);
            }
            if lower.contains("no such table") {
                return Some(HashMap::new());
            }
            if lower.contains("unknown option") {
                return read_summary_db_python(runner, &db_str, db_path);
            }
            tracing::warn!(
                path = %db_path.display(),
                %stderr,
                "sqlite3 query of conversation_summaries failed; trying python3 fallback"
            );
            read_summary_db_python(runner, &db_str, db_path)
        }
        Err(RunError::Spawn { .. }) => {
            tracing::debug!(
                path = %db_path.display(),
                "sqlite3 CLI unavailable; trying python3 fallback"
            );
            read_summary_db_python(runner, &db_str, db_path)
        }
        Err(err) => {
            tracing::warn!(
                path = %db_path.display(),
                %err,
                "cannot run sqlite3 on conversation_summaries.db; trying python3 fallback"
            );
            read_summary_db_python(runner, &db_str, db_path)
        }
    }
}

fn sqlite_json_spec(db_path: &str, sql: &str) -> CommandSpec {
    CommandSpec::new("sqlite3")
        .args([
            "-cmd",
            ".timeout 100",
            "-cmd",
            "PRAGMA query_only = ON;",
            "-json",
            db_path,
            sql,
        ])
        .timeout(CMD_TIMEOUT)
}

fn read_summary_db_dynamic_columns(
    runner: &dyn CommandRunner,
    db_str: &str,
    db_path: &Path,
) -> Option<HashMap<String, DbSummaryRow>> {
    let info_spec = sqlite_json_spec(db_str, TABLE_INFO_SQL);
    let info_out = match runner.run(&info_spec) {
        Ok(out) if out.success => out,
        Ok(out) => {
            tracing::warn!(
                path = %db_path.display(),
                stderr = %out.stderr_text(),
                "PRAGMA table_info failed on conversation_summaries.db"
            );
            return None;
        }
        Err(err) => {
            tracing::warn!(path = %db_path.display(), %err, "PRAGMA table_info error");
            return None;
        }
    };
    let stdout = info_out.stdout_text();
    if stdout.trim().is_empty() {
        return Some(HashMap::new());
    }
    let cols: HashSet<String> = match serde_json::from_str::<Vec<TableInfoRow>>(stdout.trim()) {
        Ok(rows) => rows.into_iter().map(|r| r.name).collect(),
        Err(err) => {
            tracing::warn!(path = %db_path.display(), %err, "malformed table_info JSON");
            return None;
        }
    };
    if !cols.contains("conversation_id") {
        return Some(HashMap::new());
    }
    let sql = summary_sql(|col| cols.contains(col));
    let spec = sqlite_json_spec(db_str, &sql);
    match runner.run(&spec) {
        Ok(out) if out.success => parse_summary_rows(&out.stdout_text(), db_path),
        Ok(out) => {
            tracing::warn!(
                path = %db_path.display(),
                stderr = %out.stderr_text(),
                "dynamic conversation_summaries query failed"
            );
            None
        }
        Err(err) => {
            tracing::warn!(path = %db_path.display(), %err, "dynamic query failed");
            None
        }
    }
}

fn read_summary_db_python(
    runner: &dyn CommandRunner,
    db_str: &str,
    db_path: &Path,
) -> Option<HashMap<String, DbSummaryRow>> {
    let spec = CommandSpec::new("python3")
        .args(["-c", PYTHON_SQLITE_READER, db_str, &python_column_spec()])
        .timeout(CMD_TIMEOUT);
    match runner.run(&spec) {
        Ok(out) if out.success => parse_summary_rows(&out.stdout_text(), db_path),
        Ok(out) => {
            tracing::debug!(
                path = %db_path.display(),
                stderr = %out.stderr_text(),
                "python3 sqlite fallback failed"
            );
            None
        }
        Err(err) => {
            tracing::debug!(
                path = %db_path.display(),
                %err,
                "python3 sqlite fallback unavailable"
            );
            None
        }
    }
}

fn parse_summary_rows(raw: &str, db_path: &Path) -> Option<HashMap<String, DbSummaryRow>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(HashMap::new());
    }
    let rows: Vec<serde_json::Value> = match serde_json::from_str(trimmed) {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                path = %db_path.display(),
                %err,
                "malformed JSON from conversation_summaries.db"
            );
            return None;
        }
    };
    // Rows are read one by one, so that a row the reader cannot type is skipped alone.
    let mut map = HashMap::with_capacity(rows.len());
    for value in rows {
        match DbSummaryRow::deserialize(value) {
            Ok(row) if is_valid_session_id(&row.conversation_id) => {
                map.insert(row.conversation_id.clone(), row);
            }
            Ok(_) => {}
            Err(err) => tracing::debug!(
                path = %db_path.display(),
                %err,
                "skipping a conversation_summaries row with unexpected types"
            ),
        }
    }
    Some(map)
}

/// Parses RFC 3339 or SQLite/Go space-separated timestamps into Unix epoch milliseconds.
pub(super) fn parse_timestamp_ms(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return u64::try_from(dt.timestamp_millis()).ok();
    }
    // Go `time.Time` / SQLite drivers often write `YYYY-MM-DD HH:MM:SS.ffffff+00:00`.
    let normalized = if trimmed.len() > 10 && trimmed.as_bytes()[10] == b' ' {
        let mut owned = trimmed.to_string();
        owned.replace_range(10..11, "T");
        owned
    } else {
        trimmed.to_string()
    };
    if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
        return u64::try_from(dt.timestamp_millis()).ok();
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(&normalized, fmt) {
            return u64::try_from(naive.and_utc().timestamp_millis()).ok();
        }
    }
    None
}

/// Extracts the first local workspace path from `workspace_uris` (`["file:///..."]`).
pub(super) fn parse_workspace_cwd(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let uris: Vec<String> = serde_json::from_str(trimmed).ok()?;
    for uri in uris {
        let Some(rest) = uri.strip_prefix("file://") else {
            continue;
        };
        let decoded = percent_decode(rest);
        let normalized = normalize_windows_drive_path(&decoded);
        if !normalized.is_empty() {
            return Some(normalized);
        }
    }
    None
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[idx + 1]), hex_val(bytes[idx + 2]))
        {
            out.push((hi << 4) | lo);
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn normalize_windows_drive_path(path: &str) -> String {
    let bytes = path.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        path[1..].to_string()
    } else {
        path.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_core::terminal::CommandOutput;
    use panoptes_dash_core::terminal::testing::FakeRunner;
    use rstest::rstest;
    use tempfile::TempDir;

    #[rstest]
    #[case::rfc3339("2026-12-10T06:26:57.681Z", Some(1_796_884_017_681))]
    #[case::sqlite_space_offset("2026-12-10 06:26:57.681+00:00", Some(1_796_884_017_681))]
    #[case::sqlite_naive("2026-12-10 06:26:57", Some(1_796_884_017_000))]
    #[case::empty("", None)]
    #[case::garbage("not-a-time", None)]
    fn parses_timestamp_formats(#[case] raw: &str, #[case] expected: Option<u64>) {
        assert_eq!(parse_timestamp_ms(raw), expected);
    }

    #[rstest]
    #[case::unix_uri(r#"["file:///Users/dev/my%20repo"]"#, Some("/Users/dev/my repo"))]
    #[case::win_uri(r#"["file:///C:/repo/app"]"#, Some("C:/repo/app"))]
    #[case::empty("[]", None)]
    #[case::non_file(r#"["https://example.com"]"#, None)]
    fn parses_workspace_uris(#[case] raw: &str, #[case] expected: Option<&str>) {
        assert_eq!(parse_workspace_cwd(raw).as_deref(), expected);
    }

    #[test]
    fn read_summary_db_handles_empty_output_and_fallbacks() {
        let tmp = TempDir::new().unwrap();
        let db = tmp.path().join("conversation_summaries.db");
        fs::write(&db, b"stub").unwrap();

        let empty_runner = FakeRunner::new().on_program("sqlite3", CommandOutput::ok(""));
        assert!(read_summary_db(&empty_runner, &db).unwrap().is_empty());

        let fallback_runner = FakeRunner::new()
            .on_program_err("sqlite3", FakeRunner::not_installed)
            .on_program(
                "python3",
                CommandOutput::ok(
                    r#"[{"conversation_id":"c1","title":"T1","not_fully_idle":1,"has_waiting_steps":1,"killed":"0"}]"#,
                ),
            );
        let rows = read_summary_db(&fallback_runner, &db).unwrap();
        assert_eq!(rows["c1"].title, "T1");
        assert!(rows["c1"].not_fully_idle);
        assert!(rows["c1"].has_waiting_steps);
        assert!(!rows["c1"].killed);
    }

    #[test]
    fn a_row_with_unexpected_types_does_not_hide_the_others() {
        let raw = r#"[
            {"conversation_id":"good","title":"Good","not_fully_idle":1.0},
            {"conversation_id":"odd","title":"Odd","step_count":-1,"last_modified_time":1796884140}
        ]"#;
        let rows = parse_summary_rows(raw, Path::new("conversation_summaries.db")).unwrap();
        assert_eq!(rows["good"].title, "Good");
        assert!(rows["good"].not_fully_idle);
        assert!(!rows.contains_key("odd"));
    }
}
