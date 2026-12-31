//! The event loop: draws a frame, waits for the next event (terminal input, a dashboard update,
//! an effect result or the animation tick), lets the [`App`] handle it, and starts the effects
//! it returns. Nothing is awaited inline: slow work runs in the background and comes back as
//! an event.

use super::action::AppEvent;
use super::app::App;
use super::effects::{EffectRunner, Flow, PendingWork, SessionFocus, TerminalFocus};
use super::layout;
use super::state::AppInfo;
use super::terminal::TerminalSession;
use super::theme::Theme;
use super::view::DashboardScreen;
use crate::factories::FactoryStore;
use crate::format::ClockZone;
use crate::group_summaries::GroupSummaryStore;
use crate::session_titles::SessionTitleStore;
use crate::tab_groups::TabGroupStore;
use anyhow::Result;
use crossterm::event::{Event, EventStream};
use futures_util::future::BoxFuture;
use futures_util::{FutureExt, Stream, StreamExt};
use panoptes_dash_core::clock::now_ms;
use panoptes_dash_core::engine::ConversationService;
use panoptes_dash_protocol::{DashboardState, SessionEndpoint};
use ratatui::Terminal;
use ratatui::backend::Backend;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;

/// Spinner / notice-expiry tick.
const ANIMATION_TICK: Duration = Duration::from_millis(200);

/// Preloaded persistent stores handed to [`run_tui`].
pub struct DashboardStores {
    /// User-created tab groups and control-plane assignments.
    pub tab_groups: TabGroupStore,
    /// Persisted control-plane bullet-list group summaries.
    pub group_summaries: GroupSummaryStore,
    /// Persisted per-session functional title overrides.
    pub session_titles: SessionTitleStore,
    /// Saved factory blueprints and active factory instances.
    pub factories: FactoryStore,
}

/// Runs the interactive dashboard until the user quits, `exit_requested` resolves or the state
/// channel closes.
///
/// The terminal is restored by the time this returns. The caller then lets the returned work
/// finish ([`PendingWork::finish`]) before it stops the engine, which that work still uses.
pub async fn run_tui(
    state_rx: watch::Receiver<DashboardState>,
    conversations: ConversationService,
    dismiss_tx: mpsc::UnboundedSender<SessionEndpoint>,
    interval_ms: u64,
    startup_warnings: Vec<String>,
    stores: DashboardStores,
    exit_requested: impl Future<Output = ()> + Send + 'static,
) -> (Result<()>, PendingWork) {
    let info = AppInfo {
        interval_ms,
        startup_warnings,
        default_cwd: std::env::current_dir()
            .ok()
            .map(|p| p.display().to_string()),
    };
    let app = App::with_stores(
        info,
        state_rx.borrow().clone(),
        stores.tab_groups,
        stores.group_summaries,
        stores.session_titles,
        stores.factories,
    );
    let mut session = match TerminalSession::enter() {
        Ok(session) => session,
        Err(err) => return (Err(err), PendingWork::default()),
    };
    let io = LoopIo {
        state_rx,
        input: EventStream::new(),
        exit_requested: exit_requested.boxed(),
        conversations,
        dismiss_tx,
        focus: Arc::new(TerminalFocus),
        clock: ClockZone::Local,
    };
    let (outcome, pending) = run_loop(session.terminal(), app, io).await;
    (outcome.map(drop), pending)
}

/// Everything the loop listens to and acts on, apart from the terminal it draws on.
struct LoopIo<I> {
    state_rx: watch::Receiver<DashboardState>,
    input: I,
    exit_requested: BoxFuture<'static, ()>,
    conversations: ConversationService,
    dismiss_tx: mpsc::UnboundedSender<SessionEndpoint>,
    focus: Arc<dyn SessionFocus>,
    clock: ClockZone,
}

