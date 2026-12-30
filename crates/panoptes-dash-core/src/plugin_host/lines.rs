//! Reading a plugin's stdout line by line, holding at most one line of a limited length.
//!
//! A line longer than the limit is reported with its first bytes only, and the rest of it is
//! read and thrown away before the next line, so neither a huge line nor one that never ends
//! uses more memory than the longest line that is accepted.

use std::io;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};

/// Longest line accepted from a plugin, in bytes, without its newline.
///
/// A whole transcript is one line (the reply to `agent.get_conversation`, or an
/// `agent.conversation_snapshot`) and that of a long session reaches tens of megabytes. The
/// limit leaves room for those, and only stops output that no session explains.
pub(super) const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

/// How much of a line that is too long is kept, to tell which call it answers.
const KEPT_START_BYTES: usize = 1024;

/// One line of a plugin's stdout, without its newline.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Line {
    /// A line within the limit.
    Whole(Vec<u8>),
    /// The first bytes of a line over the limit. The rest of it is never returned.
    TooLong(Vec<u8>),
}

/// Splits a stream into [`Line`]s.
pub(super) struct BoundedLines<R> {
    reader: BufReader<R>,
    max_bytes: usize,
    /// What has been read of the next line: at most `max_bytes` whenever a read is pending.
    line: Vec<u8>,
    /// Whether the stream is inside a line that was reported as too long.
    skipping: bool,
}

impl<R: AsyncRead + Unpin> BoundedLines<R> {
    /// The lines of `reader`, of at most `max_bytes` each.
    pub(super) fn new(reader: R, max_bytes: usize) -> Self {
        Self {
            reader: BufReader::new(reader),
            max_bytes,
            line: Vec::new(),
            skipping: false,
        }
    }

    /// The longest line returned whole, in bytes.
    pub(super) fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// The next line, or `None` at the end of the stream. The last line needs no newline.
    ///
    /// A line that is too long is returned as soon as it passes the limit, without waiting for
    /// its end. Nothing is lost if the returned future is dropped before it completes.
    pub(super) async fn next_line(&mut self) -> io::Result<Option<Line>> {
        if self.skipping {
            self.skip_rest_of_line().await?;
        }
        // One byte more than the limit, so that the longest line fits with its newline.
        let room = (self.max_bytes + 1).saturating_sub(self.line.len());
        (&mut self.reader)
            .take(room as u64)
            .read_until(b'\n', &mut self.line)
            .await?;

        let mut line = std::mem::take(&mut self.line);
        if line.last() == Some(&b'\n') {
            line.pop();
        } else if line.len() > self.max_bytes {
            self.skipping = true;
            let start = &line[..line.len().min(KEPT_START_BYTES)];
            return Ok(Some(Line::TooLong(start.to_vec())));
        } else if line.is_empty() {
            return Ok(None);
        }
        Ok(Some(Line::Whole(line)))
    }

