//! Pseudo-terminal harness for running the real `panoptes` TUI end to end.
//!
//! Uses safe `rustix::pty` and `rustix::termios` (zero `unsafe`), spawns the compiled
//! `panoptes` binary attached to a real PTY slave, feeds all output into [`Screen`], and
//! cleans up the child on drop so a failing test never leaves an orphan process behind.

#![cfg(unix)]

use super::screen::{DEFAULT_COLS, DEFAULT_ROWS, Screen};
use rustix::fs::{Mode, OFlags, fcntl_getfl, fcntl_setfl};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{Pid, Signal, kill_process};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Keys that can be sent to a running PTY session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Enter,
    Esc,
    Tab,
    BackTab,
    Up,
    Down,
    Right,
    Left,
    Backspace,
    CtrlC,
    CtrlU,
    Char(char),
}

/// A live `panoptes` TUI process attached to a pseudo-terminal.
pub struct PtySession {
    child: Option<Child>,
    master_write: Option<File>,
    screen: Arc<Mutex<Screen>>,
    stop_reader: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    log_file: Option<PathBuf>,
}

impl PtySession {
    /// Spawns `cmd` attached to a fresh PTY of size [`DEFAULT_COLS`] × [`DEFAULT_ROWS`].
    pub fn spawn(cmd: Command) -> Self {
        Self::spawn_with_size(cmd, DEFAULT_COLS, DEFAULT_ROWS)
    }

