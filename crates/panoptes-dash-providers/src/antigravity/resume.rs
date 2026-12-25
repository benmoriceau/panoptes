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

use super::AGENT_ID;
use super::discovery::{AppDir, is_lock_held, is_valid_session_id, transcript_path};
use super::snapshot::Surface;
use panoptes_dash_core::error::ResumeSessionError;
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
    let id = session.session_id.as_str();
    // A leading dash could be read as an `agy` flag; real conversation ids are UUIDs.
    if session.agent_id != AGENT_ID || !is_valid_session_id(id) || id.starts_with('-') {
        return Err(ResumeSessionError::NotFound);
    }
    if session.status.is_open() {
        return Err(ResumeSessionError::StillOpen);
    }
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
        if app_dirs
            .iter()
            .any(|dir| is_lock_held(&presence_lock_path(&dir.path, parent_id)))
        {
            return Err(ResumeSessionError::StillOpen);
        }
        return Err(ResumeSessionError::NotResumable(
            SUBAGENT_RESUME_REFUSAL.into(),
        ));
    }
    if app_dirs
        .iter()
        .any(|dir| is_lock_held(&presence_lock_path(&dir.path, id)))
    {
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

/// The `agy` arguments that resume conversation `session_id` (optionally with `model`), each as
/// a single `--flag=value` argument so neither value can be read as a separate flag.
pub(super) fn resume_args(session_id: &str, model: Option<&str>) -> Vec<String> {
    let mut args = vec![format!("--conversation={session_id}")];
    if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
        args.push(format!("--model={model}"));
    }
    args
}

fn presence_lock_path(app_dir: &Path, session_id: &str) -> PathBuf {
    app_dir.join("presence").join(format!("{session_id}.lock"))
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
    use crate::antigravity::test_support::{AntigravityHome, session_snapshot};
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
    fn resume_args_keep_the_id_attached_to_its_flag() {
        assert_eq!(resume_args(ID, None), [format!("--conversation={ID}")]);
        assert_eq!(
            resume_args(ID, Some("gemini-4-neon-high")),
            [
                format!("--conversation={ID}"),
                "--model=gemini-4-neon-high".into()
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
}
