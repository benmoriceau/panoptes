//! Resume-time re-verification for Claude Code sessions.
//!
//! A closed Claude Code session is resumed by running `claude --resume=<id>` in a new terminal
//! tab. Before anything is launched, the session is checked again on disk:
//! - no live process may still run it (`sessions/<pid>.json`, background processes
//!   included): a second process must not be started on the same conversation;
//! - its transcript (`projects/<project>/<id>.jsonl`) must still exist;
//! - its working directory must be known. Claude Code files a session under the directory it
//!   was started in and only finds it again from there, while the transcript's `cwd` follows
//!   the session into subdirectories. The session is therefore resumed in the closest
//!   ancestor of its `cwd` (itself included) whose project name is the transcript's directory
//!   name, or in its `cwd` when none is.
//!
//! A live session passes the same checks before it is stopped to be restarted, except that the
//! process about to be stopped may still run it ([`verify_restart_target`]).

use super::AGENT_ID;
use super::discovery::session_has_live_process;
use panoptes_dash_core::adapter::{AdapterError, AdapterResult, ModelChoice, ReopenOptions};
use panoptes_dash_core::error::{ResumeSessionError, StartSessionError};
use panoptes_dash_core::provider_support::add_dir_args;
use panoptes_dash_protocol::SessionSnapshot;
use std::path::{Path, PathBuf};

const MISSING_CONVERSATION: &str = "the conversation is no longer on disk";

const UNKNOWN_DIRECTORY: &str = "the directory the session ran in is unknown";

/// Claude Code session ids are UUIDs; anything much longer is not one.
const MAX_SESSION_ID_LEN: usize = 128;

/// Checks that `session` is a closed Claude Code session that `claude --resume` can reopen
/// now, and returns the directory to run it in. `find_transcript` looks up the session's
/// transcript by id; it is only called for a well-formed id.
///
/// # Errors
/// - [`ResumeSessionError::NotFound`]: not a Claude Code session, or an id that is not one.
/// - [`ResumeSessionError::StillOpen`]: a live process runs the session again.
/// - [`ResumeSessionError::NotResumable`]: its transcript is gone, or its directory unknown.
/// - [`AdapterError::Io`]: the pid files cannot be read, so whether it runs is unknown; or
///   the error `find_transcript` failed with.
pub(super) fn verify_resume_target(
    sessions_dir: &Path,
    session: &SessionSnapshot,
    find_transcript: impl FnOnce(&str) -> AdapterResult<Option<PathBuf>>,
) -> AdapterResult<String> {
    verify_reopen_target(sessions_dir, session, None, find_transcript)
}

/// Checks that `claude --resume` could reopen `session` once its verified live process
/// `stopping` has been stopped, and returns the directory to run it in. Nothing is stopped
/// here; [`verify_resume_target`] decides again afterwards.
///
/// # Errors
/// As [`verify_resume_target`], with [`ResumeSessionError::StillOpen`] when a live process
/// other than `stopping` also runs the session.
pub(super) fn verify_restart_target(
    sessions_dir: &Path,
    session: &SessionSnapshot,
    stopping: u32,
    find_transcript: impl FnOnce(&str) -> AdapterResult<Option<PathBuf>>,
) -> AdapterResult<String> {
    verify_reopen_target(sessions_dir, session, Some(stopping), find_transcript)
}

/// The checks shared by resuming and restarting. No live process may run the session, except
/// `stopping`.
fn verify_reopen_target(
    sessions_dir: &Path,
    session: &SessionSnapshot,
    stopping: Option<u32>,
    find_transcript: impl FnOnce(&str) -> AdapterResult<Option<PathBuf>>,
) -> AdapterResult<String> {
    let id = session.session_id.as_str();
    if session.agent_id != AGENT_ID || !is_resumable_id(id) {
        return Err(ResumeSessionError::NotFound.into());
    }
    let running = session_has_live_process(sessions_dir, id, stopping).map_err(|err| {
        AdapterError::io(
            format!("cannot check whether session {id} is still running"),
            err,
        )
    })?;
    if running {
        return Err(ResumeSessionError::StillOpen.into());
    }
    let transcript = find_transcript(id)?
        .ok_or_else(|| ResumeSessionError::NotResumable(MISSING_CONVERSATION.into()))?;
    let cwd = session
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty())
        .ok_or_else(|| ResumeSessionError::NotResumable(UNKNOWN_DIRECTORY.into()))?;
    Ok(project_root(cwd, &transcript).to_string())
}

/// The `claude` argument that blocks sub-agents.
pub(super) const NO_SUBAGENTS: &str = "--disallowed-tools=Agent,Task";

/// The `claude` arguments that resume session `session_id` in `dir` with `reopen`, each as a
/// single `--flag=value` argument so no value can be read as a separate flag. Claude Code
/// restores neither blocked tools nor added folders, so both are passed again.
///
/// # Errors
/// [`StartSessionError::InvalidContextFile`] for a path with control characters.
pub(super) fn resume_args(
    session_id: &str,
    dir: &str,
    reopen: &ReopenOptions,
) -> Result<Vec<String>, StartSessionError> {
    let mut args = vec![format!("--resume={session_id}")];
    args.extend(model_args(&reopen.model));
    if reopen.allow_subagents == Some(false) {
        args.push(NO_SUBAGENTS.to_string());
    }
    args.extend(add_dir_args(&reopen.context_files, Path::new(dir))?);
    Ok(args)
}

