//! TUI test fixtures: a [`SessionSnapshot`] builder, a fixed clock, the four-session sample
//! dashboard used across TUI tests, and helpers to render widgets into a [`Buffer`].

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use panoptes_dash_core::adapter::{
    AdapterError, AdapterRegistry, AdapterResult, AgentAdapter, PollContext,
};
use panoptes_dash_core::engine::{ConversationService, DashboardEngine};
use panoptes_dash_protocol::{
    ConversationMessage, DashboardState, LinkDirection, MessageRole, ModelOption, PROTOCOL_VERSION,
    ProviderManifest, SessionConversation, SessionEndpoint, SessionLink, SessionSnapshot,
    SessionStatus, SessionUsage, StatusCounts,
};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

use super::action::{Action, AppEvent, Effect};
use super::app::App;
use super::effects::SessionFocus;
use super::layout;
use super::state::{AppInfo, AssignTarget};
use super::theme::Theme;
use super::view::DashboardScreen;
use crate::format::ClockZone;
use crate::tab_groups::TabGroupStore;

/// The "current time" of every fixture (2023-11-14 22:15:00 UTC).
pub const FIXED_NOW_MS: u64 = 1_700_000_100_000;

/// Agent id used by fixtures unless overridden.
pub const AGENT_ID: &str = "agent-alpha";

/// Id of the sample session waiting for input (peer `minesweeper-b0`).
pub const WAITING_ID: &str = "b9df1f32-01ad-4527-a43c-b00097219f1e";
/// Id of the sample working session (peer `snake-c9`).
pub const WORKING_ID: &str = "e440dcda-14c0-41ef-8f02-e2a601b17da6";
/// Id of the sample idle session.
pub const IDLE_ID: &str = "sess-idle-001";
/// Id of the sample closed session.
pub const CLOSED_ID: &str = "sess-closed-001";

/// Fluent builder for [`SessionSnapshot`] with sensible defaults (idle Agent Alpha session
/// updated at [`FIXED_NOW_MS`]).
#[derive(Debug, Clone)]
pub struct SessionBuilder(SessionSnapshot);

impl SessionBuilder {
    /// A new idle session with the given id.
    pub fn new(session_id: &str) -> Self {
        Self(SessionSnapshot {
            session_id: session_id.into(),
            agent_id: AGENT_ID.into(),
            agent_display_name: "Agent Alpha".into(),
            title: "Untitled session".into(),
            status: SessionStatus::Idle,
            status_detail: None,
            pending_question: None,
            cwd: None,
            pid: None,
            started_at_ms: None,
            updated_at_ms: FIXED_NOW_MS,
            peer_name: None,
            group_id: None,
            usage: None,
            metadata: BTreeMap::new(),
        })
    }

    /// Sets the title.
    pub fn title(mut self, title: &str) -> Self {
        self.0.title = title.into();
        self
    }

    /// Sets the status.
    /// Belongs to provider `agent_id`, shown as `display_name`.
    pub fn agent(mut self, agent_id: &str, display_name: &str) -> Self {
        self.0.agent_id = agent_id.into();
        self.0.agent_display_name = display_name.into();
        self
    }

    pub fn status(mut self, status: SessionStatus) -> Self {
        self.0.status = status;
        self
    }

    /// Sets the status detail.
    pub fn detail(mut self, detail: &str) -> Self {
        self.0.status_detail = Some(detail.into());
        self
    }

    /// Sets the working directory.
    pub fn cwd(mut self, cwd: &str) -> Self {
        self.0.cwd = Some(cwd.into());
        self
    }

    /// Sets the process id.
    pub fn pid(mut self, pid: u32) -> Self {
        self.0.pid = Some(pid);
        self
    }

    /// Sets the start time.
    pub fn started_at(mut self, ms: u64) -> Self {
        self.0.started_at_ms = Some(ms);
        self
    }

    /// Sets the last-update time.
    pub fn updated_at(mut self, ms: u64) -> Self {
        self.0.updated_at_ms = ms;
        self
    }

    /// Sets the peer name.
    pub fn peer(mut self, name: &str) -> Self {
        self.0.peer_name = Some(name.into());
        self
    }

    /// Sets the usage.
    pub fn usage(mut self, usage: SessionUsage) -> Self {
        self.0.usage = Some(usage);
        self
    }

