//! Discovering Antigravity directories, presence `flock` locks, `daemon/hub_*.json`
//! records, and owning processes via `lsof` and `ps`.

use panoptes_dash_core::provider_support::process::is_process_alive;
use panoptes_dash_core::terminal::{CommandRunner, CommandSpec};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) const CMD_TIMEOUT: Duration = Duration::from_secs(2);

/// Which Antigravity data directory flavor an [`AppDir`] represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AppDirKind {
    /// Unified `~/.gemini/antigravity` (used by modern IDE, App, and `agy`).
    Unified,
    /// Legacy `~/.gemini/antigravity-cli`.
    Cli,
    /// Legacy `~/.gemini/antigravity-ide`.
    Ide,
}

/// One concrete `<appDataDir>` directory on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AppDir {
    pub kind: AppDirKind,
    pub path: PathBuf,
}

/// Discovers `<appDataDir>` directories under `root_dir` (`~/.gemini` or a direct `<appDataDir>`).
///
/// A missing `root_dir` yields an empty list; a non-directory `root_dir` returns an I/O error.
pub(super) fn discover_app_dirs(root_dir: &Path) -> io::Result<Vec<AppDir>> {
    match fs::read_dir(root_dir) {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    }

    let candidates = [
        ("antigravity", AppDirKind::Unified),
        ("antigravity-cli", AppDirKind::Cli),
        ("antigravity-ide", AppDirKind::Ide),
    ];
    let mut dirs = Vec::new();
    for (name, kind) in candidates {
        let path = root_dir.join(name);
        if path.is_dir() {
            dirs.push(AppDir { kind, path });
        }
    }
    if !dirs.is_empty() {
        return Ok(dirs);
    }

    let direct_markers = [
        "conversation_summaries.db",
        "brain",
        "presence",
        "annotations",
        "daemon",
        "conversations",
    ];
    if direct_markers
        .iter()
        .any(|marker| root_dir.join(marker).exists())
    {
        let kind = match root_dir.file_name().and_then(|s| s.to_str()) {
            Some("antigravity-cli") => AppDirKind::Cli,
            Some("antigravity-ide") => AppDirKind::Ide,
            _ => AppDirKind::Unified,
        };
        dirs.push(AppDir {
            kind,
            path: root_dir.to_path_buf(),
        });
    }
    Ok(dirs)
}

/// Returns whether `id` is a safe single-component conversation identifier (no path traversal).
pub(super) fn is_valid_session_id(id: &str) -> bool {
    !id.is_empty() && id != "." && id != ".." && !id.contains(['/', '\\', '\0'])
}

/// Parses one ASCII hex digit.
pub(super) fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Live hub daemon metadata from `<appDataDir>/daemon/hub_*.json` (`csrfToken` intentionally omitted).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HubDaemonRecord {
    pub pid: u32,
    #[serde(default)]
    pub ls_version: Option<String>,
}

/// Reads `<appDataDir>/daemon/hub_*.json` entries whose `pid` is currently alive.
pub(super) fn read_live_hub_daemons(app_dir: &Path) -> Vec<HubDaemonRecord> {
    let daemon_dir = app_dir.join("daemon");
    let Ok(entries) = fs::read_dir(&daemon_dir) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if !(name.starts_with("hub_") && name.ends_with(".json")) || !path.is_file() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<HubDaemonRecord>(&raw) else {
            continue;
        };
        if is_process_alive(record.pid) {
            records.push(record);
        }
    }
    records
}

/// Lists `<appDataDir>/presence/<session_id>.lock` paths and their session IDs.
pub(super) fn list_presence_locks(app_dir: &Path) -> Vec<(String, PathBuf)> {
    let presence_dir = app_dir.join("presence");
    let Ok(entries) = fs::read_dir(&presence_dir) else {
        return Vec::new();
    };
    let mut locks = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(id) = name.strip_suffix(".lock") else {
            continue;
        };
        if is_valid_session_id(id) && path.is_file() {
            locks.push((id.to_string(), path));
        }
    }
    locks
}

/// Lists `<appDataDir>/annotations/<session_id>.pbtxt` paths and their session IDs.
pub(super) fn list_annotation_files(app_dir: &Path) -> Vec<(String, PathBuf)> {
    let dir = app_dir.join("annotations");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(id) = name.strip_suffix(".pbtxt") else {
            continue;
        };
        if is_valid_session_id(id) && path.is_file() {
            out.push((id.to_string(), path));
        }
    }
    out
}

/// Lists `<appDataDir>/brain/<session_id>/.system_generated/logs/transcript.jsonl` paths.
pub(super) fn list_brain_transcripts(app_dir: &Path) -> Vec<(String, PathBuf)> {
    let dir = app_dir.join("brain");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(id) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !is_valid_session_id(id) {
            continue;
        }
        let transcript = transcript_path(app_dir, id);
        if transcript.is_file() {
            out.push((id.to_string(), transcript));
        }
    }
    out
}

