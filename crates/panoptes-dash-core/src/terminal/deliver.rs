//! Typing a message into a session's terminal without stealing focus, one message at a time.

use super::TerminalEnv;
use super::backends::{SessionTarget, Tmux, backend_for};
use super::delivery_lock::DeliveryLocks;
use super::error::TerminalError;
use super::host::{HostDetection, detect_host_terminal};
use super::message::{SanitizedMessage, ensure_sendable, sanitize_message};
use super::process::{first_tty, inspect_process_chain};
use crate::error::SendError;
use panoptes_dash_protocol::{SendMessageResult, SessionSnapshot};

/// Re-reads the session a message is for and returns it as it is now, or refuses. What it
/// returns is typed into; there is no older snapshot to fall back on.
///
/// Called twice. First before anything else, so that a message that cannot be delivered is
/// refused without waiting. Then right before typing, once no other delivery to that terminal
/// can come in between: the one before it may have left the session waiting on a prompt.
pub type VerifyTarget<'a> = &'a dyn Fn() -> Result<SessionSnapshot, SendError>;

/// Validates `raw_message` and types it into the terminal tab or tmux pane of the session that
/// `verify` returns, then submits it once, without stealing window focus.
///
/// Holds the terminal's lock (see [`DeliveryLocks`]) from before the last call of `verify` until
/// Enter is pressed, so that messages sent at the same moment, even by separate processes, are
/// typed one after the other. Blocks the thread while it waits for its turn.
///
/// # Errors
/// Whatever `verify` refuses with, [`SendError::Closed`] / [`SendError::WaitingForInput`] when
/// the session it returns cannot take input, [`SendError::InvalidMessage`] for a blank or
/// over-long message, [`SendError::Busy`] when its turn does not come in time, and
/// [`SendError::Delivery`] when the terminal cannot be found or typed into.
pub fn deliver_message(
    raw_message: &str,
    verify: VerifyTarget<'_>,
) -> Result<SendMessageResult, SendError> {
    let locks = DeliveryLocks::system();
    deliver_message_with(&TerminalEnv::system(), &locks, raw_message, verify)
}

/// [`deliver_message`] in a given environment.
///
/// # Errors
/// As [`deliver_message`].
pub fn deliver_message_with(
    env: &TerminalEnv<'_>,
    locks: &DeliveryLocks,
    raw_message: &str,
    verify: VerifyTarget<'_>,
) -> Result<SendMessageResult, SendError> {
    let message = sanitize_message(raw_message)?;
    let verify_sendable = || verify().and_then(|target| ensure_sendable(&target).map(|()| target));

    let target = verify_sendable()?;
    let place = locate(env, &target).map_err(|err| SendError::Delivery(err.to_string()))?;
    let _turn = locks.acquire(&place.lock_name())?;
    // The place found before the wait is still right if the pid is: a process keeps its tty.
    if verify_sendable()?.pid != target.pid {
        return Err(SendError::Delivery(
            "the session changed its process".into(),
        ));
    }
    let delivery = type_into_terminal(env, &place, &message)
        .map_err(|err| SendError::Delivery(err.to_string()))?;
    Ok(SendMessageResult {
        ok: true,
        delivery: Some(delivery),
    })
}

/// Where a session runs.
struct Place {
    pid: u32,
    tty: Option<String>,
    host: HostDetection,
}

impl Place {
    /// What to lock while typing: the tty, which is that of the pane inside tmux. Not the
    /// session, because it is the terminal that two messages would share. A process without a
    /// tty stands for its own terminal, as kitty finds a window by pid.
    fn lock_name(&self) -> String {
        match &self.tty {
            Some(tty) => tty.clone(),
            None => format!("pid-{}", self.pid),
        }
    }
}

/// Finds the terminal hosting `session`.
fn locate(env: &TerminalEnv<'_>, session: &SessionSnapshot) -> Result<Place, TerminalError> {
    let pid = session.pid.ok_or(TerminalError::NoLivePid)?;
    let chain = inspect_process_chain(env, pid)?;
    Ok(Place {
        pid,
        tty: first_tty(&chain),
        host: detect_host_terminal(&chain),
    })
}

