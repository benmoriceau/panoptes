//! The signals that end the dashboard: `SIGTERM`, `SIGHUP` and `SIGINT` ([`ExitSignals`]).
//!
//! The first one asks for the same orderly exit as `q`. `Ctrl+C` in the dashboard is not among
//! them: it reaches the process as a key while the terminal is in raw mode.
//!
//! One-shot subcommands are ended by a signal at once, as any command is: they change nothing in
//! the terminal, and their plugins exit when their stdin closes. All they do first is kill the
//! external commands they are running ([`end_with_commands`]).

use futures_util::stream::{self, BoxStream};
use futures_util::{Stream, StreamExt};
use panoptes_dash_core::terminal::cancel_commands;
use std::future::{Future, pending};
use std::process;
use std::time::Duration;
use tokio::sync::watch;

/// How long the dashboard may take to close after a signal before the process is ended anyway.
/// It normally takes milliseconds, but the event loop can be stuck writing to a terminal that no
/// longer accepts output.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

/// A signal that asks the process to exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitSignal {
    /// `SIGHUP`: the terminal was closed.
    Hangup,
    /// `SIGINT`: `Ctrl+C` once the terminal is out of raw mode, or `kill -INT`.
    Interrupt,
    /// `SIGTERM`: a plain `kill`, or the system shutting down.
    Terminate,
}

impl ExitSignal {
    const fn number(self) -> u8 {
        match self {
            Self::Hangup => 1,
            Self::Interrupt => 2,
            Self::Terminate => 15,
        }
    }

    /// The exit status of a process ended by this signal: by convention, 128 plus its number.
    pub const fn exit_status(self) -> u8 {
        128 + self.number()
    }
}

/// From now on, `SIGINT` and `SIGTERM` end the process together with the external commands it is
/// running. For one-shot subcommands.
///
/// Those commands run in process groups of their own, so `Ctrl+C` in the terminal does not reach
/// them. A message waiting for a macOS permission prompt, for example, would still be typed once
/// the user answers it.
///
/// `SIGHUP` keeps its default effect, because listening for it would undo `nohup`.
pub fn end_with_commands() {
    let mut signals = subscribe(&[ExitSignal::Interrupt, ExitSignal::Terminate]);
    tokio::spawn(async move {
        if let Some(signal) = signals.next().await {
            cancel_commands();
            die_of(signal);
        }
    });
}

/// Ends the process by the default effect of `signal`, not by exiting with its status: a shell
/// only stops the loop around an interrupted command if the signal is what ended it.
#[cfg(unix)]
fn die_of(signal: ExitSignal) -> ! {
    // Returns only for a signal that does not end a process by default.
    let _ = signal_hook::low_level::emulate_default_handler(signal.number().into());
    process::exit(signal.exit_status().into())
}

#[cfg(not(unix))]
fn die_of(signal: ExitSignal) -> ! {
    process::exit(signal.exit_status().into())
}

/// Listens for [`ExitSignal`]s on behalf of the dashboard, from [`Self::listen`] until the process
/// ends.
pub struct ExitSignals {
    requested: watch::Receiver<Option<ExitSignal>>,
    closed: watch::Sender<bool>,
}

impl ExitSignals {
    /// Starts listening. From now on these signals no longer end the process by themselves.
    ///
    /// `force_exit` must end the process, from a runtime thread. It is called when the orderly
    /// exit is not to be waited for: see [`until_forced`].
    pub fn listen(force_exit: impl FnOnce(ExitSignal) + Send + 'static) -> Self {
        let (requested_tx, requested) = watch::channel(None);
        let (closed, closed_rx) = watch::channel(false);
        let signals = subscribe(&[
            ExitSignal::Hangup,
            ExitSignal::Interrupt,
            ExitSignal::Terminate,
        ]);
        tokio::spawn(async move {
            force_exit(until_forced(signals, requested_tx, closed_rx).await);
        });
        Self { requested, closed }
    }

