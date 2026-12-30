//! The commands being run, each the leader of a process group: starting, reaping and killing them,
//! one by one or all at once ([`cancel_commands`]).

use std::io;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Kills every command that a [`SystemRunner`](super::SystemRunner) of this process is running,
/// along with the processes those started, and makes every later one fail without starting, with
/// [`RunError::Cancelled`](super::RunError::Cancelled).
///
/// This cannot be undone: it is for a process about to exit, which must neither wait for a slow
/// command nor leave it behind. First let whatever must not be cut short finish (a message
/// being typed, a session being stopped to be relaunched), since its commands stop too.
///
/// Returns at once, with the commands killed: the process may exit right away. If it does not,
/// each one is reaped by the thread running it, within a few milliseconds.
pub fn cancel_commands() {
    COMMANDS.cancel();
}

/// The commands of this process.
pub(super) static COMMANDS: Commands = Commands::new();

/// The commands being run, so that all of them can be stopped at once.
///
/// Each command leads a process group of its own, whose id is its PID. Killing the group also
/// reaches the processes that the command started. It keeps `Ctrl+C` in the terminal from
/// reaching the command too, so the process has to stop its commands itself when it is
/// interrupted.
#[derive(Debug)]
pub(super) struct Commands {
    /// Set by [`Self::cancel`], never cleared.
    cancelled: AtomicBool,
    /// PIDs of the commands started and not reaped yet. Until then the system gives their
    /// number to no other process, so signalling it cannot hit a stranger.
    unreaped: Mutex<Vec<u32>>,
}

impl Commands {
    pub(super) const fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            unreaped: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn cancel(&self) {
        // Before looking at the list: a command added to it later finds the flag set.
        self.cancelled.store(true, Ordering::SeqCst);
        for &pid in self.unreaped().iter() {
            kill_group(pid);
        }
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Starts `command` as the leader of a new process group.
    pub(super) fn start(&'static self, command: &mut Command) -> io::Result<Started> {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(command, 0);
        let child = command.spawn()?;
        self.unreaped().push(child.id());
        Ok(Started {
            child,
            commands: self,
        })
    }

    pub(super) fn unreaped(&self) -> MutexGuard<'_, Vec<u32>> {
        self.unreaped.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A command that was started by [`Commands::start`].
#[derive(Debug)]
pub(super) struct Started {
    pub(super) child: Child,
    commands: &'static Commands,
}

impl Started {
    /// Reaps the command if it has exited. What it left running is not touched.
    pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        // The list is locked across both steps, so nobody signals a PID that was just freed.
        let mut unreaped = self.commands.unreaped();
        let status = self.child.try_wait()?;
        if status.is_some() {
            unreaped.retain(|&pid| pid != self.child.id());
        }
        Ok(status)
    }

    /// Kills the command and the processes it started, unless it has been reaped already.
    pub(super) fn kill_and_reap(&mut self) {
        let pid = self.child.id();
        {
            let mut unreaped = self.commands.unreaped();
            let Some(at) = unreaped.iter().position(|&other| other == pid) else {
                return;
            };
            kill_group(pid);
            unreaped.swap_remove(at);
        }
        // Without process groups, this is what kills the command. Both calls fail only if it
        // is gone, which is the outcome we want anyway; the caller reports what got us here.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Kills every process in the group led by the unreaped command `pid`.
#[cfg(unix)]
fn kill_group(pid: u32) {
    use rustix::process::{Pid, Signal, kill_process_group};
    if let Some(group) = i32::try_from(pid).ok().and_then(Pid::from_raw) {
        // Fails only if every process in the group has exited.
        let _ = kill_process_group(group, Signal::KILL);
    }
}

/// There are no process groups: [`Started::kill_and_reap`] kills the command alone.
#[cfg(not(unix))]
fn kill_group(_pid: u32) {}
