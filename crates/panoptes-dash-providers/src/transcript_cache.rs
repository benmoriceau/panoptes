//! Caches of parsed transcripts that stay as small as what the dashboard currently needs.
//!
//! Transcripts are read incrementally, so a cached parse must survive for as long as polls keep
//! asking for it: dropping one that is still in use would parse the whole file again every
//! tick. Everything else is forgotten:
//! - [`TranscriptCache`] holds what polls read. It drops a file once it is gone, or once no
//!   poll has needed it for a while.
//! - [`ConversationCache`] holds the full messages of the conversations opened last.

use panoptes_dash_core::provider_support::jsonl::{IncrementalFile, LineSink, refresh_cached};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

/// How many polls may pass without needing a transcript that still exists before its parse is
/// dropped (a minute at one poll per second).
///
/// Sessions leave the listing for good when they fall out of the history window, but also for a
/// moment when a directory cannot be listed. The delay keeps such a failure from flushing the
/// cache.
pub(crate) const KEEP_UNUSED_POLLS: u64 = 60;

/// How many conversations stay parsed. Each can take tens of megabytes. One is on screen at a
/// time; the others make going back to a session instant.
pub(crate) const MAX_CONVERSATIONS: usize = 4;

/// Whether `path` is known not to exist. A path that cannot be checked is not gone.
pub(crate) fn is_gone(path: &Path) -> bool {
    matches!(path.try_exists(), Ok(false))
}

/// The parsed transcripts polls are using, by path.
#[derive(Debug, Default)]
pub(crate) struct TranscriptCache<S> {
    files: HashMap<PathBuf, IncrementalFile<S>>,
    /// The poll that last asked for each file.
    last_used: HashMap<PathBuf, u64>,
    poll: u64,
}

impl<S: LineSink> TranscriptCache<S> {
    /// Starts a new poll: files are in use from here on when [`Self::refresh`] asks for them.
    pub fn begin_poll(&mut self) {
        self.poll += 1;
    }

    /// Brings the parse of `path` up to date and returns it; see [`refresh_cached`].
    pub fn refresh(&mut self, path: &Path, label: &str) -> Option<&S> {
        self.last_used.insert(path.to_path_buf(), self.poll);
        refresh_cached(&mut self.files, path, label)
    }

    /// The parse of `path` as of its last [`Self::refresh`].
    pub fn get(&self, path: &Path) -> Option<&S> {
        self.files.get(path).map(IncrementalFile::state)
    }

    /// Ends a successful poll: drops the files that poll did not need and that are gone, or that
    /// no poll has needed for [`KEEP_UNUSED_POLLS`].
    pub fn forget_unused(&mut self) {
        let Self {
            files,
            last_used,
            poll,
        } = self;
        files.retain(|path, _| {
            let unused_polls = last_used.get(path).map_or(u64::MAX, |used| *poll - used);
            unused_polls == 0 || (unused_polls < KEEP_UNUSED_POLLS && !is_gone(path))
        });
        last_used.retain(|path, _| files.contains_key(path));
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.files.len()
    }
}

/// The full conversations opened last, at most [`MAX_CONVERSATIONS`] of them.
#[derive(Debug, Default)]
pub(crate) struct ConversationCache<S> {
    /// Most recently opened first.
    files: Vec<(PathBuf, IncrementalFile<S>)>,
}

impl<S: LineSink> ConversationCache<S> {
    /// Brings the conversation in `path` up to date and returns it, making room by dropping the
    /// one opened longest ago.
    ///
    /// # Errors
    /// The I/O error that kept `path` from being read. Its cached parse is then dropped, so a
    /// partially applied read is never reused.
    pub fn refresh(&mut self, path: &Path) -> io::Result<&S> {
        let mut file = self
            .files
            .iter()
            .position(|(cached, _)| cached == path)
            .map(|index| self.files.remove(index).1)
            .unwrap_or_default();
        file.refresh(path)?;
        self.files.insert(0, (path.to_path_buf(), file));
        self.files.truncate(MAX_CONVERSATIONS);
        Ok(self.files[0].1.state())
    }