    /// Reads up to and including the next newline, or to the end of the stream, keeping nothing.
    async fn skip_rest_of_line(&mut self) -> io::Result<()> {
        loop {
            let chunk = self.reader.fill_buf().await?;
            let newline = chunk.iter().position(|&byte| byte == b'\n');
            let at_end = chunk.is_empty() || newline.is_some();
            let used = newline.map_or(chunk.len(), |at| at + 1);
            self.reader.consume(used);
            if at_end {
                self.skipping = false;
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll};
    use tokio::io::{AsyncWriteExt, ReadBuf};

    const MAX: usize = 100_000;

    fn whole(line: &str) -> Option<Line> {
        Some(Line::Whole(line.as_bytes().to_vec()))
    }

    /// Counts the bytes read from the reader it wraps.
    struct Counted<R> {
        inner: R,
        read: Arc<AtomicUsize>,
    }

    impl<R: AsyncRead + Unpin> AsyncRead for Counted<R> {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let before = buf.filled().len();
            let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
            self.read
                .fetch_add(buf.filled().len() - before, Ordering::Relaxed);
            polled
        }
    }

    #[tokio::test]
    async fn lines_are_returned_without_their_newline() {
        let mut lines = BoundedLines::new(&b"one\n\ntwo\r\nlast"[..], MAX);
        assert_eq!(lines.next_line().await.unwrap(), whole("one"));
        assert_eq!(lines.next_line().await.unwrap(), whole(""));
        assert_eq!(lines.next_line().await.unwrap(), whole("two\r"));
        assert_eq!(lines.next_line().await.unwrap(), whole("last"));
        assert_eq!(lines.next_line().await.unwrap(), None);
        assert_eq!(lines.next_line().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_line_of_exactly_the_limit_is_returned_whole() {
        let longest = "x".repeat(MAX);
        let input = format!("{longest}\nnext\n");
        let mut lines = BoundedLines::new(input.as_bytes(), MAX);
        assert_eq!(lines.next_line().await.unwrap(), whole(&longest));
        assert_eq!(lines.next_line().await.unwrap(), whole("next"));
    }

    #[tokio::test]
    async fn a_line_one_byte_over_the_limit_is_skipped() {
        let input = format!("{}\nnext\n", "x".repeat(MAX + 1));
        let mut lines = BoundedLines::new(input.as_bytes(), MAX);
        let start = Line::TooLong(vec![b'x'; KEPT_START_BYTES]);
        assert_eq!(lines.next_line().await.unwrap(), Some(start));
        assert_eq!(lines.next_line().await.unwrap(), whole("next"));
        assert_eq!(lines.next_line().await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_endless_line_is_reported_at_the_limit_and_never_held() {
        let read = Arc::new(AtomicUsize::new(0));
        let endless = tokio::io::repeat(b'x').take(50_000_000);
        let source = Counted {
            inner: endless.chain(&b"\nnext\n"[..]),
            read: Arc::clone(&read),
        };
        let mut lines = BoundedLines::new(source, MAX);

        let first = lines.next_line().await.unwrap();
        assert!(matches!(first, Some(Line::TooLong(_))), "not skipped");
        let when_reported = read.load(Ordering::Relaxed);
        assert!(when_reported < MAX + 64 * 1024, "read {when_reported}");
        assert_eq!(lines.line.capacity(), 0, "the start of the line was kept");

        assert_eq!(lines.next_line().await.unwrap(), whole("next"));
        assert!(read.load(Ordering::Relaxed) > 50_000_000);
        assert!(lines.line.capacity() < MAX, "the skipped line was held");
    }

    #[tokio::test]
    async fn an_endless_line_that_ends_with_the_stream_is_the_last_one() {
        let mut lines = BoundedLines::new(tokio::io::repeat(b'x').take(1_000_000), MAX);
        let first = lines.next_line().await.unwrap();
        assert!(matches!(first, Some(Line::TooLong(_))), "not skipped");
        assert_eq!(lines.next_line().await.unwrap(), None);
    }

    /// Polls `lines` once, dropping the future, and expects it to still be waiting.
    async fn give_up_waiting<R: AsyncRead + Unpin>(lines: &mut BoundedLines<R>) {
        tokio::select! {
            biased;
            line = lines.next_line() => panic!("unexpected {line:?}"),
            () = std::future::ready(()) => {}
        }
    }

    #[tokio::test]
    async fn a_dropped_read_loses_nothing() {
        // Large enough for everything below: no write waits for a read.
        let (mut writer, reader) = tokio::io::duplex(64);
        let mut lines = BoundedLines::new(reader, 10);

        writer.write_all(b"half").await.unwrap();
        give_up_waiting(&mut lines).await;
        writer.write_all(b"-line\n12345678901").await.unwrap();
        assert_eq!(lines.next_line().await.unwrap(), whole("half-line"));

        let start = Line::TooLong(b"12345678901".to_vec());
        assert_eq!(lines.next_line().await.unwrap(), Some(start));
        give_up_waiting(&mut lines).await;
        writer.write_all(b"skipped").await.unwrap();
        give_up_waiting(&mut lines).await;
        writer.write_all(b"\nnext\n").await.unwrap();
        assert_eq!(lines.next_line().await.unwrap(), whole("next"));
    }
}