/// Runs the loop on `terminal` until the app quits, an exit is requested, the state channel closes
/// or the input ends; returns the final app, and the work still running.
async fn run_loop<B, I>(
    terminal: &mut Terminal<B>,
    mut app: App,
    io: LoopIo<I>,
) -> (Result<App>, PendingWork)
where
    B: Backend,
    I: Stream<Item = io::Result<Event>> + Unpin,
{
    let LoopIo {
        mut state_rx,
        mut input,
        mut exit_requested,
        conversations,
        dismiss_tx,
        focus,
        clock,
    } = io;
    let theme = Theme::default();
    let (results_tx, mut results) = mpsc::unbounded_channel();
    let mut runner = EffectRunner::new(conversations, dismiss_tx, focus, results_tx);
    let mut ticker = tokio::time::interval(ANIMATION_TICK);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

    let outcome = loop {
        if let Err(err) = draw(terminal, &mut app, &theme, now_ms(), clock) {
            break Err(err);
        }
        let event = tokio::select! {
            () = &mut exit_requested => break Ok(()),
            changed = state_rx.changed() => {
                if changed.is_err() {
                    break Ok(());
                }
                AppEvent::StateUpdated(state_rx.borrow_and_update().clone())
            }
            input = input.next() => match input {
                Some(Ok(event)) => match AppEvent::from_terminal(event) {
                    Some(event) => event,
                    None => continue,
                },
                Some(Err(err)) => break Err(err.into()),
                None => break Ok(()),
            },
            Some(result) = results.recv() => result,
            _ = ticker.tick() => AppEvent::Tick,
        };
        let effects = app.handle_event(event, now_ms());
        if effects
            .into_iter()
            .any(|effect| runner.run(effect) == Flow::Quit)
        {
            break Ok(());
        }
    };
    (outcome.map(|()| app), runner.close())
}

