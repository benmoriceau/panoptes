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
| `panoptes-dash-core` | `AgentAdapter` trait, `DashboardEngine`, `provider_support` (`jsonl`, `text`, `process`, `run_blocking`, `Deliver`, `Launch`, `CheckLaunch`, `Terminate`), `StdioPluginAdapter` host, and `terminal` focus/delivery/launch layer. | Library only: no stdout/stderr printing, no `anyhow`, no CLI concerns. Returns typed `thiserror` enums (`AdapterError`, `SendError`, `StartSessionError`, `ResumeSessionError`, `ModelNameError`, `TerminateError`, `PluginHostError`, `TerminalError`). |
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
    Builtins -->|"poll_quota every 30s (less often while it fails), unless --no-quota"| Usage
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
    Effects -->|"save_tab_groups task, coalesces"| GroupsFile
```

### Channel & Synchronization Inventory

| Mechanism | Type & Capacity | Producer(s) → Consumer(s) | Semantics & Backpressure |
|---|---|---|---|
| Plugin pipe (`stdin` / `stdout`) | OS pipes (UTF-8 NDJSON) | `RpcClient` ↔ child plugin | A dedicated `write_loop` task owns `stdin` and writes whole lines, one at a time; a dedicated `read_loop` task splits `stdout` on `\n`, holding at most one line of up to 64 MiB (`MAX_LINE_BYTES`): the rest of a longer line is read and thrown away. `stderr` goes to `/dev/null`. |
| `RpcClient` outbox | `tokio::sync::mpsc` (`16`, `OUTBOX_CAPACITY`) | `RpcClient::call` → `write_loop` | Complete request lines. When a plugin stops reading, the outbox fills and further calls wait for room inside their own timeout. A line that has been started is always finished, even if its caller is cancelled; a line whose caller stopped waiting before its first byte was written is dropped, so a message reported as failed is not sent later from the queue. |
| `Pending` map | `std::sync::Mutex<Option<HashMap<u64, oneshot::Sender>>>` | `RpcClient::call` ↔ `read_loop` | Matches replies by `id`. An entry is removed when its call returns or is cancelled (a drop guard), so late replies find nothing and are dropped; `stdout` EOF closes the map and wakes all callers with `TransportError::Closed`. Each plugin process has an `RpcClient` of its own, so no request outlives the process it was made to. |
| `plugin_tx` / `plugin_rx` | `tokio::sync::mpsc` (`1024`) | `StdioPluginAdapter` (`read_loop`) → `forward_notifications` | Awaits room when full; stalls `read_loop` rather than dropping plugin notifications. |
| `ingest_tx` / `ingest_rx` | `tokio::sync::mpsc` (`1024`, `INGEST_CAPACITY`) | `forward_notifications` → `DashboardEngine` | Relay awaits room (`send`), which pauses the plugin's `read_loop`. The engine keeps draining `ingest_rx` while adapters are being polled. Each push is applied at once, but pushes alone make it publish at most every 100 ms (`PUSH_PUBLISH_INTERVAL`). |
| `dismiss_tx` / `dismiss_rx` | `tokio::sync::mpsc::unbounded` | TUI `EffectRunner` → `DashboardEngine` | Drained immediately after `ingest_rx` so user dismissals win over simultaneous pushes. |
| `quota_tx` / `quota_rx` | `tokio::sync::mpsc` (`CHECKS_CAPACITY` = `8`) | one quota poller task per adapter → `DashboardEngine::run` | Hands over each successful quota check as soon as it is done. The pollers are not spawned when quota polling is off. |
| `shutdown_tx` / `shutdown_rx` | `tokio::sync::watch<bool>` | `EngineTask::stop` → `DashboardEngine::run` | Triggers clean shutdown: closes `ingest_rx` first, then calls `shutdown()` on every registered adapter. |
| `targets_tx` / `targets_rx` | `tokio::sync::watch<Arc<SendTargets>>` | `DashboardEngine` → `ConversationService` | Provider-verified polled session snapshots (send and resume targets). Updated **before** `state_tx` on every publish so clients reacting to state can immediately send or resume. |
| `state_tx` / `state_rx` | `tokio::sync::watch<DashboardState>` | `DashboardEngine` → TUI event loop | Latest snapshot; coalesces intermediate states if a consumer is busy. |
| `PushedConversations` (`pushed_conversations.rs`) | `Arc<RwLock<HashMap<String, AgentConversations>>>`, by `agent_id` | `SessionStore` (writer) → `ConversationService` (readers) | Stores `agent.conversation_snapshot` transcripts; used as fallback when polling produces no messages. Each agent has room for 2,000 transcripts and 64 MiB; beyond that, those it pushed longest ago are dropped (one larger than 64 MiB is kept alone). A transcript goes with its session when that is dismissed or let go. |
| TUI `results_tx` / `results_rx` | `tokio::sync::mpsc::unbounded` | `EffectRunner` tasks → `tui::event_loop` | Delivers `AppEvent` results (`ConversationLoaded`, `MessageSent`, `SessionStarted`, `SessionResumed`, `SwitchDone`, `DismissDone`, `TabGroupsSaved`). |
| Tab group saves | `tokio::sync::mpsc::unbounded` | `EffectRunner` → `save_tab_groups` task | Coalesces queued `TabGroupStore` snapshots with `try_recv` so only the newest state is written to disk; quitting waits for the last save (see [3.6](#36-graceful-shutdown)). |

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

**Many pushes.** To publish is to rebuild the whole state and have the dashboard drawn again, which costs far more than to apply a push. So a push is published at once only when nothing was for the last 100 ms (`PUSH_PUBLISH_INTERVAL`). Those that follow are applied as they arrive and published together when the 100 ms are over, or sooner with a poll result, a dismissal or a quota. None is lost or skipped: only states in between are not shown.

### 3.2 Verified Message Delivery & Trust Policy

```mermaid
sequenceDiagram
    participant Caller as "TUI / CLI send"
    participant Svc as "ConversationService"
    participant Send as "engine::send::deliver"
    participant Targets as "SendTargets (verified)"
    participant Ad as "Registered Adapter"
    participant Term as "Host Terminal"

    Caller->>Svc: "send_to_from(endpoint, raw, from, commands)"
    Svc->>Send: "deliver(&registry, &targets, endpoint, raw, from, commands)"
    Send->>Send: "sanitize_message(raw) [max 16,000 chars], add the sender's envelope"
    Send->>Send: "refuse text starting with ! or / (SendError::Command), unless CommandPolicy::Allow"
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

