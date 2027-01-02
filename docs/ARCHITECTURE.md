# `panoptes` System Architecture

This document describes the internal architecture of `panoptes`: crate boundaries, runtime topology, how components communicate across async tasks, blocking thread pools, and stdio pipes, and how the subsystems work internally.

For the wire-level contract spoken by 3rd-party plugins, see [`PROTOCOL.md`](PROTOCOL.md).

---

## 1. Workspace & Crate Boundaries

The workspace is split into four crates with strictly one-way dependencies:

```mermaid
flowchart LR
    P["panoptes-dash-protocol (wire types, JSON-RPC envelopes, plugin SDK)"]
    C["panoptes-dash-core (interfaces, engine, provider_support, plugin host, terminal)"]
    R["panoptes-dash-providers (built-in coding agent providers)"]
    B["panoptes-dash (CLI, bootstrap, subcommands, Ratatui Elm TUI)"]

    P --> C --> R --> B
    P --> B
    C --> B
```

| Crate | Responsibility | Boundary Rules |
|---|---|---|
| `panoptes-dash-protocol` | Canonical data model (`DashboardState`, `SessionSnapshot`, `SessionLink`, `SessionGroup`, `SessionConversation`), JSON-RPC 2.0 envelopes, and the `sdk` module for plugin authors. | Zero internal workspace dependencies; stable external contract with 3rd-party plugins. |
| `panoptes-dash-core` | `AgentAdapter` trait, `DashboardEngine`, `provider_support` (`jsonl`, `text`, `process`, `run_blocking`, `Deliver`, `Launch`, `CheckLaunch`, `Terminate`), `StdioPluginAdapter` host, and `terminal` focus/delivery/launch layer. | Library only: no stdout/stderr printing, no `anyhow`, no CLI concerns. Returns typed `thiserror` enums (`AdapterError`, `SendError`, `StartSessionError`, `ResumeSessionError`, `PluginHostError`, `TerminalError`). |
| `panoptes-dash-providers` | Built-in `AgentAdapter` implementations plus `register_builtin_providers`. | Library only: depends on `panoptes-dash-protocol` and `panoptes-dash-core`, keeping provider-specific discovery/parsing isolated from the core engine. |
| `panoptes-dash` | `clap` CLI (`panoptes`), startup wiring (`bootstrap`), one-shot subcommands (`list`, `show`, `send`, `start`, `resume`), `TabGroupStore`, `tracing` setup, and the interactive `ratatui` TUI. | Owns all user-facing output, process signals, and terminal raw mode. |

### Technology Choices

`panoptes` is built in Rust (`tokio` + `ratatui` + `crossterm`):

- **Sub-second TUI responsiveness**: immediate-mode rendering with negligible CPU/RAM overhead, no GC pauses, and single-binary distribution.
- **No server**: the TUI, the polling engine and the plugin host share one Tokio runtime and talk over in-process channels; `panoptes` opens no network port. Its only outgoing request is the dashboard's quota check (see [Security Summary](#security-summary)).
- **Shared typed schema**: `panoptes-dash-protocol` guarantees that the TUI, CLI `--json` output, built-in providers, and Rust plugins speak identical wire types.

---

## 2. Component Communication & Runtime Topology

At runtime, `panoptes` coordinates multiple concurrent tasks and OS process boundaries inside a single Tokio runtime:

```mermaid
flowchart TD
    subgraph External["External Processes & Files"]
        ProviderFiles["Built-in provider state directories"]
        PluginProc["Plugin Child Process (stdin/stdout NDJSON; stderr to /dev/null)"]
        Terminals["Host Terminals (tmux, Terminal.app, iTerm2, WezTerm, kitty)"]
        UserTTY["User TTY (crossterm input / ratatui frames)"]
        GroupsFile["groups.json"]
        FactoriesFile["factories.json"]
        Usage["Usage lookups (curl to api.anthropic.com, agy usage)"]
    end

    subgraph Providers["Providers & Plugin Host"]
        Builtins["Built-in AgentAdapters (blocking work via spawn_blocking)"]
        Plugin["StdioPluginAdapter + RpcClient (stdin write_loop + stdout read_loop)"]
        Relay["forward_notifications task"]
    end

    subgraph Engine["DashboardEngine Task"]
        Store["SessionStore (sessions, verified SendTargets, pushed, dismissed)"]
        LinkCluster["links + clustering"]
        PushedConv["PushedConversations (Arc RwLock)"]
        ConvSvc["ConversationService"]
    end

    subgraph TUI["Interactive TUI (tui::event_loop)"]
        Loop["Event Loop (tokio::select!)"]
        App["App (pure Elm model + update)"]
        Effects["EffectRunner (background tasks)"]
    end

    ProviderFiles <-->|"spawn_blocking file/DB reads"| Builtins
    Builtins -->|"spawn_blocking ps + paste + launch"| Terminals
    Builtins -->|"poll_quota every 30s, unless --no-quota"| Usage
    Plugin <-->|"NDJSON stdin/stdout pipes"| PluginProc
    Plugin -->|"plugin_tx mpsc(1024)"| Relay
    Relay -->|"ingest_tx mpsc(1024)"| Store

    Store <-->|"poll_sessions / poll_links"| Builtins
    Store <-->|"poll_sessions / poll_links"| Plugin
    Store --> LinkCluster
    Store -->|"ConversationSnapshot"| PushedConv

    Store -->|"targets_tx watch"| ConvSvc
    LinkCluster -->|"state_tx watch"| Loop

    ConvSvc -->|"get_conversation / send_to / start_session / resume_session"| Builtins
    ConvSvc -->|"get_conversation / send_to / start_session / resume_session"| Plugin
    PushedConv --> ConvSvc

    UserTTY <-->|"events / frames"| Loop
    Loop <-->|"AppEvent / Vec of Effect"| App
    App --> Effects
    Effects -->|"results_tx unbounded"| Loop
    Effects -->|"dismiss_tx unbounded"| Store
    Effects --> ConvSvc
    Effects -->|"spawn_blocking focus_session"| Terminals
    Effects <-->|"keep_store task, merges and coalesces"| GroupsFile
    Effects <-->|"keep_store task, merges and coalesces"| FactoriesFile
```

### Channel & Synchronization Inventory

