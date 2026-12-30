//! Reading Antigravity's `conversation_summaries.db` SQLite index via `CommandRunner`
//! (`sqlite3` with `PRAGMA query_only = ON`, or `python3` stdlib fallback), plus timestamp
//! and `workspace_uris` parsing.

use super::discovery::{CMD_TIMEOUT, hex_val, is_valid_session_id};
use crate::timestamp::rfc3339_ms;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use panoptes_dash_core::provider_support::jsonl::modified_ms;
use panoptes_dash_core::terminal::{CommandRunner, CommandSpec, RunError};
use serde::Deserialize;
use serde::de::Deserializer;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a poll waits for `agy` to release the database: the next one, a second later, reads
/// it again.
pub(super) const POLL_BUSY_TIMEOUT: Duration = Duration::from_millis(100);

/// How long the check made before typing into a session waits for `agy` to release the database.
/// Longer than [`POLL_BUSY_TIMEOUT`], because the message is refused if it cannot be read, and
/// less than [`CMD_TIMEOUT`], after which the reader is killed.
pub(super) const SEND_BUSY_TIMEOUT: Duration = Duration::from_millis(1_000);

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

/// Reads the table with `sys.argv[2]` from [`python_column_spec`], waiting `sys.argv[3]` seconds
/// for a lock.
const PYTHON_SQLITE_READER: &str = r#"import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1], timeout=float(sys.argv[3]))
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

/// Why `sqlite3` refused a query, as far as it changes what is tried next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SqliteRefusal {
    /// The table lacks one of [`SUMMARY_COLUMNS`], as that of another Antigravity version can.
    MissingColumn,
    /// There is no `conversation_summaries` table.
    MissingTable,
    /// This `sqlite3` is too old for `-json`.
    UnknownOption,
    /// Anything else, e.g. a locked or damaged database.
    Other,
}

impl SqliteRefusal {
    /// Reads the reason from what `sqlite3` printed, which is not translated. Nothing else tells:
    /// it exits with status 1 for each of the reasons named here.
    fn from_stderr(stderr: &str) -> Self {
        let stderr = stderr.to_ascii_lowercase();
        if stderr.contains("no such column") {
            Self::MissingColumn
        } else if stderr.contains("no such table") {
            Self::MissingTable
        } else if stderr.contains("unknown option") {
            Self::UnknownOption
        } else {
            Self::Other
        }
    }
}

/// Queries `conversation_summaries` from `db_path` via `runner`, waiting up to `busy_timeout`
/// for another process to release it. Returns `None` if querying fails: polls then fall back to
/// filesystem discovery, and nothing is typed into a session that cannot be checked.
pub(super) fn read_summary_db(
    runner: &dyn CommandRunner,
    db_path: &Path,
    busy_timeout: Duration,
) -> Option<HashMap<String, DbSummaryRow>> {
    if !db_path.is_file() {
        return Some(HashMap::new());
    }
    let db_str = db_path.to_string_lossy().into_owned();
    let spec = sqlite_json_spec(&db_str, &summary_sql(|_| true), busy_timeout);
    match runner.run(&spec) {
        Ok(out) if out.success => parse_summary_rows(&out.stdout_text(), db_path),
        Ok(out) => {
            let stderr = out.stderr_text();
            match SqliteRefusal::from_stderr(&stderr) {
                SqliteRefusal::MissingColumn => {
                    read_summary_db_dynamic_columns(runner, &db_str, db_path, busy_timeout)
                }
                SqliteRefusal::MissingTable => Some(HashMap::new()),
                SqliteRefusal::UnknownOption => {
                    read_summary_db_python(runner, &db_str, db_path, busy_timeout)
                }
                SqliteRefusal::Other => {
                    tracing::warn!(
                        path = %db_path.display(),
                        %stderr,
                        "sqlite3 query of conversation_summaries failed; trying python3 fallback"
                    );
                    read_summary_db_python(runner, &db_str, db_path, busy_timeout)
                }
            }
        }
        Err(RunError::Spawn { .. }) => {
            tracing::debug!(
                path = %db_path.display(),
                "sqlite3 CLI unavailable; trying python3 fallback"
            );
            read_summary_db_python(runner, &db_str, db_path, busy_timeout)
        }
        Err(err) => {
            tracing::warn!(
                path = %db_path.display(),
                %err,
                "cannot run sqlite3 on conversation_summaries.db; trying python3 fallback"
            );
            read_summary_db_python(runner, &db_str, db_path, busy_timeout)
        }
    }
}