    /// The finished snapshot.
    pub fn build(self) -> SessionSnapshot {
        self.0
    }
}

/// Usage with context size, limit, total tokens and cost (model `demo-model-pro`).
pub fn usage(context: u64, limit: u64, total: u64, cost: f64) -> SessionUsage {
    SessionUsage {
        context_tokens: Some(context),
        context_limit_tokens: Some(limit),
        total_tokens: total,
        cost_usd: Some(cost),
        model: Some("demo-model-pro".into()),
        ..Default::default()
    }
}

/// The four sample sessions: waiting, working, idle and closed (closed one hour ago).
pub fn sample_sessions() -> Vec<SessionSnapshot> {
    vec![
        SessionBuilder::new(WAITING_ID)
            .title("Build minesweeper CLI game")
            .status(SessionStatus::WaitingForInput)
            .detail("permission prompt")
            .cwd("/tmp/minesweeper")
            .pid(75076)
            .started_at(1_700_000_000_000)
            .peer("minesweeper-b0")
            .usage(usage(175_800, 1_000_000, 3_960_000, 4.34))
            .build(),
        SessionBuilder::new(WORKING_ID)
            .title("Snake game CLI tool")
            .status(SessionStatus::Working)
            .cwd("/tmp/snake")
            .pid(75177)
            .started_at(1_700_000_000_100)
            .peer("snake-c9")
            .usage(usage(159_400, 1_000_000, 5_080_000, 5.46))
            .build(),
        SessionBuilder::new(IDLE_ID)
            .title("Audit security rules")
            .status(SessionStatus::Idle)
            .cwd("/tmp/audit")
            .pid(80001)
            .started_at(1_700_000_000_200)
            .usage(usage(61_000, 1_000_000, 1_090_000, 0.75))
            .build(),
        SessionBuilder::new(CLOSED_ID)
            .title("Multiplayer army attacks")
            .status(SessionStatus::Close)
            .cwd("/tmp/roblox")
            .started_at(1_700_000_000_300)
            .updated_at(FIXED_NOW_MS - 3_600_000)
            .usage(usage(353_651, 1_000_000, 30_106_900, 11.57))
            .build(),
    ]
}

/// Dashboard state holding `sessions` and the Agent Alpha provider.
pub fn dashboard(sessions: Vec<SessionSnapshot>) -> DashboardState {
    DashboardState {
        generated_at_ms: FIXED_NOW_MS,
        counts: StatusCounts::from_sessions(&sessions),
        sessions,
        providers: vec![
            ProviderManifest {
                agent_id: AGENT_ID.into(),
                display_name: "Agent Alpha".into(),
                protocol_version: PROTOCOL_VERSION.into(),
                supports_poll: true,
                supports_push: false,
                supports_send_message: true,
                supports_start_session: true,
                supports_resume_session: true,
                supports_restart_session: true,
                supports_model_selection: true,
                supports_set_title: false,
            },
            ProviderManifest {
                agent_id: "agent-beta".into(),
                display_name: "Agent Beta".into(),
                protocol_version: PROTOCOL_VERSION.into(),
                supports_poll: true,
                supports_push: false,
                supports_send_message: true,
                supports_start_session: true,
                supports_resume_session: false,
                supports_restart_session: false,
                supports_model_selection: false,
                supports_set_title: false,
            },
        ],
        links: Vec::new(),
        groups: Vec::new(),
        quotas: Vec::new(),
        quotas_updated_at_ms: None,
        errors: Vec::new(),
    }
}

/// Dashboard state holding the four [`sample_sessions`].
pub fn sample_dashboard() -> DashboardState {
    dashboard(sample_sessions())
}

/// Endpoint of a fixture session.
pub fn endpoint(session_id: &str) -> SessionEndpoint {
    SessionEndpoint {
        agent_id: AGENT_ID.into(),
        session_id: session_id.into(),
    }
}

/// A link between two fixture sessions.
pub fn link(source: &str, target: &str, direction: LinkDirection, messages: usize) -> SessionLink {
    SessionLink {
        source: endpoint(source),
        target: endpoint(target),
        direction,
        message_count: messages,
        last_message_summary: None,
        last_activity_ms: FIXED_NOW_MS,
    }
}