Messages are not commands: in a session, text that starts with `!` or `/` runs at once, without the permission prompt that a tool call would get. `deliver` therefore refuses it with `SendError::Command` unless the caller passes `CommandPolicy::Allow`. It checks the text that would be typed, after sanitizing, adding the sender's envelope and skipping leading whitespace, so a message from a known sender always passes: it starts with `[Panoptes Peer from …]`. Only two callers allow commands: the dashboard's composer, where a person types, and `panoptes send --allow-command`. `set_model` does not pass through here: providers type its `/model <name>` themselves, with a validated name.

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
        Ad-->>Svc: "Conversation"
        alt messages is non-empty
            Svc-->>Caller: "Conversation (from adapter)"
        else messages is empty
            Svc->>Cache: "get(endpoint)"
            Cache-->>Svc: "Option<Conversation>"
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
    Start->>Start: "validate cwd (no control chars) & sanitize prompt"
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

    Caller->>Svc: "resume_session(endpoint)"
    Svc->>Resume: "resume(&registry, &targets, endpoint)"
    Resume->>Resume: "require adapter with supports_resume_session == true"
    Resume->>Targets: "targets.get(endpoint)"
    alt Not in verified polled map (e.g. pushed-only, dismissed)
        Resume-->>Caller: "Err(ResumeSessionError::NotFound)"
    else Provider not running (a stopped plugin)
        Resume-->>Caller: "Err(ResumeSessionError::NotResumable)"
    else Session is still open
        Resume-->>Caller: "Err(ResumeSessionError::StillOpen)"
    else Verified closed session
        Resume->>Ad: "adapter.resume_session(target)"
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
- **Stopped**: everything else. `terminal::cancel_commands` kills the external commands still running (a quota check's `curl`, `agy` or `security`, a poll's `ps` or `sqlite3`) with the processes they started, and makes `SystemRunner` refuse new ones. Blocking work that is not a command, such as parsing a large transcript, cannot be interrupted, so `AsyncRuntime` (`bootstrap/async_runtime.rs`) abandons it 500 ms after everything else is done. One-shot subcommands end the same way, once their result is printed.

**Signals** (`bootstrap/signals.rs`): while the dashboard runs, `ExitSignals` listens for `SIGTERM`, `SIGHUP` and `SIGINT`. The first one ends the event loop like `q` does (`Ctrl+C` in the dashboard is a key, not a signal), and the process then exits with status 128 + the signal number (`143`, `129`, `130`). The orderly exit is cut short, still restoring the terminal and killing external commands but without finishing actions or shutting plugins down (they see the end of their stdin), in two cases:

- another signal arrives once the exit is under way, such as `Ctrl+C` while an action is being finished. A `SIGHUP` does not count: closing a terminal window can deliver it twice, and a restart in progress should still reopen its session;
- the dashboard has not closed 3 s after the signal, because the event loop is stuck writing to a terminal that takes no more output.

After `SIGHUP` the terminal is usually gone. Restoring it and reporting errors then fail silently, and the log file is the only trace. One-shot subcommands are ended by these signals at once: they set nothing up in the terminal, and a half-finished command is what an interruption asks for. External commands run in process groups of their own, which `Ctrl+C` in the terminal does not reach, so on `SIGINT` and `SIGTERM` a subcommand kills them before the signal takes its default effect (`end_with_commands`). It does not listen for `SIGHUP`, which would undo `nohup`.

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