    /// Drops the conversations whose transcript no longer exists.
    pub fn forget_gone(&mut self) {
        self.files.retain(|(path, _)| !is_gone(path));
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.files.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// The lines read since the file was last read from its beginning.
    #[derive(Debug, Default)]
    struct Lines(Vec<String>);

    impl LineSink for Lines {
        type Line = String;

        fn parse(raw: &str) -> Option<String> {
            Some(raw.to_string())
        }

        fn apply(&mut self, line: String) {
            self.0.push(line);
        }
    }

    fn write(dir: &TempDir, name: &str, body: &str) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, body).unwrap();
        path
    }

    /// Overwrites `path` with a longer body whose beginning differs: only a parse that starts
    /// over sees the new beginning.
    fn grow_with_another_beginning(path: &Path) {
        fs::write(path, "NEW\nadded\n").unwrap();
    }

    fn poll(cache: &mut TranscriptCache<Lines>, used: &[&Path]) {
        cache.begin_poll();
        for path in used {
            cache.refresh(path, "Test");
        }
        cache.forget_unused();
    }

    #[test]
    fn a_transcript_in_use_is_read_incrementally() {
        let dir = TempDir::new().unwrap();
        let path = write(&dir, "a.jsonl", "old\n");
        let mut cache = TranscriptCache::default();
        for _ in 0..KEEP_UNUSED_POLLS * 2 {
            poll(&mut cache, &[&path]);
        }

        grow_with_another_beginning(&path);
        poll(&mut cache, &[&path]);

        assert_eq!(cache.get(&path).unwrap().0, ["old", "added"]);
    }

    /// Links are polled after the sessions poll has ended.
    #[test]
    fn a_transcript_only_used_between_polls_stays_cached() {
        let dir = TempDir::new().unwrap();
        let path = write(&dir, "a.jsonl", "old\n");
        let mut cache = TranscriptCache::default();
        for _ in 0..KEEP_UNUSED_POLLS * 2 {
            poll(&mut cache, &[]);
            cache.refresh(&path, "Test");
        }

        grow_with_another_beginning(&path);
        poll(&mut cache, &[]);

        assert_eq!(cache.refresh(&path, "Test").unwrap().0, ["old", "added"]);
    }

    #[test]
    fn an_unused_transcript_is_dropped_after_a_delay() {
        let dir = TempDir::new().unwrap();
        let unused = write(&dir, "unused.jsonl", "a\n");
        let used = write(&dir, "used.jsonl", "b\n");
        let mut cache = TranscriptCache::default();
        poll(&mut cache, &[&unused, &used]);

        for _ in 1..KEEP_UNUSED_POLLS {
            poll(&mut cache, &[&used]);
        }
        assert!(cache.get(&unused).is_some());

        poll(&mut cache, &[&used]);
        assert!(cache.get(&unused).is_none());
        assert!(cache.get(&used).is_some());
        assert_eq!(cache.last_used.len(), 1);
    }

    #[test]
    fn a_deleted_transcript_is_dropped_by_the_next_poll() {
        let dir = TempDir::new().unwrap();
        let path = write(&dir, "a.jsonl", "a\n");
        let mut cache = TranscriptCache::default();
        poll(&mut cache, &[&path]);

        fs::remove_file(&path).unwrap();
        poll(&mut cache, &[]);

        assert_eq!(cache.len(), 0);
        assert!(cache.last_used.is_empty());
    }

    #[test]
    fn a_conversation_opened_again_is_read_incrementally() {
        let dir = TempDir::new().unwrap();
        let path = write(&dir, "a.jsonl", "old\n");
        let mut cache = ConversationCache::<Lines>::default();
        assert_eq!(cache.refresh(&path).unwrap().0, ["old"]);

        grow_with_another_beginning(&path);

        assert_eq!(cache.refresh(&path).unwrap().0, ["old", "added"]);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn only_the_conversations_opened_last_stay_cached() {
        let dir = TempDir::new().unwrap();
        let paths: Vec<PathBuf> = (0..=MAX_CONVERSATIONS)
            .map(|i| write(&dir, &format!("{i}.jsonl"), "old\n"))
            .collect();
        let mut cache = ConversationCache::<Lines>::default();
        for path in &paths[..MAX_CONVERSATIONS] {
            cache.refresh(path).unwrap();
        }
        // The first one is on screen: it is the one opened last.
        cache.refresh(&paths[0]).unwrap();
        cache.refresh(&paths[MAX_CONVERSATIONS]).unwrap();
        assert_eq!(cache.len(), MAX_CONVERSATIONS);

        for path in &paths {
            grow_with_another_beginning(path);
        }
        assert_eq!(cache.refresh(&paths[0]).unwrap().0, ["old", "added"]);
        assert_eq!(cache.refresh(&paths[1]).unwrap().0, ["NEW", "added"]);
        assert_eq!(cache.len(), MAX_CONVERSATIONS);
    }

    #[test]
    fn a_conversation_that_cannot_be_read_is_not_cached() {
        let dir = TempDir::new().unwrap();
        let path = write(&dir, "a.jsonl", "a\n");
        let mut cache = ConversationCache::<Lines>::default();
        cache.refresh(&path).unwrap();

        fs::remove_file(&path).unwrap();

        assert_eq!(
            cache.refresh(&path).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn conversations_whose_transcript_was_deleted_are_dropped() {
        let dir = TempDir::new().unwrap();
        let (kept, deleted) = (write(&dir, "a.jsonl", "a\n"), write(&dir, "b.jsonl", "b\n"));
        let mut cache = ConversationCache::<Lines>::default();
        cache.refresh(&kept).unwrap();
        cache.refresh(&deleted).unwrap();

        fs::remove_file(&deleted).unwrap();
        cache.forget_gone();

        assert_eq!(cache.len(), 1);
        assert_eq!(cache.files[0].0, kept);
    }
}
