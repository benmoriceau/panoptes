//! Tests of what [`ClaudeCache`] keeps between polls, and what it forgets.

use super::*;
use crate::claude::test_support::{ClaudeHome, PidJson, append_line, live_pid, set_mtime};
use crate::transcript_cache::KEEP_UNUSED_POLLS;
use serde_json::{Value, json};
use std::time::{Duration, SystemTime};

const RECENT: PollContext = PollContext { recent_hours: 24 };

const PROJECT: &str = "-work-app";

fn state(home: &ClaudeHome) -> ClaudeState {
    ClaudeState::new(home.path().to_path_buf(), home.env())
}

fn poll(state: &ClaudeState) -> Vec<SessionSnapshot> {
    state.poll_sessions(RECENT, state.now_ms()).unwrap()
}

/// Polls sessions and links, as the engine does every tick.
fn tick(state: &ClaudeState) -> Vec<SessionSnapshot> {
    let sessions = poll(state);
    state.poll_links(&sessions);
    sessions
}

fn title_of(sessions: &[SessionSnapshot], session_id: &str) -> String {
    sessions
        .iter()
        .find(|s| s.session_id == session_id)
        .unwrap_or_else(|| panic!("session {session_id} not listed"))
        .title
        .clone()
}

fn user_line(session_id: &str, text: &str) -> Value {
    json!({
        "type": "user",
        "sessionId": session_id,
        "cwd": "/work/app",
        "message": { "role": "user", "content": text },
    })
}

fn write_session(home: &ClaudeHome, session_id: &str, prompt: &str) -> PathBuf {
    let jsonl = format!("{}\n", user_line(session_id, prompt));
    home.write_transcript(PROJECT, session_id, &jsonl)
}

/// Replaces `from` by `to`, of the same length, without changing the file's size or date: only
/// a reader starting over from the beginning of the file notices.
fn rewrite_unnoticed(path: &Path, from: &str, to: &str) {
    assert_eq!(from.len(), to.len());
    let modified = fs::metadata(path).unwrap().modified().unwrap();
    let body = fs::read_to_string(path).unwrap();
    assert!(body.contains(from));
    fs::write(path, body.replace(from, to)).unwrap();
    set_mtime(path, modified);
}

fn age(path: &Path, hours: u64) {
    set_mtime(path, SystemTime::now() - Duration::from_secs(hours * 3_600));
}

#[test]
fn deleted_sessions_leave_nothing_in_the_cache() {
    let home = ClaudeHome::new();
    let paths: Vec<PathBuf> = (0..50)
        .map(|i| write_session(&home, &format!("s{i}"), "Fix the build"))
        .collect();
    let state = state(&home);
    let sessions = tick(&state);
    assert_eq!(sessions.len(), 50);
    for session in &sessions {
        assert_eq!(
            state
                .conversation(&session.session_id)
                .unwrap()
                .messages
                .len(),
            1
        );
    }
    assert_eq!(state.lock_cache().transcripts.len(), 50);

    for path in &paths {
        fs::remove_file(path).unwrap();
    }

    assert!(tick(&state).is_empty());
    let cache = state.lock_cache();
    assert_eq!(cache.transcripts.len(), 0);
    assert_eq!(cache.conversations.len(), 0);
    assert_eq!(cache.session_paths.len(), 0);
}

#[test]
fn sessions_in_use_are_read_incrementally_however_old() {
    let home = ClaudeHome::new();
    home.write_pid_file(&PidJson::new(live_pid(), "live").set("cwd", "/work/app"));
    let live = write_session(&home, "live", "Old live title");
    let subagent = home.write_transcript(
        "-work-app/live/subagents",
        "agent-1",
        &format!(
            "{}\n",
            json!({
                "type": "assistant",
                "isSidechain": true,
                "message": {
                    "id": "m1", "role": "assistant", "model": "claude-sonnet-4-5",
                    "usage": { "input_tokens": 100, "output_tokens": 1 },
                },
            })
        ),
    );
    let closed = write_session(&home, "closed", "Old closed title");
    // A session can stay open and idle for longer than the history window.
    age(&live, 48);
    age(&subagent, 48);
    let state = state(&home);
    for _ in 0..KEEP_UNUSED_POLLS * 2 {
        tick(&state);
    }

    rewrite_unnoticed(&live, "Old live", "New live");
    rewrite_unnoticed(&subagent, ":100,", ":999,");
    rewrite_unnoticed(&closed, "Old closed", "New closed");

    let sessions = tick(&state);
    assert_eq!(title_of(&sessions, "live"), "Old live title");
    assert_eq!(title_of(&sessions, "closed"), "Old closed title");
    let live = sessions.iter().find(|s| s.session_id == "live").unwrap();
    assert_eq!(live.usage.as_ref().unwrap().input_tokens, 100);
    assert_eq!(state.lock_cache().transcripts.len(), 3);
}