Startup order in `Runtime::start`:
1. Register built-in providers (`panoptes_dash_providers::register_builtin_providers`).
2. Discover plugin executables in `<config dir>/panoptes/plugins/` (sorted by path), followed by explicit `--plugin` arguments.
3. Spawn each plugin and wait for `agent.handshake`; failed plugins become non-fatal startup warnings. A plugin claiming an `agent_id` that is already registered (a built-in provider's or an earlier plugin's) is shut down by the plugin host (`PluginHostError::AgentIdTaken`) and also reported as a warning. None of its notifications are let through: under that id they would close or replace the first adapter's sessions. From then on a `Supervisor` task per plugin looks after its process: in the dashboard it restarts a plugin that stops (`OnExit::Restart`), in one-shot subcommands it does not (`OnExit::StayStopped`).
4. Construct `DashboardEngine` and spawn `forward_notifications` to relay `plugin_rx` → `engine.ingest_sender()`.

---

## 5. Subsystem Internals

### 5.1 Dashboard Engine (`crates/panoptes-dash-core/src/engine/`)

- **`SessionStore` (`store.rs`)**:
  - Maintains `sessions` (merged display view), `verified` (provider-polled copies only), `pushed` (endpoints written by push notifications not yet observed in a poll), `reported` (in the latest successful poll of their provider), `closed_at` (when each closed session closed), `dismissed` (ignored for the remainder of the run), `arrival_seq` (monotonically increasing sequence assigned when each endpoint first enters `sessions`), `polled_links`, and `pushed_links`.
  - Within one arrival batch (`apply_polls` or `SessionsSnapshot`), new endpoints are ordered closed-before-open, then older `started_at_ms` (fallback `updated_at_ms`) before newer (tie-breaking on endpoint reversed) before assigning sequences, matching the initial screen layout. Once assigned, an endpoint keeps its arrival sequence across status/timestamp updates and close/resume until it is dismissed or let go.
  - When a `supports_poll` provider stops reporting a previously open non-pushed session, `SessionStore` retains it with `status = SessionStatus::Close`, `pid = None`, and `status_detail = Some("session closed")`.
  - **Retention (`retention.rs`)**: before each publish, the store lets go of sessions that the latest poll of their provider did not report, so a dashboard left open does not grow without end:
    - a closed session is dropped `--recent-hours` after it closed, and not before one hour, so a session that ends while the dashboard is open is still seen (and can still be resumed) with `--recent-hours 0`. It closed when the engine saw it close, or, for one first seen closed, at its `updated_at_ms`;
    - an agent keeps at most 2,000 such sessions, closed or pushed. Beyond that, the closed ones that closed first are dropped first, then the open ones that were updated longest ago. The first time this happens for an agent is logged as a warning.

    A session in the latest successful poll of its provider always stays, open or closed, and a poll that fails changes nothing. Letting go removes the session everywhere (its `verified` copy too, so sending, resuming and restarting answer `NotFound`) but, unlike dismissing it, does not hide it if it is reported or pushed again.
  - Sessions are applied even when the links of their provider fail or are late. The provider then keeps its previous links, and the problem is reported in `DashboardState::errors`.
  - Polled sessions with an empty `agent_id` inherit the adapter's `agent_id`; sessions claiming another `agent_id` are dropped and reported in `DashboardState::errors`.
  - `SessionUpsert` with `updated_at_ms == 0` is stamped with the engine's current clock (`now_ms()`).
- **Display Text (`display.rs`, on top of `display_text.rs`)**:
  - Every displayed string is stripped of terminal control codes once, as it enters the engine: polled and pushed sessions, link summaries (including `links.json`), pushed transcripts, quotas, poll errors, model names, and the receipts and failure reasons of actions. Whole escape sequences go, not only their `ESC` byte; an unterminated one loses only its introducer, so it cannot hide the text after it.
  - Polled transcripts are cleaned in `get_conversation`, on the blocking pool. Messages that are already clean are scanned but not copied: the provider, the engine and the dashboard share them (`conversation::Conversation`).
  - The same pass removes invisible characters that make text look like something else (`is_deceptive`): direction marks, embeddings, overrides and isolates (U+061C, U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069), and the zero-width U+200B, U+2060 and U+FEFF. U+200D (emoji sequences) and U+200C (spelling in Persian and several Indic scripts) are kept.
  - `agent_id` and `session_id` are never altered: a session, pushed transcript or quota whose id is longer than 512 bytes, or contains a control character or one of those invisible characters, is ignored (reported in `DashboardState::errors` when polled, logged when pushed). A plugin that declares such an `agent_id` is refused.
  - `cwd` is cleaned in `sessions` only. `verified` keeps it exactly as reported, because sessions are resumed and restarted in it. Only one longer than 8 KiB is cut, to 8 KiB: no system opens a path that long, so resuming in it is refused either way.
  - The same pass limits what each session takes, since thousands are kept: 240 characters of pending question, and 4 KiB of any other text (`clean_line`), which then ends in `…`. Entries of `metadata` are kept while they fit in 16 KiB of JSON, in the order of their keys, and are otherwise dropped whole.
- **Peer Link Store (`peer_links.rs`)**:
  - Confirmed sends with a sender endpoint (`panoptes send --from ...` / `PANOPTES_SESSION_ID` / ancestor-PID auto-detection) are wrapped in `[Panoptes Peer from <agent_id>/<session_id>]` and persisted atomically to `<config_dir>/panoptes/links.json` (through `StateFile`, guarded on Unix by `flock` on `links.json.lock`).
  - `DashboardEngine` reloads `links.json` whenever it applies poll results, off the Tokio runtime (cached by `(len, mtime_ms)`) so cross-agent links between built-in providers and plugins appear live without polling agent-specific transports.
