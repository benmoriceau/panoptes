//! Finding Claude Code sessions on disk: the live-session registry
//! (`~/.claude/sessions/<pid>.json`), process liveness, and transcript files
//! (`~/.claude/projects/<project>/<session>.jsonl`).

use panoptes_dash_core::provider_support::process::is_process_alive;
use panoptes_dash_protocol::SessionStatus;
use serde::Deserialize;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// One `~/.claude/sessions/<pid>.json` file, written by a running Claude Code process.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PidSessionRecord {
    pub pid: u32,
    pub session_id: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub started_at: Option<u64>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub entrypoint: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    /// How `name` was chosen: `user`, `auto` or `derived`.
    #[serde(default)]
    pub name_source: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub waiting_for: Option<String>,
    #[serde(default)]
    pub updated_at: Option<u64>,
    #[serde(default)]
    pub status_updated_at: Option<u64>,
    #[serde(default)]
    pub messaging_socket_path: Option<String>,
    #[serde(default)]
    pub spare: Option<bool>,
}

/// A session's status as derived from its pid file and process liveness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LiveStatus {
    pub status: SessionStatus,
    pub detail: Option<String>,
}

impl PidSessionRecord {
    /// Whether this process is not a user session: a daemon, or a pre-spawned spare.
    pub fn is_background(&self) -> bool {
        self.spare == Some(true) || matches!(self.kind.as_deref(), Some("daemon" | "daemon-worker"))
    }

    /// Maps the record's `status` to a dashboard status, given whether its process is alive.
    pub fn live_status(&self, alive: bool) -> LiveStatus {
        let status = |status, detail: Option<&str>| LiveStatus {
            status,
            detail: detail.map(str::to_string),
        };
        if !alive {
            return status(SessionStatus::Close, Some("process exited"));
        }
        let raw = self
            .status
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase());
        match raw.as_deref() {
            Some("busy" | "working" | "running") => status(SessionStatus::Working, None),
            Some("shell") => status(SessionStatus::Working, Some("shell command")),
            Some("waiting" | "blocked" | "input_needed" | "waiting for input") => {
                let waiting_for = self
                    .waiting_for
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(Some("interactive confirmation"));
                status(SessionStatus::WaitingForInput, waiting_for)
            }
            _ => status(SessionStatus::Idle, None),
        }
    }
}

/// Why a pid file could not be read.
#[derive(Debug, thiserror::Error)]
pub(super) enum PidFileError {
    /// The file does not exist (the session ended, or never registered).
    #[error("pid file not found")]
    Missing,
    /// The file exists but could not be read.
    #[error("cannot read pid file: {0}")]
    Unreadable(#[source] io::Error),
    /// The file is not a valid session record.
    #[error("malformed pid file: {0}")]
    Malformed(#[source] serde_json::Error),
}

/// Reads and parses one pid file.
pub(super) fn read_pid_file(path: &Path) -> Result<PidSessionRecord, PidFileError> {
    let raw = fs::read_to_string(path).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => PidFileError::Missing,
        _ => PidFileError::Unreadable(err),
    })?;
    serde_json::from_str(&raw).map_err(PidFileError::Malformed)
}

/// Path of the pid file of process `pid`.
pub(super) fn pid_file_path(sessions_dir: &Path, pid: u32) -> PathBuf {
    sessions_dir.join(format!("{pid}.json"))
}

/// Whether `path` is named like a pid file: `<digits>.json`.
pub(super) fn is_pid_session_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".json"))
        .is_some_and(|stem| !stem.is_empty() && stem.chars().all(|c| c.is_ascii_digit()))
}

/// Reads every user-session pid file in `sessions_dir`.
///
/// A missing directory means no live sessions. Other errors listing the directory are
/// returned. Individual files are read on a best-effort basis: Claude Code creates and
/// deletes them while we scan, so unreadable or malformed ones are skipped (and logged).
pub(super) fn read_pid_records(sessions_dir: &Path) -> io::Result<Vec<PidSessionRecord>> {
    let mut records = Vec::new();
    for path in list_dir(sessions_dir)? {
        if !is_pid_session_file(&path) {
            continue;
        }
        match read_pid_file(&path) {
            Ok(record) if record.is_background() => {}
            Ok(record) => records.push(record),
            Err(PidFileError::Missing) => {}
            Err(err) => tracing::debug!(path = %path.display(), %err, "skipping pid file"),
        }
    }
    Ok(records)
}

/// Whether a live process still runs `session_id`, according to the pid files in
/// `sessions_dir`. Background processes count too: whatever runs the session, a second
/// process must not be started on it.
///
/// A missing directory means none. Pid files that vanish or cannot be parsed while we scan
/// are skipped (and logged).
///
/// # Errors
/// `sessions_dir`, or one of its pid files, cannot be read: whether the session still runs
/// is then unknown.
pub(super) fn session_has_live_process(sessions_dir: &Path, session_id: &str) -> io::Result<bool> {
    for path in list_dir(sessions_dir)? {
        if !is_pid_session_file(&path) {
            continue;
        }
        match read_pid_file(&path) {
            Ok(record) if record.session_id == session_id && is_process_alive(record.pid) => {
                return Ok(true);
            }
            Ok(_) | Err(PidFileError::Missing) => {}
            Err(PidFileError::Unreadable(err)) => return Err(err),
            Err(err @ PidFileError::Malformed(_)) => {
                tracing::debug!(path = %path.display(), %err, "skipping pid file");
            }
        }
    }
    Ok(false)
}

