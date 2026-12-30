//! Tests of what [`AntigravityCache`] keeps between polls, and what it forgets.

use super::*;
use crate::antigravity::test_support::{
    AntigravityHome, NOW_MS, db_row, live_pid, lsof_output, set_mtime_ms,
};
use crate::transcript_cache::KEEP_UNUSED_POLLS;
use panoptes_dash_core::terminal::CommandOutput;
use panoptes_dash_core::terminal::testing::FakeRunner;
use serde_json::{Value, json};

const RECENT: PollContext = PollContext { recent_hours: 24 };

const APP: &str = "antigravity-cli";

/// Before the history window.
const LONG_AGO_MS: u64 = NOW_MS - 48 * MS_PER_HOUR;

fn state(home: &AntigravityHome, runner: FakeRunner) -> AntigravityState {
    AntigravityState::new(home.path().to_path_buf(), home.env(runner))
}

/// Polls sessions and links, as the engine does every tick.
fn tick(state: &AntigravityState) -> Vec<SessionSnapshot> {
    let sessions = state.poll_sessions(RECENT, state.now_ms()).unwrap();
    state.poll_links(&sessions);
    sessions
}

fn user_step(text: &str) -> Value {
    json!({
        "step_index": 0,
        "type": "USER_INPUT",
        "created_at": "2026-12-10T06:28:00Z",
        "content": format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>"),
    })
}

fn write_session(home: &AntigravityHome, id: &str, prompt: &str) -> PathBuf {
    let path = home.write_transcript(APP, id, &[user_step(prompt)]);
    set_mtime_ms(&path, NOW_MS - 1_000);
    path
}

#[test]
fn deleted_conversations_leave_nothing_in_the_cache() {
    let home = AntigravityHome::new();
    home.write_db_stub(APP);
    let ids: Vec<String> = (0..50).map(|i| format!("s{i}")).collect();
    for id in &ids {
        write_session(&home, id, "Fix the build");
        home.write_annotation(APP, id, "plan_execute: true");
    }
    let rows: Vec<Value> = ids.iter().map(|id| db_row(id, json!({}))).collect();
    let runner =
        FakeRunner::new().on_program("sqlite3", CommandOutput::ok(Value::from(rows).to_string()));
    let state = state(&home, runner);
    assert_eq!(tick(&state).len(), 50);
    for id in &ids {
        assert_eq!(state.conversation(id).unwrap().messages.len(), 1);
    }

    for entry in ["brain", "annotations"] {
        fs::remove_dir_all(home.path().join(APP).join(entry)).unwrap();
    }
    fs::remove_file(home.path().join(APP).join("conversation_summaries.db")).unwrap();

    assert!(tick(&state).is_empty());
    let cache = state.lock_cache();
    assert_eq!(cache.transcripts.len(), 0);
    assert_eq!(cache.conversations.len(), 0);
    assert_eq!(cache.session_transcripts.len(), 0);
    assert_eq!(cache.annotations.len(), 0);
    assert_eq!(cache.dbs.len(), 0);
}

/// Replaces `from` by `to`, of the same length, without changing the file's size or date: only
/// a reader starting over from the beginning of the file notices.
fn rewrite_unnoticed(path: &Path, from: &str, to: &str) {
    assert_eq!(from.len(), to.len());
    let modified = fs::metadata(path).unwrap().modified().unwrap();
    let body = fs::read_to_string(path).unwrap();
    assert!(body.contains(from));
    fs::write(path, body.replace(from, to)).unwrap();
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
}

fn title_of(sessions: &[SessionSnapshot], id: &str) -> String {
    sessions
        .iter()
        .find(|s| s.session_id == id)
        .unwrap_or_else(|| panic!("session {id} not listed"))
        .title
        .clone()
}