/// Returns `<appDataDir>/brain/<session_id>/.system_generated/logs/transcript.jsonl`.
pub(super) fn transcript_path(app_dir: &Path, session_id: &str) -> PathBuf {
    app_dir
        .join("brain")
        .join(session_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl")
}

/// Checks whether another process currently holds an exclusive `flock` on `path`.
#[cfg(unix)]
pub(super) fn is_lock_held(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockShared) {
        Ok(()) => {
            let _ = rustix::fs::flock(&file, rustix::fs::FlockOperation::Unlock);
            false
        }
        Err(err) => err == rustix::io::Errno::WOULDBLOCK || err == rustix::io::Errno::AGAIN,
    }
}

/// Non-Unix fallback: treats existing presence lock files as inactive.
#[cfg(not(unix))]
pub(super) fn is_lock_held(_path: &Path) -> bool {
    false
}

/// Queries `lsof -F pn -- <lock_paths...>` to find which PID owns each open presence lock.
pub(super) fn query_lock_owners(
    runner: &dyn CommandRunner,
    lock_paths: &[PathBuf],
) -> Result<HashMap<PathBuf, u32>, String> {
    if lock_paths.is_empty() {
        return Ok(HashMap::new());
    }

    let mut path_lookup: HashMap<PathBuf, PathBuf> = HashMap::new();
    for path in lock_paths {
        path_lookup.insert(path.clone(), path.clone());
        if let Ok(canon) = fs::canonicalize(path) {
            path_lookup.insert(canon, path.clone());
        }
    }

    let mut spec = CommandSpec::new("lsof")
        .args(["-F", "pn", "--"])
        .timeout(CMD_TIMEOUT);
    for path in lock_paths {
        spec = spec.arg(path.to_string_lossy().into_owned());
    }

    let output = runner.run(&spec).map_err(|err| err.to_string())?;
    // `lsof` exits 1 when at least one queried file has no open FD while still printing open
    // FDs for the other files on stdout.
    let stdout = output.stdout_text();
    let mut owners = HashMap::new();
    let mut current_pid: Option<u32> = None;
    for line in stdout.lines() {
        if let Some(pid_str) = line.strip_prefix('p') {
            current_pid = pid_str.trim().parse::<u32>().ok();
        } else if let Some(name) = line.strip_prefix('n')
            && let Some(pid) = current_pid
        {
            let name_path = Path::new(name.trim());
            let matched = path_lookup.get(name_path).cloned().or_else(|| {
                fs::canonicalize(name_path)
                    .ok()
                    .and_then(|canon| path_lookup.get(&canon).cloned())
            });
            if let Some(original) = matched {
                owners.insert(original, pid);
            }
        }
    }
    Ok(owners)
}

/// Classification of a live process owning an Antigravity presence lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProcessKind {
    AgyCli,
    AgyHub,
    Other,
    Missing,
}

/// Inspects `pid` via `hub_pids` and `ps -o args= -p <pid>` to distinguish CLI vs IDE `--hub`
/// vs an unrelated reused PID.
pub(super) fn inspect_process_kind(
    runner: &dyn CommandRunner,
    pid: u32,
    hub_pids: &HashSet<u32>,
) -> Result<ProcessKind, String> {
    if hub_pids.contains(&pid) {
        return Ok(ProcessKind::AgyHub);
    }
    let spec = CommandSpec::new("ps")
        .args(["-o", "args=", "-p", &pid.to_string()])
        .timeout(CMD_TIMEOUT);
    let output = runner.run(&spec).map_err(|err| err.to_string())?;
    if !output.success {
        return Ok(ProcessKind::Missing);
    }
    let cmdline = output.stdout_text();
    let trimmed = cmdline.trim();
    if trimmed.is_empty() {
        return Ok(ProcessKind::Missing);
    }
    Ok(classify_cmdline(trimmed))
}

/// File names of the Antigravity CLI executable, matched exactly (lower-cased).
const CLI_EXECUTABLES: &[&str] = &["agy", "agy.exe", "antigravity-cli", "antigravity-cli.exe"];

/// Classifies a `ps -o args=` command line.
///
/// Only the program part counts: the tokens before the first option, which cover an
/// executable path containing spaces and an interpreter's script. A process is the CLI only
/// when one of those tokens names a [`CLI_EXECUTABLES`] file exactly, so IDE (Electron)
/// processes, whose names also contain "antigravity", can never pass for it.
pub(super) fn classify_cmdline(cmdline: &str) -> ProcessKind {
    let tokens: Vec<String> = cmdline
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    let has_hub_flag = tokens
        .iter()
        .any(|tok| tok == "--hub" || tok.starts_with("--hub=") || tok.starts_with("--hub-port"));
    if has_hub_flag {
        return ProcessKind::AgyHub;
    }
    let program: Vec<&str> = tokens
        .iter()
        .map(String::as_str)
        .take_while(|tok| !tok.starts_with('-'))
        .collect();
    if is_ide_program(&program) {
        return ProcessKind::AgyHub;
    }
    if program
        .iter()
        .any(|tok| CLI_EXECUTABLES.contains(&file_name(tok)))
    {
        ProcessKind::AgyCli
    } else {
        ProcessKind::Other
    }
}