    /// Resolves once a signal has asked for an orderly exit.
    pub fn exit_requested(&self) -> impl Future<Output = ()> + Send + use<> {
        let mut requested = self.requested.clone();
        async move {
            if requested.wait_for(Option::is_some).await.is_err() {
                pending().await
            }
        }
    }

    /// Tells that the dashboard has closed and its terminal is restored.
    pub fn dashboard_closed(&self) {
        self.closed.send_replace(true);
    }

    /// The signal that asked for an orderly exit, if any did.
    pub fn received(&self) -> Option<ExitSignal> {
        *self.requested.borrow()
    }
}

/// Publishes the first signal on `requested`, and returns the one that ends the process at once:
/// - any further signal, or the first one if the dashboard has already `closed` on its own (the
///   user quit, then presses `Ctrl+C`), except `SIGHUP`: closing a terminal can deliver it more
///   than once, from the shell and from the system, and nobody is there to be kept waiting;
/// - the first signal, if the dashboard has not `closed` within [`CLOSE_TIMEOUT`].
async fn until_forced(
    mut signals: impl Stream<Item = ExitSignal> + Unpin,
    requested: watch::Sender<Option<ExitSignal>>,
    closed: watch::Receiver<bool>,
) -> ExitSignal {
    let stuck = until_stuck(requested.subscribe(), closed.clone());
    tokio::pin!(stuck);
    loop {
        let signal = tokio::select! {
            signal = signals.next() => match signal {
                Some(signal) => signal,
                None => pending().await,
            },
            signal = &mut stuck => return signal,
        };
        tracing::info!(?signal, "asked to exit");
        let exiting = *closed.borrow() || requested.borrow().is_some();
        if exiting && signal != ExitSignal::Hangup {
            return signal;
        }
        requested.send_modify(|first| {
            first.get_or_insert(signal);
        });
    }
}

/// Resolves with the requested signal if the dashboard stays open for [`CLOSE_TIMEOUT`] after it.
async fn until_stuck(
    mut requested: watch::Receiver<Option<ExitSignal>>,
    mut closed: watch::Receiver<bool>,
) -> ExitSignal {
    let asked = requested
        .wait_for(Option::is_some)
        .await
        .map(|first| *first);
    let Ok(Some(signal)) = asked else {
        // Nothing can ask any more.
        return pending().await;
    };
    let close = closed.wait_for(|closed| *closed);
    if tokio::time::timeout(CLOSE_TIMEOUT, close).await.is_ok() {
        return pending().await;
    }
    signal
}

/// Every signal among `exit_signals` sent to the process from now on.
#[cfg(unix)]
fn subscribe(exit_signals: &[ExitSignal]) -> BoxStream<'static, ExitSignal> {
    use tokio::signal::unix::{SignalKind, signal};

    let streams = exit_signals.iter().filter_map(|&exit_signal| {
        match signal(SignalKind::from_raw(exit_signal.number().into())) {
            Ok(mut received) => {
                Some(stream::poll_fn(move |cx| received.poll_recv(cx)).map(move |()| exit_signal))
            }
            Err(err) => {
                // It keeps its default effect: ending the process at once.
                tracing::warn!(signal = ?exit_signal, %err, "cannot listen for a signal");
                None
            }
        }
    });
    stream::select_all(streams).boxed()
}

