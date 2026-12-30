//! Terminal setup and teardown. [`TerminalSession`] puts the terminal into raw mode on the
//! alternate screen and restores it on every exit path: setup failure, drop, panic, and an exit
//! forced from another thread ([`restore_within`]).
//!
//! The panic hook tells the panics that end the dashboard from those of background tasks, which
//! Tokio catches: the latter only go to the log, and leave the screen alone.

use anyhow::Result;
use crossterm::cursor::Show;
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::backtrace::{Backtrace, BacktraceStatus};
use std::io::{self, Stdout};
use std::mem::ManuallyDrop;
use std::panic::{self, PanicHookInfo};
use std::sync::{Mutex, MutexGuard, Once, PoisonError, mpsc};
use std::thread::{self, ThreadId};
use std::time::Duration;

/// The thread that draws the dashboard, while the terminal is set up for it. Locked while the
/// terminal is being restored, so that no thread ends the process halfway.
static DRAWING_THREAD: Mutex<Option<ThreadId>> = Mutex::new(None);

/// The dashboard's terminal, restored when dropped.
pub struct TerminalSession {
    /// Never dropped: ratatui would show the cursor, which [`restore`] does, and report a failure
    /// with `eprintln!`, which panics when the terminal is gone.
    terminal: ManuallyDrop<Terminal<CrosstermBackend<Stdout>>>,
}

impl TerminalSession {
    /// Enters raw mode, the alternate screen and bracketed paste. If any step fails, the
    /// terminal is restored before the error is returned.
    pub fn enter() -> Result<Self> {
        install_panic_hook();
        enable_raw_mode()?;
        *drawing_thread() = Some(thread::current().id());
        let setup = execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)
            .map_err(anyhow::Error::from)
            .and_then(|()| Terminal::new(CrosstermBackend::new(io::stdout())).map_err(Into::into));
        match setup {
            Ok(terminal) => Ok(Self {
                terminal: ManuallyDrop::new(terminal),
            }),
            Err(err) => {
                restore();
                Err(err)
            }
        }
    }

    /// The ratatui terminal.
    pub fn terminal(&mut self) -> &mut Terminal<CrosstermBackend<Stdout>> {
        &mut self.terminal
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        restore();
    }
}

/// Leaves raw mode, bracketed paste and the alternate screen, and shows the cursor. Errors are
/// ignored, since the terminal may be gone. Does nothing if the terminal is not set up.
fn restore() {
    let mut drawing_thread = drawing_thread();
    if drawing_thread.is_none() {
        return;
    }
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        DisableBracketedPaste,
        LeaveAlternateScreen,
        Show
    );
    *drawing_thread = None;
}

fn drawing_thread() -> MutexGuard<'static, Option<ThreadId>> {
    DRAWING_THREAD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Restores the terminal before the process is ended from another thread than the one that draws,
/// but gives up after `timeout`: the terminal may be the very reason why that thread is stuck.
pub fn restore_within(timeout: Duration) {
    let (done_tx, done) = mpsc::channel();
    thread::spawn(move || {
        restore();
        let _ = done_tx.send(());
    });
    let _ = done.recv_timeout(timeout);
}

/// Installs the hook that reports panics without spoiling the screen:
/// - on the thread that draws, a panic ends the dashboard. The terminal is restored before the
///   default message is printed, so that it stays readable;
/// - on any other thread, it ends one background task and the dashboard goes on. It is only
///   logged, as printing would garble the screen.
///
/// Once the terminal is restored, every panic is printed.
fn install_panic_hook() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let drawing_thread = *drawing_thread();
            if dashboard_survives(drawing_thread, thread::current().id()) {
                log_panic(info);
            } else {
                restore();
                previous(info);
            }
        }));
    });
}

/// Whether the dashboard drawn by `drawing_thread`, if any, goes on after a panic on `panicking`.
fn dashboard_survives(drawing_thread: Option<ThreadId>, panicking: ThreadId) -> bool {
    drawing_thread.is_some_and(|drawing| drawing != panicking)
}