/// Types `message` at `place`; a tmux pane wins over the terminal displaying it. The caller
/// holds the lock of that place.
fn type_into_terminal(
    env: &TerminalEnv<'_>,
    place: &Place,
    message: &SanitizedMessage,
) -> Result<String, TerminalError> {
    if place.host.behind_tmux
        && let Some(tty) = place.tty.as_deref()
        && let Some(delivery) = Tmux.send_to_pane(env, tty, message)?
    {
        return Ok(delivery);
    }

    let target = SessionTarget {
        pid: place.pid,
        tty: place.tty.as_deref(),
    };
    backend_for(&place.host.host).send_text(env, &target, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::testing::{FakeRunner, idle_session, proc, session};
    use crate::terminal::{CommandOutput, CommandRunner, CommandSpec, MAX_MESSAGE_CHARS, RunError};
    use panoptes_dash_protocol::SessionStatus;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;
    use tempfile::TempDir;

    const TERMINAL: &str = "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal";
    const ITERM: &str = "/Applications/iTerm.app/Contents/MacOS/iTerm2";

    fn deliver(fake: &FakeRunner, raw: &str) -> Result<SendMessageResult, SendError> {
        deliver_to(fake, &idle_session(500), raw)
    }

    /// Delivers to a session that its provider still finds as given.
    fn deliver_to(
        fake: &FakeRunner,
        session: &SessionSnapshot,
        raw: &str,
    ) -> Result<SendMessageResult, SendError> {
        let dir = TempDir::new().unwrap();
        let locks = DeliveryLocks::in_dir(dir.path());
        deliver_message_with(&fake.env(), &locks, raw, &|| Ok(session.clone()))
    }

    /// Whether nothing but `ps` was run.
    fn only_looked(fake: &FakeRunner) -> bool {
        fake.argvs().iter().all(|argv| argv[0] == "ps")
    }

    fn delivered(description: &str) -> SendMessageResult {
        SendMessageResult {
            ok: true,
            delivery: Some(description.into()),
        }
    }

    /// `agent-cli` (pid 500) on `tty`, one level below `host_comm` (pid 400).
    fn hosted_by(tty: &str, host_comm: &str) -> FakeRunner {
        FakeRunner::new().with_processes(&[
            proc(500, 400, Some(tty), "agent-cli"),
            proc(400, 1, None, host_comm),
        ])
    }

    /// Two agents in tmux panes: pid 500 on `/dev/ttys011` (`%3`), pid 600 on `/dev/ttys012`
    /// (`%4`).
    fn two_panes() -> FakeRunner {
        FakeRunner::new()
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys011"), "agent-cli"),
                proc(600, 400, Some("/dev/ttys012"), "agent-cli"),
                proc(400, 1, None, "/opt/homebrew/bin/tmux"),
            ])
            .on_prefix(
                &["tmux", "list-panes"],
                CommandOutput::ok(
                    "/dev/ttys011\tmain\t1\t%3\t$0\t@1\n/dev/ttys012\tmain\t2\t%4\t$0\t@2\n",
                ),
            )
            .on_prefix(&["tmux", "send-keys"], CommandOutput::ok(""))
    }

    /// What was typed into any pane, one entry per `send-keys`.
    fn typed(fake: &FakeRunner) -> Vec<String> {
        fake.argvs()
            .into_iter()
            .filter(|argv| argv[1] == "send-keys")
            .filter_map(|argv| argv.last().cloned())
            .collect()
    }

    /// Runs `on_pause` in the middle of every delivery: after the text, before Enter.
    struct PausingRunner<'a> {
        fake: &'a FakeRunner,
        on_pause: &'a (dyn Fn() + Sync),
    }

    impl CommandRunner for PausingRunner<'_> {
        fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, RunError> {
            self.fake.run(spec)
        }

        fn pause(&self, _duration: Duration) {
            (self.on_pause)();
        }
    }

    /// Delivers each `(pid, message)` from its own thread, all at once.
    fn deliver_at_once(runner: &PausingRunner<'_>, messages: &[(u32, &str)]) {
        let dir = TempDir::new().unwrap();
        let locks = DeliveryLocks::in_dir(dir.path());
        let env = TerminalEnv {
            runner,
            ..runner.fake.env()
        };
        std::thread::scope(|scope| {
            for &(pid, message) in messages {
                let (env, locks) = (&env, &locks);
                scope.spawn(move || {
                    let session = idle_session(pid);
                    let verify = || Ok(session.clone());
                    deliver_message_with(env, locks, message, &verify).unwrap();
                });
            }
        });
    }

    #[test]
    fn messages_sent_at_once_to_one_terminal_are_typed_one_after_the_other() {
        let fake = two_panes();
        let runner = PausingRunner {
            fake: &fake,
            on_pause: &|| std::thread::sleep(Duration::from_millis(30)),
        };
        let messages = ["one", "two", "three", "four"];
        deliver_at_once(&runner, &messages.map(|message| (500, message)));

        let typed = typed(&fake);
        let mut texts: Vec<&str> = typed.iter().step_by(2).map(String::as_str).collect();
        assert!(
            typed.iter().skip(1).step_by(2).all(|key| key == "Enter"),
            "{typed:?}"
        );
        texts.sort_unstable();
        assert_eq!(texts, ["four", "one", "three", "two"]);
    }

    #[test]
    fn different_terminals_are_typed_into_at_the_same_time() {
        let (in_the_middle, changed) = (Mutex::new(0), Condvar::new());
        // Each delivery stops before Enter until the other one is there too.
        let meet = || {
            let mut count = in_the_middle.lock().unwrap();
            *count += 1;
            changed.notify_all();
            let limit = Duration::from_secs(10);
            let (count, _) = changed
                .wait_timeout_while(count, limit, |count| *count < 2)
                .unwrap();
            assert_eq!(*count, 2, "one delivery waited for the other");
        };
        let fake = two_panes();
        let runner = PausingRunner {
            fake: &fake,
            on_pause: &meet,
        };
        deliver_at_once(&runner, &[(500, "one"), (600, "two")]);
        assert_eq!(typed(&fake).len(), 4);
    }

    #[test]
    fn gives_up_without_typing_when_its_turn_does_not_come() {
        let dir = TempDir::new().unwrap();
        let locks = DeliveryLocks::in_dir(dir.path()).with_timeout(Duration::from_millis(50));
        let fake = two_panes();
        let session = idle_session(500);
        let _other = locks.acquire("/dev/ttys011").unwrap();
        let verify = || Ok(session.clone());
        let result = deliver_message_with(&fake.env(), &locks, "hi", &verify);
        assert_eq!(result, Err(SendError::Busy));
        assert!(only_looked(&fake));
    }

    #[test]
    fn a_refused_message_neither_waits_nor_looks_for_the_terminal() {
        let dir = TempDir::new().unwrap();
        let locks = DeliveryLocks::in_dir(dir.path().join("locks"));
        let fake = FakeRunner::new();
        let result = deliver_message_with(&fake.env(), &locks, "hi", &|| Err(SendError::Closed));
        assert_eq!(result, Err(SendError::Closed));
        assert!(fake.calls().is_empty());
        assert!(!dir.path().join("locks").exists());
    }

    #[test]
    fn a_session_without_a_tty_is_locked_by_its_process() {
        let dir = TempDir::new().unwrap();
        let locks = DeliveryLocks::in_dir(dir.path()).with_timeout(Duration::ZERO);
        let fake = FakeRunner::new().with_processes(&[proc(500, 1, None, "agent-cli")]);
        let _other = locks.acquire("pid-500").unwrap();
        let session = idle_session(500);
        let verify = || Ok(session.clone());
        assert_eq!(
            deliver_message_with(&fake.env(), &locks, "hi", &verify),
            Err(SendError::Busy)
        );
    }

    #[test]
    fn the_session_is_verified_again_while_the_lock_is_held() {
        let dir = TempDir::new().unwrap();
        let locks = DeliveryLocks::in_dir(dir.path()).with_timeout(Duration::ZERO);
        let fake = two_panes();
        let session = idle_session(500);
        let was_locked = Mutex::new(Vec::new());
        let verify = || {
            assert!(only_looked(&fake));
            let is_locked = locks.acquire("/dev/ttys011").is_err();
            was_locked.lock().unwrap().push(is_locked);
            Ok(session.clone())
        };
        deliver_message_with(&fake.env(), &locks, "hi", &verify).unwrap();
        assert_eq!(*was_locked.lock().unwrap(), [false, true]);
        assert_eq!(typed(&fake), ["hi", "Enter"]);
    }

    #[test]
    fn a_session_that_starts_waiting_on_a_prompt_during_the_wait_is_refused() {
        let dir = TempDir::new().unwrap();
        let locks = DeliveryLocks::in_dir(dir.path());
        let fake = two_panes();
        let session = idle_session(500);
        let prompted = AtomicBool::new(false);
        let refusal = SendError::WaitingForInput {
            detail: "permission prompt".into(),
        };
        let other = locks.acquire("/dev/ttys011").unwrap();
        let result = std::thread::scope(|scope| {
            let sending = scope.spawn(|| {
                let verify = || match prompted.load(Ordering::SeqCst) {
                    true => Err(refusal.clone()),
                    false => Ok(session.clone()),
                };
                deliver_message_with(&fake.env(), &locks, "yes", &verify)
            });
            while fake.calls().is_empty() {
                std::thread::sleep(Duration::from_millis(1));
            }
            prompted.store(true, Ordering::SeqCst);
            drop(other);
            sending.join().unwrap()
        });

        assert_eq!(result, Err(refusal.clone()));
        assert!(only_looked(&fake));
    }

    #[test]
    fn a_session_that_moves_to_another_process_during_the_wait_is_refused() {
        let dir = TempDir::new().unwrap();
        let locks = DeliveryLocks::in_dir(dir.path());
        let fake = two_panes();
        let moved = AtomicBool::new(false);
        let verify = || {
            let pid = if moved.swap(true, Ordering::SeqCst) {
                600
            } else {
                500
            };
            Ok(idle_session(pid))
        };
        let result = deliver_message_with(&fake.env(), &locks, "hi", &verify);
        assert!(matches!(result, Err(SendError::Delivery(_))), "{result:?}");
        assert!(only_looked(&fake));
    }

    #[test]
    fn the_lock_is_released_after_a_failure() {
        let dir = TempDir::new().unwrap();
        let locks = DeliveryLocks::in_dir(dir.path()).with_timeout(Duration::ZERO);
        let fake =
            two_panes().on_prefix(&["tmux", "send-keys"], CommandOutput::failed("lost server"));
        let session = idle_session(500);

        let typing = deliver_message_with(&fake.env(), &locks, "hi", &|| Ok(session.clone()));
        assert!(matches!(typing, Err(SendError::Delivery(_))), "{typing:?}");
        assert!(locks.acquire("/dev/ttys011").is_ok());

        let ended = AtomicBool::new(false);
        let verify = || match ended.swap(true, Ordering::SeqCst) {
            true => Err(SendError::Closed),
            false => Ok(session.clone()),
        };
        let refused = deliver_message_with(&fake.env(), &locks, "hi", &verify);
        assert_eq!(refused, Err(SendError::Closed));
        assert!(locks.acquire("/dev/ttys011").is_ok());
    }

    #[test]
    fn refuses_a_closed_session_without_running_anything() {
        let fake = FakeRunner::new();
        let closed = session("agent-alpha", SessionStatus::Close, None, Some(500));
        assert_eq!(deliver_to(&fake, &closed, "hi"), Err(SendError::Closed));
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn refuses_a_session_waiting_on_a_dialog() {
        let fake = FakeRunner::new();
        let waiting = session(
            "agent-alpha",
            SessionStatus::WaitingForInput,
            Some("dialog open"),
            Some(500),
        );
        assert_eq!(
            deliver_to(&fake, &waiting, "hi"),
            Err(SendError::WaitingForInput {
                detail: "dialog open".into()
            })
        );
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn refuses_a_blank_message() {
        let fake = FakeRunner::new();
        let err = deliver(&fake, "   \n").unwrap_err();
        assert!(matches!(err, SendError::InvalidMessage(_)));
        assert!(err.to_string().contains("empty"));
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn refuses_an_over_long_message() {
        let fake = FakeRunner::new();
        let err = deliver(&fake, &"x".repeat(MAX_MESSAGE_CHARS + 1)).unwrap_err();
        assert!(matches!(err, SendError::InvalidMessage(_)));
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn refuses_a_session_without_a_pid() {
        let fake = FakeRunner::new();
        let pidless = session("agent-alpha", SessionStatus::Idle, None, None);
        let err = deliver_to(&fake, &pidless, "hi").unwrap_err();
        assert_eq!(err, SendError::Delivery("session has no live PID".into()));
    }

    #[test]
    fn types_into_terminal_app() {
        let fake =
            hosted_by("/dev/ttys005", TERMINAL).on_program("osascript", CommandOutput::ok("ok"));
        assert_eq!(
            deliver(&fake, "hi\n"),
            Ok(delivered("Terminal.app /dev/ttys005"))
        );
        let last = fake.argvs().pop().unwrap();
        assert_eq!(last[3..], ["--", "/dev/ttys005", "\x1b[200~hi\x1b[201~"]);
    }

    #[test]
    fn types_into_iterm2() {
        let fake =
            hosted_by("/dev/ttys006", ITERM).on_program("osascript", CommandOutput::ok("ok"));
        assert_eq!(deliver(&fake, "hi"), Ok(delivered("iTerm2 /dev/ttys006")));
    }

    #[test]
    fn types_into_wezterm() {
        let fake = hosted_by(
            "/dev/ttys007",
            "/Applications/WezTerm.app/Contents/MacOS/wezterm-gui",
        )
        .on_prefix(
            &["wezterm", "cli", "list"],
            CommandOutput::ok(r#"[{"pane_id": 4, "tty_name": "/dev/ttys007"}]"#),
        )
        .on_prefix(&["wezterm", "cli", "send-text"], CommandOutput::ok(""));
        assert_eq!(deliver(&fake, "hi"), Ok(delivered("WezTerm /dev/ttys007")));
    }

    #[test]
    fn types_into_kitty() {
        let fake = hosted_by(
            "/dev/ttys008",
            "/Applications/kitty.app/Contents/MacOS/kitty",
        )
        .on_prefix(
            &["kitty", "@", "ls"],
            CommandOutput::ok(r#"[{"tabs":[{"windows":[{"id":3,"pid":500}]}]}]"#),
        )
        .on_prefix(&["kitty", "@", "send-text"], CommandOutput::ok(""));
        assert_eq!(deliver(&fake, "hi"), Ok(delivered("kitty window:3")));
    }

    #[test]
    fn types_into_a_running_terminal_for_an_unknown_host() {
        let fake = FakeRunner::new()
            .with_processes(&[proc(500, 1, Some("/dev/ttys010"), "agent-cli")])
            .on_program("pgrep", CommandOutput::failed(""))
            .on_prefix(&["pgrep", "-xi", "Terminal"], CommandOutput::ok("1"))
            .on_program("osascript", CommandOutput::ok("ok"));
        assert_eq!(
            deliver(&fake, "hi"),
            Ok(delivered("Terminal.app /dev/ttys010"))
        );
    }

    #[test]
    fn prefers_the_tmux_pane_over_the_hosting_app() {
        let fake = FakeRunner::new()
            .with_processes(&[
                proc(500, 400, Some("/dev/ttys011"), "agent-cli"),
                proc(400, 300, None, "/opt/homebrew/bin/tmux"),
                proc(
                    300,
                    1,
                    None,
                    "/Applications/Visual Studio Code.app/Contents/MacOS/Electron",
                ),
            ])
            .on_prefix(
                &["tmux", "list-panes"],
                CommandOutput::ok("/dev/ttys011\tmain\t1\t%3\t$0\t@1\n"),
            )
            .on_prefix(&["tmux", "send-keys"], CommandOutput::ok(""));
        assert_eq!(deliver(&fake, "hi"), Ok(delivered("tmux main:1")));
        assert!(fake.argvs().iter().all(|argv| argv[0] != "osascript"));
    }

    #[test]
    fn refuses_an_app_bundle_without_tmux_as_a_delivery_error() {
        let fake = hosted_by(
            "/dev/ttys012",
            "/Applications/Visual Studio Code.app/Contents/MacOS/Electron",
        );
        let err = deliver(&fake, "hi").unwrap_err();
        assert!(matches!(err, SendError::Delivery(ref m) if m.contains("Visual Studio Code")));
    }

    #[test]
    fn reports_a_vanished_process() {
        let fake = FakeRunner::new().on_program("ps", CommandOutput::failed(""));
        assert_eq!(
            deliver(&fake, "hi"),
            Err(SendError::Delivery("process 500 not found".into()))
        );
    }

    #[test]
    fn reports_an_unknown_host_without_a_tty() {
        let fake = FakeRunner::new().with_processes(&[proc(500, 1, None, "agent-cli")]);
        assert_eq!(
            deliver(&fake, "hi"),
            Err(SendError::Delivery(
                "could not determine a scriptable host terminal for pid 500".into()
            ))
        );
    }
}
