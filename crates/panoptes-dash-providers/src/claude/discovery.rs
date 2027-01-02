//! Finding Claude Code sessions on disk: the live-session registry
//! (`~/.claude/sessions/<pid>.json`), process liveness, and transcript files
//! (`~/.claude/projects/<project>/<session>.jsonl`).

use panoptes_dash_core::provider_support::process::is_process_alive;
use panoptes_dash_protocol::{SessionStatus, WaitingKind};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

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
    pub spare: Option<bool>,
}

/// A session's status as derived from its pid file and process liveness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LiveStatus {
    pub status: SessionStatus,
    pub detail: Option<String>,
    pub waiting_kind: Option<WaitingKind>,
}

impl PidSessionRecord {
    /// Whether this process is not a user session: a daemon, or a pre-spawned spare.
    pub fn is_background(&self) -> bool {
        self.spare == Some(true) || matches!(self.kind.as_deref(), Some("daemon" | "daemon-worker"))
    }

    /// Maps the record's `status` to a dashboard status, given whether its process is alive.
    pub fn live_status(&self, alive: bool) -> LiveStatus {
        let status = |status, detail: Option<&str>, waiting_kind| LiveStatus {
            status,
            detail: detail.map(str::to_string),
            waiting_kind,
        };
        if !alive {
            return status(SessionStatus::Close, Some("process exited"), None);
        }
        let raw = self
            .status
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase());
        match raw.as_deref() {
            Some("busy" | "working" | "running") => status(SessionStatus::Working, None, None),
            Some("shell") => status(
                SessionStatus::Working,
                Some("shell command"),
                Some(WaitingKind::Command),
            ),
            Some("waiting" | "blocked" | "input_needed" | "waiting for input") => {
                let waiting_for = self
                    .waiting_for
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(Some("interactive confirmation"));
                status(SessionStatus::WaitingForInput, waiting_for, None)
            }
            _ => status(SessionStatus::Idle, None, None),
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

/// Reads every user-session pid file in `sessions_dir`, reusing the last good cached record
/// when a pid file is transiently malformed or unreadable while its process is still alive.
///
/// A missing directory means no live sessions. Other errors listing the directory are
/// returned. Entries whose pid file has disappeared are evicted from `cache`.
pub(super) fn read_pid_records_cached(
    sessions_dir: &Path,
    cache: &mut HashMap<PathBuf, PidSessionRecord>,
) -> io::Result<Vec<PidSessionRecord>> {
    let mut records = Vec::new();
    let mut seen = HashSet::new();
    for path in list_dir(sessions_dir)? {
        if !is_pid_session_file(&path) {
            continue;
        }
        seen.insert(path.clone());
        match read_pid_file(&path) {
            Ok(record) if record.is_background() => {
                cache.remove(&path);
            }
            Ok(record) => {
                cache.insert(path, record.clone());
                records.push(record);
            }
            Err(PidFileError::Missing) => {
                cache.remove(&path);
            }
            Err(err) => {
                tracing::debug!(path = %path.display(), %err, "pid file unreadable or malformed");
                if let Some(cached) = cache.get(&path)
                    && is_process_alive(cached.pid)
                {
                    records.push(cached.clone());
                } else {
                    cache.remove(&path);
                }
            }
        }
    }
    cache.retain(|path, _| seen.contains(path));
    Ok(records)
}

/// How many times a malformed pid file is read again, and how long apart. Claude Code rewrites
/// the file whenever its status changes, so a read can catch it half-written.
const MALFORMED_REREADS: u32 = 5;
const REREAD_DELAY: Duration = Duration::from_millis(20);

/// Whether a live process other than `except` still runs `session_id`, according to the pid
/// files in `sessions_dir`. Background processes count too: whatever runs the session, a
/// second process must not be started on it.
///
/// A missing directory means none. Pid files that vanish while we scan are skipped, and so are
/// (logged) ones that cannot be read or parsed when the process they are named after is gone.
///
/// Blocking: it can sleep for a moment, waiting for a half-written pid file.
///
/// # Errors
/// `sessions_dir` cannot be read, or a live process has a pid file that cannot be read or
/// parsed: whether it runs the session is then unknown.
pub(super) fn session_has_live_process(
    sessions_dir: &Path,
    session_id: &str,
    except: Option<u32>,
) -> io::Result<bool> {
    let mut unknown = None;
    for path in list_dir(sessions_dir)? {
        if !is_pid_session_file(&path) {
            continue;
        }
        // A dead process, or the one the caller knows about, need not be waited for.
        let pid = pid_in_name(&path).filter(|&pid| Some(pid) != except && is_process_alive(pid));
        let record = match pid {
            Some(_) => read_settled(|| read_pid_file(&path)),
            None => read_pid_file(&path),
        };
        match record {
            Ok(record)
                if record.session_id == session_id
                    && Some(record.pid) != except
                    && is_process_alive(record.pid) =>
            {
                return Ok(true);
            }
            Ok(_) | Err(PidFileError::Missing) => {}
            Err(err) if pid.is_some() => unknown = Some(unusable_pid_file(&path, &err)),
            Err(err) => {
                tracing::debug!(path = %path.display(), %err, "skipping pid file");
            }
        }
    }
    unknown.map_or(Ok(false), Err)
}

/// The PID that the pid file `path` is named after.
fn pid_in_name(path: &Path) -> Option<u32> {
    path.file_stem()?.to_str()?.parse().ok()
}

/// Calls `read` until the pid file it reads is no longer malformed, or [`MALFORMED_REREADS`]
/// more times.
fn read_settled(
    mut read: impl FnMut() -> Result<PidSessionRecord, PidFileError>,
) -> Result<PidSessionRecord, PidFileError> {
    let mut result = read();
    for _ in 0..MALFORMED_REREADS {
        if !matches!(result, Err(PidFileError::Malformed(_))) {
            break;
        }
        thread::sleep(REREAD_DELAY);
        result = read();
    }
    result
}

/// `err`, met with the pid file `path`, as an I/O error that names the file: the user may have
/// to delete it.
fn unusable_pid_file(path: &Path, err: &PidFileError) -> io::Error {
    let kind = match err {
        PidFileError::Missing => io::ErrorKind::NotFound,
        PidFileError::Unreadable(source) => source.kind(),
        PidFileError::Malformed(_) => io::ErrorKind::InvalidData,
    };
    io::Error::new(kind, format!("{}: {err}", path.display()))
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
        files.extend(children.into_iter().filter(|path| is_jsonl_file(path)));
    }
    Ok(files)
}

/// Lists subagent transcripts belonging to `session_transcript`:
/// `<session_transcript without .jsonl>/subagents/*.jsonl`, plus one nested directory level
/// if present. Missing or unreadable directories return an empty list.
pub(super) fn list_subagent_transcripts(session_transcript: &Path) -> Vec<PathBuf> {
    let subagents_dir = session_transcript.with_extension("").join("subagents");
    let entries = match list_dir(&subagents_dir) {
        Ok(entries) => entries,
        Err(err) => {
            tracing::debug!(dir = %subagents_dir.display(), %err, "skipping subagents directory");
            return Vec::new();
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        if is_jsonl_file(&entry) {
            files.push(entry);
        } else if entry.is_dir() {
            match list_dir(&entry) {
                Ok(nested) => files.extend(nested.into_iter().filter(|p| is_jsonl_file(p))),
                Err(err) => {
                    tracing::debug!(dir = %entry.display(), %err, "skipping nested subagent directory");
                }
            }
        }
    }
    files.sort();
    files
}

fn is_jsonl_file(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()) == Some("jsonl") && path.is_file()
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
            waiting_kind: None,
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
    fn shell_status_is_working_with_command_kind_and_detail() {
        assert_eq!(
            status_of(Some("shell"), None, true),
            LiveStatus {
                status: SessionStatus::Working,
                detail: Some("shell command".into()),
                waiting_kind: Some(WaitingKind::Command),
            }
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
    fn lists_subagent_transcripts_direct_and_one_nested_level() {
        let tmp = TempDir::new().unwrap();
        let parent = tmp.path().join("-Users-test-app/sess-1.jsonl");
        let sub_dir = tmp.path().join("-Users-test-app/sess-1/subagents");
        touch(&parent);
        touch(&sub_dir.join("agent-a.jsonl"));
        touch(&sub_dir.join("agent-b.jsonl"));
        touch(&sub_dir.join("notes.txt"));
        touch(&sub_dir.join("nested/agent-c.jsonl"));
        touch(&sub_dir.join("nested/too/deep.jsonl"));

        let found = list_subagent_transcripts(&parent);

        assert_eq!(
            found,
            [
                sub_dir.join("agent-a.jsonl"),
                sub_dir.join("agent-b.jsonl"),
                sub_dir.join("nested/agent-c.jsonl"),
            ]
        );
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
            read_pid_records_cached(&tmp.path().join("sessions"), &mut HashMap::new())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn listing_a_file_as_a_directory_is_an_error() {
        let tmp = TempDir::new().unwrap();
        let not_a_dir = tmp.path().join("sessions");
        fs::write(&not_a_dir, "").unwrap();
        assert!(read_pid_records_cached(&not_a_dir, &mut HashMap::new()).is_err());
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

        let records = read_pid_records_cached(dir, &mut HashMap::new()).unwrap();

        let ids: Vec<&str> = records.iter().map(|r| r.session_id.as_str()).collect();
        assert_eq!(ids, ["user"]);
    }

    #[test]
    fn malformed_pid_file_reuses_cached_record_while_process_is_alive() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        let live = std::process::id();
        let live_path = dir.join(format!("{live}.json"));
        let dead_path = dir.join("999999999.json");
        fs::write(
            &live_path,
            format!(r#"{{"pid":{live},"sessionId":"live-s"}}"#),
        )
        .unwrap();
        fs::write(&dead_path, r#"{"pid":999999999,"sessionId":"dead-s"}"#).unwrap();

        let mut cache = HashMap::new();
        let first = read_pid_records_cached(dir, &mut cache).unwrap();
        assert_eq!(first.len(), 2);

        // Both files become transiently truncated/malformed on disk.
        fs::write(&live_path, "{").unwrap();
        fs::write(&dead_path, "{").unwrap();
        let second = read_pid_records_cached(dir, &mut cache).unwrap();
        let ids: Vec<&str> = second.iter().map(|r| r.session_id.as_str()).collect();
        assert_eq!(ids, ["live-s"]);

        // Once the file is removed, the cached record is evicted too.
        fs::remove_file(&live_path).unwrap();
        let third = read_pid_records_cached(dir, &mut cache).unwrap();
        assert!(third.is_empty());
        assert!(cache.is_empty());
    }

    #[test]
    fn a_session_runs_while_any_live_process_has_its_pid_file() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        let live = std::process::id();
        fs::write(dir.join("999999998.json"), "{not-json").unwrap();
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

        assert!(session_has_live_process(dir, "bg", None).unwrap());
        assert!(!session_has_live_process(dir, "bg", Some(live)).unwrap());
        assert!(session_has_live_process(dir, "bg", Some(live + 1)).unwrap());
        assert!(!session_has_live_process(dir, "exited", None).unwrap());
        assert!(!session_has_live_process(dir, "s1", None).unwrap());
        assert!(!session_has_live_process(&dir.join("missing"), "bg", None).unwrap());
    }

    /// Whatever runs there may run the session: a second process must not be started on it.
    #[rstest]
    #[case::malformed(false)]
    #[case::unreadable(true)]
    fn a_live_process_whose_pid_file_cannot_be_used_may_run_the_session(#[case] unreadable: bool) {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        let live = std::process::id();
        let write_unusable = |pid: u32| {
            let path = dir.join(format!("{pid}.json"));
            if unreadable {
                // A directory cannot be read as a file.
                fs::create_dir(path).unwrap();
            } else {
                fs::write(path, "{").unwrap();
            }
        };

        write_unusable(999_999_999);
        assert!(!session_has_live_process(dir, "s1", None).unwrap());

        write_unusable(live);
        let err = session_has_live_process(dir, "s1", None).unwrap_err();
        assert!(err.to_string().contains(&format!("{live}.json")), "{err}");
        assert!(!session_has_live_process(dir, "s1", Some(live)).unwrap());

        // Another pid file can still settle it.
        fs::write(dir.join("1.json"), r#"{"pid":1,"sessionId":"s1"}"#).unwrap();
        assert!(session_has_live_process(dir, "s1", None).unwrap());
    }

    #[test]
    fn a_pid_file_caught_half_written_is_read_again() {
        let malformed =
            || serde_json::from_str::<PidSessionRecord>("{").map_err(PidFileError::Malformed);
        let mut reads = 0;
        let record = read_settled(|| {
            reads += 1;
            if reads < 3 {
                malformed()
            } else {
                Ok(record(None, None))
            }
        });
        assert!(record.is_ok());
        assert_eq!(reads, 3);

        let mut reads = 0;
        let record = read_settled(|| {
            reads += 1;
            malformed()
        });
        assert!(matches!(record, Err(PidFileError::Malformed(_))));
        assert_eq!(reads, 1 + MALFORMED_REREADS);

        let mut reads = 0;
        let record = read_settled(|| {
            reads += 1;
            Err(PidFileError::Missing)
        });
        assert!(matches!(record, Err(PidFileError::Missing)));
        assert_eq!(reads, 1);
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
