//! The helper threads that write the stdin of a command and read what it prints, and that end
//! soon after it does, even if a process it left behind holds its pipes open.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

/// How often a helper thread waiting on a pipe checks whether it still has to.
const CLOSING_CHECK_INTERVAL: Duration = Duration::from_millis(50);

/// The most bytes that a pipe ready for writing is sure to take without blocking: the smallest
/// `PIPE_BUF` that POSIX allows, which is that of macOS.
const PIPE_PIECE: usize = 512;

/// What the helper threads serving the pipes of a command share with the thread running it.
#[derive(Debug, Default)]
pub(super) struct PipeState {
    /// The command is over: stop as soon as the pipe is not ready, instead of waiting for its
    /// end, which may never come.
    pub(super) closing: AtomicBool,
    /// The command printed more than is accepted.
    pub(super) over_limit: AtomicBool,
}

/// Reads `pipe` to its end, or, once the pipes are closing, until nothing is waiting in it. Past
/// `limit` bytes it sets `over_limit` and stops, which closes the pipe and gives up on what was
/// read.
pub(super) fn read_all(
    mut pipe: impl Read + Pipe,
    limit: usize,
    state: &PipeState,
) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        // Read before looking at the pipe: what the command wrote before it was over counts.
        let closing = state.closing.load(Ordering::Relaxed);
        let patience = if closing {
            Duration::ZERO
        } else {
            CLOSING_CHECK_INTERVAL
        };
        if !pipe.is_readable_within(patience)? {
            if closing {
                return Ok(output);
            }
            continue;
        }
        match pipe.read(&mut chunk) {
            Ok(0) => return Ok(output),
            Ok(len) => output.extend_from_slice(&chunk[..len]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
        if output.len() > limit {
            state.over_limit.store(true, Ordering::Relaxed);
            return Ok(Vec::new());
        }
    }
}

/// Writes all of `bytes` to `pipe`, then closes it. Fails if the pipes are closing while nobody
/// reads the rest.
pub(super) fn write_all(
    mut pipe: impl Write + Pipe,
    bytes: &[u8],
    state: &PipeState,
) -> io::Result<()> {
    for piece in bytes.chunks(PIPE_PIECE) {
        while !pipe.is_writable_within(CLOSING_CHECK_INTERVAL)? {
            if state.closing.load(Ordering::Relaxed) {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "the command did not read all of its input",
                ));
            }
        }
        pipe.write_all(piece)?;
    }
    Ok(())
}

/// Our end of a pipe, which can be waited on for a limited time.
#[cfg(unix)]
pub(super) trait Pipe: std::os::fd::AsFd + Sized {
    /// Whether a read would return within `timeout`: there is data, or the end of the pipe.
    fn is_readable_within(&self, timeout: Duration) -> io::Result<bool> {
        is_ready_within(self, rustix::event::PollFlags::IN, timeout)
    }

    /// Whether a write of up to [`PIPE_PIECE`] bytes would return within `timeout`.
    fn is_writable_within(&self, timeout: Duration) -> io::Result<bool> {
        is_ready_within(self, rustix::event::PollFlags::OUT, timeout)
    }
}

#[cfg(unix)]
impl<T: std::os::fd::AsFd> Pipe for T {}

#[cfg(unix)]
fn is_ready_within(
    pipe: &impl std::os::fd::AsFd,
    events: rustix::event::PollFlags,
    timeout: Duration,
) -> io::Result<bool> {
    use rustix::event::{PollFd, Timespec, poll};
    let timeout = Timespec::try_from(timeout).map_err(io::Error::other)?;
    loop {
        match poll(&mut [PollFd::new(pipe, events)], Some(&timeout)) {
            Ok(ready) => return Ok(ready > 0),
            Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(err.into()),
        }
    }
}

/// Without `poll`, a helper thread stays blocked on its pipe until the pipe's end.
#[cfg(not(unix))]
pub(super) trait Pipe {
    fn is_readable_within(&self, _timeout: Duration) -> io::Result<bool> {
        Ok(true)
    }

    fn is_writable_within(&self, _timeout: Duration) -> io::Result<bool> {
        Ok(true)
    }
}

#[cfg(not(unix))]
impl<T> Pipe for T {}

/// Runs `job` on a detached thread and returns a channel carrying its result.
pub(super) fn spawn_io<T: Send + 'static>(
    job: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Receiver<io::Result<T>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        // The receiver is gone only if `run` already gave up on this command.
        let _ = tx.send(job());
    });
    rx
}

/// The result of a helper thread of a command that has exited. When its pipe has not reached its
/// end at `settle_by`, the thread is told to stop there.
///
/// `None` means that it did not even do that, which can only happen without `poll`.
pub(super) fn collect<T>(
    done: &Receiver<io::Result<T>>,
    pipes: &PipeState,
    settle_by: Instant,
) -> Option<io::Result<T>> {
    /// Far more than a helper thread needs to notice, even on a loaded machine.
    const NOTICE_TIME: Duration = Duration::from_secs(5);

    done.recv_timeout(settle_by.saturating_duration_since(Instant::now()))
        .or_else(|_| {
            pipes.closing.store(true, Ordering::Relaxed);
            done.recv_timeout(NOTICE_TIME)
        })
        .ok()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Runs `job` with a pipe state on another thread, checks that it waits, then closes the pipes
    /// and returns its result.
    fn finish_by_closing<T: Send + 'static>(
        job: impl FnOnce(&PipeState) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let state = Arc::new(PipeState::default());
        let shared = Arc::clone(&state);
        let done = spawn_io(move || job(&shared));
        assert!(done.recv_timeout(CLOSING_CHECK_INTERVAL * 4).is_err());
        state.closing.store(true, Ordering::Relaxed);
        done.recv_timeout(Duration::from_secs(20))
            .expect("the thread ends although the other end of the pipe stays open")
    }

    #[test]
    fn a_reader_ends_with_what_was_written_when_the_pipe_never_does() {
        let (reader, mut writer) = io::pipe().unwrap();
        writer.write_all(b"written").unwrap();
        let output = finish_by_closing(move |state| read_all(reader, 1000, state)).unwrap();
        assert_eq!(output, b"written");
        drop(writer);
    }

    #[test]
    fn a_writer_ends_when_nobody_reads_the_pipe() {
        let (reader, writer) = io::pipe().unwrap();
        let more_than_a_pipe_holds = vec![b'x'; 4 * 1024 * 1024];
        let err = finish_by_closing(move |state| write_all(writer, &more_than_a_pipe_holds, state))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        drop(reader);
    }
}
