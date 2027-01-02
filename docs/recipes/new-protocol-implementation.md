# Recipe: Implementing a New Coding-Agent Protocol / Provider

Use this playbook when adding `panoptes` monitoring (and optionally transcript viewing, peer link tracking, and message sending) for a new coding agent (for example: OpenCode, Codex CLI, Gemini CLI, or Cursor Agent).

It is written so an autonomous coding agent can follow it end-to-end from research to a CI-verified implementation.

---

## Before You Start

### Required Inputs

Confirm these four items before editing code (ask the user if the integration track or agent identifier is ambiguous):

1. **Target agent identity**:
   - Canonical `agent_id` slug: lowercase kebab-case (e.g. `"opencode"`, `"codex-cli"`). It must not reuse a built-in provider's id: a plugin that does is refused at startup.
   - Human-readable `display_name`: e.g. `"OpenCode"`, `"Codex CLI"`.
2. **Integration track**:
   - **Track A**: Built-in `AgentAdapter` inside `crates/panoptes-dash-providers/src/` (using `panoptes_dash_core::provider_support`)
   - **Track B**: Standalone Stdio JSON-RPC 2.0 plugin speaking `panoptes-dash-protocol` (push-only integrations are Track B plugins with `supports_poll: false` and `supports_push: true`)
3. **Message sending, session launching & resuming scope (`supports_send_message`, `supports_start_session`, `supports_resume_session`)**:
   - Default all three to `false` unless live target verification (for sending), safe CLI launching (for starting sessions), or resume-time re-verification through the agent's own resume command (for reopening closed sessions) is explicitly requested and proven safe.
4. **Required reading**:
   - [`../PROTOCOL.md`](../PROTOCOL.md) — Wire schema (`0.1.0`), timeouts, JSON-RPC methods
   - [`../ARCHITECTURE.md`](../ARCHITECTURE.md) — Engine polling, `SendTargets` trust policy, blocking pool & terminal layer
   - [`../../AGENTS.md`](../../AGENTS.md) — Rust rules, security invariants, docs checklist, and `make ci`
   - Reference implementations:
     - Track A: existing provider modules under [`../../crates/panoptes-dash-providers/src/`](../../crates/panoptes-dash-providers/src/)
     - Track B: [`../../crates/panoptes-dash-protocol/examples/mock_custom_agent.rs`](../../crates/panoptes-dash-protocol/examples/mock_custom_agent.rs)

---

## Phase 1: Target Agent Discovery & Research

Inspect the target coding agent's documentation, source code, or local runtime state to answer every question below before designing the adapter:

1. **Session registry & liveness**:
   - Where are live sessions stored (PID files, lockfiles, SQLite DB, JSON state directory, Unix socket, local HTTP/RPC endpoint)?
   - How do you distinguish an active session from a crashed/stale one (`kill(pid, 0)`, process start time, socket connect, heartbeat timestamp)?
   - Are there internal daemon, worker, or pre-warmed spare processes that must be filtered out?
2. **Session lifecycle & status vocabulary**:
   - What native states does the agent report?
   - Which native state(s) mean "blocked on a user confirmation / permission prompt" vs. "actively generating or running tools" vs. "idle / ready for input" vs. "closed"?
3. **Transcripts & history**:
   - Where are conversation logs persisted (JSONL, JSON, SQLite, Markdown), and how are sessions mapped to files?
   - How large can transcripts grow? (Multi-megabyte append-only logs need incremental byte-offset/cursor caching like `panoptes_dash_core::provider_support::jsonl` so 1-second polls stay fast.)
   - How do you filter recently closed sessions using `recent_hours` (`0` disables the history scan)?
4. **Title / summary resolution**:
   - What title sources exist (explicit user rename, AI title, summary, first user message, working directory basename)?
   - Use `panoptes_dash_protocol::title::resolve_session_title` (or implement the same rules from `docs/PROTOCOL.md` §2.3.1) so slash commands are ignored and worker sessions started with `[Group Control Plane]` take their title from the first human prompt (the second prompt when launched without a task) rather than an auto-generated registration title.
5. **Context window, token usage & cost** *(optional)*:
   - Does the agent expose model ID, reasoning effort level, active context window tokens / ceiling, cumulative input/output/cache tokens, or USD cost?
6. **Cross-session peer communication** *(optional)*:
   - Can sessions message each other in a way that maps to `SessionLink` (`Bidirectional` / `SourceToTarget`) and `peer_name`?
