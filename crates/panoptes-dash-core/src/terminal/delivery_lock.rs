//! One delivery at a time per terminal.
//!
//! Typing a message takes several commands: the text, a pause, then Enter. Two deliveries to one
//! terminal at the same moment would mix their text in the agent's input box. They can come from
//! separate processes, such as several agents running `panoptes send` to the same session, so the
//! lock that keeps them apart is an exclusive `flock` on a file per terminal, in a directory
//! that all `panoptes` processes of the user share ([`DeliveryLocks::system`]).
//!
//! - The kernel drops a `flock` with the process that held it, so a crash never leaves a
//!   terminal locked. The files themselves are empty and stay: removing one while another
//!   process is waiting on it would give out the same lock twice.
//! - A `flock` belongs to one opening of the file, so it also keeps apart the threads of one
//!   process.
//! - Waiting is bounded, and ends in [`SendError::Busy`]. Those who wait are not queued: whoever
//!   looks first when the lock is released gets it.
//!
//! When the lock cannot be taken at all (no directory for it, a read-only disk, a file system
//! without `flock`), the message is delivered without it and a warning is logged. The lock
//! prevents a rare mix-up; it does not decide who may type into a session. Refusing would make
//! sending impossible on such a system to avoid something that needs two messages within a
//! second. Platforms without `flock` do not lock either.

use crate::error::SendError;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tracing::warn;

/// How long a delivery waits for its turn.
///
/// A delivery takes well under a second, so this is room for a queue of them, and for one stuck
/// command that has to run into its own 10 s timeout first.
const LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// Pause between two attempts to take the lock.
const RETRY_INTERVAL: Duration = Duration::from_millis(25);

/// Where the delivery locks are, and how long to wait for one.
#[derive(Debug, Clone)]
pub struct DeliveryLocks {
    /// `None` when the platform names no directory for them.
    dir: Option<PathBuf>,
    timeout: Duration,
}

impl DeliveryLocks {
    /// The locks shared by every `panoptes` process of this user: `panoptes/locks` in the
    /// platform's state directory, or in its cache directory where there is none (macOS).
    ///
    /// Not the runtime directory, which is not set in every environment (cron, `sudo`, some
    /// containers): processes that disagree on the directory do not exclude each other.
    pub fn system() -> Self {
        let base = dirs::state_dir().or_else(dirs::cache_dir);
        Self {
            dir: base.map(|dir| dir.join("panoptes").join("locks")),
            timeout: LOCK_TIMEOUT,
        }
    }

    /// Locks kept in `dir`, which is created when needed.
    pub fn in_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: Some(dir.into()),
            timeout: LOCK_TIMEOUT,
        }
    }

    /// The same locks, waiting at most `timeout` for one.
    #[must_use]
    pub fn with_timeout(self, timeout: Duration) -> Self {
        Self { timeout, ..self }
    }

    /// Waits for the lock of `terminal` (a tty, or another name for one place to type into) and
    /// holds it until the guard is dropped. Blocks the thread.
    ///
    /// # Errors
    /// [`SendError::Busy`] if others still hold it when the timeout runs out.
    pub(super) fn acquire(&self, terminal: &str) -> Result<DeliveryGuard, SendError> {
        if cfg!(not(unix)) {
            return Ok(DeliveryGuard { locked: None });
        }
        let deadline = Instant::now() + self.timeout;
        let file = match self.open(terminal) {
            Ok(file) => file,
            Err(err) => return Ok(DeliveryGuard::unlocked(terminal, &err)),
        };
        loop {
            match try_lock(&file) {
                Ok(true) => return Ok(DeliveryGuard { locked: Some(file) }),
                Ok(false) => {}
                Err(err) => return Ok(DeliveryGuard::unlocked(terminal, &err)),
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(SendError::Busy);
            }
            std::thread::sleep(left.min(RETRY_INTERVAL));
        }
    }

    /// Opens the lock file of `terminal`, creating it and its directory if needed.
    fn open(&self, terminal: &str) -> io::Result<File> {
        let dir = self.dir.as_deref().ok_or(io::ErrorKind::NotFound)?;
        fs::create_dir_all(dir)?;
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(dir.join(lock_file_name(terminal)))
    }
}

/// The turn to type into one terminal. Dropping it lets the next delivery start.
#[must_use]
#[derive(Debug)]
pub(super) struct DeliveryGuard {
    /// `None` when there is no lock to hold.
    locked: Option<File>,
}

impl DeliveryGuard {
    /// Lets a delivery to `terminal` go ahead although its lock cannot be taken.
    fn unlocked(terminal: &str, err: &io::Error) -> Self {
        warn!(
            terminal,
            error = %err,
            "cannot lock the terminal: a message sent to it at the same moment could mix with this one"
        );
        Self { locked: None }
    }
}

impl Drop for DeliveryGuard {
    fn drop(&mut self) {
        if let Some(file) = &self.locked {
            unlock(file);
        }
    }
}

