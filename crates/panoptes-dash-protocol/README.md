# `panoptes-dash-protocol`

This crate defines how the `panoptes` dashboard talks to the coding agents it monitors. The
dashboard knows nothing about any specific agent: it only asks questions defined here. Which
sessions do you have? Which of them talk to each other? What was said in this one? It can
also ask an agent to send a message to a session, start a new one, resume a closed one,
restart one, change its model or set its title. The agent answers with the types this crate
defines.

It is the contract between `panoptes` and every agent integration: the built-in providers
(Claude Code, Antigravity) and third-party plugins built outside this repository. That is why
it depends only on `serde`, `serde_json` and `thiserror`, and why its wire format only ever
grows in backward-compatible ways.

- Protocol version: **`0.1.0`** (`PROTOCOL_VERSION`)
- Transport for plugins: newline-delimited **JSON-RPC 2.0 over stdin/stdout**. `panoptes`
  starts the plugin process. There is no network server.
- Full specification (every field, timeout and error code): [`docs/PROTOCOL.md`][protocol]

## What the dashboard can ask an agent

Every capability is a JSON-RPC method. The agent declares in its `ProviderManifest` which
optional methods it supports, and the dashboard never calls a method whose flag is off.
`agent.list_models` has no flag.

| Capability | JSON-RPC method | Returns | Manifest flag |
|---|---|---|---|
| Identify the agent | `agent.handshake` | `ProviderManifest` | always called |
| List sessions (open, plus recently closed) | `agent.list_sessions` | `{ sessions: SessionSnapshot[] }` | `supports_poll` |
| List communication links between sessions | `agent.list_links` | `{ links: SessionLink[] }` | `supports_poll` |
| Read a session's transcript | `agent.get_conversation` | `{ conversation: SessionConversation }` | `supports_poll` |
| Send a message to a live session | `agent.send_message` | `SendMessageResult` | `supports_send_message` |
| Start a new session | `agent.start_session` | `StartSessionResult` | `supports_start_session` |
| Resume a closed session | `agent.resume_session` | `ResumeSessionResult` | `supports_resume_session` |
| Restart a session, optionally with another model | `agent.restart_session` | `RestartSessionResult` | `supports_restart_session` |
| List the models a session can use | `agent.list_models` | `{ models: ModelOption[] }` | none: also called without `supports_model_selection` |
| Change the model of a live session | `agent.set_model` | `SetModelResult` | `supports_model_selection` |
| Set a session's title (at most 5 words) | `agent.set_title` | `SetTitleResult` | `supports_set_title` |
| Shut down | `agent.shutdown` | `{ ok: true }` | always called |

An agent with `supports_push` can also push updates without being asked:
`agent.session_upsert`, `agent.session_remove`, `agent.sessions_snapshot`,
`agent.links_snapshot` and `agent.conversation_snapshot`.

The method names are constants in `methods`, and the error codes are in `error_codes`. If an
optional method answers `-32601` (*Method not found*), the dashboard reads it as "feature not
available", not as a failure.

## Two ways to implement it

```
┌──────────────────────────── panoptes (one process) ─────────────────────────────┐
│                                                                                 │
│   engine ──► AgentAdapter  (async trait, panoptes-dash-core)                    │
│                ├── ClaudeAdapter        built in, panoptes-dash-providers       │
│                ├── AntigravityAdapter   built in, panoptes-dash-providers       │
│                └── StdioPluginAdapter   plugin host ──────────┐                 │
│                                                               │                 │
└───────────────────────────────────────────────────────────────│─────────────────┘
                              JSON-RPC 2.0 over stdin / stdout  │
                                                                ▼
                                        your plugin: sdk::PluginHandler (this crate)
                                        or any executable speaking the wire format
```

