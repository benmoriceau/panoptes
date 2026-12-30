//! Terminal setup and teardown. [`TerminalSession`] puts the terminal into raw mode on the
//! alternate screen and restores it on every exit path: setup failure, drop, panic, and an exit
//! forced from another thread ([`restore_within`]).

use anyhow::Result;
use crossterm::cursor::Show;
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::io::{self, Stdout};
use std::mem::ManuallyDrop;
use std::sync::{Mutex, Once, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

/// Whether the terminal is set up for the dashboard. Locked while it is being restored, so that
/// no thread ends the process halfway.
static ACTIVE: Mutex<bool> = Mutex::new(false);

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
        *ACTIVE.lock().unwrap_or_else(PoisonError::into_inner) = true;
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
    let mut active = ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
    if !*active {
        return;
    }
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        DisableBracketedPaste,
        LeaveAlternateScreen,
        Show
    );
    *active = false;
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

/// Restores the terminal before the default panic message is printed, so it stays readable.
fn install_panic_hook() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            previous(info);
        }));
    });
}