- **Quota Polling (`quotas.rs`)**:
  - `DashboardEngine::run` spawns one background task per adapter, separate from the session polls. Each calls `AgentAdapter::poll_quota` when the engine starts, then every 30 s (`QUOTA_POLL_INTERVAL`), and hands every result to the engine as soon as it has it, so a slow provider delays only its own figures. A task waits for its check before it starts another, so a provider never has two running; ticks missed meanwhile are skipped. After a failure (an error or a panic) the task pauses for 30 s, and for twice as long after each further one in a row, up to 5 min (`retry_delay`, `QUOTA_RETRY_MAX`); a success restores the 30 s. The first retry comes at the usual time, so one failure does not make the figures count as old, and the longest pause is well below their maximum age. The engine sets no timeout, since it could not stop a check on the blocking pool: the commands of the built-in lookups have their own (3 s for the Keychain, 10 s for `curl` and `agy`). Results are published as `DashboardState::quotas`, in the order in which the adapters were registered, and shown in the TUI footer. Failures are logged at `debug` level only.
  - `QuotaBoard` holds what each provider's last successful check returned, stamped with the time (`ProviderQuota::updated_at_ms`). An empty list means that there are no quotas to show (CLI not installed, or logged out) and clears them. An error (`AdapterError::Quota`, or any other), a panic, or a check that is still running keeps the previous ones. Figures are published until they are 15 min old (`QUOTA_MAX_AGE`), and a window only until its `resets_at_ms`. The footer adds the age of figures older than 75 s (`QUOTA_STALE_AFTER`).
  - `QuotaError` never holds a token or anything read from a credential store, because it is logged: a credentials file that does not parse is reported without the JSON error, and a failed `curl` without its stderr.
  - `DashboardEngine::with_quota_polling(false)` (the CLI's `--no-quota`) leaves those tasks out, so `poll_quota` is never called: no credential is read and no lookup command runs. The one-shot subcommands use `tick_once` or no poll at all, and never look quotas up.
  - The built-in lookups are `claude/quota.rs` and `antigravity/quota.rs` in `crates/panoptes-dash-providers/src/`. Plugins have no quota method.
- **State Files (`state_file.rs`)**: `StateFile` loads and saves every JSON state file in the config directory (`links.json`, and the `panoptes-dash` stores for `groups.json`, `titles.json` and `summaries/*.json`).
  - Saves write a temporary file, `sync_all` it and rename it over the state file. The temporary file is created with mode `0600`, so an existing state file has that mode from its next save on. A backup gets it before it is renamed.
  - A file whose content cannot be used (invalid JSON, or a `version` newer than the store reads) loads as an empty store with a warning, and is not touched by loading. The next save moves it to `<file>.corrupt-<modification time in unix ms>` (with `-2`, `-3`, … if that name is taken) before writing, and is refused if it cannot. The warning names that backup.
  - A file that exists but cannot be read is never saved over: every save of that store is refused.
- **Link Merging (`links.rs`)**:
  - Collects raw links from all polled sources, pushed sources, and the persisted `PeerLinkStore`, drops self-loops and links referencing unknown sessions, treats `LinkDirection::Unknown` as `Bidirectional`, and collapses each unordered endpoint pair into a single `SessionLink` (upgrading opposite or bidirectional observations to `Bidirectional` with normalized `(low, high)` endpoints, keeping max `message_count` and `last_activity_ms`, and preserving the most recent non-empty summary). Sorted by `last_activity_ms` descending.
  - Built-in providers (`claude`, `antigravity`) share `panoptes_peers.rs` and track only panoptes-protocol transcript evidence (`panoptes send` commands and `[Panoptes Peer from ...]` envelopes), ignoring agent-specific transports (`SendMessage`, `/tmp/cc-socks`, `<cross-session-message>`, native `send_message`, `parent_conversation_id`). A message seen in both the sender's and the receiver's transcript counts once, and a text sent several times counts each time: `message_count` uses the larger of the two numbers of records. A record written twice to one Claude Code transcript (same `uuid`, or same date when it has none; same tool-use id for a send) counts, and is shown in the conversation, once.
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
- **Bounded caches** (`transcript_cache.rs`): a successful poll drops the parsed transcripts of files that are gone, and of files no poll has needed for 60 polls (sessions that left the `--recent-hours` window). Anything still in use stays parsed, and a directory that cannot be listed for a moment does not flush its part of the cache. Full conversations are kept for the 4 sessions opened last, and share their messages with the detail view.
- **Subagent accounting & pricing**: shared Claude pricing and Bedrock/Vertex model ID normalization live in `crates/panoptes-dash-providers/src/pricing.rs`.
  - **Claude Code**: folds `<session>/subagents/*.jsonl` transcripts into the parent session's cumulative tokens and `cost_usd` (each subagent turn priced at its own model, deduplicated against parent turns and gated against parent `cost-state` checkpoint timestamps) while keeping parent `context_tokens`, `context_limit_tokens`, and `model` strictly from the main chain. Exposes `subagent_count` (when > 0) and `subagent_cost_usd` (when > 0) in `metadata`, and bumps parent `updated_at_ms` with subagent activity.
  - **Antigravity**: keeps each subagent as its own session tile (never rolling child usage into the parent), treats active subagents of a live parent as live without giving them a sendable `pid`, refuses direct send/resume on subagents without their own live CLI lock, prices per-step Claude usage when every counted step uses a recognized Claude model, and exposes `subagent_count` on parent snapshots when children are present.
- **Send-time target re-verification**: passes its check to `panoptes_dash_core::terminal::deliver_message`, which runs it first, to refuse without waiting, and again immediately before typing (messages and `/model` switches alike), once no other delivery to that terminal can come in between. It re-verifies process liveness, PID ownership, and prompt readiness so keystrokes never reach a dead, recycled, or prompt-blocked process.
- **Terminal session launching**: providers with `supports_start_session: true` validate the requested working directory and invoke `panoptes_dash_core::terminal::launch_in_terminal`.
- **Resume-time re-verification**: providers with `supports_resume_session: true` re-check a closed session on disk (not reopened since the last poll, still stored, of a resumable kind, workspace still present) before launching the agent CLI's resume command through the same `launch_in_terminal`.
- **Check before stopping**: providers with `supports_restart_session: true` check everything that can refuse a restart while the session still runs (the resume checks above, except that the process about to be stopped may hold the session, plus `terminal::check_launch_in_terminal` for a usable terminal). Only then do they send `SIGTERM`, so a refused session is left running. Right before the signal they need positive evidence that the PID is still the session's own process, and refuse when `ps` or `lsof` cannot give it. For Claude Code, the process must have been running at the pid file's `startedAt` or, when that is missing, its command must be the `claude` CLI. For Antigravity, it must hold the presence lock and its command must be `agy`. Once the process has exited, the full resume-time re-verification runs again before launching.

See the module-level `//!` docs inside `crates/panoptes-dash-providers/src/` for provider-specific discovery, usage, link-parsing, and send-verification details.

### 5.3 Plugin Host (`crates/panoptes-dash-core/src/plugin_host/`)

- `discovery.rs`: scans `<config dir>/panoptes/plugins/` for executable regular files.
- `process.rs`: spawns discovered executables directly (`PluginCommand::Executable`, no shell) and spawns whitespace `--plugin` strings via `sh -c` (`PluginCommand::Shell`). Pipes `stdin`/`stdout`, sets `stderr` to `/dev/null`, and enables `kill_on_drop(true)`. `PluginProcess` performs `agent.handshake` (refusing an `agent_id` that has control or deceptive invisible characters) and ends a process with `agent.shutdown`, the end of `stdin`, and a `child.kill()` fallback. Each of the first two steps has its own timeout, so a stuck plugin cannot keep `panoptes` from quitting. Every way for a process to end also reaps it.
- `supervisor.rs`: one `Supervisor` task per plugin owns its process until it is reaped, and shares a `Connection` to the running one with the adapter. When the process exits or closes `stdout`, the task fails the calls in progress, sends the engine an empty `SessionsSnapshot` through `plugin_tx`, which closes the plugin's sessions in order with what it pushed, and starts a new process after a growing delay (`RestartPolicy`: 5 restarts in a row, after 1 to 16 s, and all of them again after a run of 60 s). The new process passes the same handshake and a push gate of its own, must report the same `agent_id` (`PluginHostError::AgentIdChanged`), and gets no capability that the first manifest did not have. Calls made while no process is running fail at once with `CallError::Stopped`, whose `PluginStopped` text also appears in `DashboardState::errors`. No call is ever repeated. `AgentAdapter::not_running` tells the engine about it, because the verified copies still say what the plugin reported before it stopped: actions on its sessions are refused with that text, not with one about their last known state, and none of them is resumed. A shutdown ends the wait for a restart, or the process being started.
- `lines.rs`: `BoundedLines` splits `stdout` into lines without ever holding more than `MAX_LINE_BYTES`. A call whose reply is too long fails with `TransportError::ReplyTooLong` when the reply starts with its `id`, and otherwise times out.
- `rpc.rs`: `RpcClient` assigns monotonically increasing `u64` request IDs, enforces per-call timeouts that cover queueing, writing and waiting for the reply, matches responses by `id`, logs/skips malformed and over-long `stdout` lines, drops late replies, and forwards the `PluginNotification`s that `push_gate.rs` admits to the bounded `plugin_tx` channel. Plugin error messages and logged lines lose their terminal control codes here.
- `push_gate.rs`: `PushGate` holds what a plugin pushes until its manifest is accepted (up to 8 MiB), then admits only notifications about that manifest's `agent_id`, and links with at least one end in it. The rest is dropped and logged, with warnings that get rarer as the count grows.
- `mod.rs`: `StdioPluginAdapter` implements `AgentAdapter`, starts the plugin (refusing an `agent_id` that is already registered) and its `Supervisor`, maps `-32601` (*Method not found*) on optional methods to empty results / `SendError::Unsupported` / `StartSessionError::Unsupported` / `ResumeSessionError::Unsupported`, forwards `agent.start_session` and `agent.resume_session` when `supports_start_session` / `supports_resume_session` are set.

### 5.4 Terminal Interaction Layer (`crates/panoptes-dash-core/src/terminal/`)

- **`CommandRunner` (`runner/`)**: every external command (`ps`, `tmux`, `osascript`, `wezterm`, `kitty`) executes via `CommandSpec` (program + argv + optional stdin + timeout, `DEFAULT_COMMAND_TIMEOUT = 10s`) with no shell interpolation. A command that overruns its timeout is killed and reaped, as is one that prints more than 32 MiB (`MAX_OUTPUT_BYTES`) on stdout or stderr (`RunError::OutputTooLarge`). `cancel_commands` kills the running ones when the process exits. Each command leads its own process group, so the processes it started are killed with it. What a command leaves running after it exits by itself, such as a terminal it launched, is neither waited for nor killed. Tests inject `FakeRunner` to verify exact argv/stdin without touching real terminals.
- **Host detection (`process.rs`, `host.rs`)**: walks the parent PID chain via `ps` to identify the outermost terminal host (`Terminal.app`, `iTerm2`, `WezTerm`, `kitty`, or macOS `.app` bundle) and whether `tmux` sits between the session and its host.
- **Backends (`backends/`)**: dedicated implementations for `tmux`, `Terminal.app`, `iTerm2`, `WezTerm`, `kitty`, generic macOS apps (`macos_app`), and fallback `tty`. The fallback tries every running AppleScript terminal and, if none works, reports the one that could not be asked (e.g. a missing Automation permission) over those that have no such tab. AppleScript backends pass untrusted values as argv rather than splicing them into script text (`osascript.rs`). tmux sessions, windows and panes are targeted by id (`$3`, `@5`, `%14`), never by name.
- **Delivery lock (`delivery_lock.rs`)**: `DeliveryLocks` holds an exclusive `flock` on one file per tty (per pid for a process without one) while `deliver.rs` verifies and types. It waits up to 30 s, then fails with `SendError::Busy` before anything is typed. The kernel releases the lock of a process that dies. If the lock cannot be taken at all (unwritable directory, no `flock`), the message is delivered without it and a warning is logged: the lock prevents a rare mix-up, it is not an access check. Waiting blocks the thread, so providers deliver on Tokio's blocking pool.
- **Session launching (`launch.rs`)**: when `LaunchCommand::anchor_pid` is set (e.g. a group's open Control Plane), attempts to co-locate the new shell as a new tab/window inside that anchor's terminal window or tmux session before falling back to the current `panoptes` process's own terminal host (`inspect_process_chain` + `detect_host_terminal`). A tmux session is addressed by its id (`tmux new-window -t '$3:'`), never by its name, which tmux could read as a window index (`0`) or as target syntax. Opens a new tab/pane/window running the provider's CLI (`tmux new-window -c <cwd> -- <program> <args…>`, `wezterm cli spawn`, `kitty @ launch --type=tab`, or iTerm2/Terminal.app `osascript` with a command line passed via `argv`, falling back to Terminal.app on macOS). iTerm2 and Terminal.app type that command line into the user's login shell, so `shell_line.rs` quotes every word to mean the same in `sh`, `bash`, `zsh` and `fish` (3.4 or later), replaces tabs (the completion key) with `"$(printf '\t')"`, and refuses any other control character except a newline (`TerminalError::UntypableCharacter`). Because macOS `Terminal.app` has no native AppleScript command to create a tab in an existing window, co-locating in `Terminal.app` uses `System Events` (`Cmd+T`) and requires the Accessibility permission for `Terminal.app` and its Automation permission for `System Events`. Without them it falls back to a new window with a notice that names the missing one, told by the AppleScript error number (`TerminalError::TabKeystroke`), never by the translated message.
- **Safety (`message.rs`)**: `sanitize_message` normalizes CRLF/CR to `\n`, strips control characters except `\n` and `\t` (preventing bracketed-paste breakout such as `ESC [201~`) and the invisible characters of `is_deceptive` (so that the agent receives what a reader of the message sees), trims trailing newlines, and caps length at `MAX_MESSAGE_CHARS = 16_000`. `ensure_sendable` blocks closed sessions and prompt-blocked sessions (`WaitingForInput` with a non-empty `status_detail`).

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
- **Layout-render separation**: `layout::update` is the sole place writing frame geometry (grid rects, selection index, scroll offsets, wrapped conversation rows) back to `App`. Of a conversation, only the messages on screen are kept wrapped; for the others, `TranscriptCache` keeps how many rows they take, and counts them again only when they, the tool toggle or the width change. `view.rs` and `tui/widgets/` are read-only and source all colors/icons from `Theme`. The terminal can be dark or light, so text uses the terminal's own foreground, and de-emphasised text a grey with the same contrast on black and on white.
- **Windowed tile grid**: a frame is laid out for every visible session, but `widgets/tile_grid.rs` draws only the tiles, cluster frames, and wires that the scroll window shows, onto a strip one tile taller than the window on each side, so partly visible tiles are cut off where the window ends. Grid coordinates are `GridRect`s (`layout/grid_rect.rs`), whose rows are `u32`: a grid can be taller than ratatui's `u16` rectangles reach.
- **Single source of truth for keys**: `tui/keymap/` defines all bindings (one table per mode, in `dashboard.rs`, `detail.rs` and `dialogs.rs`) and derives footer/tab-bar/modal key hints automatically. `tui/help.rs` derives the help overlay (`?`) from the same tables; every command has to describe itself there.
- **Single `Modal` enum, `+` tile & anchored selection**: overlays live in `state::modal::Modal` (`NewSession`, `NewTabGroup`, `AssignTabGroup`, `ConfirmHide`, `ConfirmDeleteTabGroup`, `RestartSession`, `SelectModel`, `Detail`, `Search`, `Help`, which lists the keys or the errors and holds the `Detail` it may cover; at most one active). When any registered provider declares `supports_start_session`, `scene::build_scene` appends a trailing `SceneCell::NewSession` (`widgets/new_session_tile.rs`) that participates in spatial navigation and scrolling; selection tracks `SelectionAnchor` (`Session(SessionEndpoint)` or `NewSession` in `state/selection.rs`) so background reorders never jump focus. Only the user anchors it to `NewSession`, by moving to the `+` tile. While `+` is the only tile, as on the frames before the first poll answers, nothing is anchored, and the first session is selected once there is one.
- **Search (`tui/state/search.rs`)**: the query is one more filter of `ViewOptions`, so tiles, tab counts and the whole-tab scope of the restart and model dialogs all follow it. `Modal::Search` only holds the text being typed; `widgets/search_bar.rs` shows it above the grid, with the number of matches, as long as a search is active. The `+` tile is hidden meanwhile, as the grid lists results.
- **Messages and errors**: `widgets/hint_area.rs` lays out the key hints and the current notice for the footer and the detail view. A notice that does not fit beside the pinned hints gets rows of its own above them, so `layout::update` asks for the height first. An error that lasts (a provider's, or a startup warning) always gets one row. Failures, and provider errors once they are over, go to `state/error_log.rs` (each text once, the latest 50), which `e` lists. A provider that is still loading (`engine::is_loading_message`) is only named in the footer.
- **Cluster Graph Rendering (`tui/layout/graph/`)**: connected clusters are laid out via a Sugiyama-style pipeline (`edges` → `layering` → `crossing` minimization → `placement` & `tracks` → `routing` and `ports`) using orthogonal Unicode box-drawing characters and message-count badges. The layout is computed for the whole cluster on every frame, but `draw` puts only the rows that the frame shows onto a `wire_canvas`: in a cluster of hundreds of sessions, a wire can run past hundreds of tiles. Tile layers and positions are a pure function of member order, canonicalized undirected edges, and width (independent of link direction, link activity, status, and timestamps), while arrows still render each link's direction.
- **Tab Groups vs. Clusters**: user-created tabs (`TabGroupStore` in `crates/panoptes-dash/src/tab_groups.rs`, persisted to `groups.json` through `StateFile`) organize tiles independently of engine-detected communication *clusters* (`DashboardState::groups`). Each tab group may also designate a control-plane session (launched from `NewTabGroupModal` with a coordinator prompt from `crates/panoptes-dash/src/control_plane.rs` and marked `[★ <group>]`); new sessions started inside that group tab automatically receive registration instructions referencing its control plane. Control planes persist a concise single-line status summary per group (`GroupSummaryStore` in `crates/panoptes-dash/src/group_summaries.rs`, written atomically under `<config_dir>/panoptes/summaries/` via `panoptes summary set|get|clear`) which the dashboard reloads in the background and displays in `SummaryBar` directly above the tile grid.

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
- **One outgoing request, the quota check**: the running dashboard looks up the remaining account quotas when it starts, then every 30 s, or less often (at most 5 min apart) while the lookup fails. The one-shot subcommands never do. `--no-quota` turns the check off: no credential is read and neither command below runs.
  - **Claude Code** (only if `claude` is on `PATH`): reads the OAuth access token from `<claude_dir>/.credentials.json` or, on macOS when that file cannot be read, from the `Claude Code-credentials` Keychain item (through `security find-generic-password`). It then runs `curl` for a single GET of `https://api.anthropic.com/api/oauth/usage`. The request carries the token and two fixed headers (`anthropic-beta: oauth-2025-04-20` and `User-Agent: panoptes/<version>`), and nothing about the user's sessions. The token goes to `curl` over stdin (`-K -`), never in argv, and is never logged or written to disk. `curl` runs with `-q`, so the user's `~/.curlrc` cannot change how the token is handled; proxy environment variables such as `HTTPS_PROXY` still apply. Without a token, or with an expired one, no request is made.
  - **Antigravity**: runs `agy usage --json`. `agy` does its own lookup and may contact its own service; `panoptes` passes it nothing else.
  - `panoptes` makes no other network request itself. The agent CLIs it runs on the user's behalf (starting or resuming a session, or `agy models` to list models) and plugins do their own networking.
- **No unverified terminal injection**: messages sent via the TUI or CLI only reach sessions reported by a `supports_send_message` provider's own poll. Pushed sessions are display-only, and plugin sessions are never typed into by the core. Session launches validate working directories against control characters, sanitize prompts, and route strictly through providers declaring `supports_start_session`.
- **No commands by message**: `panoptes send` refuses a message that the session would run as a shell or slash command, unless `--allow-command` is given (see [3.2](#32-verified-message-delivery--trust-policy)).
- **Plugins speak for themselves only**: a plugin cannot add, close or replace the sessions or transcripts of a built-in provider or of another plugin. Its notifications must be about its own `agent_id`, sessions it reports under another one when polled are ignored, and a plugin that claims a registered `agent_id` is refused. A restarted plugin keeps its `agent_id` and gains no capabilities (see [5.3](#53-plugin-host-cratespanoptes-dash-coresrcplugin_host)).
- **Verified resumes**: only closed sessions reported by a `supports_resume_session` provider's own poll can be resumed, through that provider, which re-checks the session on disk before launching anything. Pushed sessions are never resumed.
- **Restarts never lose a session to a refusal**: the same rules apply to restarts through a `supports_restart_session` provider, which stops a live process only after checking that the session can be reopened, and only with proof that the PID still belongs to the session.
- **No terminal control codes from content**: transcripts, plugins and external commands are untrusted text, so no C0 control (`ESC` included), DEL or C1 control from them reaches the terminal; only newlines and tabs keep their meaning in multi-line text. The engine cleans displayed text and refuses ids with control characters (see [5.1](#51-dashboard-engine-cratespanoptes-dash-coresrcengine)). As a second barrier, the CLI cleans everything it prints (text, warnings and errors), `--json` output escapes DEL and C1 as `\u00XX`, and the TUI blanks any control character left in a rendered frame (`widgets/control_guard.rs`).
- **No disguised text from content**: the same places remove, refuse or escape the invisible characters that reorder text or hide between its letters (right-to-left overrides, zero-width spaces and others), so a command or a name reads as what it is.
- **Private files**: on Unix, everything `panoptes` creates (state files, their backups, lock files, the log file, and the directories for them) is created through `private_files.rs` with mode `0600`, or `0700` for directories. The mode is set at creation, so there is no moment in which another account can open them. Directories that already exist are left as they are.
- **No code from the current directory**: when the `sqlite3` command is missing or fails, the Antigravity provider reads the conversation index with `python3 -I`. Isolated mode keeps Python from importing a `json.py` found in the directory `panoptes` was started from.
- **PID & prompt safety**: built-in providers re-verify process liveness, PID ownership (against PID reuse), and prompt status before typing `SanitizedMessage` without stealing focus. They do so while they hold the terminal's delivery lock, so a message that waited for another one is checked against the session as that one left it. Evidence that exists but cannot be read is a refusal (`SendError::Unverified`): the Antigravity provider types nothing into a session, and restarts none, whose `conversation_summaries.db` or transcript cannot be read. It waits up to a second for `agy` to release the database (polls wait 100 ms).

### Platform Runtime Files

| File | macOS | Linux | Windows |
|---|---|---|---|
| **Auto-discovered plugins** | `~/Library/Application Support/panoptes/plugins/` | `$XDG_CONFIG_HOME/panoptes/plugins/` (else `~/.config/panoptes/plugins/`) | `%APPDATA%\panoptes\plugins\` |
| **TUI tab groups** | `~/Library/Application Support/panoptes/groups.json` | `$XDG_CONFIG_HOME/panoptes/groups.json` (else `~/.config/panoptes/groups.json`) | `%APPDATA%\panoptes\groups.json` |
| **Damaged state files, kept by the next save** | `<state file>.corrupt-<unix ms>` | same | same |
| **Delivery locks** (empty files, one per terminal, kept) | `~/Library/Caches/panoptes/locks/` | `$XDG_STATE_HOME/panoptes/locks/` (else `~/.local/state/panoptes/locks/`) | none |
| **Dashboard default log** | `~/Library/Caches/panoptes/panoptes.log` | `$XDG_STATE_HOME/panoptes/panoptes.log` (else `~/.local/state/panoptes/panoptes.log`) | `%LOCALAPPDATA%\panoptes\panoptes.log` |

### Logging (`crates/panoptes-dash/src/bootstrap/logging.rs`)

- **Destination**: `--log-file <path>` when passed; otherwise the interactive dashboard appends to `panoptes.log` in the per-user state directory (because the TUI owns the terminal), while `list`, `show`, `send`, `start`, and `resume` log to `stderr`.
- **Filter level**: `PANOPTES_LOG`, falling back to `RUST_LOG` (`tracing-subscriber` `EnvFilter` directive syntax, e.g. `debug` or `panoptes_dash_core=debug,info`). Defaults to `info` for log files and `warn` for `stderr`.
- **Properties**: log files are created with mode `0600` on Unix, appended to without rotation, and contain no ANSI color codes. Invalid filters fall back to the default level and unwritable log paths disable logging cleanly — both surface as startup warnings rather than aborting execution. Message contents sent to sessions are never logged.
- **Panics**: while the dashboard is shown, a panic in a background task is logged as an `ERROR` with its message, location and thread, plus a backtrace if `RUST_BACKTRACE` asks for one. Such a message is written by the code that failed and may quote the data it was processing.
