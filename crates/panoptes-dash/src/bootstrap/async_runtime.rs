//! The Tokio runtime of the process, and how it ends: without waiting for background work that
//! nobody needs any more.

use anyhow::{Context, Result};
use panoptes_dash_core::terminal::cancel_commands;
use std::future::Future;
use std::time::Duration;
use tokio::runtime::Runtime;

/// How long exiting waits for blocking work that is still running: enough for a cancelled command
/// to be killed and reaped, whereas parsing a large transcript is simply abandoned.
const EXIT_GRACE: Duration = Duration::from_millis(500);

/// The Tokio runtime. Dropping it, also while a panic unwinds, stops every external command and
/// ends within [`EXIT_GRACE`].
///
/// A plain Tokio runtime waits for its blocking tasks when it is dropped, for example for a quota
/// check on a slow network. Whatever must not be cut short has to be awaited inside
/// [`Self::block_on`].
pub struct AsyncRuntime {
    /// `None` only while dropping.
    runtime: Option<Runtime>,
}

impl AsyncRuntime {
    /// Starts the multi-threaded runtime.
    ///
    /// # Errors
    /// The system refused the threads or the event queue.
    pub fn start() -> Result<Self> {
        let runtime = Runtime::new().context("cannot start the async runtime")?;
        Ok(Self {
            runtime: Some(runtime),
        })
    }

    /// Runs `future` to completion on the current thread.
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime
            .as_ref()
            .expect("the runtime is only taken by `drop`")
            .block_on(future)
    }
}

impl Drop for AsyncRuntime {
    fn drop(&mut self) {
        cancel_commands();
        if let Some(runtime) = self.runtime.take() {
            shut_down(runtime);
        }
    }
}

fn shut_down(runtime: Runtime) {
    runtime.shutdown_timeout(EXIT_GRACE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    // `AsyncRuntime` itself is not dropped here: it would stop the commands of other tests.
    #[test]
    fn blocking_work_does_not_hold_up_the_exit() {
        const STUCK_FOR: Duration = Duration::from_secs(60);
        let runtime = Runtime::new().unwrap();
        let (started_tx, started) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        runtime.spawn_blocking(move || {
            started_tx.send(()).unwrap();
            let _ = released.recv_timeout(STUCK_FOR);
        });
        started.recv().unwrap();

        let asked = Instant::now();
        shut_down(runtime);

        assert!(asked.elapsed() < STUCK_FOR / 2, "{:?}", asked.elapsed());
        drop(release);
    }
}