/// Lists `<projects_dir>/<project>/*.jsonl` transcripts, without descending further (into
/// `<session>/subagents/`, for example).
///
/// A missing `projects_dir` means no transcripts; other errors listing it are returned.
/// Unreadable project directories are skipped (and logged).
pub(super) fn list_project_transcripts(projects_dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for project in list_dir(projects_dir)? {
        if !project.is_dir() {
            continue;
        }
        let children = match list_dir(&project) {
            Ok(children) => children,
            Err(err) => {
                tracing::debug!(dir = %project.display(), %err, "skipping project directory");
                continue;
            }
        };
        files.extend(children.into_iter().filter(|path| {
            path.extension().and_then(|e| e.to_str()) == Some("jsonl") && path.is_file()
        }));
    }
    Ok(files)
}

/// The transcript Claude Code would write for `session_id` started in `cwd`, if it exists.
pub(super) fn find_transcript_for_cwd(
    projects_dir: &Path,
    cwd: Option<&str>,
    session_id: &str,
) -> Option<PathBuf> {
    let candidate = projects_dir
        .join(encode_project_dir(cwd?))
        .join(format!("{session_id}.jsonl"));
    candidate.is_file().then_some(candidate)
}

/// Claude Code's project directory name for `cwd`: path separators become `-`.
pub(super) fn encode_project_dir(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c == '/' || c == '\\' { '-' } else { c })
        .collect()
}

/// Session id of a transcript: its file stem.
pub(super) fn transcript_session_id(path: &Path) -> Option<&str> {
    path.file_stem().and_then(|stem| stem.to_str())
}

