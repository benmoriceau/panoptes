//! End-to-end tests that a damaged state file in the config directory is never lost.
#![cfg(unix)]

mod common;

use common::{ALPHA, Fixture, json_stdout};
use predicates::str::contains;
use std::fs;
use std::path::{Path, PathBuf};

/// `contents` written as `name` in the fixture's panoptes config directory.
fn write_state_file(fixture: &Fixture, name: &str, contents: &str) -> PathBuf {
    let plugin_dir = fixture.plugin_dir();
    let dir = plugin_dir.parent().unwrap();
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, contents).unwrap();
    path
}

/// Contents of every backup made of `path`.
fn backups(path: &Path) -> Vec<String> {
    let prefix = format!("{}.corrupt-", path.display());
    fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| p.to_string_lossy().starts_with(&prefix))
        .map(|p| fs::read_to_string(p).unwrap())
        .collect()
}

#[test]
fn commands_that_only_read_leave_a_damaged_file_in_place_and_keep_warning() {
    let fixture = Fixture::empty();
    let damaged = r#"{"groups": ["Backend",]}"#;
    let path = write_state_file(&fixture, "groups.json", damaged);

    for _ in 0..2 {
        fixture
            .cmd()
            .args(["summary", "get"])
            .assert()
            .success()
            .stderr(contains(format!("{}.corrupt-", path.display())));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), damaged);
    assert!(backups(&path).is_empty());
}

#[test]
fn setting_a_title_fails_rather_than_replacing_an_unreadable_file() {
    let fixture = Fixture::closed_sessions();
    let path = write_state_file(&fixture, "titles.json", "{}");
    // Reading a directory fails for every user, root included.
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();

    fixture
        .cmd()
        .args(["title", "set", ALPHA, "Fix login"])
        .assert()
        .failure()
        .stderr(contains("saving would lose what is in it"));
    assert!(path.is_dir());
}

#[test]
fn setting_a_title_keeps_the_damaged_titles_file() {
    let fixture = Fixture::closed_sessions();
    let damaged = r#"{"titles": {"some-agent/some-session": "Review parser",}}"#;
    let path = write_state_file(&fixture, "titles.json", damaged);

    for title in ["Fix login", "Fix logout"] {
        json_stdout(fixture.cmd().args(["title", "set", ALPHA, title, "--json"]));
    }
    assert_eq!(backups(&path), [damaged]);
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let titles: Vec<_> = saved["titles"].as_object().unwrap().values().collect();
    assert_eq!(titles, ["Fix logout"]);
}