7. **Message delivery & session launching** *(optional)*:
   - Does the agent expose a verified native IPC/RPC API, or run inside a host terminal whose PID can be re-verified from disk/OS at send time (including PID-reuse checks)?
   - Can a new interactive session be launched safely via a CLI binary (in a working directory with an optional initial prompt) or an authenticated local RPC? Note any leading-dash flag-injection guards needed when forwarding a user prompt.
8. **Fixture hygiene rule**:
   - Build small, anonymized synthetic fixtures for tests. **Never** copy real user agent state files, transcripts, tokens, secrets, or personal paths into the repository.

---

## Phase 2: Choose the Implementation Track

```mermaid
flowchart TD
    Start["New coding agent to support"] --> Q1{"Ship inside panoptes binary?"}
    Q1 -->|"Yes (local disk/DB/terminal inspection in Rust)"| TrackA["Track A: Built-in AgentAdapter (panoptes-dash-core)"]
    Q1 -->|"No (external tool, separate repo, or non-Rust)"| TrackB["Track B: Stdio JSON-RPC 2.0 Plugin (panoptes-dash-protocol)"]
```

| Track | Where It Lives | Capabilities | Send Support |
|---|---|---|---|
| **Track A** — Built-in `AgentAdapter` | `crates/panoptes-dash-providers/src/<agent>/` | Poll sessions, links, transcripts; full Rust access to `panoptes_dash_core::{provider_support, terminal}` & `Clock` | Send (if verified), launch & resume (`terminal::launch_in_terminal`) |
| **Track B** — Stdio JSON-RPC 2.0 Plugin | External binary/script (`--plugin` or `<config dir>/panoptes/plugins/`) | Poll and/or async push (`supports_push`), links, transcripts | `agent.send_message`, `agent.start_session` & `agent.resume_session` RPCs (never raw terminal fallback); pushed-only sessions are display-only |

Continue with Phase 3 and then either Phase 4A or Phase 4B.

---

## Phase 3: Map Target Data to `panoptes-dash-protocol` (`0.1.0`)

Regardless of track, verify every wire mapping against [`../PROTOCOL.md`](../PROTOCOL.md):

- **`ProviderManifest`**:
  - `protocol_version`: `PROTOCOL_VERSION.to_string()` (`"0.1.0"`).
  - `agent_id`: stable lowercase slug; **every** `SessionSnapshot` and `SessionConversation` you emit must carry this exact `agent_id` (foreign `agent_id`s in poll results are dropped and reported in `DashboardState::errors`; in push notifications they are dropped and logged).
  - `supports_poll`, `supports_push`, `supports_send_message`, `supports_start_session`, `supports_resume_session`: set accurately. Setting `supports_start_session: true` adds the provider to the TUI's `+` "New Session" picker and `panoptes start`. With `supports_send_message: true` as well, factories can run on it. Setting `supports_resume_session: true` makes `s` on its closed tiles (and `panoptes resume`) reopen the session through the provider.
  - `supports_subagent_block`: set it only if the agent itself enforces `allow_subagents: false`. Without it, users are warned that sub-agents are off only by a rule in the prompt.
- **`SessionSnapshot`**:
  - Always set all required fields: `session_id`, `agent_id`, `agent_display_name`, `title`, `status`, `updated_at_ms`.
  - Always set `group_id: None` (the engine assigns cluster IDs during `clustering::build_clusters`).
  - Set `pid: None` whenever `status == SessionStatus::Close`.
- **`SessionStatus` & `status_detail` contract** (critical for safe sending):
  - Map native states to `WaitingForInput`, `Working`, `Idle`, or `Close`.
  - If a working session only waits for a shell command, also set `waiting_kind: Some(WaitingKind::Command)` (see `docs/PROTOCOL.md` §2.2.1). The built-in providers wait 10 s for a command that the turn waits on.
  - In [`crates/panoptes-dash-core/src/terminal/message.rs`](../../crates/panoptes-dash-core/src/terminal/message.rs), `ensure_sendable` blocks typing on `WaitingForInput` **only when `status_detail` is `Some(...)`**.
  - Therefore: if the target agent's state means *"blocked on an approval/permission dialog"*, map it to `SessionStatus::WaitingForInput` **and populate `status_detail`** (e.g. `Some("permission prompt".into())`). If it simply means *"idle and ready for your next prompt"*, map it to `SessionStatus::Idle` (or leave `status_detail: None`).