#[cfg(unix)]
#[test]
fn conversations_in_use_are_read_incrementally_however_old() {
    let home = AntigravityHome::new();
    // A conversation can stay open and idle for longer than the history window.
    let live = write_session(&home, "live", "Old live title");
    set_mtime_ms(&live, LONG_AGO_MS);
    let closed = write_session(&home, "closed", "Old closed title");
    let lock = home.hold_lock(APP, "live");
    let runner = FakeRunner::new()
        .on_program("lsof", lsof_output(&[(live_pid(), &lock.path)]))
        .on_program("ps", CommandOutput::ok("/usr/local/bin/agy"));
    let state = state(&home, runner);
    for _ in 0..KEEP_UNUSED_POLLS * 2 {
        tick(&state);
    }

    rewrite_unnoticed(&live, "Old live", "New live");
    rewrite_unnoticed(&closed, "Old closed", "New closed");

    let sessions = tick(&state);
    assert_eq!(title_of(&sessions, "live"), "Old live title");
    assert_eq!(title_of(&sessions, "closed"), "Old closed title");
    assert_eq!(state.lock_cache().transcripts.len(), 2);
}

#[test]
fn a_conversation_that_left_the_history_window_is_dropped() {
    let home = AntigravityHome::new();
    let aged = write_session(&home, "aged", "Old");
    write_session(&home, "recent", "New");
    let state = state(&home, FakeRunner::new());
    assert_eq!(tick(&state).len(), 2);

    set_mtime_ms(&aged, LONG_AGO_MS);
    for _ in 0..KEEP_UNUSED_POLLS {
        assert_eq!(tick(&state).len(), 1);
    }

    let cache = state.lock_cache();
    assert!(cache.transcripts.get(&aged).is_none());
    assert_eq!(cache.transcripts.len(), 1);
    // It can still be opened, so it stays indexed.
    assert_eq!(cache.session_transcripts.len(), 2);
}

#[cfg(unix)]
#[test]
fn directories_that_cannot_be_listed_keep_their_part_of_the_cache() {
    use std::os::unix::fs::PermissionsExt;

    let home = AntigravityHome::new();
    let transcript = write_session(&home, "s1", "Old prompt");
    let annotation = home.write_annotation(APP, "s1", "title: \"Old title\"");
    let state = state(&home, FakeRunner::new());
    assert_eq!(title_of(&tick(&state), "s1"), "Old title");
    state.conversation("s1").unwrap();

    let app_dir = home.app_dir(APP);
    let set_mode = |mode| {
        for dir in ["brain", "annotations"] {
            fs::set_permissions(app_dir.join(dir), fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    set_mode(0o000);
    tick(&state);
    set_mode(0o755);

    rewrite_unnoticed(&transcript, "Old", "New");
    rewrite_unnoticed(&annotation, "Old", "New");
    assert_eq!(title_of(&tick(&state), "s1"), "Old title");
    assert_eq!(
        state.conversation("s1").unwrap().messages[0].content,
        "Old prompt"
    );
    let cache = state.lock_cache();
    let titles = cache.transcripts.get(&transcript).unwrap();
    assert_eq!(titles.first_user_prompt.as_deref(), Some("Old prompt"));
}

#[test]
fn a_failed_poll_keeps_the_cache() {
    let home = AntigravityHome::new();
    let path = write_session(&home, "s1", "Old title");
    let state = state(&home, FakeRunner::new());
    tick(&state);

    let elsewhere = tempfile::TempDir::new().unwrap();
    let aside = elsewhere.path().join("aside");
    fs::rename(home.path(), &aside).unwrap();
    fs::write(home.path(), "not a directory").unwrap();
    assert!(state.poll_sessions(RECENT, state.now_ms()).is_err());
    fs::remove_file(home.path()).unwrap();
    fs::rename(&aside, home.path()).unwrap();

    rewrite_unnoticed(&path, "Old", "New");
    assert_eq!(title_of(&tick(&state), "s1"), "Old title");
}

/// The conversation on screen is loaded again at every dashboard update.
#[test]
fn a_conversation_loaded_again_shares_its_messages() {
    let home = AntigravityHome::new();
    write_session(&home, "s1", "Fix the build");
    let state = state(&home, FakeRunner::new());
    let first = state.conversation("s1").unwrap().messages;

    let again = state.conversation("s1").unwrap().messages;

    assert_eq!(first[0].content, "Fix the build");
    assert!(Arc::ptr_eq(&first[0], &again[0]));
}