/// Antigravity IDE processes: anything inside an `Antigravity*.app` bundle (macOS), or the
/// `antigravity` executable (Linux, and the Windows install directory).
fn is_ide_program(program: &[&str]) -> bool {
    let joined = program.join(" ");
    joined.contains("antigravity ide")
        || joined
            .split('/')
            .any(|part| part.starts_with("antigravity") && part.ends_with(".app"))
        || program.iter().any(|tok| file_name(tok) == "antigravity")
}

/// The last path component of `token`, for `/` and `\` separators.
fn file_name(token: &str) -> &str {
    token.rsplit(['/', '\\']).next().unwrap_or(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use panoptes_dash_core::terminal::CommandOutput;
    use panoptes_dash_core::terminal::testing::FakeRunner;
    use rstest::rstest;
    use tempfile::TempDir;

    #[rstest]
    #[case::agy_cli("/Users/dev/.gemini/bin/agy --project foo", ProcessKind::AgyCli)]
    #[case::agy_hub(
        "/Users/dev/.gemini/bin/agy --hub --hub-port=61697",
        ProcessKind::AgyHub
    )]
    #[case::ide_electron(
        "/Applications/Antigravity IDE.app/Contents/MacOS/Electron",
        ProcessKind::AgyHub
    )]
    #[case::ide_helper_in_app_bundle(
        "/Applications/Antigravity.app/Contents/Frameworks/Antigravity Helper (Plugin).app/Contents/MacOS/Antigravity Helper (Plugin) --type=utility",
        ProcessKind::AgyHub
    )]
    #[case::ide_main_in_app_bundle(
        "/Applications/Antigravity.app/Contents/MacOS/Antigravity",
        ProcessKind::AgyHub
    )]
    #[case::ide_linux_binary(
        "/usr/share/antigravity/antigravity --type=zygote",
        ProcessKind::AgyHub
    )]
    #[case::agy_in_path_with_spaces(
        "/Users/Jane Doe/.gemini/bin/agy --project repo",
        ProcessKind::AgyCli
    )]
    #[case::agy_run_by_interpreter("node /opt/agy/bin/agy chat", ProcessKind::AgyCli)]
    #[case::antigravity_cli_binary("/usr/local/bin/antigravity-cli --resume", ProcessKind::AgyCli)]
    #[case::editor_opening_antigravity_file(
        "vim /Users/dev/.gemini/antigravity-cli/notes.md",
        ProcessKind::Other
    )]
    #[case::unrelated_antigravity_tool("/opt/antigravity-tools/bin/sync", ProcessKind::Other)]
    #[case::other_process("/bin/zsh -l", ProcessKind::Other)]
    fn classifies_process_cmdlines(#[case] cmdline: &str, #[case] expected: ProcessKind) {
        assert_eq!(classify_cmdline(cmdline), expected);
    }

    #[test]
    fn discover_app_dirs_supports_root_and_direct_layout() {
        let root = TempDir::new().unwrap();
        assert!(
            discover_app_dirs(&root.path().join("missing"))
                .unwrap()
                .is_empty()
        );

        let file = root.path().join("not_a_dir");
        fs::write(&file, "x").unwrap();
        assert!(discover_app_dirs(&file).is_err());

        fs::create_dir_all(root.path().join("antigravity")).unwrap();
        fs::create_dir_all(root.path().join("antigravity-cli")).unwrap();
        let found = discover_app_dirs(root.path()).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].kind, AppDirKind::Unified);
        assert_eq!(found[1].kind, AppDirKind::Cli);

        let direct = TempDir::new().unwrap();
        let direct_cli = direct.path().join("antigravity-cli");
        fs::create_dir_all(direct_cli.join("presence")).unwrap();
        let direct_found = discover_app_dirs(&direct_cli).unwrap();
        assert_eq!(direct_found.len(), 1);
        assert_eq!(direct_found[0].kind, AppDirKind::Cli);
    }

    #[test]
    fn query_lock_owners_matches_canonical_paths_even_when_lsof_exits_1() {
        let tmp = TempDir::new().unwrap();
        let lock = tmp.path().join("s1.lock");
        fs::write(&lock, b"").unwrap();
        let canon = fs::canonicalize(&lock).unwrap();

        let runner = FakeRunner::new().on_program(
            "lsof",
            CommandOutput {
                success: false,
                stdout: format!("p4242\nf12\nn{}\n", canon.display()).into_bytes(),
                stderr: Vec::new(),
            },
        );
        let owners = query_lock_owners(&runner, std::slice::from_ref(&lock)).unwrap();
        assert_eq!(owners.get(&lock), Some(&4242));
    }
}