- **`SessionConversation`**:
  - Return chronological `ConversationMessage` items using `MessageRole::{User, Assistant, Tool, Peer, System}` with optional `timestamp_ms` and short `label` (such as tool name or `"to <peer>"` / `"from <peer>"`).
- **Stay well within poll timeouts**:
  - A dashboard refresh waits `ADAPTER_POLL_TIMEOUT = 850 ms` for `poll_sessions` + `poll_links` combined. A slower poll is left running and applied late, and the provider is shown as "still loading" until then. The one-shot subcommands wait up to 10 s. `StdioPluginAdapter` enforces `800 ms` per RPC call.
  - The engine never runs `poll_sessions` (or `poll_links`) of one adapter twice at once.
  - Cache parsed transcript state incrementally (keyed by path, byte offset, file length, and mtime) or push updates asynchronously (`supports_push: true`) so every poll completes in a few milliseconds.

---

## Phase 4A: Track A — Implementing a Built-in Provider (`AgentAdapter`)

### 4A.1 Create the Module Layout

- Start with `crates/panoptes-dash-providers/src/<agent>.rs`.
- If non-test code exceeds ~800 lines or combines distinct concerns (discovery, incremental parsing, usage/pricing, peer links, send verification), split it into a directory module under `crates/panoptes-dash-providers/src/<agent>/`:
  - `crates/panoptes-dash-providers/src/<agent>/mod.rs` — `AgentAdapter` trait impl (`provider_support::run_blocking` wrappers)
  - `state.rs` — synchronous core, cache (`provider_support::lock_cache_or_reset`), injectable `Env` (`Clock`, `CommandRunner`, `provider_support::Deliver`)
  - `discovery.rs`, `transcript.rs`, `conversation.rs`, `snapshot.rs`, `peers.rs`, `usage.rs`, `send.rs`
  - `test_support.rs`, `tests.rs`, and `testdata/` (small synthetic fixtures only)
- Reuse `panoptes_dash_core::provider_support::{jsonl, process::is_process_alive, text}` instead of duplicating JSONL, text, or PID liveness helpers.
- Every module must begin with a `//!` module doc comment, and every `pub` item must have a doc comment (`#![warn(missing_docs)]` and `RUSTDOCFLAGS="-D warnings"` are enforced in CI).

### 4A.2 Implement `AgentAdapter` with Async & Time Safety

Follow these core rules from [`../../AGENTS.md`](../../AGENTS.md):
- Never block the Tokio runtime: run filesystem, SQLite, or `CommandRunner` work inside `tokio::task::spawn_blocking`.
- Never call `std::time::SystemTime::now()` directly: accept `Arc<dyn panoptes_dash_core::clock::Clock>` (`SystemClock` in production, `FixedClock` in tests).
- Never call `std::process::Command` directly: use `panoptes_dash_core::terminal::CommandRunner` (`SystemRunner::new()` in production, `FakeRunner` in tests).
- Return `AdapterResult<T>` (`Result<T, AdapterError>`): no `anyhow`, no `Result<_, String>`, no `unsafe`, and no production `.unwrap()`.

Template (`crates/panoptes-dash-providers/src/<agent>/mod.rs`):