/// A resumed session can be written to a new file whose first lines still name the old one. Its
/// links are then read from the old file, which no session poll looks at.
#[test]
fn a_transcript_only_links_use_is_read_incrementally() {
    let home = ClaudeHome::new();
    let original = write_session(&home, "original", "Fix the build");
    age(&original, 48);
    home.write_transcript(
        PROJECT,
        "continued",
        &format!("{}\n", user_line("original", "Fix the build")),
    );
    let state = state(&home);
    for _ in 0..KEEP_UNUSED_POLLS * 2 {
        assert_eq!(tick(&state)[0].session_id, "original");
    }

    rewrite_unnoticed(&original, "Fix the build", "Fix the tests");
    tick(&state);

    let cache = state.lock_cache();
    let titles = &cache.transcripts.get(&original).unwrap().titles;
    assert_eq!(titles.first_user_prompt.as_deref(), Some("Fix the build"));
}

#[test]
fn a_session_that_left_the_history_window_is_dropped() {
    let home = ClaudeHome::new();
    let aged = write_session(&home, "aged", "Old");
    write_session(&home, "recent", "New");
    let state = state(&home);
    assert_eq!(tick(&state).len(), 2);

    age(&aged, 48);
    for _ in 0..KEEP_UNUSED_POLLS {
        assert_eq!(tick(&state).len(), 1);
    }

    let cache = state.lock_cache();
    assert!(cache.transcripts.get(&aged).is_none());
    assert_eq!(cache.transcripts.len(), 1);
    // It can still be opened, so it stays indexed.
    assert_eq!(cache.session_paths.len(), 2);
}

#[test]
fn a_failed_listing_keeps_the_cache() {
    let home = ClaudeHome::new();
    let path = write_session(&home, "s1", "Old title");
    let state = state(&home);
    tick(&state);
    state.conversation("s1").unwrap();

    let projects = home.path().join("projects");
    let aside = home.path().join("projects.aside");
    fs::rename(&projects, &aside).unwrap();
    fs::write(&projects, "not a directory").unwrap();
    assert!(state.poll_sessions(RECENT, state.now_ms()).is_err());
    fs::remove_file(&projects).unwrap();
    fs::rename(&aside, &projects).unwrap();

    rewrite_unnoticed(&path, "Old", "New");
    assert_eq!(title_of(&tick(&state), "s1"), "Old title");
    assert_eq!(
        state.conversation("s1").unwrap().messages[0].content,
        "Old title"
    );
}

#[cfg(unix)]
#[test]
fn a_project_directory_that_cannot_be_listed_keeps_its_part_of_the_cache() {
    use std::os::unix::fs::PermissionsExt;

    let home = ClaudeHome::new();
    let path = write_session(&home, "s1", "Old title");
    let state = state(&home);
    tick(&state);
    state.conversation("s1").unwrap();
    state
        .lock_cache()
        .known_peer_names
        .insert("s1".into(), "peer".into());

    let project = path.parent().unwrap();
    let set_mode = |mode| fs::set_permissions(project, fs::Permissions::from_mode(mode)).unwrap();
    set_mode(0o000);
    tick(&state);
    set_mode(0o755);

    rewrite_unnoticed(&path, "Old", "New");
    let sessions = tick(&state);
    assert_eq!(title_of(&sessions, "s1"), "Old title");
    assert_eq!(sessions[0].peer_name.as_deref(), Some("peer"));
    assert_eq!(
        state.conversation("s1").unwrap().messages[0].content,
        "Old title"
    );
}

#[test]
fn a_transcript_moved_to_another_project_is_found_by_the_next_poll() {
    let home = ClaudeHome::new();
    let path = write_session(&home, "s1", "Title");
    let state = state(&home);
    tick(&state);

    let moved = home.write_transcript("-work-other", "s1", &fs::read_to_string(&path).unwrap());
    fs::remove_file(&path).unwrap();
    tick(&state);

    let cache = state.lock_cache();
    assert_eq!(cache.session_paths.get("s1"), Some(&moved));
    assert_eq!(cache.transcripts.len(), 1);
}

#[test]
fn a_peer_name_lives_as_long_as_its_session_can_be_listed() {
    let home = ClaudeHome::new();
    let path = write_session(&home, "s1", "Title");
    let pid_file = PidJson::new(live_pid(), "s1").set("name", "peer-1");
    home.write_pid_file(&pid_file);
    let state = state(&home);
    tick(&state);

    // Closed: the name is not in the transcript the session is now listed from.
    fs::remove_file(home.sessions_dir().join(format!("{}.json", live_pid()))).unwrap();
    assert_eq!(tick(&state)[0].peer_name.as_deref(), Some("peer-1"));

    // Out of the history window, then active again.
    age(&path, 48);
    assert!(tick(&state).is_empty());
    append_line(&path, &user_line("s1", "One more thing"));
    assert_eq!(tick(&state)[0].peer_name.as_deref(), Some("peer-1"));

    fs::remove_file(&path).unwrap();
    assert!(tick(&state).is_empty());
    assert!(state.lock_cache().known_peer_names.is_empty());
}

/// The conversation on screen is loaded again at every dashboard update.
#[test]
fn a_conversation_loaded_again_shares_its_messages() {
    let home = ClaudeHome::new();
    write_session(&home, "s1", "Fix the build");
    let state = state(&home);
    let first = state.conversation("s1").unwrap().messages;

    let again = state.conversation("s1").unwrap().messages;

    assert_eq!(first[0].content, "Fix the build");
    assert!(Arc::ptr_eq(&first[0], &again[0]));
}