/// Takes the lock of `file` if nobody holds it.
#[cfg(unix)]
fn try_lock(file: &File) -> io::Result<bool> {
    use rustix::fs::{FlockOperation, flock};
    use rustix::io::Errno;
    match flock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(Errno::WOULDBLOCK | Errno::INTR) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

#[cfg(not(unix))]
fn try_lock(_file: &File) -> io::Result<bool> {
    Ok(true)
}

/// Releases the lock of `file` now. Closing the file could release it a little later: a command
/// that another thread is just starting has a copy of it until it runs.
#[cfg(unix)]
fn unlock(file: &File) {
    let _ = rustix::fs::flock(file, rustix::fs::FlockOperation::Unlock);
}

#[cfg(not(unix))]
fn unlock(_file: &File) {}

/// The file name for `terminal`: every byte other than a letter, a digit, `-` or `_` becomes
/// `%XX`, so that it stays one plain name in the directory and no two terminals share one.
fn lock_file_name(terminal: &str) -> String {
    let mut name = String::new();
    for byte in terminal.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
            name.push(char::from(byte));
        } else {
            name.push_str(&format!("%{byte:02X}"));
        }
    }
    name + ".lock"
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rstest::rstest;
    use std::io::{BufRead, BufReader, Read};
    use std::path::Path;
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc;
    use tempfile::TempDir;

    const TTY: &str = "/dev/ttys005";

    /// Set for the process started by [`Holder`]: the directory of the lock it takes.
    const HOLDER_DIR: &str = "PANOPTES_TEST_LOCK_HOLDER_DIR";

    fn locks(dir: &TempDir, timeout_ms: u64) -> DeliveryLocks {
        DeliveryLocks::in_dir(dir.path().join("locks"))
            .with_timeout(Duration::from_millis(timeout_ms))
    }

    #[test]
    fn a_terminal_is_locked_until_the_guard_is_dropped() {
        let dir = TempDir::new().unwrap();
        let locks = locks(&dir, 50);
        let guard = locks.acquire(TTY).unwrap();
        assert_eq!(locks.acquire(TTY).unwrap_err(), SendError::Busy);
        drop(guard);
        assert!(locks.acquire(TTY).is_ok());
    }

    #[test]
    fn different_terminals_do_not_wait_for_each_other() {
        let dir = TempDir::new().unwrap();
        let locks = locks(&dir, 0);
        let _one = locks.acquire("/dev/ttys001").unwrap();
        let _two = locks.acquire("/dev/ttys002").unwrap();
    }

    #[test]
    fn a_waiting_delivery_starts_when_the_lock_is_released() {
        let dir = TempDir::new().unwrap();
        let locks = locks(&dir, 20_000);
        let guard = locks.acquire(TTY).unwrap();
        let (acquired, waiting) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let guard = locks.acquire(TTY);
                acquired.send(guard.is_ok()).unwrap();
            });
            let early = waiting.recv_timeout(Duration::from_millis(100));
            assert!(early.is_err(), "the lock was given out twice");
            drop(guard);
            assert_eq!(waiting.recv_timeout(Duration::from_secs(20)), Ok(true));
        });
    }

    /// Not a test by itself: the process that [`Holder`] starts runs it to take the lock.
    #[test]
    fn hold_the_lock_in_a_separate_process() {
        let Some(dir) = std::env::var_os(HOLDER_DIR) else {
            return;
        };
        let _guard = DeliveryLocks::in_dir(dir).acquire(TTY).unwrap();
        println!("holding the lock");
        // Until the test kills this process, or ends and closes the pipe.
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
    }

    /// Another process holding the lock of [`TTY`].
    struct Holder {
        process: Child,
        _stdin: Option<ChildStdin>,
    }

    impl Holder {
        fn start(dir: &Path) -> Self {
            let test = "terminal::delivery_lock::tests::hold_the_lock_in_a_separate_process";
            let mut process = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(HOLDER_DIR, dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let stdin = process.stdin.take();
            let stdout = BufReader::new(process.stdout.take().unwrap());
            let is_holding = stdout
                .lines()
                .map_while(Result::ok)
                .any(|line| line.contains("holding the lock"));
            assert!(is_holding, "the other process did not get the lock");
            Self {
                process,
                _stdin: stdin,
            }
        }

        /// Kills the process (`SIGKILL`), so that it cannot release anything itself.
        fn kill(mut self) {
            self.process.kill().unwrap();
            self.process.wait().unwrap();
        }
    }

    #[test]
    fn another_process_excludes_this_one_until_it_dies() {
        let dir = TempDir::new().unwrap();
        let locks = locks(&dir, 100);
        let holder = Holder::start(&dir.path().join("locks"));
        assert_eq!(locks.acquire(TTY).unwrap_err(), SendError::Busy);
        assert!(locks.acquire("/dev/ttys006").is_ok(), "another terminal");
        holder.kill();
        assert!(locks.acquire(TTY).is_ok());
    }

    #[test]
    fn delivery_goes_on_without_a_lock_when_there_is_no_place_for_it() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, "").unwrap();
        for locks in [
            DeliveryLocks::in_dir(file.join("locks")),
            DeliveryLocks {
                dir: None,
                timeout: LOCK_TIMEOUT,
            },
        ] {
            let _one = locks.acquire(TTY).unwrap();
            let _two = locks.acquire(TTY).unwrap();
        }
    }

    #[test]
    fn the_lock_file_is_private_and_stays() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        drop(locks(&dir, 0).acquire(TTY).unwrap());
        let file = dir.path().join("locks/%2Fdev%2Fttys005.lock");
        let mode = fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[rstest]
    #[case::macos_tty("/dev/ttys005", "%2Fdev%2Fttys005.lock")]
    #[case::linux_pty("/dev/pts/3", "%2Fdev%2Fpts%2F3.lock")]
    #[case::process("pid-500", "pid-500.lock")]
    #[case::parent_directory("../x", "%2E%2E%2Fx.lock")]
    #[case::percent_sign("%2F", "%252F.lock")]
    #[case::not_ascii("é\n", "%C3%A9%0A.lock")]
    fn terminals_have_safe_file_names(#[case] terminal: &str, #[case] expected: &str) {
        assert_eq!(lock_file_name(terminal), expected);
    }
}