```rust
//! Built-in provider for <Agent Display Name> sessions.

use panoptes_dash_core::adapter::{AdapterError, AdapterResult, AgentAdapter, PollContext};
use panoptes_dash_core::clock::{Clock, SystemClock};
use panoptes_dash_core::error::SendError;
use panoptes_dash_core::terminal::SanitizedMessage;
use panoptes_dash_protocol::{
    PROTOCOL_VERSION, ProviderManifest, SendMessageResult, SessionConversation, SessionEndpoint,
    SessionLink, SessionSnapshot,
};
use async_trait::async_trait;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const AGENT_ID: &str = "<agent-id>";
const AGENT_DISPLAY_NAME: &str = "<Agent Display Name>";

struct ProviderEnv {
    clock: Arc<dyn Clock>,
}

impl ProviderEnv {
    fn system() -> Self {
        Self {
            clock: Arc::new(SystemClock),
        }
    }
}

struct ProviderState {
    root_dir: PathBuf,
    env: ProviderEnv,
    // Add incremental caches protected by Mutex here if needed.
    _cache: Mutex<()>,
}

impl ProviderState {
    fn new(root_dir: PathBuf, env: ProviderEnv) -> Self {
        Self {
            root_dir,
            env,
            _cache: Mutex::new(()),
        }
    }

    fn poll_sessions(&self, ctx: PollContext) -> AdapterResult<Vec<SessionSnapshot>> {
        let _now = self.env.clock.now_ms();
        let _recent_hours = ctx.recent_hours;
        let _dir = &self.root_dir;
        Ok(Vec::new())
    }

    fn conversation(&self, session_id: &str) -> AdapterResult<SessionConversation> {
        Ok(SessionConversation {
            agent_id: AGENT_ID.to_string(),
            session_id: session_id.to_string(),
            messages: Vec::new(),
        })
    }
}

/// Adapter reading local <Agent Display Name> state.
#[derive(Clone)]
pub struct MyAgentAdapter {
    state: Arc<ProviderState>,
}

impl MyAgentAdapter {
    /// Creates an adapter reading state from `root_dir`.
    pub fn new(root_dir: PathBuf) -> Self {
        Self::with_env(root_dir, ProviderEnv::system())
    }

    /// Creates an adapter using the platform's default state directory.
    pub fn default_location() -> Self {
        let dir = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".<agent-dir>");
        Self::new(dir)
    }

    fn with_env(root_dir: PathBuf, env: ProviderEnv) -> Self {
        Self {
            state: Arc::new(ProviderState::new(root_dir, env)),
        }
    }
}

async fn run_blocking<T: Send + 'static>(
    what: &'static str,
    work: impl FnOnce() -> AdapterResult<T> + Send + 'static,
) -> AdapterResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|source| AdapterError::TaskFailed {
            task: format!("{AGENT_DISPLAY_NAME} {what}"),
            source,
        })?
}

#[async_trait]
impl AgentAdapter for MyAgentAdapter {
    fn manifest(&self) -> ProviderManifest {
        ProviderManifest {
            agent_id: AGENT_ID.to_string(),
            display_name: AGENT_DISPLAY_NAME.to_string(),
            protocol_version: PROTOCOL_VERSION.to_string(),
            supports_poll: true,
            supports_push: false,
            supports_send_message: false,
            supports_start_session: false,
            supports_resume_session: false,
            supports_restart_session: false,
            supports_model_selection: false,
            supports_set_title: false,
            supports_subagent_block: false,
        }
    }

    async fn poll_sessions(&self, ctx: &PollContext) -> AdapterResult<Vec<SessionSnapshot>> {
        let state = Arc::clone(&self.state);
        let ctx = *ctx;
        run_blocking("session poll", move || state.poll_sessions(ctx)).await
    }

    async fn poll_links(
        &self,
        _ctx: &PollContext,
        _sessions: &[SessionSnapshot],
    ) -> AdapterResult<Vec<SessionLink>> {
        Ok(Vec::new())
    }

    async fn get_conversation(&self, session_id: &str) -> AdapterResult<SessionConversation> {
        let state = Arc::clone(&self.state);
        let session_id = session_id.to_string();
        run_blocking("conversation read", move || state.conversation(&session_id)).await
    }

    async fn send_message(
        &self,
        _session: &SessionSnapshot,
        _message: &SanitizedMessage,
        _from: Option<&SessionEndpoint>,
    ) -> AdapterResult<SendMessageResult> {
        Err(SendError::Unsupported {
            agent_id: AGENT_ID.to_string(),
        }
        .into())
    }
}
```

### 4A.3 Register the Provider (and Optional CLI Override)

1. Export `pub mod <agent>;` in [`crates/panoptes-dash-providers/src/lib.rs`](../../crates/panoptes-dash-providers/src/lib.rs) and register it in `register_builtin_providers`.
2. If the provider accepts a state-directory override:
   - Read `provider_dirs.get("<agent_id>")` inside `register_builtin_providers` in [`crates/panoptes-dash-providers/src/lib.rs`](../../crates/panoptes-dash-providers/src/lib.rs); users override it via the generic `--provider-dir <agent_id>=<dir>` CLI option without touching `cli.rs` or `bootstrap.rs`.

### 4A.4 Implementing `send_message` Safely *(only if `supports_send_message: true`)*

The engine's `deliver()` already validates the message (`SanitizedMessage`, max `16_000` chars), checks `ensure_sendable` on the cached snapshot, and passes you the provider's own polled `SessionSnapshot`. Inside your adapter's `send_message`:

1. **Re-verify the target live at send time**: write a check that re-reads the session's state record/IPC directly, verifies process liveness and non-reuse of PID (`ps -o etime=` if delivering to a terminal PID), and rejects closed or prompt-blocked sessions with typed `SendError::{Closed, NotFound, WaitingForInput, Delivery}`.
2. **Deliver safely**: either call the agent's authenticated local IPC/RPC or `panoptes_dash_core::terminal::deliver_message(message.as_str(), &verify)` through the injected `provider_support::Deliver`. Pass the check as `verify` instead of running it yourself: it is called first, and again when it is this message's turn to be typed, under a lock that keeps other messages out of that terminal. Everything typed into a session goes this way, `/model` commands included. Never pass untrusted text to a shell or splice it into AppleScript.
3. If live target re-verification is not yet reliable, leave `supports_send_message: false`.

### 4A.5 Implementing `start_session` Safely *(only if `supports_start_session: true`)*

The engine's `start::launch()` already rejects control characters in `cwd` and sanitizes any non-blank `prompt` (max `16_000` chars). Inside your adapter's `start_session`:

1. **Run on Tokio's blocking pool**: keep directory checks and terminal launching inside `tokio::task::spawn_blocking`.
2. **Validate the working directory**: use `panoptes_dash_core::provider_support::resolve_launch_cwd(params.cwd.as_deref(), dirs::home_dir().as_deref(), None)` to expand `~`, fall back to the current directory when omitted, and verify the path is an existing directory (`StartSessionError::InvalidCwd`).
3. **Avoid flag and shell injection**: build a `LaunchCommand { program, args, cwd }` and pass it to an injectable `provider_support::Launch` callback (`system_launch()` in production, recording fake in tests). Guard positional prompts that begin with `-` using `--` (or pass via a dedicated option such as `--prompt-interactive <prompt>`).
4. **Honour the other parameters**, which the engine has checked for form only:
   - `model` and `effort`: pass both, and refuse with `StartSessionError::InvalidEffort` a level you know the agent would reject, such as one the model does not list. At a restart, check this before stopping the process.
   - `title`: make the session report all of it as its `title` or `peer_name`, and the launch folder as its `cwd`. Factories find the sessions they launch by both. Report `started_at_ms` too, as the real start in milliseconds: a session that seems to have started more than 1 second before its launch never joins the factory by its name, and without a start time, `panoptes factory whoami` does not find the session until it has joined.
   - `allow_subagents: Some(false)`: block sub-agents if the agent can. If it cannot, leave `supports_subagent_block: false` and add a rule to the prompt.
   - `context_files`: give access to their folders, with `provider_support::add_dir_args` if the CLI takes `--add-dir`.
5. **Name the session to its own commands**: if the agent sets an environment variable with the session id for the commands it runs, return its name from `AgentAdapter::session_id_var`. `panoptes factory whoami` needs it where `ps` does not work, as in a sandbox.

### 4A.6 Implementing `resume_session` Safely *(only if `supports_resume_session: true`)*

The engine's `resume::resume()` only calls your adapter for a session that your own poll reported and that is `SessionStatus::Close` there; pushed-only, dismissed, unknown and open sessions are refused before you are called. Inside your adapter's `resume_session`:

1. **Run on Tokio's blocking pool**, as for `start_session`.
2. **Re-verify on disk**: the session may have been reopened (refuse with `ResumeSessionError::StillOpen`) or deleted (`ResumeSessionError::NotResumable`) since the last poll. Refuse kinds of session the agent's CLI cannot resume (for example, conversations owned by an IDE) with `NotResumable` and a reason the user can act on. Reject ids that are not plain identifiers, or that start with `-`, with `NotFound`.
3. **Launch the agent's own resume command** (`<cli> --resume <id>` or equivalent) as a `LaunchCommand` through the injectable `provider_support::Launch` callback, attaching the id to its flag (`--resume=<id>`) where the CLI allows it. Run it in the session's own workspace (`resolve_launch_cwd`), and refuse rather than fall back to another directory if that workspace no longer exists. Launch failures convert into `ResumeSessionError` with `?`.
4. **Apply the `ReopenOptions`**: the model and effort (an effort may come without a model), and the sub-agent block and documents of the session's factory. Pass again whatever the agent's CLI does not restore by itself, the model included.

