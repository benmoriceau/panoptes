//! Incremental reading of append-only JSONL transcripts.
//!
//! Each cached [`IncrementalFile`] remembers how many bytes have been consumed together with
//! the file's length and modification timestamp, so unchanged files skip parsing in O(1),
//! appended files read only newly added lines, and truncated files reset cleanly.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// State folded incrementally from JSONL transcript lines.
pub trait LineSink: Default {
    /// Parsed representation of one JSONL line.
    type Line;

    /// Cheap pre-filter on a trimmed raw line before JSON parsing.
    ///
    /// Lines rejected here are skipped without allocating or parsing a JSON tree.
    fn wants(raw: &str) -> bool {
        !raw.is_empty()
    }

    /// Parses one trimmed raw line into [`Self::Line`].
    fn parse(raw: &str) -> Option<Self::Line>;

    /// Folds one parsed line into this state.
    fn apply(&mut self, line: Self::Line);
}

/// A transcript file's parsed state together with the file position already consumed.
#[derive(Debug, Default)]
pub struct IncrementalFile<S> {
    offset: u64,
    len: u64,
    mtime_ms: u64,
    state: S,
}

impl<S: LineSink> IncrementalFile<S> {
    /// Returns the state as of the last successful [`Self::refresh`].
    pub fn state(&self) -> &S {
        &self.state
    }

    /// Consumes lines appended to `path` since the previous call and returns the updated state,
    /// starting over when the file shrank (was truncated or replaced).
    ///
    /// On error, the internal state may hold a partially applied read and callers should
    /// discard this [`IncrementalFile`] (see [`refresh_cached`]).
    ///
    /// # Errors
    /// Returns any I/O error encountered while stating, opening, seeking, or reading `path`.
    pub fn refresh(&mut self, path: &Path) -> io::Result<&S> {
        let meta = fs::metadata(path)?;
        let len = meta.len();
        let mtime_ms = modified_ms(&meta);
        if self.len == len && self.mtime_ms == mtime_ms && self.offset == len {
            return Ok(&self.state);
        }
        if len < self.offset {
            *self = Self::default();
        }

        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(self.offset))?;
        self.offset = consume_lines(BufReader::new(file), self.offset, &mut self.state)?;
        self.len = len;
        self.mtime_ms = mtime_ms;
        Ok(&self.state)
    }
}

/// Refreshes the cached parse of `path` in `files` and returns it.
///
/// Returns `None` when the file cannot be read. A missing file is silent; any other I/O error
/// is logged with `label` and the cache entry is removed so a partial read is never reused.
pub fn refresh_cached<'a, S: LineSink>(
    files: &'a mut HashMap<PathBuf, IncrementalFile<S>>,
    path: &Path,
    label: &str,
) -> Option<&'a S> {
    let outcome = files
        .entry(path.to_path_buf())
        .or_default()
        .refresh(path)
        .map(|_| ());
    match outcome {
        Ok(()) => files.get(path).map(|file| &file.state),
        Err(err) => {
            files.remove(path);
            if err.kind() != io::ErrorKind::NotFound {
                tracing::warn!(provider = label, path = %path.display(), %err, "cannot read transcript");
            }
            None
        }
    }
}

/// Reads lines from `reader` starting at byte `start`, applies lines accepted by `S` to
/// `sink`, and returns the byte offset just past the last consumed line.
///
/// An unterminated final line that fails to parse is left unconsumed for the next read;
/// complete malformed or non-UTF-8 lines are skipped so one corrupt line cannot stall the rest
/// of the transcript.
///
/// # Errors
/// Returns any underlying I/O error from `reader`.
pub fn consume_lines<S: LineSink>(
    mut reader: impl BufRead,
    start: u64,
    sink: &mut S,
) -> io::Result<u64> {
    let mut offset = start;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let read = reader.read_until(b'\n', &mut buf)?;
        if read == 0 {
            return Ok(offset);
        }
        let complete = buf.ends_with(b"\n");
        let parsed = std::str::from_utf8(&buf)
            .ok()
            .map(str::trim)
            .filter(|raw| S::wants(raw))
            .and_then(S::parse);
        if !complete && parsed.is_none() {
            return Ok(offset);
        }
        offset = offset.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        if let Some(line) = parsed {
            sink.apply(line);
        }
    }
}