/// Logs what the default hook prints, with a backtrace under the same conditions
/// (`RUST_BACKTRACE`).
fn log_panic(info: &PanicHookInfo<'_>) {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message");
    let backtrace = Backtrace::capture();
    let backtrace = (backtrace.status() == BacktraceStatus::Captured).then_some(backtrace);
    tracing::error!(
        panic = message,
        location = info.location().map(tracing::field::display),
        thread = thread::current().name(),
        backtrace = backtrace.as_ref().map(tracing::field::display),
        "a background task panicked"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::{env, fs};
    use tempfile::TempDir;

    /// Names the thread that panics in [`panicking_process`].
    const PANIC_IN: &str = "PANOPTES_TEST_PANIC_IN";
    /// The file that [`panicking_process`] logs to.
    const LOG_FILE: &str = "PANOPTES_TEST_LOG";

    const LEAVE_ALTERNATE_SCREEN: &str = "\u{1b}[?1049l";

    /// A process whose test thread draws the dashboard. It installs the panic hook, which is
    /// global, so it is not run along with the other tests but by [`run_panicking_process`].
    #[test]
    #[ignore = "run by the tests that need a panicking process"]
    fn panicking_process() {
        let (Ok(panic_in), Ok(log)) = (env::var(PANIC_IN), env::var(LOG_FILE)) else {
            return;
        };
        tracing_subscriber::fmt()
            .with_writer(fs::File::create(log).unwrap())
            .with_ansi(false)
            .init();
        *drawing_thread() = Some(thread::current().id());
        install_panic_hook();
        if panic_in == "drawing thread" {
            panic!("cannot draw");
        }
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let task = tokio::spawn(async { panic!("bad {}", "transcript") });
            assert!(task.await.unwrap_err().is_panic());
            let blocking = tokio::task::spawn_blocking(|| panic!("bad file"));
            assert!(blocking.await.unwrap_err().is_panic());
        });
        assert!(drawing_thread().is_some(), "the terminal was restored");
    }

    /// Runs [`panicking_process`]; returns whether it succeeded, its whole output (stdout and
    /// stderr in the order they were written), and its log.
    fn run_panicking_process(panic_in: &str, backtrace: &str) -> (bool, String, String) {
        let dir = TempDir::new().unwrap();
        let log = dir.path().join("log");
        let output_path = dir.path().join("output");
        let output = fs::File::create(&output_path).unwrap();
        let status = Command::new(env::current_exe().unwrap())
            .args(["--exact", "tui::terminal::tests::panicking_process"])
            .args(["--ignored", "--nocapture"])
            .env(PANIC_IN, panic_in)
            .env(LOG_FILE, &log)
            .env("RUST_BACKTRACE", backtrace)
            .env_remove("RUST_LIB_BACKTRACE")
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .status()
            .unwrap();
        let read = |path| fs::read_to_string(path).unwrap();
        (status.success(), read(&output_path), read(&log))
    }

    #[test]
    fn only_a_panic_on_another_thread_than_the_drawing_one_leaves_the_dashboard_running() {
        let this = thread::current().id();
        let other = thread::spawn(|| thread::current().id()).join().unwrap();

        assert!(dashboard_survives(Some(this), other));
        assert!(!dashboard_survives(Some(this), this));
        // Nothing is drawn yet, or any more.
        assert!(!dashboard_survives(None, other));
    }

    #[test]
    fn a_panic_in_a_background_task_is_logged_and_leaves_the_screen_alone() {
        let (success, output, log) = run_panicking_process("background", "0");

        assert!(success, "{output}");
        assert!(!output.contains('\u{1b}'), "{output:?}");
        assert!(!output.contains("panicked"), "{output}");
        for message in ["bad transcript", "bad file"] {
            let line = log.lines().find(|line| line.contains(message));
            let line = line.unwrap_or_else(|| panic!("no {message:?} in the log: {log}"));
            assert!(line.contains("ERROR"), "{line}");
            assert!(line.contains("terminal.rs:"), "{line}");
        }
        assert!(!log.contains("backtrace"), "{log}");
    }

    #[test]
    fn a_background_panic_is_logged_with_its_backtrace_when_enabled() {
        let (success, output, log) = run_panicking_process("background", "1");
        assert!(success, "{output}");
        assert!(!output.contains("panicked"), "{output}");
        assert!(log.contains("backtrace="), "{log}");
        assert!(log.contains("panicking_process"), "{log}");
    }

    #[test]
    fn a_panic_of_the_drawing_thread_is_printed_after_the_screen_is_restored() {
        let (success, output, _log) = run_panicking_process("drawing thread", "0");

        assert!(!success, "{output}");
        let restored = output.find(LEAVE_ALTERNATE_SCREEN).expect("not restored");
        let reported = output.find("cannot draw").expect("not reported");
        assert!(restored < reported, "{output:?}");
        assert!(output.contains("terminal.rs:"), "{output}");
    }
}