If you also set `supports_restart_session: true`, check everything that can refuse the restart **before** stopping the live process: the re-verification above (only the process you are about to stop may still run the session), the workspace, and the injectable `provider_support::CheckLaunch` callback (`system_check_launch()` in production). A refused session must be left running. Right before sending the signal, verify again that the PID still belongs to the session's own process, and treat evidence you cannot get (`ps` missing, failing or timing out) as a refusal: the checks above take time, and a reused PID can be any program. After the process has exited, run the full resume-time re-verification again before launching.

If you also set `supports_model_selection: true`, return from `list_models` the `effort_levels` of each model, lowest to highest, in the agent's own words, and leave them empty rather than guess. If `set_model` cannot change the effort of a live session in one command, fail with `SetModelError::EffortNeedsRestart` without typing anything.

### 4A.7 Required Test Matrix for Track A

All tests must run against `tempfile::TempDir`, `FixedClock`, `FakeRunner`, and an in-memory delivery recorder — never touching the user's real home directory, real terminals, or external network:

- **Discovery**: live open sessions, dead/stale sessions, ignored background/daemon entries, missing state directory, malformed files skipped gracefully.
- **Status & title resolution**: `rstest` `#[case]` tables covering every status alias and title fallback priority.
- **Transcripts & history**: incremental appends, file truncation/reset, `recent_hours = 0` vs `recent_hours > 0`, `ConversationMessage` role/label mapping.
- **Usage & peer links** *(if supported)*: token deduplication, cost calculation, link direction/counts.
- **Message sending refusal paths** *(if `supports_send_message: true`)*: closed session, prompt-blocked (`WaitingForInput`) session, dead PID, reused PID, mismatched `agent_id`/`session_id`, delivery error.
- **Session launch paths** *(if `supports_start_session: true`)*: default `cwd`, explicit `cwd` + `prompt`, leading-dash prompt guard, nonexistent/file `cwd` refusal (`StartSessionError::InvalidCwd`), the exact arguments for `model`, `effort`, `title`, `allow_subagents` and `context_files`, and launch error propagation.
- **Session resume paths** *(if `supports_resume_session: true`)*: the exact resume `LaunchCommand` and `cwd`, with and without `ReopenOptions`, a session reopened since the last poll (`StillOpen`), a session deleted from disk or of a non-resumable kind (`NotResumable`), a deleted workspace, unsafe ids, and that nothing is launched on any refusal.
- **Session restart paths** *(if `supports_restart_session: true`)*: the process is stopped exactly once on the happy path, is never stopped on any refusal known in advance or when nothing proves the PID is still the session's (`ps` fails, another program, a PID reused while the checks ran), and nothing is launched when the session was reopened while it was stopping.
- **Engine & CLI integration**:
  - Test `DashboardEngine::tick_once()` with the adapter registered in `AdapterRegistry`.
  - Add or update CLI integration tests in `crates/panoptes-dash/tests/` using `common::Fixture` if you added CLI flags or fixtures.

---

## Phase 4B: Track B — Implementing a Stdio JSON-RPC 2.0 Plugin

### 4B.1 Option 1: Rust Plugin (`panoptes_dash_protocol::sdk`)

1. Add `panoptes-dash-protocol` to your plugin crate's dependencies.
2. Implement `panoptes_dash_protocol::sdk::PluginHandler` (`manifest` and `list_sessions` are required; `list_links`, `get_conversation`, `send_message`, `start_session`, `resume_session`, `restart_session`, `list_models`, `set_model`, `set_title`, and `on_shutdown` default to "not available" / empty).
3. Run `panoptes_dash_protocol::sdk::run_stdio_plugin(handler)` from `main()`.
4. Never print to `stdout` directly (`stdout` is the JSON-RPC stream; log to `stderr` or a file). To push notifications asynchronously from background threads, obtain a `NotificationEmitter` via `panoptes_dash_protocol::sdk::stdout_emitter()`.

Minimal Rust skeleton (see [`../../crates/panoptes-dash-protocol/examples/mock_custom_agent.rs`](../../crates/panoptes-dash-protocol/examples/mock_custom_agent.rs) for a complete example with links, conversations, usage, and send support):