/// A conversation message without timestamp or label.
pub fn message(role: MessageRole, content: &str) -> ConversationMessage {
    ConversationMessage {
        role,
        content: content.into(),
        timestamp_ms: None,
        label: None,
    }
}

/// A conversation of `session_id` made of `messages`.
pub fn conversation(session_id: &str, messages: Vec<ConversationMessage>) -> SessionConversation {
    SessionConversation {
        agent_id: AGENT_ID.into(),
        session_id: session_id.into(),
        messages,
    }
}

/// A key press without modifiers.
pub fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// A key press with modifiers.
pub fn key_with(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

/// `Ctrl` + a character.
pub fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

/// Renders `widget` into a fresh `width` x `height` buffer.
pub fn render_widget(widget: impl Widget, width: u16, height: u16) -> Buffer {
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    widget.render(area, &mut buf);
    buf
}

/// The text of a buffer, one line per row, skipping the cells hidden behind wide characters
/// and trimming trailing spaces.
pub fn buffer_text(buf: &Buffer) -> String {
    let mut out = String::new();
    for y in buf.area.top()..buf.area.bottom() {
        let mut line = String::new();
        let mut skip = 0usize;
        for x in buf.area.left()..buf.area.right() {
            let symbol = buf[(x, y)].symbol();
            if skip == 0 {
                line.push_str(symbol);
            }
            skip = skip.max(symbol.width()).saturating_sub(1);
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// [`buffer_text`] of a dialog without its last line of text, its key hints: they come from the
/// keymap, which has tests of its own.
pub fn dialog_text(buf: &Buffer) -> String {
    let text = buffer_text(buf);
    let mut lines: Vec<&str> = text.lines().collect();
    let hints = lines
        .iter()
        .rposition(|line| line.contains(char::is_alphanumeric))
        .expect("the dialog has key hints");
    lines.remove(hints);
    lines.join("\n")
}

/// `count` models of a provider catalog, `demo-model-1` onwards. The odd ones have a display name.
pub fn models(count: usize) -> Vec<ModelOption> {
    (1..=count)
        .map(|n| ModelOption {
            id: format!("demo-model-{n}"),
            display_name: (n % 2 == 1).then(|| format!("Demo Model {n}")),
        })
        .collect()
}

/// The fixture session `session_id` as the target of a dialog, labelled with its id.
pub fn target(session_id: &str) -> AssignTarget {
    AssignTarget {
        agent_id: AGENT_ID.into(),
        session_id: session_id.into(),
        peer_label: session_id.into(),
    }
}

/// Header information of test apps: poll interval 1s, no warnings.
pub fn app_info() -> AppInfo {
    AppInfo {
        interval_ms: 1000,
        startup_warnings: Vec::new(),
        default_cwd: Some("/tmp/default".into()),
    }
}

/// An app showing `state` with the given tab groups, at [`FIXED_NOW_MS`].
pub fn app_with(state: DashboardState, groups: TabGroupStore) -> App {
    let mut app = App::new(app_info(), state, groups);
    app.now_ms = FIXED_NOW_MS;
    app
}

/// An app showing the sample dashboard with the given tab groups.
pub fn app_with_groups(groups: TabGroupStore) -> App {
    app_with(sample_dashboard(), groups)
}

/// An app showing the sample dashboard, without tab groups.
pub fn app() -> App {
    app_with_groups(TabGroupStore::new_in_memory())
}

/// Presses `key` at [`FIXED_NOW_MS`].
pub fn press(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    app.handle_event(AppEvent::Key(key), FIXED_NOW_MS)
}

/// Applies `action` at [`FIXED_NOW_MS`].
pub fn act(app: &mut App, action: Action) -> Vec<Effect> {
    app.now_ms = FIXED_NOW_MS;
    app.update(action)
}

/// Types each character of `text` as a key press.
pub fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        press(app, key(KeyCode::Char(ch)));
    }
}

/// Selects the tile at `index` of the active tab.
pub fn select(app: &mut App, index: usize) {
    let visible = app.visible_sessions();
    app.selection
        .select_index(&visible, app.has_new_session_tile(), index);
}

/// Session id of the selected tile.
pub fn selected_id(app: &App) -> Option<String> {
    app.selected_session().map(|s| s.session_id)
}

/// Selects the session `session_id` and opens its detail view; returns the effects (the
/// first conversation load).
pub fn open_detail(app: &mut App, session_id: &str) -> Vec<Effect> {
    let index = app
        .visible_sessions()
        .iter()
        .position(|s| s.session_id == session_id)
        .expect("session is visible");
    select(app, index);
    act(app, Action::OpenDetail)
}

/// Runs the layout step and renders the whole screen at `width` x `height`, with the fixed
/// clock in UTC.
pub fn render_screen(app: &mut App, width: u16, height: u16) -> String {
    buffer_text(&render_screen_buffer(app, width, height))
}

/// Like [`render_screen`], with the colours.
pub fn render_screen_buffer(app: &mut App, width: u16, height: u16) -> Buffer {
    let area = Rect::new(0, 0, width, height);
    let frame = layout::update(app, area);
    let theme = Theme::default();
    let mut buf = Buffer::empty(area);
    DashboardScreen {
        app,
        frame: &frame,
        theme: &theme,
        now_ms: FIXED_NOW_MS,
        clock: ClockZone::Utc,
    }
    .render(area, &mut buf);
    buf
}

/// A [`SessionFocus`] that records the sessions it was asked to focus and always succeeds
/// with `"fake terminal"`.
#[derive(Debug, Default)]
pub struct FakeFocus {
    focused: Mutex<Vec<String>>,
    changed: tokio::sync::Notify,
}

impl FakeFocus {
    /// Waits until at least `count` sessions were focused.
    pub async fn wait_for(&self, count: usize) {
        while self.focused().len() < count {
            self.changed.notified().await;
        }
    }

    /// Ids of the sessions focused so far.
    pub fn focused(&self) -> Vec<String> {
        self.focused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl SessionFocus for FakeFocus {
    fn focus(&self, session: &SessionSnapshot) -> Result<String, String> {
        self.focused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(session.session_id.clone());
        self.changed.notify_one();
        Ok("fake terminal".into())
    }
}

/// A conversation service backed by one stub provider (`agent_id` `"stub"`) that reports no
/// sessions and answers every transcript request with one user message, `"loaded"`.
#[derive(Debug, Clone, Copy, Default)]
pub struct StubConversations {
    /// Whether transcript requests fail with `"stub conv err"`.
    pub fail_loads: bool,
}

impl StubConversations {
    /// The service.
    pub fn service(self) -> ConversationService {
        let mut registry = AdapterRegistry::new();
        registry.register(Arc::new(StubAdapter {
            fail_loads: self.fail_loads,
        }));
        DashboardEngine::new(registry, PollContext::default(), Duration::from_secs(60))
            .conversation_service()
    }

    /// A session of the stub provider.
    pub fn endpoint() -> SessionEndpoint {
        SessionEndpoint {
            agent_id: "stub".into(),
            session_id: "s1".into(),
        }
    }
}

struct StubAdapter {
    fail_loads: bool,
}

impl AgentAdapter for StubAdapter {
    fn manifest(&self) -> ProviderManifest {
        ProviderManifest {
            agent_id: "stub".into(),
            display_name: "Stub".into(),
            protocol_version: PROTOCOL_VERSION.into(),
            supports_poll: true,
            supports_push: false,
            supports_send_message: false,
            supports_start_session: false,
            supports_resume_session: false,
            supports_restart_session: false,
            supports_model_selection: false,
            supports_set_title: false,
        }
    }

    fn poll_sessions<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _ctx: &'life1 PollContext,
    ) -> Pin<Box<dyn Future<Output = AdapterResult<Vec<SessionSnapshot>>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn get_conversation<'life0, 'life1, 'async_trait>(
        &'life0 self,
        session_id: &'life1 str,
    ) -> Pin<Box<dyn Future<Output = AdapterResult<SessionConversation>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let session_id = session_id.to_string();
        let fail = self.fail_loads;
        Box::pin(async move {
            if fail {
                return Err(AdapterError::other("stub conv err"));
            }
            Ok(SessionConversation {
                agent_id: "stub".into(),
                session_id,
                messages: vec![ConversationMessage {
                    role: MessageRole::User,
                    content: "loaded".into(),
                    timestamp_ms: None,
                    label: None,
                }],
            })
        })
    }
}