/// Returns a file's modification time in Unix milliseconds, or `0` when unavailable.
pub fn modified_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::collection::vec;
    use proptest::prelude::*;
    use proptest::sample::Index;
    use serde::Deserialize;
    use std::io::Cursor;

    #[derive(Deserialize)]
    struct TestLine {
        uuid: Option<String>,
    }

    /// Records which lines were applied, by their `uuid`.
    #[derive(Default)]
    struct Recorder {
        uuids: Vec<String>,
    }

    impl LineSink for Recorder {
        type Line = TestLine;

        fn parse(raw: &str) -> Option<Self::Line> {
            serde_json::from_str(raw).ok()
        }

        fn apply(&mut self, line: Self::Line) {
            self.uuids.push(line.uuid.unwrap_or_default());
        }
    }

    fn line(uuid: &str) -> String {
        format!(r#"{{"type":"user","uuid":"{uuid}"}}"#)
    }

    fn consume(data: &str, start: u64) -> (u64, Vec<String>) {
        let mut sink = Recorder::default();
        let offset = consume_lines(Cursor::new(data.as_bytes()), start, &mut sink).unwrap();
        (offset, sink.uuids)
    }

    #[test]
    fn applies_every_complete_line() {
        let data = format!("{}\n{}\n", line("a"), line("b"));
        let (offset, uuids) = consume(&data, 0);
        assert_eq!(uuids, ["a", "b"]);
        assert_eq!(offset, data.len() as u64);
    }

    #[test]
    fn offsets_continue_from_the_start_position() {
        let data = format!("{}\n", line("a"));
        let (offset, _) = consume(&data, 100);
        assert_eq!(offset, 100 + data.len() as u64);
    }

    #[test]
    fn applies_a_parseable_unterminated_tail() {
        let (offset, uuids) = consume(&line("a"), 0);
        assert_eq!(uuids, ["a"]);
        assert_eq!(offset, line("a").len() as u64);
    }

    #[test]
    fn leaves_a_partial_tail_for_the_next_read() {
        let first = format!("{}\n", line("a"));
        let data = format!("{first}{{\"type\":\"assistant\",\"message\":");
        let (offset, uuids) = consume(&data, 0);
        assert_eq!(uuids, ["a"]);
        assert_eq!(offset, first.len() as u64);
    }

    #[test]
    fn skips_complete_malformed_lines() {
        let data = format!("{{broken\n\n{}\n", line("b"));
        let (offset, uuids) = consume(&data, 0);
        assert_eq!(uuids, ["b"]);
        assert_eq!(offset, data.len() as u64);
    }

    #[test]
    fn skips_complete_lines_that_are_not_utf8() {
        let mut data = b"\xff\xfe\n".to_vec();
        data.extend_from_slice(format!("{}\n", line("b")).as_bytes());
        let mut sink = Recorder::default();
        let offset = consume_lines(Cursor::new(&data), 0, &mut sink).unwrap();
        assert_eq!(sink.uuids, ["b"]);
        assert_eq!(offset, data.len() as u64);
    }

    #[test]
    fn waits_on_a_tail_cut_inside_a_multibyte_character() {
        let full = format!("{}\n", r#"{"type":"user","uuid":"é"}"#);
        let cut = full.find('é').unwrap() + 1;
        let mut sink = Recorder::default();
        let offset = consume_lines(Cursor::new(&full.as_bytes()[..cut]), 0, &mut sink).unwrap();
        assert_eq!(offset, 0);
        assert!(sink.uuids.is_empty());
    }

    fn refresh(file: &mut IncrementalFile<Recorder>, path: &Path) -> Vec<String> {
        file.refresh(path).unwrap().uuids.clone()
    }

    #[test]
    fn refresh_applies_only_appended_lines() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("t.jsonl");
        fs::write(&path, line("a") + "\n").unwrap();
        let mut file = IncrementalFile::default();
        assert_eq!(refresh(&mut file, &path), ["a"]);

        fs::write(&path, line("a") + "\n" + &line("b") + "\n").unwrap();

        assert_eq!(refresh(&mut file, &path), ["a", "b"]);
    }

    #[test]
    fn refresh_of_an_unchanged_file_reapplies_nothing() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("t.jsonl");
        fs::write(&path, line("a") + "\n").unwrap();
        let mut file = IncrementalFile::default();
        refresh(&mut file, &path);
        assert_eq!(refresh(&mut file, &path), ["a"]);
    }

    #[test]
    fn refresh_starts_over_when_the_file_shrinks() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("t.jsonl");
        fs::write(&path, line("a") + "\n" + &line("b") + "\n").unwrap();
        let mut file = IncrementalFile::default();
        refresh(&mut file, &path);

        fs::write(&path, line("c") + "\n").unwrap();

        assert_eq!(refresh(&mut file, &path), ["c"]);
    }

    #[test]
    fn refresh_completes_a_partial_line_once_written() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("t.jsonl");
        let full = line("b") + "\n";
        fs::write(&path, &full[..10]).unwrap();
        let mut file = IncrementalFile::default();
        assert!(refresh(&mut file, &path).is_empty());

        fs::write(&path, &full).unwrap();

        assert_eq!(refresh(&mut file, &path), ["b"]);
    }

    #[test]
    fn refresh_cached_forgets_files_that_cannot_be_read() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("gone.jsonl");
        let mut files: HashMap<PathBuf, IncrementalFile<Recorder>> = HashMap::new();
        assert!(refresh_cached(&mut files, &path, "Test").is_none());
        assert!(files.is_empty());
    }

    proptest! {
        /// Reading a transcript while it is being written, in arbitrary pieces, gives the same
        /// result as reading the finished file at once.
        #[test]
        fn chunked_reads_match_a_single_read(cuts in vec(any::<Index>(), 0..6)) {
            let data = [line("a"), "{broken".into(), line("é"), line("d")]
                .map(|l| l + "\n")
                .concat();
            let mut cut_points: Vec<usize> =
                cuts.iter().map(|ix| ix.index(data.len() + 1)).collect();
            cut_points.push(data.len());
            cut_points.sort_unstable();

            let mut sink = Recorder::default();
            let mut offset = 0u64;
            for cut in cut_points {
                let start = usize::try_from(offset).unwrap();
                let visible = &data.as_bytes()[start..cut.max(start)];
                offset = consume_lines(Cursor::new(visible), offset, &mut sink).unwrap();
            }
            prop_assert_eq!(sink.uuids, ["a", "é", "d"]);
            prop_assert_eq!(offset, data.len() as u64);
        }
    }
}