```rust
use panoptes_dash_protocol::sdk::{PluginError, PluginHandler, run_stdio_plugin};
use panoptes_dash_protocol::{
    ListSessionsParams, PROTOCOL_VERSION, ProviderManifest, SessionSnapshot, SessionStatus,
};
use std::collections::BTreeMap;

struct MyPlugin;

impl PluginHandler for MyPlugin {
    fn manifest(&self) -> ProviderManifest {
        ProviderManifest {
            agent_id: "my-agent".into(),
            display_name: "My Agent".into(),
            protocol_version: PROTOCOL_VERSION.into(),
            supports_poll: true,
            supports_push: false,
            supports_send_message: false,
            supports_start_session: false,
            supports_resume_session: false,
            supports_restart_session: false,
            supports_model_selection: false,
            supports_set_title: false,
            supports_subagent_block: false,
        }
    }

    fn list_sessions(
        &mut self,
        _params: ListSessionsParams,
    ) -> Result<Vec<SessionSnapshot>, PluginError> {
        Ok(vec![SessionSnapshot {
            session_id: "s-1".into(),
            agent_id: "my-agent".into(),
            agent_display_name: "My Agent".into(),
            title: "Example task".into(),
            status: SessionStatus::Working,
            status_detail: None,
            waiting_kind: None,
            pending_question: None,
            cwd: Some("/path/to/repo".into()),
            pid: None,
            started_at_ms: None,
            updated_at_ms: 1_700_000_000_000,
            peer_name: None,
            group_id: None,
            usage: None,
            metadata: BTreeMap::new(),
        }])
    }
}

fn main() -> std::io::Result<()> {
    run_stdio_plugin(MyPlugin)
}
```

Unit-test your handler directly in Rust using `sdk::handle_request(&mut handler, req)` and `sdk::run_plugin(handler, input, &NotificationEmitter::from_writer(...))`.

### 4B.2 Option 2: Non-Rust Plugin (Python / Node.js / Go / Shell)