- **A third-party plugin** (the usual case) is a separate executable. In Rust, implement
  [`sdk::PluginHandler`](#the-interface-to-implement-pluginhandler) from this crate and call
  `sdk::run_stdio_plugin`. In any other language, read and write the JSON lines directly.
- **A built-in provider** lives in this repository and runs in-process. It implements
  `AgentAdapter` from `panoptes-dash-core`, the async twin of `PluginHandler`: same methods,
  same types from this crate. Claude Code and Antigravity are built this way
  ([below](#how-claude-code-and-antigravity-implement-it)).

The dashboard treats both the same way. The plugin host wraps every plugin in a
`StdioPluginAdapter`, which implements `AgentAdapter` by turning each call into the matching
JSON-RPC request.

## The interface to implement: `PluginHandler`

Only `manifest` and `list_sessions` are required. Every other method has a default that tells
the dashboard the feature is not available.

```rust
pub trait PluginHandler {
    /// agent.handshake: who you are and what you support.
    fn manifest(&self) -> ProviderManifest;

    /// agent.list_sessions: your open sessions, plus those closed within
    /// `params.recent_hours` (0 means open sessions only).
    fn list_sessions(&mut self, params: ListSessionsParams)
        -> Result<Vec<SessionSnapshot>, PluginError>;

    /// agent.list_links: which of your sessions exchanged messages. Default: none.
    fn list_links(&mut self) -> Result<Vec<SessionLink>, PluginError>;

    /// agent.get_conversation: the transcript of `params.session_id`. Default: empty.
    fn get_conversation(&mut self, params: GetConversationParams)
        -> Result<SessionConversation, PluginError>;

    /// agent.send_message: deliver `params.message` (already sanitized by the
    /// dashboard) to `params.session_id`. Default: Method not found.
    fn send_message(&mut self, params: SendMessageParams)
        -> Result<SendMessageResult, PluginError>;

    /// agent.start_session: launch a new session in `params.cwd`, optionally with
    /// `params.prompt` and `params.model`. Default: Method not found.
    fn start_session(&mut self, params: StartSessionParams)
        -> Result<StartSessionResult, PluginError>;

    /// agent.resume_session: reopen a session you last reported as closed, optionally
    /// with `params.model`. Default: Method not found.
    fn resume_session(&mut self, params: ResumeSessionParams)
        -> Result<ResumeSessionResult, PluginError>;

    /// agent.restart_session: stop the session's process, if it runs, and reopen the
    /// session, optionally with `params.model`. Check first everything that could keep it
    /// from being reopened. Default: Method not found.
    fn restart_session(&mut self, params: RestartSessionParams)
        -> Result<RestartSessionResult, PluginError>;

    /// agent.list_models: the models a session can use, in display order. Default: none.
    fn list_models(&mut self) -> Result<Vec<ModelOption>, PluginError>;

    /// agent.set_model: switch a live session to `params.model`.
    /// Default: Method not found.
    fn set_model(&mut self, params: SetModelParams)
        -> Result<SetModelResult, PluginError>;

    /// agent.set_title: name a session `params.title` (at most 5 words).
    /// Default: Method not found.
    fn set_title(&mut self, params: SetTitleParams)
        -> Result<SetTitleResult, PluginError>;

    /// agent.shutdown: called before the reply is sent and the loop returns.
    fn on_shutdown(&mut self) {}
}
```

Errors are `sdk::PluginError` values (`PluginError::failed`, `invalid_params`,
`method_not_found`, `internal`), sent back as JSON-RPC errors. To push updates from a
background thread, take a `NotificationEmitter` from `sdk::stdout_emitter()`. It shares one
lock with the replies, so lines never interleave.

### A minimal plugin

```rust
use panoptes_dash_protocol::sdk::{self, PluginError, PluginHandler};
use panoptes_dash_protocol::{
    ListSessionsParams, PROTOCOL_VERSION, ProviderManifest, SessionSnapshot, SessionStatus,
};

struct MyAgent;

impl PluginHandler for MyAgent {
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
            title: "Fix the login bug".into(),
            status: SessionStatus::Working,
            status_detail: None,
            pending_question: None,
            cwd: Some("/src/app".into()),
            pid: None,
            started_at_ms: None,
            updated_at_ms: 1_700_000_000_000,
            peer_name: None,
            group_id: None,
            usage: None,
            metadata: Default::default(),
        }])
    }
}

fn main() -> std::io::Result<()> {
    // Serves requests until `agent.shutdown` or end of stdin.
    sdk::run_stdio_plugin(MyAgent)
}
```

Attach it with `panoptes --plugin ./target/release/my-agent`, or drop the executable into the
`panoptes/plugins/` folder of your config directory. stdout carries the protocol, so never
print to it: log to stderr or a file. You can unit-test a handler without a process by passing
a `JsonRpcRequest` to `sdk::handle_request`.

[`examples/mock_custom_agent.rs`][example] is a complete reference plugin. It implements links,
transcripts, send, start, resume, restart, models and titles.

### Without Rust

Any executable can be a plugin. It answers one JSON object per line on stdout and flushes
after each line:

```json
<- {"jsonrpc":"2.0","id":1,"method":"agent.handshake"}
-> {"jsonrpc":"2.0","id":1,"result":{"agent_id":"my-agent","display_name":"My Agent","protocol_version":"0.1.0","supports_poll":true}}
<- {"jsonrpc":"2.0","id":2,"method":"agent.list_sessions","params":{"recent_hours":24}}
-> {"jsonrpc":"2.0","id":2,"result":{"sessions":[{"session_id":"s-1","agent_id":"my-agent","agent_display_name":"My Agent","title":"Refactor auth","status":"working","updated_at_ms":1796253258000}]}}
<- {"jsonrpc":"2.0","id":3,"method":"agent.shutdown"}
-> {"jsonrpc":"2.0","id":3,"result":{"ok":true}}
```

The recipe has a complete Python template ([Phase 4B.2][recipe]).

## The data model at a glance

All types are listed by file in [`src/lib.rs`][lib]. Field-by-field tables are in
[`docs/PROTOCOL.md`][protocol].

| Type | What it carries |
|---|---|
| `ProviderManifest` | `agent_id`, `display_name`, `protocol_version` and the `supports_*` flags |
| `SessionSnapshot` | One session: `session_id`, `agent_id`, `title`, `status`, `status_detail`, `cwd`, `pid`, timestamps, `peer_name`, `usage`, free-form `metadata` |
| `SessionStatus` | `waiting for input`, `working`, `idle`, `close`, plus `unknown` for values from newer agents |
| `SessionUsage` | Context tokens and limit, cumulative tokens (input, output, cache), `model`, estimated `cost_usd` |
| `SessionEndpoint`, `SessionLink`, `LinkDirection` | Who talked to whom (`agent_id` + `session_id`), in which direction, how often, and when |
| `SessionConversation`, `ConversationMessage`, `MessageRole` | A transcript as `user` / `assistant` / `tool` / `peer` / `system` messages |
| `SendMessageParams`/`Result`, `StartSessionParams`/`Result`, `ResumeSessionParams`/`Result`, `RestartSessionParams`/`Result`, `SetModelParams`/`Result`, `SetTitleParams`/`Result` | The actions |
| `ModelOption` | A model that a session can use: `id` and `display_name` |
| `DashboardState`, `StatusCounts`, `SessionGroup` | What `panoptes list --json` prints. Groups are computed by the dashboard, not by agents |
| `JsonRpcRequest`, `JsonRpcResponse`, `JsonRpcError`, `PluginNotification` | The JSON-RPC envelopes |

A session is always identified by its `agent_id` and `session_id` together, never by
`session_id` alone.

## How Claude Code and Antigravity implement it

Both built-in providers live in
[`crates/panoptes-dash-providers`][providers] and are registered by
`register_builtin_providers`. They implement `AgentAdapter`, so every method takes and returns
the types from this crate.

### The in-process interface: `AgentAdapter`

```rust
#[async_trait]
pub trait AgentAdapter: Send + Sync {
    fn manifest(&self) -> ProviderManifest;
    async fn poll_sessions(&self, ctx: &PollContext) -> AdapterResult<Vec<SessionSnapshot>>;
    async fn poll_links(&self, ctx: &PollContext, sessions: &[SessionSnapshot])
        -> AdapterResult<Vec<SessionLink>>;                                 // default: none
    async fn poll_quota(&self) -> AdapterResult<Vec<ProviderQuota>>;        // default: none
    async fn get_conversation(&self, session_id: &str)
        -> AdapterResult<Conversation>;                                     // default: empty
    async fn send_message(&self, session: &SessionSnapshot, message: &SanitizedMessage,
        from: Option<&SessionEndpoint>) -> AdapterResult<SendMessageResult>; // default: unsupported
    async fn start_session(&self, params: &StartSessionParams, options: &LaunchOptions)
        -> AdapterResult<StartSessionResult>;                               // default: unsupported
    async fn resume_session(&self, session: &SessionSnapshot, model: Option<&str>,
        options: &LaunchOptions) -> AdapterResult<ResumeSessionResult>;     // default: unsupported
    async fn restart_session(&self, session: &SessionSnapshot, model: Option<&str>,
        options: &LaunchOptions) -> AdapterResult<RestartSessionResult>;    // default: unsupported
    async fn list_models(&self) -> AdapterResult<Vec<ModelOption>>;         // default: none
    async fn set_model(&self, session: &SessionSnapshot, model: &str)
        -> AdapterResult<SetModelResult>;                                   // default: unsupported
    async fn set_title(&self, session: &SessionSnapshot, title: &str)
        -> AdapterResult<SetTitleResult>;                                   // default: unsupported
    fn not_running(&self) -> Option<String>;                                // default: None
    async fn shutdown(&self) {}
}
```

It differs from `PluginHandler` in five ways. It is `async`. `poll_links` receives the
sessions found by the same poll. `get_conversation` returns a `Conversation`: a transcript
whose messages are shared with the caller instead of copied. The methods that act on a session
receive the engine's own copy of it, as this adapter last reported it, instead of a bare id.
Three things have no counterpart in the protocol: `poll_quota` (what is left of the account's
usage limits), `LaunchOptions` (which terminal to open the session next to), and `not_running`
(why a plugin that has stopped cannot answer).

### One shape for both providers

Both adapters are thin. `mod.rs` implements `AgentAdapter`. All the real work happens in a
synchronous `state.rs`, which keeps an incremental cache and runs on Tokio's blocking pool
(`provider_support::run_blocking` or `spawn_blocking`), so a slow disk never stalls the
dashboard. Each protocol method has its own module (`snapshot`, `peers`, `conversation`,
`send`, `resume`). From [`claude/mod.rs`][claude]:

```rust
#[async_trait]
impl AgentAdapter for ClaudeAdapter {
    fn manifest(&self) -> ProviderManifest {
        ProviderManifest {
            agent_id: "claude-code".to_string(),
            display_name: "Claude Code".to_string(),
            protocol_version: PROTOCOL_VERSION.to_string(),
            supports_poll: true,
            supports_push: false,
            supports_send_message: true,
            supports_start_session: true,
            supports_resume_session: true,
            supports_restart_session: true,
            supports_model_selection: true,
            supports_set_title: false,
        }
    }

    async fn poll_sessions(&self, ctx: &PollContext) -> AdapterResult<Vec<SessionSnapshot>> {
        let state = Arc::clone(&self.state);
        let ctx = *ctx;
        run_blocking("Claude Code", "session poll", move || {
            state.poll_sessions(ctx, state.now_ms())
        })
        .await
    }

    // The other methods follow the same pattern: clone the state, run it on the
    // blocking pool.
}
```

`AntigravityAdapter` ([`antigravity/mod.rs`][antigravity]) is the same code with
`agent_id: "antigravity"`. Neither provider pushes: the dashboard polls them every interval.

### Method by method

| Method | Claude Code (`claude-code`) | Antigravity (`antigravity`) |
|---|---|---|
| **Where sessions come from** | `~/.claude/sessions/<pid>.json` (one file per running process) and `~/.claude/projects/<project>/<session>.jsonl` transcripts, read incrementally | `~/.gemini/{antigravity,antigravity-cli,antigravity-ide}/`: `conversation_summaries.db` (read-only, via `sqlite3` or `python3`), `annotations/*.pbtxt`, `presence/*.lock` locks checked with `lsof`/`ps`, `daemon/hub_*.json`, and `brain/<id>/…/transcript.jsonl` |
| `poll_sessions`: **status** | From the pid file's `status`: `busy`/`working`/`running` → `working`; `shell` → `working` ("shell command"); `waiting`/`blocked`/`input_needed` → `waiting for input` (detail from `waitingFor`); unanswered `AskUserQuestion` → `waiting for input` ("question prompt") + `pending_question`; idle with a trailing plain-text question (`panoptes_dash_protocol::question::extract_pending_question`) → `waiting for input` + `pending_question`; otherwise `idle`; dead process → `close` ("process exited") | Last transcript step `WAITING`/`PENDING` → `waiting for input` ("confirm `<tool>`"), `ask_question` → `waiting for input` ("question prompt") + `pending_question`, `exit_plan_mode` → `waiting for input` ("plan approval"); a busy or cancelling run, or a `RUNNING`/`GENERATING` step → `working`; idle with a trailing plain-text question (`extract_pending_question`) → `waiting for input` + `pending_question`; otherwise `idle`; no held presence lock or live IDE hub → `close` |
| `poll_sessions`: **closed sessions** | Transcripts modified within `recent_hours` that no live process owns | Conversations with content, updated within `recent_hours`, not archived |
| `poll_sessions`: **title** | Resolved via `panoptes_dash_protocol::title::resolve_session_title`: explicit user/`/rename` title, then AI title / summary / prompts (or first human prompt for `[Group Control Plane]` worker sessions), folder name, `"Untitled session"` | Resolved via `panoptes_dash_protocol::title::resolve_session_title`: annotation/summary-DB title, then prompts (or first human prompt for `[Group Control Plane]` worker sessions), folder name, `"Untitled session"` |
| `poll_sessions`: **usage** | Per-turn `usage` (deduplicated by message id) fused with Claude Code's `cost-state` checkpoints. Context limit from the model catalog. `cost_usd` from list prices (`pricing.rs`) | Tokens and context window from the transcript. No cost estimate (`cost_usd: None`) |
| `poll_links` | Reconstructs peer links exclusively from panoptes-protocol transcript evidence (`panoptes send` shell commands and `[Panoptes Peer from ...]` inbound envelopes) via shared `panoptes_peers.rs`, merged by `DashboardEngine` with persisted `links.json` (agent-native transports such as `SendMessage`/`/tmp/cc-socks`/`<cross-session-message>` are ignored) | Same shared `panoptes_peers.rs` panoptes-protocol transcript tracking, merged with persisted `links.json` (agent-native `send_message` and `parent_conversation_id` are ignored) |
| `get_conversation` | Folds the JSONL transcript into `user`/`assistant`/`tool`/`peer`/`system` messages | Same, from the Antigravity step log |
| `send_message` | Re-reads the pid file and refuses a closed session, a session waiting on a prompt, or a reused PID (process start time later than the pid file). Then types into the terminal | CLI (`agy`) sessions only, never the IDE. Re-checks the presence lock, the `lsof` owner PID, the `ps` command line and the disk state. Then types into the terminal |
| `start_session` | `claude [<prompt>]` in a new terminal tab (a prompt starting with `-` goes after `--`) | `agy [--prompt-interactive <prompt>]` in a new terminal tab |
| `resume_session` | Checks that no live process runs the session and that its transcript still exists. Then runs `claude --resume=<id>` in the directory Claude Code filed the session under | CLI conversations only. Checks that no presence lock is held and that the conversation is still on disk. Then runs `agy --conversation=<id>` in its workspace, and refuses if that workspace is gone |
| `restart_session` | Checks everything that can refuse the restart, proves that the PID is still the session's own `claude`, stops it with `SIGTERM`, then runs `claude --resume=<id> [--model=<model>]` as `resume_session` does. A closed session is only reopened | The same with the `agy` process that holds the presence lock, then `agy --conversation=<id> [--model=<model>]`. CLI conversations only |
| `list_models` | From the model catalog on disk | From `agy models` |
| `set_model` | Types `/model <model>` into the terminal, after the checks of `send_message` | Same |
| `set_title` | Not supported (`supports_set_title: false`). The dashboard keeps the titles that `panoptes title set` gives a session itself | Same |

Both providers return `session_id: None` from `start_session`: the new session shows up on the
next poll.

### Why only built-in providers can type into terminals

A built-in provider can check its target at send time: it reads the agent's own files, PIDs
and locks again just before typing. The dashboard cannot do that for a plugin. So a plugin
that sets `supports_send_message` must deliver messages itself, and `panoptes` never types into
a terminal on a plugin's behalf. The same applies to sessions that arrive only through push
notifications. The full set of rules is in [`AGENTS.md`][agents] under *Security and sending
rules*.

## Changing the protocol

This crate is used by plugins built outside this repository, so it changes carefully:

- Never rename or remove a serialized field, or change its meaning. New fields are `Option`
  or `#[serde(default)]`, so older plugins still parse.
- Public enums are `#[non_exhaustive]`. Enums read off the wire keep an `Unknown` fallback
  (`#[serde(other)]`).
- A breaking wire change bumps `PROTOCOL_VERSION` and is documented in
  [`docs/PROTOCOL.md`][protocol].
- Keep [`examples/mock_custom_agent.rs`][example] and the doc tests compiling.

## Further reading

- [`docs/PROTOCOL.md`][protocol]: the full wire specification (fields, timeouts, error codes, push semantics)
- [`docs/recipes/new-protocol-implementation.md`][recipe]: a step-by-step playbook for adding an agent, as a plugin or as a built-in provider
- [`docs/ARCHITECTURE.md`][architecture]: how the engine, plugin host and providers fit together
- [`examples/mock_custom_agent.rs`][example]: the reference plugin

[protocol]: https://github.com/benmoriceau/panoptes/blob/main/docs/PROTOCOL.md
[lib]: https://github.com/benmoriceau/panoptes/blob/main/crates/panoptes-dash-protocol/src/lib.rs
[recipe]: https://github.com/benmoriceau/panoptes/blob/main/docs/recipes/new-protocol-implementation.md
[architecture]: https://github.com/benmoriceau/panoptes/blob/main/docs/ARCHITECTURE.md
[agents]: https://github.com/benmoriceau/panoptes/blob/main/AGENTS.md
[example]: https://github.com/benmoriceau/panoptes/blob/main/crates/panoptes-dash-protocol/examples/mock_custom_agent.rs
[providers]: https://github.com/benmoriceau/panoptes/tree/main/crates/panoptes-dash-providers/src
[claude]: https://github.com/benmoriceau/panoptes/blob/main/crates/panoptes-dash-providers/src/claude/mod.rs
[antigravity]: https://github.com/benmoriceau/panoptes/blob/main/crates/panoptes-dash-providers/src/antigravity/mod.rs