/// There are no such signals; `Ctrl+C` is a key.
#[cfg(not(unix))]
fn subscribe(_exit_signals: &[ExitSignal]) -> BoxStream<'static, ExitSignal> {
    stream::pending().boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use tokio::sync::mpsc;
    use tokio::task::JoinHandle;
    use tokio::time::Instant;

    #[rstest]
    #[case::hangup(ExitSignal::Hangup, 129)]
    #[case::interrupt(ExitSignal::Interrupt, 130)]
    #[case::terminate(ExitSignal::Terminate, 143)]
    fn exit_status_is_128_plus_the_signal_number(#[case] signal: ExitSignal, #[case] status: u8) {
        assert_eq!(signal.exit_status(), status);
    }

    #[cfg(unix)]
    #[rstest]
    #[case(ExitSignal::Hangup, tokio::signal::unix::SignalKind::hangup())]
    #[case(ExitSignal::Interrupt, tokio::signal::unix::SignalKind::interrupt())]
    #[case(ExitSignal::Terminate, tokio::signal::unix::SignalKind::terminate())]
    fn signal_numbers_are_those_of_the_system(
        #[case] signal: ExitSignal,
        #[case] kind: tokio::signal::unix::SignalKind,
    ) {
        assert_eq!(i32::from(signal.exit_status()) - 128, kind.as_raw_value());
    }

    /// [`until_forced`] on signals sent by the test.
    struct Rig {
        signals: mpsc::UnboundedSender<ExitSignal>,
        requested: watch::Receiver<Option<ExitSignal>>,
        closed: watch::Sender<bool>,
        forced: JoinHandle<ExitSignal>,
    }

    impl Rig {
        fn new() -> Self {
            let (signals, mut received) = mpsc::unbounded_channel();
            let (requested_tx, requested) = watch::channel(None);
            let (closed, closed_rx) = watch::channel(false);
            let stream = stream::poll_fn(move |cx| received.poll_recv(cx));
            Self {
                signals,
                requested,
                closed,
                forced: tokio::spawn(until_forced(stream, requested_tx, closed_rx)),
            }
        }

        /// Sends `signal` and lets it be handled.
        async fn send(&self, signal: ExitSignal) {
            self.signals.send(signal).unwrap();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }

        async fn stays_orderly(&mut self) -> bool {
            tokio::time::timeout(CLOSE_TIMEOUT * 10, &mut self.forced)
                .await
                .is_err()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_signal_asks_for_an_orderly_exit() {
        let mut rig = Rig::new();
        rig.send(ExitSignal::Terminate).await;
        assert_eq!(*rig.requested.borrow(), Some(ExitSignal::Terminate));

        rig.closed.send_replace(true);
        assert!(rig.stays_orderly().await);
    }

    #[rstest]
    #[case::before_the_dashboard_closes(false)]
    #[case::while_actions_are_finished(true)]
    #[tokio::test(start_paused = true)]
    async fn a_second_signal_exits_at_once(#[case] closed: bool) {
        let rig = Rig::new();
        rig.send(ExitSignal::Terminate).await;
        rig.closed.send_replace(closed);

        let sent = Instant::now();
        rig.send(ExitSignal::Interrupt).await;

        assert_eq!(rig.forced.await.unwrap(), ExitSignal::Interrupt);
        assert!(sent.elapsed() < CLOSE_TIMEOUT);
    }

    #[tokio::test(start_paused = true)]
    async fn ctrl_c_after_quitting_from_the_keyboard_exits_at_once() {
        let rig = Rig::new();
        rig.closed.send_replace(true);
        rig.send(ExitSignal::Interrupt).await;
        assert_eq!(rig.forced.await.unwrap(), ExitSignal::Interrupt);
    }

    #[tokio::test(start_paused = true)]
    async fn a_repeated_hangup_leaves_the_exit_orderly() {
        let mut rig = Rig::new();
        rig.send(ExitSignal::Hangup).await;
        rig.closed.send_replace(true);
        rig.send(ExitSignal::Hangup).await;
        assert!(rig.stays_orderly().await);
        assert_eq!(*rig.requested.borrow(), Some(ExitSignal::Hangup));
    }

    #[tokio::test(start_paused = true)]
    async fn a_dashboard_that_does_not_close_is_ended() {
        let rig = Rig::new();
        let sent = Instant::now();
        rig.send(ExitSignal::Hangup).await;
        assert_eq!(rig.forced.await.unwrap(), ExitSignal::Hangup);
        assert_eq!(sent.elapsed(), CLOSE_TIMEOUT);
    }
}