Implement the newline-delimited JSON-RPC 2.0 loop over UTF-8 `stdin` / `stdout` per [`../PROTOCOL.md#3-stdio-json-rpc-20-plugin-protocol`](../PROTOCOL.md#3-stdio-json-rpc-20-plugin-protocol).

Minimal Python 3 skeleton:

```python
#!/usr/bin/env python3
import json
import sys
import time

AGENT_ID = "my-agent"
DISPLAY_NAME = "My Agent"

MANIFEST = {
    "agent_id": AGENT_ID,
    "display_name": DISPLAY_NAME,
    "protocol_version": "0.1.0",
    "supports_poll": True,
    "supports_push": False,
    "supports_send_message": False,
    "supports_start_session": False,
    "supports_resume_session": False,
}


def write_line(payload: dict) -> None:
    sys.stdout.write(json.dumps(payload, separators=(",", ":")) + "\n")
    sys.stdout.flush()


def reply_ok(req_id: int, result: dict) -> None:
    write_line({"jsonrpc": "2.0", "id": req_id, "result": result})


def reply_err(req_id, code: int, message: str) -> None:
    write_line({
        "jsonrpc": "2.0",
        "id": req_id,
        "error": {"code": code, "message": message},
    })


def list_sessions(recent_hours: int) -> list[dict]:
    now_ms = int(time.time() * 1000)
    _ = recent_hours
    return [{
        "session_id": "s-1",
        "agent_id": AGENT_ID,
        "agent_display_name": DISPLAY_NAME,
        "title": "Example session",
        "status": "idle",
        "updated_at_ms": now_ms,
    }]


def main() -> int:
    for raw in sys.stdin:
        line = raw.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError as exc:
            reply_err(None, -32700, f"Parse error: {exc}")
            continue

        if not isinstance(req, dict):
            reply_err(None, -32600, "Invalid Request: expected object")
            continue

        req_id = req.get("id")
        method = req.get("method")
        if req_id is None and isinstance(method, str):
            continue  # JSON-RPC notification: never reply
        if not isinstance(req_id, int) or isinstance(req_id, bool) or req_id < 0:
            reply_err(None, -32600, "Invalid Request: id must be an unsigned integer")
            continue
        if req.get("jsonrpc") != "2.0" or not isinstance(method, str):
            reply_err(req_id, -32600, "Invalid Request")
            continue

        params = req.get("params") or {}
        if method == "agent.handshake":
            reply_ok(req_id, MANIFEST)
        elif method == "agent.list_sessions":
            if not isinstance(params, dict):
                reply_err(req_id, -32602, "Invalid params")
                continue
            reply_ok(req_id, {"sessions": list_sessions(int(params.get("recent_hours", 0)))})
        elif method == "agent.shutdown":
            reply_ok(req_id, {"ok": True})
            return 0
        else:
            reply_err(req_id, -32601, f"Method not found: {method}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
```

Checklist for non-Rust plugins:
- Flush `stdout` after **every** line (`\n`-terminated); log only to `stderr` or a log file.
- Keep `agent.list_sessions` + `agent.list_links` well under the `800 ms` per-call timeout and the `850 ms` a refresh waits for both (or set `supports_poll: false` and `supports_push: true`).
- Wrap asynchronous push notifications with `"jsonrpc": "2.0"` (`JsonRpcNotificationEnvelope`).
- Exit `0` cleanly on `agent.shutdown` and on `stdin` EOF.

### 4B.3 Install & Smoke-Test Against `panoptes`

1. Smoke-test via `--plugin` (no installation needed):
   ```bash
   panoptes --plugin /path/to/my-plugin list --json
   panoptes --plugin /path/to/my-plugin show <session-id> --json
   # Only if supports_send_message is true:
   panoptes --plugin /path/to/my-plugin send <session-id> "Continue" --json
   # Only if supports_start_session is true:
   panoptes --plugin /path/to/my-plugin start <agent-id> --cwd /path/to/repo --json
   # Only if supports_resume_session is true (a closed session):
   panoptes --plugin /path/to/my-plugin resume <session-id> --json
   ```
2. Install for auto-discovery by placing the executable (`chmod +x`) directly inside:
   - macOS: `~/Library/Application Support/panoptes/plugins/`
   - Linux: `$XDG_CONFIG_HOME/panoptes/plugins/` (or `~/.config/panoptes/plugins/`)
   - Windows: `%APPDATA%\panoptes\plugins\`
3. For automated host/CLI integration tests, follow the patterns in [`crates/panoptes-dash-core/src/plugin_host/tests.rs`](../../crates/panoptes-dash-core/src/plugin_host/tests.rs) (`StdioPluginAdapter::spawn_executable`) and [`crates/panoptes-dash/tests/plugins.rs`](../../crates/panoptes-dash/tests/plugins.rs).

---

## Phase 5: Verification, Documentation & Definition of Done

Before declaring the implementation finished, verify all five gates:

1. **Targeted tests pass**:
   - `make test.protocol` / `make test.core` / `make test.cli`
2. **Full CI gate passes** *(mandatory whenever modifying this repository)*:
   ```bash
   make ci
   ```
   Confirms `fmt.check`, `clippy --workspace --all-targets -- -D warnings`, all workspace unit/integration/doc tests, and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`. If `Cargo.toml` dependencies changed, commit `Cargo.lock` alongside `Cargo.toml` (CI uses `--locked`).
3. **End-to-end wire verification**:
   - `panoptes list --json` includes your provider in `providers[]`, valid `SessionSnapshot` entries in `sessions[]`, and empty/absent `errors`.
   - `panoptes show <session-id> --json` returns a valid chronological `SessionConversation`.
4. **Documentation updated** *(for built-in providers or new CLI flags)*:
   - `README.md` (supported agents & flags)
   - `docs/ARCHITECTURE.md` (new built-in provider details)
   - `AGENTS.md` ("Where things live" if adding a new subsystem)
   - `.agents/skills/panoptes/` (`SKILL.md` and `references/schema.md`) if any CLI flag or JSON field changed.
5. **Final invariant audit**:
   - [ ] Zero `unsafe` code, zero production `unwrap()`/`expect()` without invariant justification.
   - [ ] Zero `SystemTime::now()` or `std::process::Command` in core provider code (uses `Clock` & `CommandRunner`).
   - [ ] Zero blocking I/O on Tokio async threads (`spawn_blocking` used).
   - [ ] Zero `println!`/`eprintln!` inside `panoptes-dash-core` or `stdout` logs in plugins.
   - [ ] Tests never read/modify real `$HOME`, real terminals, or external networks.
   - [ ] If `supports_send_message` is `true`, all refusal paths (`Closed`, `WaitingForInput`, `NotFound`, dead/reused PID, `Delivery`) are tested.
- [ ] If `supports_start_session` is `true`, launch parameters, leading-dash prompt handling, and invalid-directory refusal paths are tested without spawning real terminals.
   - [ ] If `supports_resume_session` is `true`, the resume command and every refusal path (`StillOpen`, `NotResumable`, `NotFound`) are tested without spawning real terminals.