/// Lays out and draws one frame.
fn draw<B: Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    theme: &Theme,
    now_ms: u64,
    clock: ClockZone,
) -> Result<()> {
    terminal.draw(|frame| {
        let area = frame.area();
        let layout = layout::update(app, area);
        frame.render_widget(
            DashboardScreen {
                app,
                frame: &layout,
                theme,
                now_ms,
                clock,
            },
            area,
        );
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::test_support::{
        FIXED_NOW_MS, FakeFocus, StubConversations, WORKING_ID, app, buffer_text, ctrl, key,
        sample_dashboard, select, selected_id,
    };
    use crossterm::event::KeyCode;
    use futures_util::stream;
    use ratatui::backend::TestBackend;

    struct Rig {
        state_tx: watch::Sender<DashboardState>,
        input_tx: mpsc::UnboundedSender<io::Result<Event>>,
        dismissed: mpsc::UnboundedReceiver<SessionEndpoint>,
        focus: Arc<FakeFocus>,
        io: LoopIo<stream::BoxStream<'static, io::Result<Event>>>,
    }

    fn rig() -> Rig {
        let (state_tx, state_rx) = watch::channel(sample_dashboard());
        let (input_tx, mut input_rx) = mpsc::unbounded_channel::<io::Result<Event>>();
        let (dismiss_tx, dismissed) = mpsc::unbounded_channel();
        let focus = Arc::new(FakeFocus::default());
        let input = stream::poll_fn(move |cx| input_rx.poll_recv(cx)).boxed();
        let io = LoopIo {
            state_rx,
            input,
            exit_requested: std::future::pending().boxed(),
            conversations: StubConversations::default().service(),
            dismiss_tx,
            focus: Arc::clone(&focus) as Arc<dyn SessionFocus>,
            clock: ClockZone::Utc,
        };
        Rig {
            state_tx,
            input_tx,
            dismissed,
            focus,
            io,
        }
    }

    async fn run(
        terminal: &mut Terminal<TestBackend>,
        app: App,
        io: LoopIo<stream::BoxStream<'static, io::Result<Event>>>,
    ) -> Result<App> {
        let (outcome, pending) = run_loop(terminal, app, io).await;
        pending.finish(|| {}).await?;
        outcome
    }

    fn send_keys(rig: &Rig, keys: &[crossterm::event::KeyEvent]) {
        for &key in keys {
            rig.input_tx.send(Ok(Event::Key(key))).unwrap();
        }
    }

    #[tokio::test]
    async fn quits_on_q_after_handling_the_keys_before_it() {
        let rig = rig();
        send_keys(&rig, &[key(KeyCode::Right), key(KeyCode::Char('q'))]);
        let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
        let app = run(&mut terminal, app(), rig.io).await.unwrap();
        assert_eq!(selected_id(&app).as_deref(), Some(WORKING_ID));
        let screen = buffer_text(terminal.backend().buffer());
        assert!(screen.contains("Snake game CLI tool"), "{screen}");
    }

    #[tokio::test]
    async fn stops_when_the_state_channel_closes() {
        let rig = rig();
        drop(rig.state_tx);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        assert!(run(&mut terminal, app(), rig.io).await.is_ok());
    }

    #[tokio::test]
    async fn stops_when_an_exit_is_requested() {
        let mut rig = rig();
        rig.io.exit_requested = std::future::ready(()).boxed();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        assert!(run(&mut terminal, app(), rig.io).await.is_ok());
    }

    #[tokio::test]
    async fn stops_when_the_input_ends() {
        let rig = rig();
        drop(rig.input_tx);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        assert!(run(&mut terminal, app(), rig.io).await.is_ok());
    }

    #[tokio::test]
    async fn input_errors_end_the_loop_with_the_error() {
        let rig = rig();
        rig.input_tx
            .send(Err(io::Error::other("tty gone")))
            .unwrap();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let err = run(&mut terminal, app(), rig.io).await.unwrap_err();
        assert!(err.to_string().contains("tty gone"));
    }

    #[tokio::test]
    async fn dashboard_updates_are_applied_before_the_channel_closes() {
        let rig = rig();
        let mut state = sample_dashboard();
        state.sessions.truncate(1);
        rig.state_tx.send(state).unwrap();
        drop(rig.state_tx);
        let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
        let app = run(&mut terminal, app(), rig.io).await.unwrap();
        assert_eq!(app.state.sessions.len(), 1);
        drop(rig.input_tx);
    }

    #[tokio::test]
    async fn switch_and_delete_run_in_the_background() {
        let mut rig = rig();
        let first = selected_id(&app()).unwrap();
        send_keys(
            &rig,
            &[
                key(KeyCode::Char('s')),
                key(KeyCode::Char('x')),
                key(KeyCode::Char('y')),
            ],
        );
        let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
        let io = rig.io;
        let handle = tokio::spawn(async move { run(&mut terminal, app(), io).await });
        assert_eq!(rig.dismissed.recv().await.unwrap().session_id, first);
        rig.focus.wait_for(1).await;
        assert_eq!(rig.focus.focused(), [first]);
        rig.input_tx.send(Ok(Event::Key(ctrl('c')))).unwrap();
        handle.await.unwrap().unwrap();
    }

    #[test]
    fn draw_runs_the_layout_step_and_keeps_the_selection_visible() {
        let mut terminal = Terminal::new(TestBackend::new(160, 20)).unwrap();
        let mut app = app();
        select(&mut app, 3);
        draw(
            &mut terminal,
            &mut app,
            &Theme::default(),
            FIXED_NOW_MS,
            ClockZone::Utc,
        )
        .unwrap();
        assert!(app.grid.scroll_y > 0);
        assert_eq!(app.grid.rects.len(), 5);
    }

    #[test]
    fn draw_follows_the_selected_session_when_it_moves() {
        let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
        let mut app = app();
        select(&mut app, 3);
        let selected = selected_id(&app);
        app.state.sessions.rotate_left(1);
        draw(
            &mut terminal,
            &mut app,
            &Theme::default(),
            FIXED_NOW_MS,
            ClockZone::Utc,
        )
        .unwrap();
        assert_eq!(selected_id(&app), selected);
    }
}