| Mechanism | Type & Capacity | Producer(s) → Consumer(s) | Semantics & Backpressure |
|---|---|---|---|
| Plugin pipe (`stdin` / `stdout`) | OS pipes (UTF-8 NDJSON) | `RpcClient` ↔ child plugin | A dedicated `write_loop` task owns `stdin` and writes whole lines, one at a time; a dedicated `read_loop` task splits `stdout` on `\n`, holding at most one line of up to 64 MiB (`MAX_LINE_BYTES`): the rest of a longer line is read and thrown away. `stderr` goes to `/dev/null`. |
| `RpcClient` outbox | `tokio::sync::mpsc` (`16`, `OUTBOX_CAPACITY`) | `RpcClient::call` → `write_loop` | Complete request lines. When a plugin stops reading, the outbox fills and further calls wait for room inside their own timeout. A line that has been started is always finished, even if its caller is cancelled; a line whose caller stopped waiting before its first byte was written is dropped, so a message reported as failed is not sent later from the queue. |
| `Pending` map | `std::sync::Mutex<Option<HashMap<u64, oneshot::Sender>>>` | `RpcClient::call` ↔ `read_loop` | Matches replies by `id`. An entry is removed when its call returns or is cancelled (a drop guard), so late replies find nothing and are dropped; `stdout` EOF closes the map and wakes all callers with `TransportError::Closed`. |
| `plugin_tx` / `plugin_rx` | `tokio::sync::mpsc` (`1024`) | `StdioPluginAdapter` (`read_loop`) → `forward_notifications` | Awaits room when full; stalls `read_loop` rather than dropping plugin notifications. |
| `ingest_tx` / `ingest_rx` | `tokio::sync::mpsc` (`1024`, `INGEST_CAPACITY`) | `forward_notifications` → `DashboardEngine` | Relay awaits room (`send`), which pauses the plugin's `read_loop`. The engine keeps draining `ingest_rx` while adapters are being polled. |
| `dismiss_tx` / `dismiss_rx` | `tokio::sync::mpsc::unbounded` | TUI `EffectRunner` → `DashboardEngine` | Drained immediately after `ingest_rx` so user dismissals win over simultaneous pushes. |
| `quota_tx` / `quota_rx` | `tokio::sync::mpsc` (`CHECKS_CAPACITY` = `8`) | one quota poller task per adapter → `DashboardEngine::run` | Hands over each successful quota check as soon as it is done. The pollers are not spawned when quota polling is off. |
| `shutdown_tx` / `shutdown_rx` | `tokio::sync::watch<bool>` | `EngineTask::stop` → `DashboardEngine::run` | Triggers clean shutdown: closes `ingest_rx` first, then calls `shutdown()` on every registered adapter. |
| `targets_tx` / `targets_rx` | `tokio::sync::watch<Arc<SendTargets>>` | `DashboardEngine` → `ConversationService` | Provider-verified polled session snapshots (send and resume targets). Updated **before** `state_tx` on every publish so clients reacting to state can immediately send or resume. |
| `state_tx` / `state_rx` | `tokio::sync::watch<DashboardState>` | `DashboardEngine` → TUI event loop | Latest snapshot; coalesces intermediate states if a consumer is busy. |
| `PushedConversations` | `Arc<RwLock<HashMap<SessionEndpoint, SessionConversation>>>` | `SessionStore` (writer) → `ConversationService` (readers) | Stores `agent.conversation_snapshot` transcripts; used as fallback when polling produces no messages. |
| TUI `results_tx` / `results_rx` | `tokio::sync::mpsc::unbounded` | `EffectRunner` tasks → `tui::event_loop` | Delivers `AppEvent` results (`ConversationLoaded`, `MessageSent`, `SessionStarted`, `SessionResumed`, `SwitchDone`, `DismissDone`, `TabGroupsSaved`, `TabGroupsLoaded`, `FactoriesSaved`, `FactoriesLoaded`). |
| Tab group and factory saves and reloads | two `tokio::sync::mpsc::unbounded` of `StoreJob`, one per file | `EffectRunner` → one `keep_store` task per file | Does the jobs on a file one at a time and in order, so a store read before a save is never reported after it. Jobs that pile up are coalesced with `try_recv`: only the newest save runs, as its result includes what is in the file; quitting waits for the last save (see [3.6](#36-graceful-shutdown)). |

---

## 3. End-to-End Communication Flows

### 3.1 Poll, Push & State Publication

```mermaid
sequenceDiagram
    participant Tick as "Interval / Push"
    participant Eng as "DashboardEngine"
    participant Ad as "AgentAdapter(s)"
    participant Store as "SessionStore"
    participant Watch as "targets_tx / state_tx"

    alt Periodic tick (default 1000ms)
        Tick->>Eng: "ticker.tick()"
        par Every adapter with no poll running
            Eng->>Ad: "poll_sessions(&ctx) then poll_links(&ctx, &sessions)"
            Ad-->>Eng: "sessions, then links (either may fail)"
        and Keep draining ingest_rx
            Eng->>Store: "apply_notification(notification)"
        end
        Eng->>Store: "all done, or 850ms passed: apply_polls(polls, now)"
    else A poll that took longer than its tick finishes
        Ad-->>Eng: "sessions or links"
        Eng->>Store: "apply_polls(polls, now)"
    else Immediate push or dismissal
        Tick->>Eng: "ingest_rx / dismiss_rx ready"
        Eng->>Store: "apply_notification / dismiss + drain_queues"
    end

    Eng->>Eng: "merge_valid_links -> build_clusters -> order_sessions"
    Eng->>Watch: "targets_tx.send_replace(verified)"
    Eng->>Watch: "state_tx.send_replace(state)"
```

**Slow polls.** An adapter never has two session polls, or two link polls, running at once (`engine/poll.rs`). Built-in providers poll on Tokio's blocking pool, where a started poll cannot be cancelled: it keeps its thread and its provider's cache lock until it is done, and a second poll would only queue behind it. So when the 850 ms of a tick (`ADAPTER_POLL_TIMEOUT`) are over, the engine publishes what the other adapters answered and leaves the slow poll running. `DashboardState::errors` then says `<agent_id>: still loading sessions` (or `links`), the provider's sessions stay as they were, later ticks skip it, and its result is applied and published as soon as it arrives. A poll that panics is reported and frees its adapter for the next tick. In `run`, poll results, pushes, dismissals and quotas are separate events of one `select!`, so none of them waits for a slow adapter; neither does shutdown.

`tick_once`, which the one-shot subcommands use, waits for every adapter up to 10 s (`ONE_SHOT_POLL_TIMEOUT`): its caller gets a single answer, in which a missing session looks like one that does not exist. `DashboardEngine::providers_without_answer` names the providers that failed or needed longer. `list` prints them below its table, and the subcommands that look a session up print the poll errors as warnings.

Draining `ingest_rx` while adapters are polled is essential for stdio plugins: a plugin shares a single `stdout` pipe for both async notifications and RPC poll replies. If `ingest_rx` filled up while `RpcClient::read_loop` waited to forward a notification, the plugin's poll reply behind it would stall. Consuming `ingest_rx` concurrently during the poll guarantees forward progress.

### 3.2 Verified Message Delivery & Trust Policy

```mermaid
sequenceDiagram
    participant Caller as "TUI / CLI send"
    participant Svc as "ConversationService"
    participant Send as "engine::send::deliver"
    participant Targets as "SendTargets (verified)"
    participant Ad as "Registered Adapter"
    participant Term as "Host Terminal"

    Caller->>Svc: "send_to(endpoint, raw)"
    Svc->>Send: "deliver(&registry, &targets, endpoint, raw)"
    Send->>Send: "sanitize_message(raw) [max 16,000 chars]"
    Send->>Send: "require adapter with supports_send_message == true"
    Send->>Targets: "targets.get(endpoint)"
    alt Not in verified polled map (e.g. pushed-only)
        Send-->>Caller: "Err(SendError::NotFound)"
    else Verified session found
        Send->>Send: "ensure_sendable(target)"
        Send->>Ad: "adapter.send_message(target, &sanitized)"
        alt Built-in Provider (spawn_blocking)
            Ad->>Term: "deliver_message(message, verify)"
            Term->>Ad: "verify(): re-read <pid>.json, check kill(pid,0), ps etime vs startedAt, WaitingForInput"
            Term->>Term: "find the tty, take its delivery lock (30s, else SendError::Busy)"
            Term->>Ad: "verify() again, now that no other message can come in between"
            Term->>Term: "bracketed paste + Enter (no focus steal), release the lock"
            Ad-->>Caller: "SendMessageResult"
        else StdioPluginAdapter
            Ad->>Ad: "agent.send_message RPC (3s timeout)"
            Ad-->>Caller: "SendMessageResult"
        end
    end
```

Key trust invariant: `SessionSnapshot` values pushed via stdio plugin notifications write only to the display `sessions` map — **never** to `SendTargets` (`verified`). A pushed payload can never spoof a PID, redirect terminal keystrokes, or get a session resumed. Nor can it touch another agent's sessions in the display: the plugin host forwards only pushes about the `agent_id` in the plugin's own manifest (`plugin_host/push_gate.rs`).

One message at a time per terminal: a delivery is several commands (the text, a pause, Enter), so two of them at once, for example from several agents running `panoptes send` to one Control Plane, would mix their text. The whole delivery, from the provider's last re-verification to Enter, happens under an exclusive lock on the target's tty, shared by every `panoptes` process of the user. Different terminals do not wait for each other. Messages that wait are not queued in order.

### 3.3 Conversation Transcript Lookup

```mermaid
sequenceDiagram
    participant Caller as "TUI / CLI show"
    participant Svc as "ConversationService"
    participant Ad as "Registered Adapter"
    participant Cache as "PushedConversations"

    Caller->>Svc: "get_conversation(agent_id, session_id)"
    alt Adapter exists and supports_poll == true
        Svc->>Ad: "adapter.get_conversation(session_id)"
        Ad-->>Svc: "SessionConversation"
        alt messages is non-empty
            Svc-->>Caller: "SessionConversation (from adapter)"
        else messages is empty
            Svc->>Cache: "get(endpoint)"
            Cache-->>Svc: "Option<SessionConversation>"
            Svc-->>Caller: "pushed transcript or empty"
        end
    else No polling adapter
        Svc->>Cache: "get(endpoint)"
        Svc-->>Caller: "pushed transcript or empty"
    end
```

### 3.4 Starting a New Session

```mermaid
sequenceDiagram
    participant Caller as "TUI (+ tile) / CLI start"
    participant Svc as "ConversationService"
    participant Start as "engine::start::launch"
    participant Ad as "Registered Adapter"
    participant Term as "Host Terminal (launch_in_terminal)"

    Caller->>Svc: "start_session(agent_id, params)"
    Svc->>Start: "launch(&registry, agent_id, params)"
    Start->>Start: "validate cwd and title (no control chars, title max 128) & sanitize prompt"
    Start->>Start: "require adapter with supports_start_session == true"
    Start->>Ad: "adapter.start_session(&normalized)"
    alt Built-in Provider (spawn_blocking)
        Ad->>Ad: "resolve_launch_cwd (expand ~, verify dir exists)"
        Ad->>Term: "launch_in_terminal (tmux / WezTerm / kitty / iTerm2 / Terminal.app)"
        Term-->>Caller: "StartSessionResult { ok: true, launch }"
    else StdioPluginAdapter
        Ad->>Ad: "agent.start_session RPC (5s timeout)"
        Ad-->>Caller: "StartSessionResult { ok, session_id?, launch? }"
    end
```

Once a built-in provider's CLI starts in the new terminal tab/window, its normal presence/state files are picked up automatically on the next 1-second poll.

### 3.5 Resuming a Closed Session

```mermaid
sequenceDiagram
    participant Caller as "TUI (s on a closed tile) / CLI resume"
    participant Svc as "ConversationService"
    participant Resume as "engine::resume::resume"
    participant Targets as "SendTargets (verified)"
    participant Ad as "Registered Adapter"
    participant Term as "Host Terminal (launch_in_terminal)"

    Caller->>Svc: "resume_session(endpoint, reopen)"
    Svc->>Resume: "resume(&registry, &targets, endpoint, reopen)"
    Resume->>Resume: "validate model, effort and document paths"
    Resume->>Resume: "require adapter with supports_resume_session == true"
    Resume->>Targets: "targets.get(endpoint)"
    alt Not in verified polled map (e.g. pushed-only, dismissed)
        Resume-->>Caller: "Err(ResumeSessionError::NotFound)"
    else Session is still open
        Resume-->>Caller: "Err(ResumeSessionError::StillOpen)"
    else Verified closed session
        Resume->>Ad: "adapter.resume_session(target, reopen)"
        alt Built-in Provider (spawn_blocking)
            Ad->>Ad: "re-check on disk: still closed, still stored, resumable kind, workspace exists"
            Ad->>Term: "launch_in_terminal (agent CLI resume command)"
            Ad-->>Caller: "ResumeSessionResult { ok: true, launch }"
        else StdioPluginAdapter
            Ad->>Ad: "agent.resume_session RPC (5s timeout)"
            Ad-->>Caller: "ResumeSessionResult { ok, launch? }"
        end
    end
```

`reopen` (`ReopenOptions`) carries the model and effort picked, if any, and the sub-agent block and documents of the session's factory (see [Factories](#55-interactive-tui-cratespanoptes-dashsrctui)).

In the TUI, `s` (switch) on a closed session whose provider declares `supports_resume_session` emits `Effect::ResumeSession` instead of `Effect::SwitchSession`, and the footer hint reads `s: Resume`. Closed sessions of other providers are refused with a notice. The Claude Code provider runs `claude --resume=<id>` after checking that no live process holds the session (pid files in `~/.claude/sessions/`, background processes included) and that its transcript still exists. A live process whose pid file cannot be read or parsed may hold it, so the resume is then refused with an error that names the file. Claude Code files a session under the directory it started in and only finds it again from there, while the transcript's `cwd` follows the session into subdirectories, so the command runs in the closest ancestor of that `cwd` whose project name is the transcript's directory name. The Antigravity provider resumes only Antigravity CLI conversations (`agy --conversation=<id>`, run in the conversation's workspace); IDE conversations are refused.

### 3.6 Graceful Shutdown

```mermaid
sequenceDiagram
    participant Stop as "TUI Quit / SIGINT / SIGTERM / SIGHUP"
    participant Loop as "tui::event_loop"
    participant Dash as "commands::dashboard"
    participant Eng as "DashboardEngine"
    participant Plug as "StdioPluginAdapter"

    Stop->>Loop: "Exit requested"
    Loop->>Loop: "Leave the event loop, restore TTY"
    Loop-->>Dash: "PendingWork"
    Dash->>Dash: "PendingWork::finish (actions in progress, up to 45s)"
    Dash->>Dash: "terminal::cancel_commands()"
    Dash->>Eng: "EngineTask::stop() -> shutdown_tx.send_replace(true)"
    Eng->>Eng: "give up a poll in progress, break run() loop"
    Eng->>Eng: "ingest_rx.close() (unblock waiting plugins)"
    loop For each registered adapter
        Eng->>Plug: "adapter.shutdown()"
        Plug->>Plug: "agent.shutdown RPC (250ms) -> close stdin -> wait (250ms) -> kill()"
    end
    Eng-->>Dash: "engine task joined"
    Dash->>Dash: "AsyncRuntime dropped (up to 500ms)"
```

The terminal is given back first; what still runs then falls into three groups:

- **Finished** (`PendingWork` in `tui/effects.rs`): a message or `/model` command being typed, a session being started, resumed or restarted, and state files being written. A restart may already have stopped its session, which must then be reopened. Quitting waits up to 45 s for them, which covers every command of a restart running into its own timeout. If it takes longer than 500 ms, a line on stderr says so, and `Ctrl+C` quits without waiting. An action that is still running after the 45 s is given up and reported as an error.
- **Given a moment**: switching to a session's terminal, for up to 500 ms, so that `s` directly followed by `q` does both.
- **Stopped**: everything else. `terminal::cancel_commands` makes `SystemRunner` kill and reap the external commands still running (a quota check's `curl`, `agy` or `security`, a poll's `ps` or `sqlite3`) within a few milliseconds and refuse new ones. Blocking work that is not a command, such as parsing a large transcript, cannot be interrupted, so `AsyncRuntime` (`bootstrap/async_runtime.rs`) abandons it 500 ms after everything else is done. One-shot subcommands end the same way, once their result is printed.

**Signals** (`bootstrap/signals.rs`): while the dashboard runs, `ExitSignals` listens for `SIGTERM`, `SIGHUP` and `SIGINT`. The first one ends the event loop like `q` does (`Ctrl+C` in the dashboard is a key, not a signal), and the process then exits with status 128 + the signal number (`143`, `129`, `130`). The orderly exit is cut short, still restoring the terminal and killing external commands but without finishing actions or shutting plugins down (they see the end of their stdin), in two cases:

- another signal arrives once the exit is under way, such as `Ctrl+C` while an action is being finished. A `SIGHUP` does not count: closing a terminal window can deliver it twice, and a restart in progress should still reopen its session;
- the dashboard has not closed 3 s after the signal, because the event loop is stuck writing to a terminal that takes no more output.

After `SIGHUP` the terminal is usually gone. Restoring it and reporting errors then fail silently, and the log file is the only trace. One-shot subcommands keep the default effect of these signals: they set nothing up in the terminal, and a half-finished command is what an interruption asks for.

**Panics** (`tui/terminal.rs`): Tokio catches a panic in a background task, so the dashboard outlives it. The panic hook therefore looks at the thread:

- the thread that draws: the dashboard is over. The terminal is restored, then the usual message is printed;
- any other thread, while the dashboard is shown: the panic is only logged, and the screen stays as it is. A provider whose poll panicked also shows up as a poll error in the dashboard;
- the engine task is a background task too, but without it the dashboard would stay on old data. Its state channel closes with it, which ends the event loop: the dashboard exits with status `1` and prints the panic message.

---

## 4. Process Modes (`panoptes` Entry Points)

`crates/panoptes-dash/src/main.rs` parses CLI flags via `Cli::parse()`, initializes logging, calls `Runtime::start(&global)` (`crates/panoptes-dash/src/bootstrap.rs`), and wires components differently per mode:

| Mode | Engine Lifecycle | Primary I/O |
|---|---|---|
| **Dashboard** (no subcommand) | `EngineTask::spawn` background loop, plus the quota pollers unless `--no-quota` is given | Full-screen `ratatui` TUI on TTY; logs to `panoptes.log` (`info` default) |
| **`list`** | Single `engine.tick_once().await` | Table or `DashboardState` JSON on stdout; warnings/logs on stderr; exit `0` even if a provider did not answer (the table and `errors` say so) |
| **`show`** | Single `engine.tick_once().await` + `get_conversation` | Transcript or `SessionConversation` JSON on stdout; warnings/logs on stderr |
| **`send`** | Single `engine.tick_once().await` + `send_message` | Receipt or `SendMessageResult` JSON on stdout; errors on stderr, exit `1` on failure |
| **`start`** | Direct `start_session` via registered provider | Receipt or `StartSessionResult` JSON on stdout; errors on stderr, exit `1` on failure |
| **`resume`** | Single `engine.tick_once().await` + `resume_session` | Receipt or `ResumeSessionResult` JSON on stdout; errors on stderr, exit `1` on failure |
| **`factory start`**, **`start-missing`** | One poll, `start_session` per missing session, then polls for up to 30 s to find them | Receipt or JSON on stdout; warnings (sessions not found, sub-agents not blocked) and errors on stderr, exit `1` if a launch fails or the factory cannot be saved first. `start` also refuses, before it launches anything, without `--name` if the blueprint has a factory, and if the name is taken by a tab |
| **`factory whoami`** | Single `engine.tick_once().await`, then finds the calling session (`commands/caller.rs`) | The caller, the Manager and the Units, or JSON, on stdout; exit `1` if the factory is unknown or the caller cannot be told |

Startup order in `Runtime::start`:
1. Register built-in providers (`panoptes_dash_providers::register_builtin_providers`).
2. Discover plugin executables in `<config dir>/panoptes/plugins/` (sorted by path), followed by explicit `--plugin` arguments.
3. Spawn each plugin and wait for `agent.handshake`; failed plugins become non-fatal startup warnings. A plugin claiming an `agent_id` that is already registered (a built-in provider's or an earlier plugin's) is shut down by the plugin host (`PluginHostError::AgentIdTaken`) and also reported as a warning. None of its notifications are let through: under that id they would close or replace the first adapter's sessions.
4. Construct `DashboardEngine` and spawn `forward_notifications` to relay `plugin_rx` → `engine.ingest_sender()`.

---

## 5. Subsystem Internals

### 5.1 Dashboard Engine (`crates/panoptes-dash-core/src/engine/`)

- **`SessionStore` (`store.rs`)**:
  - Maintains `sessions` (merged display view), `verified` (provider-polled copies only), `pushed` (endpoints written by push notifications not yet observed in a poll), `dismissed` (ignored for the remainder of the run), `arrival_seq` (monotonically increasing sequence assigned when each endpoint first enters `sessions`), `polled_links`, and `pushed_links`.
  - Within one arrival batch (`apply_polls` or `SessionsSnapshot`), new endpoints are ordered closed-before-open, then older `started_at_ms` (fallback `updated_at_ms`) before newer (tie-breaking on endpoint reversed) before assigning sequences, matching the initial screen layout. Once assigned, an endpoint keeps its arrival sequence across status/timestamp updates and close/resume until `dismiss`.
  - When a `supports_poll` provider stops reporting a previously open non-pushed session, `SessionStore` retains it with `status = SessionStatus::Close`, `pid = None`, and `status_detail = Some("session closed")`.
  - Sessions are applied even when the links of their provider fail or are late. The provider then keeps its previous links, and the problem is reported in `DashboardState::errors`.
  - Polled sessions with an empty `agent_id` inherit the adapter's `agent_id`; sessions claiming another `agent_id` are dropped and reported in `DashboardState::errors`.
  - `SessionUpsert` with `updated_at_ms == 0` is stamped with the engine's current clock (`now_ms()`).
  - `waiting_kind` is kept only where it fits `status` (`command` with `Working`, `approval` and `choice` with `WaitingForInput`), on polled and pushed sessions, and cleared when a session closes. Delivery checks never read it.
- **Display Text (`display.rs`, on top of `display_text.rs`)**:
  - Every displayed string is stripped of terminal control codes once, as it enters the engine: polled and pushed sessions, link summaries (including `links.json`), pushed transcripts, quotas, poll errors, model names, and the receipts and failure reasons of actions. A usage effort level that does not have the form of one (`validate_effort_level`) is dropped instead. Whole escape sequences go, not only their `ESC` byte; an unterminated one loses only its introducer, so it cannot hide the text after it.
  - After cleaning, session titles, agent display names, peer names, quota labels, model display names and transcript message labels are cut to `MAX_TITLE_CHARS` (128) characters, ending with `…`; ids never are. The plugin host cuts a manifest's `display_name` the same way at the handshake.
  - Polled transcripts are cleaned in `get_conversation`, on the blocking pool. Text that is already clean is scanned but not copied.
  - `agent_id` and `session_id` are never altered: a session, pushed transcript or quota whose id contains a control character is ignored (reported in `DashboardState::errors` when polled, logged when pushed).
  - `cwd` is cleaned in `sessions` only. `verified` keeps it exactly as reported, because sessions are resumed and restarted in it.
- **Peer Link Store (`peer_links.rs`)**:
  - Confirmed sends with a sender endpoint (`panoptes send --from ...` / `PANOPTES_SESSION_ID` / auto-detection by `commands/caller.rs`: ancestor PIDs; the variable named by `AgentAdapter::session_id_var` decides only between sessions of one process, or where the PIDs cannot tell, as programs started from a session inherit it) are wrapped in `[Panoptes Peer from <agent_id>/<session_id>]` and persisted atomically to `<config_dir>/panoptes/links.json` (through `StateFile`, guarded on Unix by `flock` on `links.json.lock`).
  - `DashboardEngine` reloads `links.json` whenever it applies poll results, off the Tokio runtime (cached by `(len, mtime_ms)`) so cross-agent links between built-in providers and plugins appear live without polling agent-specific transports.
- **Quota Polling (`quotas.rs`)**:
  - `DashboardEngine::run` spawns one background task per adapter, separate from the session polls. Each calls `AgentAdapter::poll_quota` when the engine starts, then every 30 s (`QUOTA_POLL_INTERVAL`), and hands every result to the engine as soon as it has it, so a slow provider delays only its own figures. A task waits for its check before it starts another, so a provider never has two running; ticks missed meanwhile are skipped. The engine sets no timeout, since it could not stop a check on the blocking pool: the commands of the built-in lookups have their own (3 s for the Keychain, 10 s for `curl` and `agy`). Results are published as `DashboardState::quotas`, in the order in which the adapters were registered, and shown in the TUI footer. Failures are logged at `debug` level only.
  - `QuotaBoard` holds what each provider's last successful check returned, stamped with the time (`ProviderQuota::updated_at_ms`). An empty list means that there are no quotas to show (CLI not installed, or logged out) and clears them. An error (`AdapterError::Quota`, or any other), a panic, or a check that is still running keeps the previous ones. Figures are published until they are 15 min old (`QUOTA_MAX_AGE`), and a window only until its `resets_at_ms`. The footer adds the age of figures older than 75 s (`QUOTA_STALE_AFTER`).
  - `QuotaError` never holds a token or anything read from a credential store, because it is logged: a credentials file that does not parse is reported without the JSON error, and a failed `curl` without its stderr.
  - `DashboardEngine::with_quota_polling(false)` (the CLI's `--no-quota`) leaves those tasks out, so `poll_quota` is never called: no credential is read and no lookup command runs. The one-shot subcommands use `tick_once` or no poll at all, and never look quotas up.
  - The built-in lookups are `claude/quota.rs` and `antigravity/quota.rs` in `crates/panoptes-dash-providers/src/`. Plugins have no quota method.
- **State Files (`state_file.rs`)**: `StateFile` loads and saves every JSON state file in the config directory (`links.json`, and the `panoptes-dash` stores for `groups.json`, `factories.json`, `titles.json` and `summaries/*.json`).
  - Saves write a temporary file, `sync_all` it and rename it over the state file.
  - A file whose content cannot be used (invalid JSON, or a `version` newer than the store reads) loads as an empty store with a warning, and is not touched by loading. The next save moves it to `<file>.corrupt-<modification time in unix ms>` (with `-2`, `-3`, … if that name is taken) before writing, and is refused if it cannot. The warning names that backup.
  - A file that exists but cannot be read is never saved over: every save of that store is refused. `groups.json` and `factories.json` are read again at each save, so there this ends, and both sides' changes are merged, once the file can be read.
- **Link Merging (`links.rs`)**:
  - Collects raw links from all polled sources, pushed sources, and the persisted `PeerLinkStore`, drops self-loops and links referencing unknown sessions, treats `LinkDirection::Unknown` as `Bidirectional`, and collapses each unordered endpoint pair into a single `SessionLink` (upgrading opposite or bidirectional observations to `Bidirectional` with normalized `(low, high)` endpoints, keeping max `message_count` and `last_activity_ms`, and preserving the most recent non-empty summary). Sorted by `last_activity_ms` descending.
  - Built-in providers (`claude`, `antigravity`) share `panoptes_peers.rs` and track only panoptes-protocol transcript evidence (`panoptes send` commands and `[Panoptes Peer from ...]` envelopes), ignoring agent-specific transports (`SendMessage`, `/tmp/cc-socks`, `<cross-session-message>`, native `send_message`, `parent_conversation_id`).
- **Clustering & Ordering (`clustering.rs`)**:
  - Computes undirected connected components of size ≥ 2 over merged links.
  - Each cluster gets a stable ID `cluster:<smallest.agent_id>/<smallest.session_id>` (derived from membership rather than rank) and tags every member's `SessionSnapshot::group_id`.
  - Clusters are ordered by their highest member arrival sequence descending (tie-breaking by `group_id` ascending) — never by open status or link activity.
  - Members inside a cluster sort by arrival sequence ascending (oldest/parent first, tie-breaking by endpoint ascending) — never by link degree or open status.
  - Published `DashboardState::sessions` order: clustered sessions first (in cluster order, then member order), then unclustered sessions by arrival sequence descending (newest first, tie-breaking by endpoint ascending). As long as no new session arrives or leaves, positions stay fixed across status, timestamp, and link-activity changes.

### 5.2 Built-in Providers (`crates/panoptes-dash-providers/`)

Built-in providers live in `crates/panoptes-dash-providers/` and are registered via `register_builtin_providers(&mut registry, &provider_dirs)` (with optional per-provider state directory overrides passed via `--provider-dir <AGENT_ID>=<DIR>`).

Each built-in provider follows the same architecture:
- **Offload blocking work**: wraps its internal state behind an `Arc<Mutex<...>>` and dispatches all disk I/O, incremental JSONL reads (`panoptes_dash_core::provider_support::jsonl`), process inspection, and terminal commands onto Tokio's blocking pool (`provider_support::run_blocking`).
- **Incremental transcript reading**: caches file offsets/lengths/mtimes so unchanged files are skipped in `O(1)` and appended transcripts read only new bytes.
- **Bounded caches** (`transcript_cache.rs`): a successful poll drops the parsed transcripts of files that are gone, and of files no poll has needed for 60 polls (sessions that left the `--recent-hours` window). Anything still in use stays parsed, and a directory that cannot be listed for a moment does not flush its part of the cache. Full conversations are kept for the 4 sessions opened last.
- **Subagent accounting & pricing**: Claude and Gemini list prices and Bedrock/Vertex model ID normalization live in `crates/panoptes-dash-providers/src/pricing.rs`.
  - **Claude Code**: folds `<session>/subagents/*.jsonl` transcripts into the parent session's cumulative tokens and `cost_usd` (each subagent turn priced at its own model, deduplicated against parent turns and gated against parent `cost-state` checkpoint timestamps) while keeping parent `context_tokens`, `context_limit_tokens`, and `model` strictly from the main chain. Exposes `subagent_count` (when > 0) and `subagent_cost_usd` (when > 0) in `metadata`, and bumps parent `updated_at_ms` with subagent activity.
  - **Antigravity**: keeps each subagent as its own session tile (never rolling child usage into the parent), treats active subagents of a live parent as live without giving them a sendable `pid`, refuses direct send/resume on subagents without their own live CLI lock, estimates cost step by step (see below), and exposes `subagent_count` on parent snapshots when children are present.
- **Antigravity cost estimate**: public API list prices, not what a subscription bills. `cost_usd` is set only when every counted step uses a priced model, so that a partial sum is never shown as the total.
  - A step is priced by its model name without the effort level. Claude models use the Claude prices. Gemini prices (Google AI Studio standard paid tier, read 2027-01-02) cover exactly `gemini-4-carbon`, `gemini-4-neon`, `gemini-helium` and `gemini-4-hydrogen`; orchestrators, look-alike names and other models are unpriced.
  - From 2027-01-12 UTC, by the step's own timestamp, a step on any of these four Gemini models (all Gemini 4, `gemini-helium` included) pays 1.25× the input price for cache writes: on its cache-creation tokens if it reports any, otherwise on all of its uncached input. A step without a timestamp pays the input price.
- **Models and effort levels**: a provider lists, per model, the effort levels it accepts in its own words, lowest to highest; nothing translates between providers.
  - **Claude Code**: levels come from `runtime.effort_levels` in `~/.claude/cache/model-catalog/*-cc.json`, resolving aliases first. No catalog means no levels to choose. `--effort=<level>` is passed right after `--model`. It is never typed into a live session: that takes a second command, which a confirmation of `/model` could swallow.
  - **Antigravity**: the slugs of `agy models` are grouped into one model with its levels (`gemini-4-neon-low`, `-high` → `gemini-4-neon`). `--model=<base> --effort=<level>` is passed at launch, and `/model <base>-<level>` is typed live. Before anything is launched, stopped or typed, an effort is refused if it is not a level `agy` knows, if it contradicts the level in a full slug, if the model lacks it according to `agy models`, or, at a start, if it comes without a model. A level of a model that is not listed, or whose list cannot be read, is passed on: `agy` then decides.
- **Reported effort**: `SessionUsage::effort` is the level a session's own transcript shows, not the one it was launched with.
  - **Claude Code**: the `effort` field of the transcript line of the latest main-chain reply that names a model, so it stays paired with `model`. Sub-agent and `<synthetic>` replies change neither, and a reply without the field clears it.
  - **Antigravity**: the level that ends the latest model name (`gemini-4-neon-high` → `high`). `model` keeps the full name, and a name without a known level has no effort.
- **Waiting on a command**: a provider marks a working session with `waiting_kind: command` and `status_detail: "shell command"`. A command in the background counts at once, one that the turn waits for only after 10 s (`IN_TURN_COMMAND_DELAY_MS`), so that short commands do not flicker. A question to the user comes first.
  - **Claude Code**: the pid file's `shell` status is a background command. During a turn, every unanswered main-chain tool call must be `Bash`, timed from the oldest.
  - **Antigravity**: the transcript tracks background `run_command` tasks from their start to the system message, `manage_task` cancellation or stop-all notice that ends them. One counts while the run is busy and the last step is a finished reply without tool calls. During a turn, every unfinished tool call must be `run_command`.
- **Titles and restrictions of Antigravity sessions**: `agy` has no start option for a title or for blocking sub-agents, so `start_prompt.rs` puts both into the first prompt: `[Panoptes Title] <title>` on its first line, and a closing rule that names `agy`'s ways into sub-agents. The title is read back from the first line of the first user message only, and wins over a generated one. The rule is not enforced by anything. Attached documents are passed as `--add-dir=<folder>`, as for Claude Code. `panoptes` answers none of `agy`'s own questions: in a folder that is not trusted yet, a session only appears once the user has answered, and `agy` can ask again before it runs `panoptes send`.
- **Send-time target re-verification**: passes its check to `panoptes_dash_core::terminal::deliver_message`, which runs it first, to refuse without waiting, and again immediately before typing (messages and `/model` switches alike), once no other delivery to that terminal can come in between. It re-verifies process liveness, PID ownership, and prompt readiness so keystrokes never reach a dead, recycled, or prompt-blocked process.
- **Terminal session launching**: providers with `supports_start_session: true` validate the requested working directory and invoke `panoptes_dash_core::terminal::launch_in_terminal`.
- **Resume-time re-verification**: providers with `supports_resume_session: true` re-check a closed session on disk (not reopened since the last poll, still stored, of a resumable kind, workspace still present) before launching the agent CLI's resume command through the same `launch_in_terminal`.
- **Check before stopping**: providers with `supports_restart_session: true` check everything that can refuse a restart while the session still runs (the resume checks above, except that the process about to be stopped may hold the session, plus `terminal::check_launch_in_terminal` for a usable terminal). Only then do they send `SIGTERM`, so a refused session is left running. Right before the signal they need positive evidence that the PID is still the session's own process, and refuse when `ps` or `lsof` cannot give it. For Claude Code, the process must have been running at the pid file's `startedAt` or, when that is missing, its command must be the `claude` CLI. For Antigravity, it must hold the presence lock and its command must be `agy`. Once the process has exited, the full resume-time re-verification runs again before launching.

See the module-level `//!` docs inside `crates/panoptes-dash-providers/src/` for provider-specific discovery, usage, link-parsing, and send-verification details.

### 5.3 Plugin Host (`crates/panoptes-dash-core/src/plugin_host/`)

- `discovery.rs`: scans `<config dir>/panoptes/plugins/` for executable regular files.
- `process.rs`: spawns discovered executables directly (`PluginCommand::Executable`, no shell) and spawns whitespace `--plugin` strings via `sh -c` (`PluginCommand::Shell`). Pipes `stdin`/`stdout`, sets `stderr` to `/dev/null`, and enables `kill_on_drop(true)`.
- `lines.rs`: `BoundedLines` splits `stdout` into lines without ever holding more than `MAX_LINE_BYTES`. A call whose reply is too long fails with `TransportError::ReplyTooLong` when the reply starts with its `id`, and otherwise times out.
- `rpc.rs`: `RpcClient` assigns monotonically increasing `u64` request IDs, enforces per-call timeouts that cover queueing, writing and waiting for the reply, matches responses by `id`, logs/skips malformed and over-long `stdout` lines, drops late replies, and forwards the `PluginNotification`s that `push_gate.rs` admits to the bounded `plugin_tx` channel. Plugin error messages and logged lines lose their terminal control codes here.
- `push_gate.rs`: `PushGate` holds what a plugin pushes until its manifest is accepted (up to 8 MiB), then admits only notifications about that manifest's `agent_id`, and links with at least one end in it. The rest is dropped and logged, with warnings that get rarer as the count grows.
- `mod.rs`: `StdioPluginAdapter` implements `AgentAdapter`, performs `agent.handshake` on startup (refusing an `agent_id` that has control characters or is already registered), maps `-32601` (*Method not found*) on optional methods to empty results / `SendError::Unsupported` / `StartSessionError::Unsupported` / `ResumeSessionError::Unsupported`, forwards `agent.start_session` and `agent.resume_session` when `supports_start_session` / `supports_resume_session` are set, and shuts a plugin down with `agent.shutdown`, the end of `stdin`, and a `child.kill()` fallback. Each of the first two steps has its own timeout, so a stuck plugin cannot keep `panoptes` from quitting.

### 5.4 Terminal Interaction Layer (`crates/panoptes-dash-core/src/terminal/`)

- **`CommandRunner` (`runner.rs`)**: every external command (`ps`, `tmux`, `osascript`, `wezterm`, `kitty`) executes via `CommandSpec` (program + argv + optional stdin + timeout, `DEFAULT_COMMAND_TIMEOUT = 10s`) with no shell interpolation. A command that overruns its timeout is killed and reaped, as is one that prints more than 32 MiB (`MAX_OUTPUT_BYTES`) on stdout or stderr (`RunError::OutputTooLarge`). `cancel_commands` kills the running ones when the process exits. Tests inject `FakeRunner` to verify exact argv/stdin without touching real terminals.
- **Host detection (`process.rs`, `host.rs`)**: walks the parent PID chain via `ps` to identify the outermost terminal host (`Terminal.app`, `iTerm2`, `WezTerm`, `kitty`, or macOS `.app` bundle) and whether `tmux` sits between the session and its host.
- **Backends (`backends/`)**: dedicated implementations for `tmux`, `Terminal.app`, `iTerm2`, `WezTerm`, `kitty`, generic macOS apps (`macos_app`), and fallback `tty`. AppleScript backends pass untrusted values as argv rather than splicing them into script text (`osascript.rs`).
- **Delivery lock (`delivery_lock.rs`)**: `DeliveryLocks` holds an exclusive `flock` on one file per tty (per pid for a process without one) while `deliver.rs` verifies and types. It waits up to 30 s, then fails with `SendError::Busy` before anything is typed. The kernel releases the lock of a process that dies. If the lock cannot be taken at all (unwritable directory, no `flock`), the message is delivered without it and a warning is logged: the lock prevents a rare mix-up, it is not an access check. Waiting blocks the thread, so providers deliver on Tokio's blocking pool.
- **Session launching (`launch.rs`)**: when `LaunchCommand::anchor_pid` is set (e.g. a group's open Control Plane), attempts to co-locate the new shell as a new tab/window inside that anchor's terminal window or tmux session before falling back to the current `panoptes` process's own terminal host (`inspect_process_chain` + `detect_host_terminal`). Opens a new tab/pane/window running the provider's CLI (`tmux new-window -c <cwd> -- <program> <args…>`, `wezterm cli spawn`, `kitty @ launch --type=tab`, or iTerm2/Terminal.app `osascript` with a command line passed via `argv`, falling back to Terminal.app on macOS). iTerm2 and Terminal.app type that command line into the user's login shell, so `shell_line.rs` quotes every word to mean the same in `sh`, `bash`, `zsh` and `fish` (3.4 or later), replaces tabs (the completion key) with `"$(printf '\t')"`, and refuses any other control character except a newline (`TerminalError::UntypableCharacter`). Because macOS `Terminal.app` has no native AppleScript command to create a tab in an existing window, co-locating in `Terminal.app` uses `System Events` (`Cmd+T`) and requires Accessibility permission for `Terminal.app` (falling back to a new window with an actionable notice if denied).
- **Safety (`message.rs`)**: `sanitize_message` normalizes CRLF/CR to `\n`, strips control characters except `\n` and `\t` (preventing bracketed-paste breakout such as `ESC [201~`), trims trailing newlines, and caps length at `MAX_MESSAGE_CHARS = 16_000`. `ensure_sendable` blocks closed sessions and prompt-blocked sessions (`WaitingForInput` with a non-empty `status_detail`).

### 5.5 Interactive TUI (`crates/panoptes-dash/src/tui/`)

The TUI strictly follows the Elm architecture:

```mermaid
flowchart LR
    Inputs["Keys / StateUpdated / Tick / AppEvent"] -->|"keymap + input"| Action["Action"]
    Action -->|"pure App::update"| State["App State + Vec of Effect"]
    State -->|"EffectRunner (async / blocking)"| Results["AppEvent (results_tx)"]
    Results --> Inputs
    State -->|"each frame: layout::update"| Layout["FrameLayout"]
    Layout --> View["DashboardScreen + Widgets + Theme (read-only)"]
```

Key design invariants:
- **Pure state transitions**: `App::handle_event` and `App::update` never perform I/O, `.await`, or terminal calls; slow operations (`LoadConversation`, `SendMessage`, `StartSession`, `ResumeSession`, `SwitchSession`, `SaveTabGroups`, `DismissSession`) are emitted as `Effect` variants and executed by `EffectRunner`.
- **Layout-render separation**: `layout::update` is the sole place writing frame geometry (grid rects, selection index, scroll offsets, wrapped conversation cache, wrap width of the Unit role box) back to `App`. `view.rs` and `tui/widgets/` are read-only and source all colors/icons from `Theme`.
- **One status mapping**: `format::StatusKind::of_session` turns `status` and `waiting_kind` into what is shown, for the CLI list, `Theme`, the status filter and the widgets. `WaitingOnCommand` has a static icon (`◷`, no spinner), its own colour, filter and header count.
- **Model label**: `ModelLabel` (`tui/widgets/model_label.rs`) formats `model · effort` for the bottom border of a tile and the detail header. It drops a `-<effort>` suffix from the model name. Where space is short it shortens the model first, and shows the effort alone once fewer than 4 columns are left for the model.
- **Single source of truth for keys**: `tui/keymap.rs` defines all bindings and derives footer/tab-bar/modal key hints automatically.
- **Single `Modal` enum, `+` tile & anchored selection**: overlays live in `state::modal::Modal` (`NewSession`, `NewTabGroup`, `AssignTabGroup`, `ConfirmDelete`, `ConfirmDeleteTabGroup`, `RestartSession`, `SelectModel`, `Factory`, `Detail`; at most one active). When any registered provider declares `supports_start_session`, `scene::build_scene` appends a trailing `SceneCell::NewSession` (`widgets/new_session_tile.rs`) that participates in spatial navigation and scrolling; selection tracks `SelectionAnchor` (`Session(SessionEndpoint)` or `NewSession` in `state/selection.rs`) so background reorders never jump focus.

- **Model picker**: the `RestartSession` and `SelectModel` dialogs share `ModelPickerState` (`state/model_picker.rs`) and the `ModelPicker` widget: the provider's models, a custom-id input, and an Effort field offering only the levels of the highlighted model (`ModelOption::effort_levels`). Changing model keeps the level if the new one has it, and a custom id has none. A session that reports a slug such as `gemini-4-neon-high` preselects the grouped model and its level. Choosing a level in `SelectModel` moves its mode to Restart for every agent that can restart sessions. With the scope "all in tab", a picked model goes only to sessions of the dialog's agent (`App::targets_in_tab`).
- **Text fields**: every editable field is a `TextArea` (`state/text_area.rs`) with a length limit. `widgets/text_input.rs` draws the one-line fields of the dialogs, scrolling around the cursor with `…` where text is hidden. `widgets/text_box.rs` draws a bordered box of several lines, used for a Unit's role: it wraps like the message composer, shows a used/limit counter and the number of rows hidden above and below, and follows the cursor while focused (unfocused, it shows the start). `layout/unit_editor.rs` computes the geometry of the Unit editor for both `layout::update` and the widget. The dialog grows with the terminal; when it is short, blank rows go first and then document lines, to leave the role box room. `layout::update` stores the box's wrap width, so that `↑`/`↓` move by displayed row (`TextArea::move_vertical_wrapped`). In the name, folder, file, title, role and document fields of the factory and new-tab dialogs, a paste over the limit is cut and the dialog says how many characters were dropped (`input::paste_into`).
- **Factories (Blueprints, Manager & Units)**: `FactoryStore` (`crates/panoptes-dash/src/factories.rs`, persisted to `factories.json` via `StateFile`) stores saved `FactoryBlueprint`s and active `FactoryInstance`s backing `❖`-badged tab groups. `pending.rs` finds the session of each launch, for the dashboard and for `panoptes factory start` and `start-missing`, which poll up to 30 s for them (`commands/factory_attach.rs`). Each session is launched under a name of its own, `<factory>: <title>` (`launch_name`, sent as `StartSessionParams::title`), so factories with the same Units never swap sessions, even in one folder. The name is compared with what the agent reports, before titles set in panoptes are applied. A session with that name counts only if it runs in the folder of the launch, or reports none, and did not start more than 1 s before the launch, if its start is known: such a session is left from a deleted factory of the same name. Of several, the launch takes the oldest that started after it. Once found, its tile shows the title alone; its peer name stays the launch name. Folders are compared as requested and with symbolic links followed (`resolved_folder`). `factory_choice.rs` decides what each session runs on: the Manager on the blueprint's `agent_id`, `model` and `effort`, and each Unit on its own (`UnitSpec::choice`), never on the blueprint's. A Unit that is added or edited needs an agent and a model (`FactoryStore::validate_unit`). Blueprints of earlier versions can have Units without them: these load and save, but `FactoryBlueprint::check_models` refuses to start a new factory from them, before any tab, record or session is created. Factories that are already running are not checked: `FactoryBlueprint::from_instance` gives a Unit without an agent the factory's agent, model and effort, without writing them to the file, and one with an agent but no model runs on that agent's default. A restarted or resumed session keeps its own agent. A malformed `model` and `effort` in the file are dropped on load, never their Unit, which then has no model. The dashboard edits all three in `FactoryModalView::ModelPicker`. An instance holds a full copy of its blueprint, made when it was started (`FactoryStore::create_factory`, `factories/instances.rs`). Every later launch, restart and resume reads that copy (`FactoryStore::definition`), so nothing done to the blueprint reaches it; renaming the blueprint only updates `blueprint_name`, which is for display. One blueprint can have several instances, each keyed by its tab's name. The list in the dashboard (`factory_rows`, `tui/state/factory_list.rs`) shows them below their blueprint, without records whose tab is gone, and marks an instance whose units, agent or models are not those of its blueprint (`FactoryInstance::runs_as`), which a unit added with `+` also causes. Starting a blueprint that has an instance, or whose name a tab has, first asks for a name and folder (`NewFactoryState`); a new instance deletes the status summary that an earlier tab of its name left; starting an instance launches only what it is missing (`tui/app/factory.rs`). On the command line these are `factory start --name` and `factory start-missing` (`commands/factory_start.rs`); `start` creates the tab under the lock of its file (`TabGroupStore::save_new_group`), so of two at once only one gets the name. The dashboard checks a name only against the tabs it knows, so there a command that takes it in the same second is not noticed. The one change to a running instance is a Unit added with `+` on its tab (`add_factory_unit`), which in turn stays out of the blueprint. Earlier versions did update the instance and could mark the session of a removed Unit (`UnitSessionBinding::removed`): such sessions are reopened without sub-agents or documents. `factories/sessions.rs` keeps which session works as which Unit, also once a newer one has replaced it (`UnitSessionBinding::replaced`), and `FactoryInstance::manager_sessions` lists every session launched as its Manager. Replaced sessions are reopened with the same settings as the current ones. These records, not the tab a session is in, decide whether a factory launched it (`FactoryStore::launch_of`), so moving its tile changes nothing; a factory counts only while its own tab exists. The current Manager is the control plane of the factory's tab or, once the user has moved it to another tab, the last one recorded (`FactoryStore::manager_of`). Launches, `factory ask`, the input bar and the status summary all use that, so they still find it. Its tile shows the star and the factory's title only in the factory's own tab. A Manager launched by an earlier version is in no such list until the dashboard moves it (`keep_manager`); before that, `TabGroupStore::was_control_plane` tells. When a session bound to a factory is restarted or resumed without a model being picked, `FactoryStore::reopen_options` supplies the effort it was launched with (`FactoryInstance::launched_models`). It does not supply the model, which the agent restores itself (for Antigravity, its adapter passes the last slug, level included, in place of the configured effort). A model that was picked replaces both, even without an effort, and ends the record once the restart or the change has succeeded, so that later restarts do not pass the old effort either. A model changed inside the session is not noticed. It always repeats the sub-agent block and the attached documents' folders, which Claude Code does not restore (`ReopenOptions`). A manifest without `supports_subagent_block` makes `subagent_note` warn, in the editors, at start and in the CLI, that "off" is only a rule in the prompt; for an agent that is not registered, as with plugins in the offline commands, it says that this is checked at start. A factory runs only on agents that can both start sessions and receive messages (`can_join_factory`). `factories.json` and `groups.json` can be changed by several processes (`changes.rs`): a save locks `<file>.lock` (`StateFile::lock_exclusive`, on Unix only), reads the file again, keeps every entry (blueprint, factory, tab, tile assignment, Manager) that was changed there but not in this process, and writes the result. An entry changed on both sides is as the last save says, as a whole: for a factory, that includes its units. Its bound sessions and their launch models are entries of their own (`factories/session_changes.rs`), so a change to the factory on one side never loses a session, and with it the sub-agent block, that the other side has bound. They belong to a factory by name and `created_at_ms`, so none passes to a later factory of the same name. The dashboard reads both files again on each update and takes over what it has not changed itself (`take_over`). One task per file does its saves and reads in order (`keep_store` in `tui/effects.rs`), and changes made while a save runs are told apart by their revision. The `FactoryBackend` trait (`DefaultFactoryBackend`) builds launch specs for a non-customizable, dispatch-only **Factory Manager** (`allow_subagents: Some(false)`, missing-unit refusal rule, panoptes-only protocol from `factory_prompts.rs`, which calls `panoptes` by name and so needs one with `factory whoami` on the agent's `PATH`). That command (`commands/factory_whoami.rs`) tells a session its own id, its Manager and the Units: the sessions bound to the factory, or else the one open session with the launch name that started after the factory (`FactoryInstance::created_at_ms`, unknown for factories of earlier versions, where any counts), so it works before they are bound but never names one that a deleted factory of the same name left open. Prompts never tell a session to look for titles in `panoptes list`, which are the same in every factory. The backend also builds the spec of each defined **Unit** (tile title, role, optional attached context documents, and `work_in_sub_unit` sub-agent toggle). Active Factory tabs render an inline `FactoryManagerInput` bar directly below `SummaryBar` (`ScreenAreas::manager_input`, height `0` on non-factory tabs) and refuse direct messaging to non-manager Units. `PendingAttachments` matches launched factory sessions by `launch_name` for 30 minutes. Between 10 seconds and 2 minutes, a launch that is the only one waiting for its agent and folder may instead take the only new session there, unless that has the launch name of any tab: another process may be waiting for it. Otherwise it never guesses. A launch without a launch name, such as a plain session started in the dashboard, takes the newest new session, preferably in its folder, but none with the exact launch name of a Manager or Unit of a running factory. Launches whose factory was deleted come last, so that one started again under its name gets its own sessions.
- **Blueprint files (`factories/transfer.rs`)**: `factory export` and `factory import`, and `E` and `I` in the dashboard's factory list, move one `FactoryBlueprint` through a file, never a factory or its sessions. The file is `<folder>/<name>.blueprint.json`, with the name reduced to a single safe path component (`blueprint_file_name`), and holds `{ "format": "panoptes-factory-blueprint", "version": 1, "blueprint": { … } }`, where `blueprint` is serialized as in `factories.json`. Export needs an existing folder, refuses a blueprint whose file would exceed 1 MiB (the limit of import), writes atomically and overwrites only with `--force`, which the dashboard never passes. A file is untrusted input: import reads only a regular file of at most 1 MiB, checks `format` and `version` before it decodes the body (so a newer version is reported as such), and saves through `FactoryStore::import_blueprint`, which applies the checks of any new blueprint and never replaces one. Nothing is started. The dashboard reads and writes on the blocking pool (`Effect::ExportBlueprint`, `Effect::ReadBlueprint`) and drops what it read if the user has left the import dialog.
- **Cluster Graph Rendering (`tui/layout/graph/`)**: connected clusters are laid out via a Sugiyama-style pipeline (`edges` → `layering` → `crossing` minimization → `placement` & `tracks` → `routing`, `ports`, and `draw` onto a `wire_canvas`) using orthogonal Unicode box-drawing characters and message-count badges. Tile layers and positions are a pure function of member order, canonicalized undirected edges, and width (independent of link direction, link activity, status, and timestamps), while arrows still render each link's direction. Selecting a session highlights only the wires, arrows and counts of the links that touch it; linked tiles do not change. An unselected tile's border has the colour of its session's status; the selected tile's is thick, bold and in the theme's accent colour.
- **Tab Groups vs. Clusters**: user-created tabs (`TabGroupStore` in `crates/panoptes-dash/src/tab_groups.rs`, persisted to `groups.json` through `StateFile`) organize tiles independently of engine-detected communication *clusters* (`DashboardState::groups`). The file also lists the control planes that a newer one has replaced (`replaced_control_planes`), until they leave their group. Each tab group may also designate a control-plane session (launched from `NewTabGroupModal` with a coordinator prompt from `crates/panoptes-dash/src/control_plane.rs` and marked `[★ <group>]`); new sessions started inside that group tab automatically receive registration instructions referencing its control plane. Control planes persist a concise single-line status summary per group (`GroupSummaryStore` in `crates/panoptes-dash/src/group_summaries.rs`, written atomically under `<config_dir>/panoptes/summaries/` via `panoptes summary set|get|clear`) which the dashboard reloads in the background and displays in `SummaryBar` directly above the tile grid.

---

## 6. Extending `panoptes`

| Approach | Best For | Language | Message Sending / Session Launch & Resume |
|---|---|---|---|
| **Built-in `AgentAdapter`** | Deep local inspection (files, pricing, terminal PID verification) shipped inside `panoptes-dash-providers` | Rust | Full send (with target verification), launch & resume (`terminal::launch_in_terminal`) |
| **Stdio JSON-RPC 2.0 Plugin** | Independent agents (OpenCode, Codex CLI, custom runners) distributed separately | Any (Rust SDK provided) | `agent.send_message` / `agent.start_session` / `agent.resume_session` when declared in manifest |

### Adding a Built-in Coding Agent Provider

1. Create `crates/panoptes-dash-providers/src/<agent>/` (or `<agent>.rs`) implementing `panoptes_dash_core::adapter::AgentAdapter` using `panoptes_dash_core::provider_support`, offloading blocking disk/process I/O to `tokio::task::spawn_blocking`:

   ```rust
   use panoptes_dash_core::adapter::{AdapterResult, AgentAdapter, PollContext};
   use panoptes_dash_protocol::{PROTOCOL_VERSION, ProviderManifest, SessionSnapshot};
   use async_trait::async_trait;

   pub struct OpenCodeAdapter;

   #[async_trait]
   impl AgentAdapter for OpenCodeAdapter {
       fn manifest(&self) -> ProviderManifest {
           ProviderManifest {
               agent_id: "opencode".to_string(),
               display_name: "OpenCode".to_string(),
               protocol_version: PROTOCOL_VERSION.to_string(),
               supports_poll: true,
               supports_push: false,
               supports_send_message: false, // enable only with send-time target verification
               supports_start_session: false, // enable if the adapter can launch new sessions safely
               supports_resume_session: false, // enable if it can re-verify and resume closed sessions
               supports_restart_session: false, // enable if it can also prove which process to stop
               supports_model_selection: false, // enable if it can switch the model of a live session
               supports_set_title: false,
               supports_subagent_block: false, // enable only if the agent enforces `allow_subagents: false`
           }
       }

       async fn poll_sessions(&self, _ctx: &PollContext) -> AdapterResult<Vec<SessionSnapshot>> {
           tokio::task::spawn_blocking(|| {
               // Read local session state without blocking the Tokio runtime.
               Ok(Vec::new())
           })
           .await
           .map_err(|source| panoptes_dash_core::error::AdapterError::TaskFailed {
               task: "OpenCode session poll".to_string(),
               source,
           })?
       }
   }
   ```

2. Register the adapter in `crates/panoptes-dash-providers/src/lib.rs` inside `register_builtin_providers`.
3. Test against a temporary directory (never the user's real home directory).

For the complete end-to-end playbook (discovery, protocol mapping, templates, testing matrix, and CI checks), follow [`recipes/new-protocol-implementation.md`](recipes/new-protocol-implementation.md). For external integrations via Stdio JSON-RPC 2.0, see [`PROTOCOL.md`](PROTOCOL.md).

---

## 7. Security Boundaries, Runtime Files & Logging

### Security Summary

- **No listening socket**: `panoptes` accepts no connections. Its inputs are the user's keys and CLI arguments, its own config files, provider state files, the output of the local commands it runs (including the quota check below), and the stdout of plugins the user installed or named.
- **One outgoing request, the quota check**: the running dashboard looks up the remaining account quotas when it starts, then every 30 s. The one-shot subcommands never do. `--no-quota` turns the check off: no credential is read and neither command below runs.
  - **Claude Code** (only if `claude` is on `PATH`): reads the OAuth access token from `<claude_dir>/.credentials.json` or, on macOS when that file cannot be read, from the `Claude Code-credentials` Keychain item (through `security find-generic-password`). It then runs `curl` for a single GET of `https://api.anthropic.com/api/oauth/usage`. The request carries the token and two fixed headers (`anthropic-beta: oauth-2025-04-20` and `User-Agent: claude-code/2.0`), and nothing about the user's sessions. The token goes to `curl` over stdin (`-K -`), never in argv, and is never logged or written to disk. `curl` runs with `-q`, so the user's `~/.curlrc` cannot change how the token is handled; proxy environment variables such as `HTTPS_PROXY` still apply. Without a token, or with an expired one, no request is made.
  - **Antigravity**: runs `agy usage --json`. `agy` does its own lookup and may contact its own service; `panoptes` passes it nothing else.
  - `panoptes` makes no other network request itself. The agent CLIs it runs on the user's behalf (starting or resuming a session, or `agy models` to list models) and plugins do their own networking.
- **No unverified terminal injection**: messages sent via the TUI or CLI only reach sessions reported by a `supports_send_message` provider's own poll. Pushed sessions are display-only, and plugin sessions are never typed into by the core. Session launches validate working directories against control characters, sanitize prompts, and route strictly through providers declaring `supports_start_session`.
- **Plugins speak for themselves only**: a plugin cannot add, close or replace the sessions or transcripts of a built-in provider or of another plugin. Its notifications must be about its own `agent_id`, sessions it reports under another one when polled are ignored, and a plugin that claims a registered `agent_id` is refused (see [5.3](#53-plugin-host-cratespanoptes-dash-coresrcplugin_host)).
- **Verified resumes**: only closed sessions reported by a `supports_resume_session` provider's own poll can be resumed, through that provider, which re-checks the session on disk before launching anything. Pushed sessions are never resumed.
- **Restarts never lose a session to a refusal**: the same rules apply to restarts through a `supports_restart_session` provider, which stops a live process only after checking that the session can be reopened, and only with proof that the PID still belongs to the session.
- **No terminal control codes from content**: transcripts, plugins and external commands are untrusted text, so no C0 control (`ESC` included), DEL or C1 control from them reaches the terminal; only newlines and tabs keep their meaning in multi-line text. The engine cleans displayed text and refuses ids with control characters (see [5.1](#51-dashboard-engine-cratespanoptes-dash-coresrcengine)). As a second barrier, the CLI cleans everything it prints (text, warnings and errors), `--json` output escapes DEL and C1 as `\u00XX`, and the TUI blanks any control character left in a rendered frame (`widgets/control_guard.rs`).
- **No code from the current directory**: when the `sqlite3` command is missing or fails, the Antigravity provider reads the conversation index with `python3 -I`. Isolated mode keeps Python from importing a `json.py` found in the directory `panoptes` was started from.
- **PID & prompt safety**: built-in providers re-verify process liveness, PID ownership (against PID reuse), and prompt status before typing `SanitizedMessage` without stealing focus. They do so while they hold the terminal's delivery lock, so a message that waited for another one is checked against the session as that one left it.

### Platform Runtime Files

| File | macOS | Linux | Windows |
|---|---|---|---|
| **Auto-discovered plugins** | `~/Library/Application Support/panoptes/plugins/` | `$XDG_CONFIG_HOME/panoptes/plugins/` (else `~/.config/panoptes/plugins/`) | `%APPDATA%\panoptes\plugins\` |
| **TUI tab groups** | `~/Library/Application Support/panoptes/groups.json` | `$XDG_CONFIG_HOME/panoptes/groups.json` (else `~/.config/panoptes/groups.json`) | `%APPDATA%\panoptes\groups.json` |
| **Factories (blueprints & instances)** | `~/Library/Application Support/panoptes/factories.json` | `$XDG_CONFIG_HOME/panoptes/factories.json` (else `~/.config/panoptes/factories.json`) | `%APPDATA%\panoptes\factories.json` |
| **Damaged state files, kept by the next save** | `<state file>.corrupt-<unix ms>` | same | same |
| **Delivery locks** (empty files, one per terminal, kept) | `~/Library/Caches/panoptes/locks/` | `$XDG_STATE_HOME/panoptes/locks/` (else `~/.local/state/panoptes/locks/`) | none |
| **Dashboard default log** | `~/Library/Caches/panoptes/panoptes.log` | `$XDG_STATE_HOME/panoptes/panoptes.log` (else `~/.local/state/panoptes/panoptes.log`) | `%LOCALAPPDATA%\panoptes\panoptes.log` |

### Logging (`crates/panoptes-dash/src/bootstrap/logging.rs`)

- **Destination**: `--log-file <path>` when passed; otherwise the interactive dashboard appends to `panoptes.log` in the per-user state directory (because the TUI owns the terminal), while `list`, `show`, `send`, `start`, and `resume` log to `stderr`.
- **Filter level**: `PANOPTES_LOG`, falling back to `RUST_LOG` (`tracing-subscriber` `EnvFilter` directive syntax, e.g. `debug` or `panoptes_dash_core=debug,info`). Defaults to `info` for log files and `warn` for `stderr`.
- **Properties**: log files are created with mode `0600` on Unix, appended to without rotation, and contain no ANSI color codes. Invalid filters fall back to the default level and unwritable log paths disable logging cleanly — both surface as startup warnings rather than aborting execution. Message contents sent to sessions are never logged.
- **Panics**: while the dashboard is shown, a panic in a background task is logged as an `ERROR` with its message, location and thread, plus a backtrace if `RUST_BACKTRACE` asks for one. Such a message is written by the code that failed and may quote the data it was processing.