/// Paths in `dir`; empty when `dir` does not exist. Entries that cannot be read (removed
/// while listing) are skipped.
fn list_dir(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    Ok(entries
        .filter_map(|entry| match entry {
            Ok(entry) => Some(entry.path()),
            Err(err) => {
                tracing::debug!(dir = %dir.display(), %err, "skipping directory entry");
                None
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use tempfile::TempDir;

    #[rstest]
    #[case::digits("/tmp/1234.json", true)]
    #[case::letters("/tmp/abc.json", false)]
    #[case::mixed("/tmp/12a.json", false)]
    #[case::empty_stem("/tmp/.json", false)]
    #[case::other_extension("/tmp/1234.txt", false)]
    #[case::empty_path("", false)]
    fn recognizes_pid_file_names(#[case] path: &str, #[case] expected: bool) {
        assert_eq!(is_pid_session_file(Path::new(path)), expected);
    }

    fn record(kind: Option<&str>, spare: Option<bool>) -> PidSessionRecord {
        PidSessionRecord {
            kind: kind.map(str::to_string),
            spare,
            ..PidSessionRecord::default()
        }
    }

    #[rstest]
    #[case::spare(Some("interactive"), Some(true), true)]
    #[case::daemon(Some("daemon"), None, true)]
    #[case::daemon_worker(Some("daemon-worker"), None, true)]
    #[case::interactive(Some("interactive"), Some(false), false)]
    #[case::unknown(None, None, false)]
    fn background_records(
        #[case] kind: Option<&str>,
        #[case] spare: Option<bool>,
        #[case] expected: bool,
    ) {
        assert_eq!(record(kind, spare).is_background(), expected);
    }

    fn status_of(status: Option<&str>, waiting_for: Option<&str>, alive: bool) -> LiveStatus {
        PidSessionRecord {
            status: status.map(str::to_string),
            waiting_for: waiting_for.map(str::to_string),
            ..PidSessionRecord::default()
        }
        .live_status(alive)
    }

    fn live(status: SessionStatus, detail: Option<&str>) -> LiveStatus {
        LiveStatus {
            status,
            detail: detail.map(str::to_string),
        }
    }

    #[test]
    fn dead_process_is_closed_whatever_its_status() {
        assert_eq!(
            status_of(Some("busy"), None, false),
            live(SessionStatus::Close, Some("process exited"))
        );
    }

    #[rstest]
    #[case::busy("busy")]
    #[case::working("working")]
    #[case::running("running")]
    #[case::padded_upper(" BUSY ")]
    fn working_statuses(#[case] raw: &str) {
        assert_eq!(
            status_of(Some(raw), None, true),
            live(SessionStatus::Working, None)
        );
    }

    #[test]
    fn shell_status_is_working_with_detail() {
        assert_eq!(
            status_of(Some("shell"), None, true),
            live(SessionStatus::Working, Some("shell command"))
        );
    }

    #[rstest]
    fn waiting_statuses(
        #[values("waiting", "blocked", "input_needed", "waiting for input")] raw: &str,
        #[values(
            (Some("  tool approval  "), Some("tool approval")),
            (Some("   "), Some("interactive confirmation")),
            (None, Some("interactive confirmation"))
        )]
        waiting_for: (Option<&str>, Option<&str>),
    ) {
        let (waiting_for, detail) = waiting_for;
        assert_eq!(
            status_of(Some(raw), waiting_for, true),
            live(SessionStatus::WaitingForInput, detail)
        );
    }

    #[rstest]
    #[case::idle(Some("idle"))]
    #[case::unknown(Some("other"))]
    #[case::absent(None)]
    fn other_statuses_are_idle(#[case] raw: Option<&str>) {
        assert_eq!(status_of(raw, None, true), live(SessionStatus::Idle, None));
    }

    #[test]
    fn encodes_project_directories() {
        assert_eq!(encode_project_dir("/Users/test/app"), "-Users-test-app");
        assert_eq!(encode_project_dir("C:\\proj\\app"), "C:-proj-app");
    }

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "{}\n").unwrap();
    }

    #[test]
    fn lists_only_depth_two_transcripts() {
        let tmp = TempDir::new().unwrap();
        let projects = tmp.path().join("projects");
        touch(&projects.join("top.jsonl"));
        touch(&projects.join("-Users-test-app/sess-1.jsonl"));
        touch(&projects.join("-Users-test-app/notes.txt"));
        touch(&projects.join("-Users-test-app/sess-1/subagents/sub.jsonl"));

        let found = list_project_transcripts(&projects).unwrap();

        assert_eq!(found, [projects.join("-Users-test-app/sess-1.jsonl")]);
    }

    #[test]
    fn missing_directories_list_nothing() {
        let tmp = TempDir::new().unwrap();
        assert!(
            list_project_transcripts(&tmp.path().join("projects"))
                .unwrap()
                .is_empty()
        );
        assert!(
            read_pid_records(&tmp.path().join("sessions"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn listing_a_file_as_a_directory_is_an_error() {
        let tmp = TempDir::new().unwrap();
        let not_a_dir = tmp.path().join("sessions");
        fs::write(&not_a_dir, "").unwrap();
        assert!(read_pid_records(&not_a_dir).is_err());
    }

    #[rstest]
    #[case::found(Some("/Users/test/app"), "sess-1", true)]
    #[case::other_session(Some("/Users/test/app"), "missing", false)]
    #[case::no_cwd(None, "sess-1", false)]
    fn finds_transcripts_by_cwd(
        #[case] cwd: Option<&str>,
        #[case] session_id: &str,
        #[case] expected: bool,
    ) {
        let tmp = TempDir::new().unwrap();
        touch(&tmp.path().join("-Users-test-app/sess-1.jsonl"));
        assert_eq!(
            find_transcript_for_cwd(tmp.path(), cwd, session_id).is_some(),
            expected
        );
    }

    #[test]
    fn reads_user_sessions_and_skips_everything_else() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("notes.json"), "{}").unwrap();
        fs::write(dir.join("111.json"), "{not-json").unwrap();
        fs::write(
            dir.join("222.json"),
            r#"{"pid":222,"sessionId":"daemon","kind":"daemon"}"#,
        )
        .unwrap();
        fs::write(
            dir.join("333.json"),
            r#"{"pid":333,"sessionId":"spare","spare":true}"#,
        )
        .unwrap();
        fs::write(dir.join("444.json"), r#"{"pid":444,"sessionId":"user"}"#).unwrap();

        let records = read_pid_records(dir).unwrap();

        let ids: Vec<&str> = records.iter().map(|r| r.session_id.as_str()).collect();
        assert_eq!(ids, ["user"]);
    }

    #[test]
    fn a_session_runs_while_any_live_process_has_its_pid_file() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        let live = std::process::id();
        fs::write(dir.join("1.json"), "{not-json").unwrap();
        fs::write(dir.join("notes.json"), r#"{"pid":1,"sessionId":"s1"}"#).unwrap();
        fs::write(
            dir.join("999999999.json"),
            r#"{"pid":999999999,"sessionId":"exited"}"#,
        )
        .unwrap();
        fs::write(
            dir.join(format!("{live}.json")),
            format!(r#"{{"pid":{live},"sessionId":"bg","kind":"daemon-worker"}}"#),
        )
        .unwrap();

        assert!(session_has_live_process(dir, "bg").unwrap());
        assert!(!session_has_live_process(dir, "exited").unwrap());
        assert!(!session_has_live_process(dir, "s1").unwrap());
        assert!(!session_has_live_process(&dir.join("missing"), "bg").unwrap());
    }

    #[test]
    fn classifies_pid_file_read_failures() {
        let tmp = TempDir::new().unwrap();
        let malformed = tmp.path().join("1.json");
        fs::write(&malformed, "{").unwrap();
        assert!(matches!(
            read_pid_file(&tmp.path().join("2.json")),
            Err(PidFileError::Missing)
        ));
        assert!(matches!(
            read_pid_file(&malformed),
            Err(PidFileError::Malformed(_))
        ));
    }
}
