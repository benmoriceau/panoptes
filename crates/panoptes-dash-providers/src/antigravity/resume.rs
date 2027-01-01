//! Resume-time re-verification for Antigravity sessions.
//!
//! A closed Antigravity CLI (`agy`) conversation is resumed by running
//! `agy --conversation=<id>` in a new terminal tab. Before anything is launched, the session
//! is checked again on disk:
//! - it must be a CLI conversation: Antigravity IDE conversations are resumed from the IDE;
//! - no presence lock for it may be held: a held lock means an `agy` or IDE process has the
//!   conversation open again, and a second one must not be started on it;
//! - its conversation store (`conversations/<id>.db` or `.pb`) or its transcript must still
//!   exist in one of the `<appDataDir>` roots.
//!
//! A live conversation passes the same checks before `agy` is stopped to restart it, except
//! that the process about to be stopped may still hold its lock ([`verify_restart_target`]).

use super::AGENT_ID;
use super::discovery::{
    AppDir, is_lock_held, is_valid_session_id, query_lock_owners, transcript_path,
};
use super::models::model_args;
use super::snapshot::Surface;
use panoptes_dash_core::adapter::ReopenOptions;
use panoptes_dash_core::error::{ResumeSessionError, StartSessionError};
use panoptes_dash_core::provider_support::add_dir_args;
use panoptes_dash_core::terminal::CommandRunner;
use panoptes_dash_protocol::SessionSnapshot;
use std::path::{Path, PathBuf};

const IDE_RESUME_REFUSAL: &str = "only Antigravity CLI (agy) conversations can be resumed from \
                                  the dashboard; reopen Antigravity IDE conversations in the IDE";

const SUBAGENT_RESUME_REFUSAL: &str = "subagent conversations cannot be resumed directly";

const MISSING_CONVERSATION: &str = "the conversation is no longer on disk";

/// Checks that `session` is a closed Antigravity CLI conversation that `agy` can resume now.
pub(super) fn verify_resume_target(
    app_dirs: &[AppDir],
    session: &SessionSnapshot,
) -> Result<(), ResumeSessionError> {
    verify_identity(session)?;
    if session.status.is_open() {
        return Err(ResumeSessionError::StillOpen);
    }
    verify_conversation(app_dirs, session, |id| {
        Ok(!held_locks(app_dirs, id).is_empty())
    })
}

/// Checks that `agy` could reopen the live `session` once its verified process `stopping` has
/// been stopped: as [`verify_resume_target`], but `stopping` may hold its presence locks.
/// Nothing is stopped here; [`verify_resume_target`] decides again afterwards.
///
/// # Errors
/// As [`verify_resume_target`], or [`ResumeSessionError::NotResumable`] when the owner of a
/// held lock cannot be told.
pub(super) fn verify_restart_target(
    app_dirs: &[AppDir],
    runner: &dyn CommandRunner,
    session: &SessionSnapshot,
    stopping: u32,
) -> Result<(), ResumeSessionError> {
    verify_identity(session)?;
    verify_conversation(app_dirs, session, |id| {
        let held = held_locks(app_dirs, id);
        let owners = query_lock_owners(runner, &held).map_err(|err| {
            ResumeSessionError::NotResumable(format!("cannot verify presence lock owner: {err}"))
        })?;
        Ok(held.iter().any(|lock| owners.get(lock) != Some(&stopping)))
    })
}

fn verify_identity(session: &SessionSnapshot) -> Result<(), ResumeSessionError> {
    let id = session.session_id.as_str();
    // A leading dash could be read as an `agy` flag; real conversation ids are UUIDs.
    if session.agent_id != AGENT_ID || !is_valid_session_id(id) || id.starts_with('-') {
        return Err(ResumeSessionError::NotFound);
    }
    Ok(())
}

/// The checks shared by resuming and restarting. `is_open` tells whether a process that must
/// not have the conversation of a given id open does.
fn verify_conversation(
    app_dirs: &[AppDir],
    session: &SessionSnapshot,
    is_open: impl Fn(&str) -> Result<bool, ResumeSessionError>,
) -> Result<(), ResumeSessionError> {
    let id = session.session_id.as_str();
    let surface = session.metadata.get("surface").and_then(|v| v.as_str());
    if surface != Some(Surface::Cli.surface_slug()) {
        return Err(ResumeSessionError::NotResumable(IDE_RESUME_REFUSAL.into()));
    }
    if let Some(parent_id) = session
        .metadata
        .get("parent_session_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if is_open(parent_id)? {
            return Err(ResumeSessionError::StillOpen);
        }
        return Err(ResumeSessionError::NotResumable(
            SUBAGENT_RESUME_REFUSAL.into(),
        ));
    }
    if is_open(id)? {
        return Err(ResumeSessionError::StillOpen);
    }
    if !app_dirs
        .iter()
        .any(|dir| conversation_on_disk(&dir.path, id))
    {
        return Err(ResumeSessionError::NotResumable(
            MISSING_CONVERSATION.into(),
        ));
    }
    Ok(())
}