    /// Spawns `cmd` attached to a fresh PTY of size `cols` × `rows`.
    pub fn spawn_with_size(mut cmd: Command, cols: usize, rows: usize) -> Self {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("openpt");
        fcntl_setfd(&master, FdFlags::CLOEXEC).expect("set CLOEXEC on master");
        grantpt(&master).expect("grantpt");
        unlockpt(&master).expect("unlockpt");
        let slave_name = ptsname(&master, Vec::new()).expect("ptsname");
        let slave = rustix::fs::open(
            &slave_name,
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("open PTY slave");

        let winsize = winsize(cols, rows);
        tcsetwinsize(&master, winsize).expect("tcsetwinsize on master");
        tcsetwinsize(&slave, winsize).expect("tcsetwinsize on slave");

        let stdin_fd = slave.try_clone().expect("clone slave for stdin");
        let stdout_fd = slave.try_clone().expect("clone slave for stdout");
        let stderr_fd = slave;

        cmd.env("TERM", "xterm-256color")
            .stdin(Stdio::from(stdin_fd))
            .stdout(Stdio::from(stdout_fd))
            .stderr(Stdio::from(stderr_fd));

        let child = cmd.spawn().expect("spawn panoptes in PTY");

        let master_read_fd = master.try_clone().expect("clone master for reader");
        let flags = fcntl_getfl(&master_read_fd).expect("fcntl_getfl");
        fcntl_setfl(&master_read_fd, flags | OFlags::NONBLOCK).expect("set O_NONBLOCK on master");
        let master_read = File::from(master_read_fd);
        let master_write = File::from(master);

        let screen = Arc::new(Mutex::new(Screen::new(cols, rows)));
        let stop_reader = Arc::new(AtomicBool::new(false));
        let reader_screen = Arc::clone(&screen);
        let reader_stop = Arc::clone(&stop_reader);
        let reader = thread::spawn(move || read_loop(master_read, reader_screen, reader_stop));

        Self {
            child: Some(child),
            master_write: Some(master_write),
            screen,
            stop_reader,
            reader: Some(reader),
            log_file: None,
        }
    }

    /// Attaches a log file whose contents are appended to timeout panic dumps.
    pub fn with_log_file(mut self, path: PathBuf) -> Self {
        self.log_file = Some(path);
        self
    }

    fn format_log_dump(&self) -> String {
        let Some(path) = &self.log_file else {
            return String::new();
        };
        match fs::read_to_string(path) {
            Ok(contents) if !contents.is_empty() => {
                format!(
                    "\n--- LOG ({}) ---\n{contents}\n--- END LOG ---",
                    path.display()
                )
            }
            _ => String::new(),
        }
    }

    /// Writes raw bytes to the PTY master (as if typed by the user).
    pub fn send_bytes(&mut self, bytes: &[u8]) {
        let writer = self.master_write.as_mut().expect("PTY master still open");
        writer.write_all(bytes).expect("write to PTY master");
        writer.flush().expect("flush PTY master");
    }

    /// Types UTF-8 text into the PTY.
    pub fn send_text(&mut self, text: &str) {
        self.send_bytes(text.as_bytes());
    }

    /// Sends a single keystroke to the PTY.
    pub fn send_key(&mut self, key: Key) {
        match key {
            Key::Enter => self.send_bytes(b"\r"),
            Key::Esc => self.send_bytes(b"\x1b"),
            Key::Tab => self.send_bytes(b"\t"),
            Key::BackTab => self.send_bytes(b"\x1b[Z"),
            Key::Up => self.send_bytes(b"\x1b[A"),
            Key::Down => self.send_bytes(b"\x1b[B"),
            Key::Right => self.send_bytes(b"\x1b[C"),
            Key::Left => self.send_bytes(b"\x1b[D"),
            Key::Backspace => self.send_bytes(b"\x7f"),
            Key::CtrlC => self.send_bytes(b"\x03"),
            Key::CtrlU => self.send_bytes(b"\x15"),
            Key::Char(ch) => {
                let mut buf = [0u8; 4];
                self.send_bytes(ch.encode_utf8(&mut buf).as_bytes());
            }
        }
    }

    /// Sends `signal` to the running dashboard.
    pub fn signal(&self, signal: Signal) {
        let child = self.child.as_ref().expect("child still running");
        kill_process(Pid::from_child(child), signal).expect("signal panoptes");
    }

    /// Whether the dashboard currently shows the terminal's cursor.
    pub fn cursor_visible(&self) -> bool {
        self.screen.lock().expect("screen lock").cursor_visible()
    }

    /// Changes the size of the terminal, which the dashboard redraws completely.
    pub fn resize(&self, cols: usize, rows: usize) {
        let master = self.master_write.as_ref().expect("PTY master still open");
        tcsetwinsize(master, winsize(cols, rows)).expect("tcsetwinsize on master");
    }

    /// Stops taking the dashboard's output, as a stalled remote connection does: its writes block
    /// once the kernel's buffer is full.
    pub fn stop_reading(&mut self) {
        self.stop_reader.store(true, Ordering::Relaxed);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }

    /// Takes the terminal away, as closing its window does, sends `SIGHUP`, and returns how the
    /// dashboard exits.
    pub fn hang_up(mut self, timeout: Duration) -> ExitStatus {
        // The reader has the only other descriptor of the PTY master.
        self.stop_reading();
        self.master_write.take();
        self.signal(Signal::HUP);
        self.wait_exit(timeout)
    }

    /// Snapshot of the current rendered screen text.
    pub fn screen_text(&self) -> String {
        self.screen.lock().expect("screen lock").text()
    }

    /// Waits until the rendered screen contains `needle`, or panics with the full screen dump.
    pub fn wait_for_text(&self, needle: &str, timeout: Duration) {
        self.wait_for_predicate(
            &format!("screen to contain {needle:?}"),
            timeout,
            |screen| screen.contains(needle),
        );
    }

    /// Waits until `needle` disappears from the rendered screen, or panics with a screen dump.
    pub fn wait_for_text_absent(&self, needle: &str, timeout: Duration) {
        self.wait_for_predicate(
            &format!("screen to not contain {needle:?}"),
            timeout,
            |screen| !screen.contains(needle),
        );
    }

    /// Waits until `pred(&screen_text)` returns true, or panics with the full screen dump.
    pub fn wait_for_predicate(
        &self,
        description: &str,
        timeout: Duration,
        pred: impl Fn(&str) -> bool,
    ) {
        let deadline = Instant::now() + timeout;
        loop {
            let text = self.screen_text();
            if pred(&text) {
                return;
            }
            if Instant::now() >= deadline {
                let log_dump = self.format_log_dump();
                panic!(
                    "timed out after {timeout:?} waiting for {description}\n--- SCREEN ---\n{text}\n--- END SCREEN ---{log_dump}"
                );
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    /// Sends `q` to quit the dashboard, asserts exit status 0, and verifies that the alternate
    /// screen was entered and cleanly left.
    ///
    /// The time limit is generous: quitting first finishes an action in progress, and macOS can
    /// take seconds to check each new script that the action runs.
    pub fn quit_and_wait(mut self) {
        self.send_key(Key::Char('q'));
        let (status, screen) = self.wait_closed(Duration::from_secs(20));
        assert!(
            status.success(),
            "panoptes did not exit cleanly after 'q': {status}\n--- SCREEN ---\n{}\n--- END SCREEN ---",
            screen.text()
        );
    }

    /// Waits for the dashboard to exit on its own, verifies that it entered the alternate screen
    /// and left it, and returns its exit status with the final screen.
    pub fn wait_closed(mut self, timeout: Duration) -> (ExitStatus, Screen) {
        let status = self.wait_exit(timeout);
        // Allow the reader thread to drain the final LeaveAlternateScreen bytes.
        let drain_deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < drain_deadline {
            if !self.screen.lock().expect("screen lock").in_alt_screen() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        self.master_write.take();
        self.stop_reading();
        let screen = self.screen.lock().expect("screen lock").clone();
        assert!(
            screen.entered_alt_screen(),
            "TUI never entered alternate screen"
        );
        assert!(
            !screen.in_alt_screen(),
            "TUI did not leave alternate screen on exit"
        );
        (status, screen)
    }

    /// Waits for the dashboard to exit on its own.
    pub fn wait_exit(&mut self, timeout: Duration) -> ExitStatus {
        let child = self.child.as_mut().expect("child still running");
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                self.child = None;
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                self.child = None;
                let screen = self.screen_text();
                let log_dump = self.format_log_dump();
                panic!(
                    "timed out waiting for panoptes to exit after {timeout:?}\n--- SCREEN ---\n{screen}\n--- END SCREEN ---{log_dump}"
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.master_write.take();
        self.stop_reading();
    }
}

fn winsize(cols: usize, rows: usize) -> Winsize {
    Winsize {
        ws_row: u16::try_from(rows).expect("rows fit in u16"),
        ws_col: u16::try_from(cols).expect("cols fit in u16"),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn read_loop(mut master: File, screen: Arc<Mutex<Screen>>, stop: Arc<AtomicBool>) {
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Relaxed) {
        match master.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Ok(mut guard) = screen.lock() {
                    guard.feed(&buf[..n]);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            // On Linux, closing the slave side causes EIO on master reads.
            Err(_) => break,
        }
    }
}