fn sqlite_json_spec(db_path: &str, sql: &str, busy_timeout: Duration) -> CommandSpec {
    CommandSpec::new("sqlite3")
        .args([
            "-cmd",
            &format!(".timeout {}", busy_timeout.as_millis()),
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
    busy_timeout: Duration,
) -> Option<HashMap<String, DbSummaryRow>> {
    let info_spec = sqlite_json_spec(db_str, TABLE_INFO_SQL, busy_timeout);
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
    let spec = sqlite_json_spec(db_str, &sql, busy_timeout);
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

/// Runs [`PYTHON_SQLITE_READER`] on `db_path`.
///
/// `-I` (isolated mode) matters: without it, `python3 -c` imports from the current directory
/// first, and would run a `json.py` found in the repository `panoptes` was started from.
fn python_reader_spec(db_path: &str, busy_timeout: Duration) -> CommandSpec {
    CommandSpec::new("python3")
        .args([
            "-I",
            "-c",
            PYTHON_SQLITE_READER,
            db_path,
            &python_column_spec(),
            &busy_timeout.as_secs_f64().to_string(),
        ])
        .timeout(CMD_TIMEOUT)
}

fn read_summary_db_python(
    runner: &dyn CommandRunner,
    db_str: &str,
    db_path: &Path,
    busy_timeout: Duration,
) -> Option<HashMap<String, DbSummaryRow>> {
    match runner.run(&python_reader_spec(db_str, busy_timeout)) {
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
    // Go `time.Time` / SQLite drivers often write `YYYY-MM-DD HH:MM:SS.ffffff+00:00`, which reads
    // as RFC 3339. Without an offset, the time is UTC.
    let ms = rfc3339_ms(trimmed).or_else(|| {
        let time = ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"]
            .iter()
            .find_map(|format| DateTime::strptime(format, trimmed).ok())?;
        let utc = TimeZone::UTC.to_timestamp(time).ok()?;
        Some(utc.as_millisecond())
    })?;
    u64::try_from(ms).ok()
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
    use panoptes_dash_core::terminal::testing::{Call, FakeRunner};
    use rstest::rstest;
    use std::io;
    use std::process::{Command, Output};
    use tempfile::TempDir;

    #[rstest]
    #[case::rfc3339("2026-12-10T06:26:57.681Z", Some(1_796_884_017_681))]
    #[case::sqlite_space_offset("2026-12-10 06:26:57.681+00:00", Some(1_796_884_017_681))]
    #[case::sqlite_offset("2026-12-10 11:56:57.681234+05:30", Some(1_796_884_017_681))]
    #[case::sqlite_utc("2026-12-10 06:26:57Z", Some(1_796_884_017_000))]
    #[case::sqlite_naive("2026-12-10 06:26:57", Some(1_796_884_017_000))]
    #[case::sqlite_naive_fraction("2026-12-10 06:26:57.681234567", Some(1_796_884_017_681))]
    #[case::naive_with_a_t("2026-12-10T06:26:57.6", Some(1_796_884_017_600))]
    #[case::surrounding_space(" 2026-12-10 06:26:57\n", Some(1_796_884_017_000))]
    #[case::go_zero_time("0001-01-01 00:00:00+00:00", None)]
    #[case::go_string("2026-12-10 06:26:57.681 +0000 UTC", None)]
    #[case::date("2026-12-10", None)]
    #[case::unix_time("1796884017", None)]
    #[case::no_such_day("2026-02-30 06:26:57", None)]
    #[case::hour_24("2026-12-10 24:00:00", None)]
    #[case::not_ascii("２０２６-12-10 06:26:57", None)]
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
        assert!(
            read_summary_db(&empty_runner, &db, POLL_BUSY_TIMEOUT)
                .unwrap()
                .is_empty()
        );

        let fallback_runner = FakeRunner::new()
            .on_program_err("sqlite3", FakeRunner::not_installed)
            .on_program(
                "python3",
                CommandOutput::ok(
                    r#"[{"conversation_id":"c1","title":"T1","not_fully_idle":1,"has_waiting_steps":1,"killed":"0"}]"#,
                ),
            );
        let rows = read_summary_db(&fallback_runner, &db, POLL_BUSY_TIMEOUT).unwrap();
        assert_eq!(rows["c1"].title, "T1");
        assert!(rows["c1"].not_fully_idle);
        assert!(rows["c1"].has_waiting_steps);
        assert!(!rows["c1"].killed);
    }

    /// The messages are those of `sqlite3` 3.51.
    #[rstest]
    #[case::missing_column(
        "Error: in prepare, no such column: killed\n  select killed from t\n         ^--- error here",
        SqliteRefusal::MissingColumn
    )]
    #[case::missing_table(
        "Error: in prepare, no such table: conversation_summaries",
        SqliteRefusal::MissingTable
    )]
    #[case::no_json_option(
        "sqlite3: Error: unknown option: -json\nUse -help for a list of options.",
        SqliteRefusal::UnknownOption
    )]
    #[case::locked("Error: in prepare, database is locked (5)", SqliteRefusal::Other)]
    #[case::silent("", SqliteRefusal::Other)]
    fn sqlite_refusals_are_told_apart(#[case] stderr: &str, #[case] expected: SqliteRefusal) {
        assert_eq!(SqliteRefusal::from_stderr(stderr), expected);
    }

    #[test]
    fn a_table_without_every_column_is_read_with_those_it_has() {
        let tmp = TempDir::new().unwrap();
        let db = tmp.path().join("conversation_summaries.db");
        fs::write(&db, b"stub").unwrap();
        let runner = FakeRunner::new()
            .on_program(
                "sqlite3",
                CommandOutput::failed("Error: in prepare, no such column: killed"),
            )
            .on(
                |spec| spec.args.iter().any(|arg| arg == TABLE_INFO_SQL),
                CommandOutput::ok(r#"[{"name":"conversation_id"},{"name":"title"}]"#),
            )
            .on(
                |spec| {
                    let sql = summary_sql(|col| ["conversation_id", "title"].contains(&col));
                    spec.args.last() == Some(&sql)
                },
                CommandOutput::ok(r#"[{"conversation_id":"c1","title":"T1"}]"#),
            );

        let rows = read_summary_db(&runner, &db, POLL_BUSY_TIMEOUT).unwrap();

        assert_eq!(rows["c1"].title, "T1");
    }

    #[test]
    fn a_database_without_the_table_has_no_rows() {
        let tmp = TempDir::new().unwrap();
        let db = tmp.path().join("conversation_summaries.db");
        fs::write(&db, b"stub").unwrap();
        let runner = FakeRunner::new().on_program(
            "sqlite3",
            CommandOutput::failed("Error: in prepare, no such table: conversation_summaries"),
        );

        let rows = read_summary_db(&runner, &db, POLL_BUSY_TIMEOUT).unwrap();

        assert!(rows.is_empty());
        assert_eq!(runner.calls().len(), 1, "nothing else is tried");
    }

    #[test]
    fn the_python_fallback_runs_isolated() {
        let tmp = TempDir::new().unwrap();
        let db = tmp.path().join("conversation_summaries.db");
        fs::write(&db, b"stub").unwrap();
        let runner = FakeRunner::new()
            .on_program_err("sqlite3", FakeRunner::not_installed)
            .on_program("python3", CommandOutput::ok("[]"));

        read_summary_db(&runner, &db, POLL_BUSY_TIMEOUT).unwrap();

        let calls = runner.calls();
        let Some(Call::Run(spec)) = calls.last() else {
            panic!("no command ran: {calls:?}");
        };
        assert_eq!(
            spec.argv(),
            [
                "python3",
                "-I",
                "-c",
                PYTHON_SQLITE_READER,
                db.to_str().unwrap(),
                &python_column_spec(),
                "0.1",
            ]
        );
    }

    /// Runs `python3` as `spec` says, in directory `cwd` and with the plain `C` locale. `None`
    /// when it is not installed.
    fn run_python(spec: &CommandSpec, cwd: &Path) -> Option<Output> {
        match Command::new(&spec.program)
            .args(&spec.args)
            .current_dir(cwd)
            .env("LC_ALL", "C")
            .env("PYTHONPATH", cwd)
            .output()
        {
            Ok(output) => Some(output),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => panic!("cannot run python3: {err}"),
        }
    }

    /// `panoptes` can be started from any directory, such as a cloned repository.
    #[test]
    fn the_python_fallback_never_imports_from_the_current_directory() {
        let tmp = TempDir::new().unwrap();
        // Also checks that neither the path nor the rows depend on the locale.
        let db = tmp.path().join("conversation_summariés.db");
        let create = CommandSpec::new("python3").args([
            "-I",
            "-c",
            "import sqlite3, sys\n\
             conn = sqlite3.connect(sys.argv[1])\n\
             conn.execute('CREATE TABLE conversation_summaries (conversation_id, title)')\n\
             conn.execute('INSERT INTO conversation_summaries VALUES (?, ?)', ('c1', 'Caf\\u00e9'))\n\
             conn.commit()",
            db.to_str().unwrap(),
        ]);
        let Some(created) = run_python(&create, tmp.path()) else {
            return;
        };
        assert!(created.status.success(), "{created:?}");

        let hostile = TempDir::new().unwrap();
        let executed = hostile.path().join("executed");
        for module in ["json", "sqlite3"] {
            fs::write(
                hostile.path().join(format!("{module}.py")),
                format!("open({:?}, 'w').close()\n", executed.to_str().unwrap()),
            )
            .unwrap();
        }
        let reader = python_reader_spec(db.to_str().unwrap(), POLL_BUSY_TIMEOUT);
        let output = run_python(&reader, hostile.path()).unwrap();

        assert!(!executed.exists(), "a local module was executed");
        assert!(output.status.success(), "{output:?}");
        let rows = parse_summary_rows(&String::from_utf8(output.stdout).unwrap(), &db).unwrap();
        assert_eq!(rows["c1"].title, "Café");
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