/// The `agy` arguments that resume conversation `session_id` in `dir` with `reopen`, each as a
/// single `--flag=value` argument so no value can be read as a separate flag. A rule against
/// sub-agents needs no argument: it is in the conversation's first prompt.
///
/// # Errors
/// [`StartSessionError::InvalidContextFile`] for a path with control characters.
pub(super) fn resume_args(
    session_id: &str,
    dir: &Path,
    reopen: &ReopenOptions,
) -> Result<Vec<String>, StartSessionError> {
    let mut args = vec![format!("--conversation={session_id}")];
    args.extend(model_args(&reopen.model));
    args.extend(add_dir_args(&reopen.context_files, dir)?);
    Ok(args)
}

/// The presence locks of conversation `session_id` that a process holds, in any `<appDataDir>`.
fn held_locks(app_dirs: &[AppDir], session_id: &str) -> Vec<PathBuf> {
    app_dirs
        .iter()
        .map(|dir| dir.path.join("presence").join(format!("{session_id}.lock")))
        .filter(|lock| is_lock_held(lock))
        .collect()
}

fn conversation_on_disk(app_dir: &Path, session_id: &str) -> bool {
    let store = app_dir.join("conversations");
    ["db", "pb"]
        .iter()
        .any(|ext| store.join(format!("{session_id}.{ext}")).is_file())
        || transcript_path(app_dir, session_id).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::antigravity::discovery::AppDirKind;
    use crate::antigravity::test_support::{
        AntigravityHome, OTHER_LIVE_PID, live_pid, lsof_output, session_snapshot,
    };
    use panoptes_dash_core::adapter::ModelChoice;
    use panoptes_dash_core::terminal::testing::FakeRunner;
    use panoptes_dash_protocol::SessionStatus;
    use serde_json::{Value, json};
    use std::fs;

    const ID: &str = "4f0c2a8e-1111-4222-8333-944455556666";

    fn closed(surface: &str) -> SessionSnapshot {
        let mut session = SessionSnapshot {
            status: SessionStatus::Close,
            ..session_snapshot(ID, None)
        };
        session
            .metadata
            .insert("surface".into(), Value::String(surface.into()));
        session
    }

    fn app_dirs(home: &AntigravityHome) -> Vec<AppDir> {
        vec![
            AppDir {
                kind: AppDirKind::Unified,
                path: home.app_dir("antigravity"),
            },
            AppDir {
                kind: AppDirKind::Cli,
                path: home.app_dir("antigravity-cli"),
            },
        ]
    }

    fn write_store(home: &AntigravityHome, app_dir: &str, file: &str) {
        let dir = home.app_dir(app_dir).join("conversations");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(file), b"store").unwrap();
    }

    #[test]
    fn a_cli_conversation_with_its_store_on_disk_can_be_resumed() {
        let home = AntigravityHome::new();
        write_store(&home, "antigravity-cli", &format!("{ID}.db"));
        assert_eq!(
            verify_resume_target(&app_dirs(&home), &closed("cli")),
            Ok(())
        );
    }

    #[test]
    fn a_protobuf_store_or_a_transcript_is_enough() {
        let home = AntigravityHome::new();
        write_store(&home, "antigravity", &format!("{ID}.pb"));
        assert_eq!(
            verify_resume_target(&app_dirs(&home), &closed("cli")),
            Ok(())
        );

        let home = AntigravityHome::new();
        home.write_transcript("antigravity-cli", ID, &[json!({ "type": "USER_INPUT" })]);
        assert_eq!(
            verify_resume_target(&app_dirs(&home), &closed("cli")),
            Ok(())
        );
    }

    #[test]
    fn an_ide_conversation_is_not_resumable() {
        let home = AntigravityHome::new();
        write_store(&home, "antigravity", &format!("{ID}.pb"));
        let err = verify_resume_target(&app_dirs(&home), &closed("ide")).unwrap_err();
        assert!(
            matches!(&err, ResumeSessionError::NotResumable(reason) if reason.contains("IDE")),
            "{err:?}"
        );
    }

    #[test]
    fn a_session_without_a_surface_is_not_resumable() {
        let home = AntigravityHome::new();
        write_store(&home, "antigravity-cli", &format!("{ID}.db"));
        let mut session = closed("cli");
        session.metadata.clear();
        assert!(matches!(
            verify_resume_target(&app_dirs(&home), &session),
            Err(ResumeSessionError::NotResumable(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_conversation_whose_presence_lock_is_held_again_is_still_open() {
        let home = AntigravityHome::new();
        write_store(&home, "antigravity-cli", &format!("{ID}.db"));
        let _lock = home.hold_lock("antigravity-cli", ID);
        assert_eq!(
            verify_resume_target(&app_dirs(&home), &closed("cli")),
            Err(ResumeSessionError::StillOpen)
        );
    }

    #[test]
    fn a_stale_unlocked_presence_file_does_not_block_resuming() {
        let home = AntigravityHome::new();
        write_store(&home, "antigravity-cli", &format!("{ID}.db"));
        home.write_lock_file("antigravity-cli", ID);
        assert_eq!(
            verify_resume_target(&app_dirs(&home), &closed("cli")),
            Ok(())
        );
    }

    #[test]
    fn a_conversation_deleted_from_disk_is_not_resumable() {
        let home = AntigravityHome::new();
        write_store(&home, "antigravity-cli", "another-conversation.db");
        assert_eq!(
            verify_resume_target(&app_dirs(&home), &closed("cli")),
            Err(ResumeSessionError::NotResumable(
                MISSING_CONVERSATION.into()
            ))
        );
    }

    #[test]
    fn foreign_or_unsafe_session_ids_are_not_found() {
        let home = AntigravityHome::new();
        let dirs = app_dirs(&home);
        let foreign = SessionSnapshot {
            agent_id: "other-agent".into(),
            ..closed("cli")
        };
        assert_eq!(
            verify_resume_target(&dirs, &foreign),
            Err(ResumeSessionError::NotFound)
        );
        for id in ["", "..", "../escape", "--dangerously-skip-permissions"] {
            let session = SessionSnapshot {
                session_id: id.into(),
                ..closed("cli")
            };
            assert_eq!(
                verify_resume_target(&dirs, &session),
                Err(ResumeSessionError::NotFound),
                "{id:?}"
            );
        }
    }

    #[test]
    fn resume_args_restore_the_folders_and_need_nothing_for_the_rule() {
        let root = tempfile::TempDir::new().unwrap();
        let (docs, work) = (root.path().join("docs"), root.path().join("work"));
        for (dir, file) in [(&docs, "a.md"), (&work, "b.md")] {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join(file), "").unwrap();
        }
        let reopen = ReopenOptions {
            allow_subagents: Some(false),
            context_files: vec![
                docs.join("a.md").display().to_string(),
                work.join("b.md").display().to_string(),
            ],
            ..ReopenOptions::default()
        };
        let add_dir = format!("--add-dir={}", docs.display());
        assert_eq!(
            resume_args(ID, &work, &reopen).unwrap(),
            [format!("--conversation={ID}"), add_dir]
        );
    }

    #[test]
    fn resume_args_keep_the_id_attached_to_its_flag() {
        assert_eq!(
            resume_args(ID, Path::new("/work"), &ReopenOptions::default()).unwrap(),
            [format!("--conversation={ID}")]
        );
        assert_eq!(
            resume_args(
                ID,
                Path::new("/work"),
                &ModelChoice::new(Some("gemini-4-neon"), Some("high")).into()
            )
            .unwrap(),
            [
                format!("--conversation={ID}"),
                "--model=gemini-4-neon".into(),
                "--effort=high".into()
            ]
        );
    }

    #[test]
    fn a_subagent_conversation_is_not_resumable() {
        let home = AntigravityHome::new();
        write_store(&home, "antigravity-cli", &format!("{ID}.db"));
        let mut child = closed("cli");
        child
            .metadata
            .insert("parent_session_id".into(), Value::String("parent-1".into()));
        let err = verify_resume_target(&app_dirs(&home), &child).unwrap_err();
        assert!(
            matches!(&err, ResumeSessionError::NotResumable(reason) if reason.contains("subagent")),
            "{err:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_subagent_whose_parent_lock_is_held_is_still_open() {
        let home = AntigravityHome::new();
        write_store(&home, "antigravity-cli", &format!("{ID}.db"));
        let _parent_lock = home.hold_lock("antigravity-cli", "parent-1");
        let mut child = closed("cli");
        child
            .metadata
            .insert("parent_session_id".into(), Value::String("parent-1".into()));
        assert_eq!(
            verify_resume_target(&app_dirs(&home), &child),
            Err(ResumeSessionError::StillOpen)
        );
    }

    #[test]
    fn an_open_session_is_still_open_even_without_a_lock() {
        let home = AntigravityHome::new();
        write_store(&home, "antigravity-cli", &format!("{ID}.db"));
        let open = SessionSnapshot {
            status: SessionStatus::Working,
            ..closed("cli")
        };
        assert_eq!(
            verify_resume_target(&app_dirs(&home), &open),
            Err(ResumeSessionError::StillOpen)
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_the_process_being_stopped_may_hold_the_lock_of_a_conversation_to_restart() {
        let home = AntigravityHome::new();
        write_store(&home, "antigravity-cli", &format!("{ID}.db"));
        let lock = home.hold_lock("antigravity-cli", ID);
        let open = SessionSnapshot {
            status: SessionStatus::Idle,
            ..closed("cli")
        };
        let verify = |runner: FakeRunner| {
            verify_restart_target(&app_dirs(&home), &runner, &open, live_pid())
        };
        let owned_by =
            |pid| FakeRunner::new().on_program("lsof", lsof_output(&[(pid, &lock.path)]));

        assert_eq!(verify(owned_by(live_pid())), Ok(()));
        assert_eq!(
            verify(owned_by(OTHER_LIVE_PID)),
            Err(ResumeSessionError::StillOpen)
        );
        assert!(matches!(
            verify(FakeRunner::new().on_program_err("lsof", FakeRunner::timeout)),
            Err(ResumeSessionError::NotResumable(reason)) if reason.contains("lock owner")
        ));
    }
}
