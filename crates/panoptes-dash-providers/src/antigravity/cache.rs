//! What the provider remembers between polls, and when it forgets it.

use super::annotations::{AnnotationData, parse_annotation_pbtxt};
use super::conversation::ConversationState;
use super::discovery::ProcessKind;
use super::peers::LinkActivity;
use super::summary_db::{DbStamp, DbSummaryRow};
use super::transcript::TranscriptMetadata;
use crate::transcript_cache::{ConversationCache, TranscriptCache, is_gone};
use panoptes_dash_core::provider_support::jsonl::modified_ms;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The rows of a `conversation_summaries.db`, and the state of the file they were read from.
#[derive(Default)]
pub(super) struct CachedDb {
    pub stamp: DbStamp,
    pub rows: HashMap<String, DbSummaryRow>,
}

/// The parse of an annotation file, and the state of the file it was read from.
#[derive(Default)]
pub(super) struct CachedAnnotation {
    len: u64,
    mtime_ms: u64,
    data: AnnotationData,
}

/// The process that holds a presence lock.
#[derive(Debug, Clone, Copy)]
pub(super) struct CachedLockOwner {
    pub pid: u32,
    /// `None` while `ps` has not told what the process is.
    pub kind: Option<ProcessKind>,
}

/// State kept between polls. A successful poll forgets what is gone from disk
/// ([`Self::forget_gone`]) or no longer needed ([`TranscriptCache::forget_unused`]).
#[derive(Default)]
pub(super) struct AntigravityCache {
    pub dbs: HashMap<PathBuf, CachedDb>,
    pub annotations: HashMap<PathBuf, CachedAnnotation>,
    pub lock_owners: HashMap<PathBuf, CachedLockOwner>,
    /// When a failed lock-owner lookup may run again (ms), per presence lock.
    pub probe_retry_at: HashMap<PathBuf, u64>,
    /// Session metadata per transcript file.
    pub transcripts: TranscriptCache<TranscriptMetadata>,
    /// Conversation per transcript file, built on demand for the detail view.
    pub conversations: ConversationCache<ConversationState>,
    /// Transcript path per session id, for every transcript on disk.
    pub session_transcripts: HashMap<String, PathBuf>,
    /// Peer messages of the sessions listed by the last poll.
    pub link_activities: HashMap<String, LinkActivity>,
}

impl AntigravityCache {
    /// Drops what was read from files that no longer exist. `listed` are the annotations and
    /// transcripts a poll found. Another one may only be in a directory that could not be read,
    /// so it is dropped only when it is known to be gone.
    pub fn forget_gone(&mut self, listed: &HashSet<&Path>) {
        let keep = |path: &PathBuf| listed.contains(path.as_path()) || !is_gone(path);
        self.dbs.retain(|path, _| !is_gone(path));
        self.annotations.retain(|path, _| keep(path));
        self.session_transcripts.retain(|_, path| keep(path));
        self.conversations.forget_gone();
    }
}

/// The annotations in `path`, parsed again only when the file changed.
pub(super) fn refresh_annotation<'a>(
    cache: &'a mut HashMap<PathBuf, CachedAnnotation>,
    path: &Path,
) -> Option<&'a AnnotationData> {
    let meta = fs::metadata(path).ok()?;
    let len = meta.len();
    let mtime_ms = modified_ms(&meta);
    let stale = cache
        .get(path)
        .is_none_or(|entry| entry.len != len || entry.mtime_ms != mtime_ms);
    if stale {
        let raw = fs::read_to_string(path).ok()?;
        let data = parse_annotation_pbtxt(&raw);
        cache.insert(
            path.to_path_buf(),
            CachedAnnotation {
                len,
                mtime_ms,
                data,
            },
        );
    }
    cache.get(path).map(|entry| &entry.data)
}