/// The `claude` flags for `choice`. Claude Code lowers a level its model does not have.
pub(super) fn model_args(choice: &ModelChoice) -> Vec<String> {
    let model = choice.model.iter().map(|model| format!("--model={model}"));
    let effort = choice
        .effort
        .iter()
        .map(|effort| format!("--effort={effort}"));
    model.chain(effort).collect()
}

/// Whether `id` can be handed to `claude --resume`: letters, digits, `-` and `_` only, not
/// starting with `-`.
fn is_resumable_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SESSION_ID_LEN
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The closest ancestor of `cwd` (itself included) that Claude Code files `transcript` under,
/// or `cwd` when there is none.
fn project_root<'a>(cwd: &'a str, transcript: &Path) -> &'a str {
    let Some(project) = transcript
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
    else {
        return cwd;
    };
    let project = project_name(project);
    Path::new(cwd)
        .ancestors()
        .filter_map(Path::to_str)
        .find(|dir| project_name(dir) == project)
        .unwrap_or(cwd)
}

/// A project directory name, normalised: every character that is not an ASCII letter or digit
/// becomes `-`. Claude Code names a project directory that way after the directory it ran
/// in; older versions replaced only path separators, which normalises to the same name.
fn project_name(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::test_support::{
        ClaudeHome, DEAD_PID, OTHER_LIVE_PID, PidJson, live_pid, session_snapshot,
    };
    use panoptes_dash_protocol::SessionStatus;
    use rstest::rstest;
    use std::fs;
    use std::io;

    const ID: &str = "0f6a2c1e-1111-4222-8333-944455556666";

    fn closed(cwd: Option<&str>) -> SessionSnapshot {
        SessionSnapshot {
            status: SessionStatus::Close,
            cwd: cwd.map(str::to_string),
            ..session_snapshot(ID, None)
        }
    }

    /// Writes the session's transcript under `project` and returns its path.
    fn transcript(home: &ClaudeHome, project: &str) -> PathBuf {
        home.write_transcript(project, ID, "{}\n")
    }

    fn verify(
        home: &ClaudeHome,
        session: &SessionSnapshot,
        transcript: Option<PathBuf>,
    ) -> AdapterResult<String> {
        verify_resume_target(&home.sessions_dir(), session, |id| {
            assert_eq!(id, session.session_id);
            Ok(transcript)
        })
    }

    fn refusal(result: AdapterResult<String>) -> ResumeSessionError {
        match result {
            Err(AdapterError::ResumeSession(err)) => err,
            other => panic!("expected a resume refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_closed_session_is_resumed_in_the_directory_it_ran_in() {
        let home = ClaudeHome::new();
        let path = transcript(&home, "-work-app");
        assert_eq!(
            verify(&home, &closed(Some("/work/app")), Some(path)).unwrap(),
            "/work/app"
        );
    }

    #[rstest]
    #[case::subdirectory("/work/app/crates/core", "-work-app", "/work/app")]
    #[case::lossy_name("/home/me/my_app.v2/src", "-home-me-my-app-v2", "/home/me/my_app.v2")]
    #[case::legacy_name("/home/me/my_app.v2/src", "-home-me-my_app.v2", "/home/me/my_app.v2")]
    #[case::closest_ancestor("/a/a/a", "-a-a", "/a/a")]
    #[case::no_matching_ancestor("/elsewhere/sub", "-work-app", "/elsewhere/sub")]
    fn a_session_that_moved_is_resumed_in_its_project_root(
        #[case] cwd: &str,
        #[case] project: &str,
        #[case] expected: &str,
    ) {
        let home = ClaudeHome::new();
        let path = transcript(&home, project);
        assert_eq!(
            verify(&home, &closed(Some(cwd)), Some(path)).unwrap(),
            expected
        );
    }

    #[rstest]
    #[case::interactive(None)]
    #[case::background(Some("daemon-worker"))]
    fn a_session_a_live_process_runs_again_is_still_open(#[case] kind: Option<&str>) {
        let home = ClaudeHome::new();
        let mut pid_file = PidJson::new(live_pid(), ID);
        if let Some(kind) = kind {
            pid_file = pid_file.set("kind", kind);
        }
        home.write_pid_file(&pid_file);
        let session = closed(Some("/work/app"));

        let err = verify_resume_target(&home.sessions_dir(), &session, |_| {
            panic!("a running session's transcript is never looked up")
        });

        assert_eq!(refusal(err), ResumeSessionError::StillOpen);
    }

    #[test]
    fn only_the_process_being_stopped_may_run_a_session_to_restart() {
        let home = ClaudeHome::new();
        let path = transcript(&home, "-work-app");
        let session = SessionSnapshot {
            cwd: Some("/work/app".into()),
            ..session_snapshot(ID, Some(live_pid()))
        };
        let verify_restart = || {
            verify_restart_target(&home.sessions_dir(), &session, live_pid(), |_| {
                Ok(Some(path.clone()))
            })
        };

        home.write_pid_file(&PidJson::new(live_pid(), ID));
        assert_eq!(verify_restart().unwrap(), "/work/app");
        // Resuming never makes that exception.
        assert_eq!(
            refusal(verify_resume_target(
                &home.sessions_dir(),
                &session,
                |_| Ok(Some(path.clone()))
            )),
            ResumeSessionError::StillOpen
        );

        home.write_pid_file(&PidJson::new(OTHER_LIVE_PID, ID).set("kind", "daemon-worker"));
        assert_eq!(refusal(verify_restart()), ResumeSessionError::StillOpen);
    }

    #[test]
    fn stale_pid_files_and_other_sessions_do_not_block_resuming() {
        let home = ClaudeHome::new();
        home.write_pid_file(&PidJson::new(DEAD_PID, ID));
        home.write_pid_file(&PidJson::new(live_pid(), "another-session"));
        let path = transcript(&home, "-work-app");
        assert!(verify(&home, &closed(Some("/work/app")), Some(path)).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_pid_files_leave_whether_it_runs_unknown() {
        let home = ClaudeHome::new();
        // A directory where a pid file is expected cannot be read as one.
        fs::create_dir_all(home.sessions_dir().join(format!("{}.json", live_pid()))).unwrap();
        let err = verify(&home, &closed(Some("/work/app")), None).unwrap_err();
        assert!(matches!(err, AdapterError::Io { .. }), "{err:?}");
    }

    #[test]
    fn a_session_whose_transcript_was_deleted_is_not_resumable() {
        let home = ClaudeHome::new();
        assert_eq!(
            refusal(verify(&home, &closed(Some("/work/app")), None)),
            ResumeSessionError::NotResumable(MISSING_CONVERSATION.into())
        );
    }

    #[test]
    fn transcript_lookup_failures_are_reported() {
        let home = ClaudeHome::new();
        let err = verify_resume_target(&home.sessions_dir(), &closed(Some("/work/app")), |_| {
            Err(AdapterError::io(
                "cannot list projects",
                io::Error::from(io::ErrorKind::PermissionDenied),
            ))
        })
        .unwrap_err();
        assert!(matches!(err, AdapterError::Io { .. }), "{err:?}");
    }

    #[rstest]
    #[case::none(None)]
    #[case::blank(Some("  "))]
    fn a_session_without_a_directory_is_not_resumable(#[case] cwd: Option<&str>) {
        let home = ClaudeHome::new();
        let path = transcript(&home, "-work-app");
        assert_eq!(
            refusal(verify(&home, &closed(cwd), Some(path))),
            ResumeSessionError::NotResumable(UNKNOWN_DIRECTORY.into())
        );
    }

    #[rstest]
    #[case::empty("")]
    #[case::flag("--dangerously-skip-permissions")]
    #[case::path("../escape")]
    #[case::spaces("a b")]
    #[case::transcript_path("/home/me/.claude/projects/-app/x.jsonl")]
    #[case::too_long(&"a".repeat(MAX_SESSION_ID_LEN + 1))]
    fn unsafe_session_ids_are_not_found(#[case] id: &str) {
        let home = ClaudeHome::new();
        let session = SessionSnapshot {
            session_id: id.into(),
            ..closed(Some("/work/app"))
        };
        let err = verify_resume_target(&home.sessions_dir(), &session, |_| {
            panic!("an unsafe id is never looked up")
        });
        assert_eq!(refusal(err), ResumeSessionError::NotFound);
    }

    #[test]
    fn other_agents_sessions_are_not_found() {
        let home = ClaudeHome::new();
        let session = SessionSnapshot {
            agent_id: "antigravity".into(),
            ..closed(Some("/work/app"))
        };
        assert_eq!(
            refusal(verify(&home, &session, None)),
            ResumeSessionError::NotFound
        );
    }

    #[test]
    fn resume_args_restore_the_block_and_the_folders() {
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
            resume_args(ID, &work.display().to_string(), &reopen).unwrap(),
            [&format!("--resume={ID}"), NO_SUBAGENTS, &add_dir]
        );
        let allowed = ReopenOptions {
            allow_subagents: Some(true),
            ..ReopenOptions::default()
        };
        assert_eq!(resume_args(ID, "/work", &allowed).unwrap().len(), 1);
    }

    #[test]
    fn resume_args_keep_the_id_attached_to_its_flag() {
        assert_eq!(
            resume_args(ID, "/work", &ReopenOptions::default()).unwrap(),
            [format!("--resume={ID}")]
        );
        assert_eq!(
            resume_args(
                ID,
                "/work",
                &ModelChoice::new(Some("opus"), Some("high")).into()
            )
            .unwrap(),
            [
                format!("--resume={ID}"),
                "--model=opus".into(),
                "--effort=high".into()
            ]
        );
    }
}
