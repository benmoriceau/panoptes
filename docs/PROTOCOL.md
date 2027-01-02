# `panoptes` Integration Protocol (`0.1.0`)

This specification defines the wire contract between `panoptes` and external integrations (`panoptes-dash-protocol`, `PROTOCOL_VERSION = "0.1.0"`).

The one transport is the **stdio JSON-RPC 2.0 plugin protocol**: `panoptes` spawns an external executable and exchanges newline-delimited JSON-RPC 2.0 messages over `stdin`/`stdout`. The same canonical data model is what the CLI prints with `--json` (`list`, `show`, `send`, `start`, `resume`). `panoptes` runs no network server.

For internal system architecture and how components communicate inside `panoptes`, see [`ARCHITECTURE.md`](ARCHITECTURE.md).

---

## 1. Versioning & Compatibility Rules

- **Protocol version**: `"0.1.0"` (`panoptes_dash_protocol::PROTOCOL_VERSION`).
- **Additive evolution**: within a protocol version, existing serialized field names and meanings are never renamed or removed; new fields are optional (`Option` or `#[serde(default)]`) so older plugins and clients continue to parse.
- **Forward-compatible enums**: `SessionStatus`, `WaitingKind`, `LinkDirection`, and `MessageRole` are `#[non_exhaustive]`. Any unrecognized wire string decodes to `"unknown"` (`#[serde(other)]`) rather than failing an entire snapshot or transcript.
- **Breaking changes**: incompatible wire changes bump `PROTOCOL_VERSION` and are documented here.

---

## 2. Canonical Data Model

Every type below is defined in [`crates/panoptes-dash-protocol/src/lib.rs`](../crates/panoptes-dash-protocol/src/lib.rs).

Displayed strings may contain anything, but the core removes terminal escape sequences and control characters from them. Newlines and tabs are kept in `ConversationMessage::content` and become spaces in one-line fields such as `title`. Identifiers are never altered, so they must not contain control characters: a plugin whose `agent_id` does is refused at the handshake, and sessions and transcripts whose `agent_id` or `session_id` does are ignored.

The core also shortens these names to 128 characters (`MAX_TITLE_CHARS`), ending a cut one with `…`: `SessionSnapshot.title`, `agent_display_name` and `peer_name`, `ProviderManifest.display_name`, `ProviderQuota.label`, `ModelOption.display_name` and `ConversationMessage.label`. Identifiers are not shortened.

### 2.1 `ProviderManifest`

Identifies an agent provider (returned by `agent.handshake`, and listed in `DashboardState::providers`).

| Field | Type | Required / Default | Description |
|---|---|---|---|
| `agent_id` | `string` | Required | Stable provider identifier (e.g. `"opencode"`, `"codex-cli"`). Sessions carry the same `agent_id`. Must be unique: a plugin claiming an id already used by a built-in provider or by an earlier plugin is shut down after its handshake and reported as a startup warning, and nothing it pushed is used. |
| `display_name` | `string` | Required | Human-readable agent name shown in the dashboard. |
| `protocol_version` | `string` | Required | Protocol version spoken by the provider (currently `"0.1.0"`). |
| `supports_poll` | `bool` | Optional (`true`) | Core may call `agent.list_sessions`, `agent.list_links`, and `agent.get_conversation`. |
| `supports_push` | `bool` | Optional (`false`) | Provider emits asynchronous push notifications. |
| `supports_send_message` | `bool` | Optional (`false`) | Provider implements `agent.send_message`. Core never sends messages to a provider that leaves this `false`. Factories need this flag and `supports_start_session`. |
| `supports_start_session` | `bool` | Optional (`false`) | Provider implements `agent.start_session`. Dashboard only offers providers with this flag in the `+` "Start New Session" picker. |
| `supports_resume_session` | `bool` | Optional (`false`) | Provider implements `agent.resume_session`. Dashboard only resumes closed sessions of providers with this flag (`s` on a closed tile, `panoptes resume`). |
| `supports_restart_session` | `bool` | Optional (`false`) | Provider implements `agent.restart_session`. Dashboard only restarts sessions of providers with this flag (`R`, `panoptes restart`). |
| `supports_model_selection` | `bool` | Optional (`false`) | Provider implements `agent.set_model`, and optionally `agent.list_models`. |
| `supports_set_title` | `bool` | Optional (`false`) | Provider implements `agent.set_title` to update a session's concise functional title (max 5 words and 128 characters). |
| `supports_subagent_block` | `bool` | Optional (`false`) | The agent itself enforces `allow_subagents: false` of `agent.start_session`. Without it, users are warned that sub-agents are off only by a rule in the prompt. |

### 2.2 `SessionStatus`

Canonical lowercase status strings displayed on tiles and returned by the API.

| Canonical Wire Value | Accepted Deserialization Aliases | `is_open()` | Meaning |
|---|---|---|---|
| `"waiting for input"` | `"waiting_for_input"`, `"waiting"` | `true` | Blocked on user confirmation, permission prompt, or input. |
| `"working"` | `"busy"`, `"running"` | `true` | Actively generating or running tools, or waiting for a command to finish (`waiting_kind`, [2.2.1](#221-waitingkind)). |
| `"idle"` | — | `true` | Open, not currently running a turn. |
| `"close"` | `"closed"` | `false` | Session has ended. |
| `"unknown"` | *any unrecognized string* | `true` | Unrecognized status from a newer provider; counts toward `total` only. |

Urgency order: `waiting for input` < `working` < `idle` < `close` < `unknown`.

#### 2.2.1 `WaitingKind`

`SessionSnapshot.waiting_kind` says what a session waits on. It refines `status` and never replaces it.

| Wire Value | Only with `status` | Meaning |
|---|---|---|
| `"command"` | `"working"` | Waiting for a shell command to finish; the user has nothing to do. |
| `"approval"` | `"waiting for input"` | Reserved: waiting for the user to approve a tool call, plan or permission prompt. |
| `"choice"` | `"waiting for input"` | Reserved: waiting for the user to answer a question or choose an option. |
| `"unknown"` | none | Fallback for a value from a newer provider. |

Only `"command"` is used so far: no built-in provider sets `"approval"` or `"choice"`, and `panoptes` shows nothing different for them. The engine clears any other combination of the two fields, `"unknown"` included, on polled and pushed sessions, and clears `waiting_kind` when a session closes. It is for display only: a `"working"` session with `"command"` is sent messages like any other working session, and whether a send is refused still depends on `status` and `status_detail`.

`panoptes` shows a working session with `"command"` as `waiting on command` (`SessionSnapshot::status_label`). That is a label, not a `status` value.

Adding the field did not change `PROTOCOL_VERSION`: it is optional on the wire. Rust code that builds `SessionSnapshot` or `StatusCounts` field by field must add `waiting_kind` or `waiting_on_command`.

### 2.3 `SessionSnapshot`

Normalized snapshot of a single coding-agent session. Only `session_id`, `agent_id`, `agent_display_name`, `title`, `status`, and `updated_at_ms` are required on the wire; unset optional fields are omitted when serialized.

| Field | Type | Required / Default | Description |
|---|---|---|---|
| `session_id` | `string` | Required | Unique session identifier within its `agent_id`. |
| `agent_id` | `string` | Required | Owning provider's `agent_id`. |
| `agent_display_name` | `string` | Required | Human-readable provider name shown on the tile. |
| `title` | `string` | Required | Short summary of what the session is doing. See [Section 2.3.1](#231-session-title-resolution) for orchestrator worker-registration rules. |
| `status` | `SessionStatus` | Required | Current canonical status. |
| `status_detail` | `string?` | Optional (`null`, omitted) | Extra status context (e.g. `"permission prompt"`, `"shell command"`). |
| `waiting_kind` | `WaitingKind?` | Optional (`null`, omitted) | What the session waits on, e.g. `"command"`. See [Section 2.2.1](#221-waitingkind). |
| `pending_question` | `string?` | Optional (`null`, omitted) | Pending question the coding agent asked the user (via a question tool or a plain-text reply without requiring tool output). See [Section 2.3.2](#232-pending-questions). |
| `cwd` | `string?` | Optional (`null`, omitted) | Session working directory. |
| `pid` | `u32?` | Optional (`null`, omitted) | Process ID for display (`null`/omitted when closed). |
| `started_at_ms` | `u64?` | Optional (`null`, omitted) | Session start timestamp (Unix epoch milliseconds). Without it, `panoptes factory whoami` finds a session of a new factory only once the session has joined it. |
| `updated_at_ms` | `u64` | Required | Last activity timestamp (Unix epoch milliseconds). On `agent.session_upsert`, `0` is stamped with the engine's current time. |
| `peer_name` | `string?` | Optional (`null`, omitted) | Handle other sessions use to address this session in peer messages. |
| `group_id` | `string?` | Optional (`null`, omitted) | Communication cluster ID assigned by the dashboard engine (`"cluster:<agent_id>/<session_id>"`). Overwritten on publish. |
| `usage` | `SessionUsage?` | Optional (`null`, omitted) | Context size, cumulative token usage, model, effort level, and estimated USD cost. |
| `metadata` | `map<string, any>` | Optional (`{}`, omitted when empty) | Free-form provider-specific fields (e.g. `kind`, `entrypoint`, `version`, `git_branch`). |

#### 2.3.1 Session Title Resolution

Every provider (built-in or 3rd-party plugin) populates `SessionSnapshot.title` using the shared protocol rules in `panoptes_dash_protocol::title`:

- **Explicit functional titles (`agent.set_title` / `panoptes title set`)**: Coding agents (especially orchestrator workers once they know their task) and users can set a concise functional role title of at most 5 words and 128 characters (`MAX_TITLE_WORDS = 5`, `MAX_TITLE_CHARS = 128`; `validate_session_title` refuses a longer one). A longer title saved in `titles.json` by an earlier version is shortened when it is loaded. Providers with `supports_set_title: true` receive `agent.set_title` (`SetTitleParams { session_id, title }` → `SetTitleResult { ok, detail }`); `panoptes` also persists overrides atomically in `<config_dir>/panoptes/titles.json` so every coding agent gets live functional titles.
- **Worker registration marker**: When `panoptes` launches a worker session inside a tab group that has a Control Plane (orchestrator), the initial prompt includes a line starting with `[Group Control Plane]` (`WORKER_REGISTRATION_PREFIX`).
- **Worker sessions (not the Control Plane itself)**: When a session's first user prompt contains `[Group Control Plane]`, the coding agent's auto-generated title from that first prompt (e.g. `"Register with panoptes control plane"`) **must not** be used as the tile title. Instead:
  1. Explicit titles (from `panoptes title set` / `agent.set_title` or `/rename`) win when present.
  2. Otherwise, the fallback title comes from the first non-registration human prompt — the **second prompt** when the worker was started with only the registration block, or the human text preceding `[Group Control Plane]` when a task prompt was supplied at launch — with common conversational lead-in filler stripped and capped at 5 words (`MAX_TITLE_WORDS`).
  3. Before any human prompt exists, fall back to the working directory basename, then `"Untitled session"`.
- **Normal sessions & Control Plane sessions**: Follow the provider's normal precedence (explicit rename → auto/AI title → prompt → fallback → `cwd` basename → `"Untitled session"`).
- Rust plugins can call `panoptes_dash_protocol::title::resolve_session_title` directly. As a safety net, the dashboard engine also strips any leaked `[Group Control Plane]` text from `SessionSnapshot.title`.

#### 2.3.2 Pending Questions

Coding agents sometimes ask the user a question in plain text at the end of a turn without calling a blocking tool or requiring a tool output, which would otherwise leave the session appearing `"idle"`.

- Providers (built-in or 3rd-party) populate `SessionSnapshot.pending_question` (at most `240` characters, `MAX_QUESTION_CHARS`) for both explicit question tools (`ask_question`, `AskUserQuestion`) and plain-text trailing questions extracted via `panoptes_dash_protocol::question::extract_pending_question`.
- The dashboard engine normalizes `pending_question` on every polled and pushed session (`normalize_snapshot_question`): blank strings are dropped, closed sessions clear `pending_question`, and an `"idle"` session with a non-empty `pending_question` is promoted to `"waiting for input"`.
- **Blocking vs. answerable**: a blocking interactive dialog/widget sets both `status: "waiting for input"` and a non-empty `status_detail` (e.g. `"question prompt"`, `"permission prompt"`), which causes `send_message` to refuse accidental typing. A plain-text question at the normal prompt sets `status: "waiting for input"`, `status_detail: null`, and `pending_question: "<question>"`, so the dashboard flags the session for attention while still allowing the user to reply directly via `send_message` or the TUI composer.

### 2.4 `SessionUsage`

| Field | Type | Required / Default | Description |
|---|---|---|---|
| `context_tokens` | `u64?` | Optional (`null`, omitted) | Tokens currently occupying the context window. |
| `context_limit_tokens` | `u64?` | Optional (`null`, omitted) | Context window limit for the active model (e.g. `200000` or `1000000`). |
| `total_tokens` | `u64` | Required | Total cumulative tokens across the session. |
| `input_tokens` | `u64` | Optional (`0`) | Cumulative uncached input tokens. |
| `output_tokens` | `u64` | Optional (`0`) | Cumulative output tokens. |
| `cache_read_tokens` | `u64` | Optional (`0`) | Cumulative prompt-cache read tokens. |
| `cache_creation_tokens` | `u64` | Optional (`0`) | Cumulative prompt-cache write tokens. |
| `cost_usd` | `f64?` | Optional (`null`, omitted) | Estimated session spend in US dollars. |
| `model` | `string?` | Optional (`null`, omitted) | Model identifier used for the session. |
| `effort` | `string?` | Optional (`null`, omitted) | Reasoning effort level reported for that model, in the provider's own words (e.g. `"high"`). The dashboard keeps it only if, once trimmed, it is 1 to 32 ASCII letters, digits, `.`, `_` or `-`, not starting with `-`; otherwise it is dropped and the rest of the usage is kept. |

`effort` was added without a protocol version change: a plugin that does not report it still parses.

### 2.5 `SessionEndpoint`, `SessionLink`, and `SessionGroup`

Sessions are always identified globally by a `SessionEndpoint` (`agent_id` + `session_id`), never by `session_id` alone.

- **`SessionEndpoint`**: `{ "agent_id": string, "session_id": string }`
- **`LinkDirection`**: `"bidirectional"`, `"source_to_target"`, or `"unknown"` (fallback for unrecognized strings; rendered as undirected/bidirectional by the engine).
- **`SessionLink`**:

| Field | Type | Required / Default | Description |
|---|---|---|---|
| `source` | `SessionEndpoint` | Required | Sending (or first-sending) session. |
| `target` | `SessionEndpoint` | Required | Receiving session. |
| `direction` | `LinkDirection` | Required | Observed message flow direction. |
| `message_count` | `usize` | Required | Total messages observed across this pair. |
| `last_message_summary` | `string?` | Optional (`null`, omitted) | Short summary of the most recent message. |
| `last_activity_ms` | `u64` | Required | Timestamp of most recent message (Unix epoch ms). |

- **`SessionGroup`** (connected cluster of 2+ linked sessions, computed by the dashboard engine):

| Field | Type | Description |
|---|---|---|
| `group_id` | `string` | Stable cluster identifier: `"cluster:<smallest.agent_id>/<smallest.session_id>"`. |
| `members` | `SessionEndpoint[]` | Cluster members, ordered by arrival sequence ascending (oldest first, tie-breaking by endpoint). |
| `links` | `SessionLink[]` | Merged links within this cluster. |
| `last_activity_ms` | `u64` | Most recent `last_activity_ms` among cluster links. |

### 2.6 `DashboardState` & `StatusCounts`

Full snapshot printed by `panoptes list --json` and shown by the TUI.

```json
{
  "generated_at_ms": 1796253258000,
  "sessions": [],
  "counts": {
    "total": 0,
    "waiting_for_input": 0,
    "working": 0,
    "waiting_on_command": 0,
    "idle": 0,
    "close": 0
  },
  "providers": [],
  "links": [],
  "groups": []
}
```

- `links` and `groups` default to `[]` if omitted on older payloads.
- `counts.waiting_on_command` counts the `"working"` sessions whose `waiting_kind` is `"command"`. They are part of `counts.working` too. It defaults to `0` on older payloads.
- `quotas` and `quotas_updated_at_ms` are set only while the dashboard runs, so `list --json` omits them. `ProviderQuota` is `{ "agent_id": string, "label": string, "session"?: QuotaWindow, "weekly"?: QuotaWindow, "updated_at_ms"?: u64 }` and `QuotaWindow` is `{ "remaining_percent": f64, "resets_at_ms"?: u64 }`. `updated_at_ms` is when that provider's figures were read; `quotas_updated_at_ms` is the latest of them.
- `errors` (`string[]`) is omitted when empty; when present, contains one entry per failing provider/poll error or startup warning. `"<agent_id>: still loading sessions"` means that the provider has not answered yet, so its sessions may be missing or out of date.
- `counts.total` counts all sessions including `"unknown"` statuses (which have no dedicated counter field).

### 2.7 `SessionConversation`, `ConversationMessage`, and `MessageRole`

- **`MessageRole`**: `"user"`, `"assistant"`, `"tool"`, `"peer"`, `"system"`, or `"unknown"` (fallback).
- **`ConversationMessage`**: `{ "role": MessageRole, "content": string, "timestamp_ms"?: u64, "label"?: string }` (`timestamp_ms` and `label` omitted when `null`).
- **`SessionConversation`**: `{ "agent_id": string, "session_id": string, "messages": ConversationMessage[] }`.

### 2.8 `SendMessageParams` and `SendMessageResult`

All cross-session communication flows strictly through the `panoptes` protocol (`panoptes_dash_protocol::peer`):

- **`SendMessageParams`** (wire params for `agent.send_message`):
  - `session_id` (`string`): target session ID.
  - `message` (`string`): sanitized text. When `from` is set, the core wraps it in the canonical envelope `[Panoptes Peer from <agent_id>/<session_id>] <message>` (newline after `]` for multiline bodies).
  - `from` (`SessionEndpoint?`, optional, omitted when `null`): sending session endpoint. When present and delivery succeeds (`ok: true`), the core records the directed link in `<config_dir>/panoptes/links.json` so cross-agent links (e.g. Claude Code ↔ Antigravity ↔ plugins) appear live across all dashboard surfaces.
- Agent-specific peer messaging transports (such as Claude Code `SendMessage` / `/tmp/cc-socks` / `<cross-session-message>` or Antigravity `send_message` / `parent_conversation_id`) are **not** tracked as peer links. Providers reconstruct transcript peer activity solely from `[Panoptes Peer from ...]` inbound envelopes and `panoptes send` shell commands (`panoptes_dash_protocol::peer::parse_panoptes_send_command`).
- Self-sends (`from == target`) are refused.

Returned by `agent.send_message` and printed by `panoptes send --json`:

```json
{
  "ok": true,
  "delivery": "tmux %3"
}
```

- `ok` (`bool`): whether delivery succeeded.
- `delivery` (`string?`, omitted when `null`): human-readable delivery description (or failure reason when `ok` is `false`).

### 2.9 `StartSessionParams` and `StartSessionResult`

Used by `agent.start_session` and `panoptes start` (`--json` prints the result).

- **`StartSessionParams`**:

```json
{
  "cwd": "/path/to/repo",
  "prompt": "Add unit tests for the new endpoint",
  "model": "opus",
  "effort": "high",
  "title": "Backend API",
  "allow_subagents": false,
  "context_files": ["/docs/api.md"]
}
```

  - `cwd` (`string?`, optional, omitted when `null`): working directory for the new session. Must not contain control characters; blank strings normalize to `null` (provider default).
  - `prompt` (`string?`, optional, omitted when `null`): initial prompt to pass when starting the session. Blank strings normalize to `null`; non-empty prompts are sanitized with the same rules as `agent.send_message` (max `16_000` chars).
  - `model` (`string?`, optional, omitted when `null`): model identifier or alias to launch with, at most `128` characters, without whitespace or control characters and not starting with `-`. Blank strings normalize to `null` (provider default).
  - `effort` (`string?`, optional, omitted when `null`): effort level for that model, in the provider's own words (see [2.11](#211-model-selection-and-session-restarts)). The core checks only its form: 1 to 32 ASCII letters, digits, `.`, `_` or `-`, not starting with `-`. The provider decides whether the model accepts the level, and what a level without a `model` means (the Antigravity provider refuses it).
  - `title` (`string?`, optional, omitted when `null`): display name / tile title to pass when starting the session (for Claude Code, `--name=<title>`; for Antigravity, which has no such option, a first prompt line `[Panoptes Title] <title>` that `panoptes` reads back, so it needs a prompt). At most `128` characters (a longer one is refused before the provider is called) and no control characters; blank strings normalize to `null`.
  - `allow_subagents` (`bool?`, optional, omitted when `null`): enables (`true`) or disables (`false`) sub-agents in the launched session (for Claude Code, `false` passes `--disallowed-tools=Agent,Task`; Antigravity cannot block them, so `false` only adds a rule to the prompt).
  - `context_files` (`string[]`, optional, omitted when empty): file paths attached to the session as extra context (for Claude Code and Antigravity, deduplicated `--add-dir=<parent_dir>` flags excluding `cwd`; paths that do not exist are left out). Must not contain control characters.

- **`StartSessionResult`**:

```json
{
  "ok": true,
  "session_id": "custom-004",
  "launch": "tmux main:2"
}
```

  - `ok` (`bool`): whether launching the session succeeded.
  - `session_id` (`string?`, omitted when `null`): identifier of the new session if already known at launch time (terminal-spawned built-in sessions omit this and appear on the next poll).
  - `launch` (`string?`, omitted when `null`): human-readable launch description (or failure reason when `ok` is `false`).

### 2.10 `ResumeSessionParams` and `ResumeSessionResult`

Used by `agent.resume_session` and `panoptes resume` (`--json` prints the result).

- **`ResumeSessionParams`**: `{ "session_id": string, "model"?: string, "effort"?: string, "allow_subagents"?: bool, "context_files"?: string[] }`: the closed session to reopen, and optionally the model and effort level to reopen it with (same rules as in `StartSessionParams`). For a session of a factory, `allow_subagents` and `context_files` are always what the factory sets for it now, since an agent may not restore them. If the user picked no model, `effort` comes without a `model`: it belongs to the model the factory launched the session with, so apply it to the model the session already has.
- **`ResumeSessionResult`**:

```json
{
  "ok": true,
  "launch": "iTerm2 tab"
}
```

  - `ok` (`bool`): whether the session was reopened.
  - `launch` (`string?`, omitted when `null`): human-readable launch description (or failure reason when `ok` is `false`).

### 2.11 Model Selection and Session Restarts

- **`ModelOption`** (listed by `agent.list_models` as `{"models": ModelOption[]}`):

```json
{
  "id": "opus",
  "display_name": "Opus (latest)",
  "effort_levels": ["low", "medium", "high"]
}
```

  - `id` (`string`): identifier or alias to pass back as `model`.
  - `display_name` (`string?`, omitted when `null`): human-readable label.
  - `effort_levels` (`string[]`, omitted when empty): the effort levels this model accepts, lowest to highest, in the provider's own words. Empty means that its effort cannot be chosen. `panoptes` defines no scale of its own: it shows these names and hands the chosen one back as `effort`. Levels that break the form rules of `effort` are not shown.

- **`RestartSessionParams`**: the same fields as `ResumeSessionParams`. The result, `RestartSessionResult`, has the same fields as `ResumeSessionResult`.
- **`SetModelParams`**: `{ "session_id": string, "model": string, "effort"?: string }`: the open session to switch to another model.
- **`SetModelResult`**: `{ "ok": bool, "detail"?: string }`: whether the change was delivered, and how (or why it failed).

`effort` was added without a protocol version change: a plugin that does not know the field ignores it and runs at its own default level. Plugins that list no `effort_levels` are never offered one in the dashboard.

---

## 3. Stdio JSON-RPC 2.0 Plugin Protocol

### 3.1 Plugin Discovery & Invocation

`panoptes` starts stdio plugins from two sources at launch:

1. **Auto-discovery**: every executable regular file directly inside `<config dir>/panoptes/plugins/` (sorted by path, no directory recursion) is executed **directly** with no shell and no arguments, so paths containing spaces work:

   | Platform | Plugin Directory |
   |---|---|
   | macOS | `~/Library/Application Support/panoptes/plugins/` |
   | Linux | `$XDG_CONFIG_HOME/panoptes/plugins/` (default `~/.config/panoptes/plugins/`) |
   | Windows | `%APPDATA%\panoptes\plugins\` |

2. **`--plugin <value>`** (repeatable, started after auto-discovered plugins):
   - If `<value>` names an existing file or contains no whitespace, it is executed directly (looked up on `PATH` if a bare name).
   - Any other `<value>` containing whitespace is run as a command line via `sh -c "<value>"` (e.g. `--plugin "node ./my-plugin.js --verbose"`).

Plugins that fail to spawn or fail `agent.handshake` produce a startup warning and do not abort `panoptes`.

### 3.2 Transport, Framing & Envelopes

- **Streams**: `stdin` (core → plugin) and `stdout` (plugin → core). The plugin's `stderr` is redirected to `/dev/null` so plugin logs never corrupt TUI raw mode; plugins must log to `stderr` or a file, never `stdout`.
- **Framing**: UTF-8, newline-delimited JSON (`\n`-terminated, one JSON object per line). A line from the plugin may be at most 64 MiB long, newline excluded; see [Section 3.6](#36-error-codes--host-resilience).
- **Blank lines & notifications**: blank lines are ignored; JSON-RPC notifications sent to a plugin (messages without `id` and with string `method`) must not be answered. Batch arrays are not supported (`-32600`).

#### Request (`JsonRpcRequest`, Core → Plugin)

```json
{"jsonrpc":"2.0","id":1,"method":"agent.list_sessions","params":{"recent_hours":24}}
```

- `id` is an unsigned integer (`u64`), echoed in the plugin's response.
- `params` is omitted when the method takes no parameters.

#### Response (`JsonRpcResponse`, Plugin → Core)

Success:
```json
{"jsonrpc":"2.0","id":1,"result":{"sessions":[]}}
```

Error (`JsonRpcError` with optional `data`):
```json
{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"Method not found"}}
```

- Exactly one of `result` or `error` must be set.
- `id` is `null` only for `-32700` (Parse error) or `-32600` (Invalid Request) when the request `id` could not be read.

#### Push Notification (`JsonRpcNotificationEnvelope`, Plugin → Core)

```json
{"jsonrpc":"2.0","method":"agent.session_remove","params":{"agent_id":"my-agent","session_id":"s-1"}}
```

Notifications carry no `id` and expect no reply.

### 3.3 Plugin Lifecycle & Timeouts

```mermaid
sequenceDiagram
    participant Core as "Plugin Host (StdioPluginAdapter)"
    participant Plug as "Plugin Process (stdin/stdout)"

    Core->>Plug: "spawn process (stderr -> /dev/null)"
    Core->>Plug: "agent.handshake (id: 1)"
    Plug-->>Core: "ProviderManifest (within 3s)"

    loop Every poll interval (if supports_poll == true)
        Core->>Plug: "agent.list_sessions {recent_hours} (800ms timeout)"
        Plug-->>Core: "{sessions: [...]}"
        Core->>Plug: "agent.list_links (800ms timeout)"
        Plug-->>Core: "{links: [...]}"
    end

    par Async pushes (if supports_push == true)
        Plug-->>Core: "agent.session_upsert / sessions_snapshot / ..."
    and On-demand actions
        Core->>Plug: "agent.get_conversation {session_id} (1.5s timeout)"
        Plug-->>Core: "{conversation: ...}"
        Core->>Plug: "agent.send_message {session_id, message} (3s timeout)"
        Plug-->>Core: "{ok: true, delivery: ...}"
        Core->>Plug: "agent.start_session {cwd?, prompt?, model?, effort?, ...} (5s timeout)"
        Plug-->>Core: "{ok: true, session_id?: ..., launch?: ...}"
        Core->>Plug: "agent.resume_session {session_id, model?, effort?, ...} (5s timeout)"
        Plug-->>Core: "{ok: true, launch?: ...}"
        Core->>Plug: "agent.restart_session {session_id, model?, effort?, ...} (5s timeout)"
        Plug-->>Core: "{ok: true, launch?: ...}"
        Core->>Plug: "agent.set_model {session_id, model, effort?} (3s timeout)"
        Plug-->>Core: "{ok: true, detail?: ...}"
        Core->>Plug: "agent.set_title {session_id, title} (3s timeout)"
        Plug-->>Core: "{ok: true, detail?: ...}"
    end

    Core->>Plug: "agent.shutdown (250ms timeout)"
    Plug-->>Core: "{ok: true}"
    Core->>Plug: "end of stdin"
    Note over Plug: "Plugin exits (250ms wait before SIGKILL)"
```

| Call / Phase | Timeout | Notes |
|---|---|---|
| `agent.handshake` | `3 s` | Failure aborts loading that plugin. |
| `agent.list_sessions` | `800 ms` | Never called again before the previous call has returned or timed out. |
| `agent.list_links` | `800 ms` | Called after `agent.list_sessions` has answered. While it runs, or when it fails, the sessions are still used, the previous links are kept, and the problem is reported. |
| `agent.get_conversation` | `1500 ms` | On-demand when opening a session detail view, or for `show`. |
| `agent.send_message` | `3 s` | Only invoked if `supports_send_message` is `true` and the session is verified in the plugin's own poll. |
| `agent.start_session` | `5 s` | Only invoked if `supports_start_session` is `true`. |
| `agent.resume_session` | `5 s` | Only invoked if `supports_resume_session` is `true`, for a closed session from the plugin's own poll. |
| `agent.restart_session` | `5 s` | Only invoked if `supports_restart_session` is `true`, for a session from the plugin's own poll that is not waiting for input. |
| `agent.list_models` | `1500 ms` | On-demand when a model is being chosen, or for `model --list`. |
| `agent.set_model` | `3 s` | Only invoked if `supports_model_selection` is `true`, for an open session from the plugin's own poll that is not waiting for input. |
| `agent.set_title` | `3 s` | Only invoked if `supports_set_title` is `true`, for a session from the plugin's own poll. |
| `agent.shutdown` | `250 ms` RPC + `250 ms` exit wait | The core closes the plugin's `stdin` after the RPC. Process is killed (`SIGKILL`) if it does not exit in time; `kill_on_drop(true)` also cleans up on drop. |

The dashboard waits up to `850 ms` per refresh for `agent.list_sessions` and `agent.list_links` together. An answer that needs longer (but stays within the timeouts above) is used when it arrives.

Each timeout starts when the core makes the call, so it includes the time the plugin takes to read the request from `stdin`.

### 3.4 Core → Plugin Request Reference

All method string constants live in `panoptes_dash_protocol::methods`.

| Method | Gated By | Params | Result | If `-32601` (Method not found) |
|---|---|---|---|---|
| `agent.handshake` | Always called | None | `ProviderManifest` | Handshake fails; plugin is not registered. |
| `agent.list_sessions` | `supports_poll` | Optional `{"recent_hours": u64}` (defaults to `0`) | `{"sessions": SessionSnapshot[]}` | Reported as poll error for that tick. |
| `agent.list_links` | `supports_poll` | None | `{"links": SessionLink[]}` | Treated as no links (`[]`). |
| `agent.get_conversation` | `supports_poll` | Required `{"session_id": string}` | `{"conversation": SessionConversation}` | Treated as empty transcript. |
| `agent.send_message` | `supports_send_message` | Required `{"session_id": string, "message": string, "from"?: SessionEndpoint}` | `SendMessageResult` | Mapped to `SendError::Unsupported`. |
| `agent.start_session` | `supports_start_session` | `StartSessionParams` (every field optional) | `StartSessionResult` | Mapped to `StartSessionError::Unsupported`. |
| `agent.resume_session` | `supports_resume_session` | Required `{"session_id": string, "model"?: string, "effort"?: string, "allow_subagents"?: bool, "context_files"?: string[]}` | `ResumeSessionResult` | Mapped to `ResumeSessionError::Unsupported`. |
| `agent.restart_session` | `supports_restart_session` | Required `{"session_id": string, "model"?: string, "effort"?: string, "allow_subagents"?: bool, "context_files"?: string[]}` | `RestartSessionResult` | Mapped to `RestartSessionError::Unsupported`. |
| `agent.list_models` | Always allowed | None | `{"models": ModelOption[]}` | Treated as no models (`[]`). |
| `agent.set_model` | `supports_model_selection` | Required `{"session_id": string, "model": string, "effort"?: string}` | `SetModelResult` | Mapped to `SetModelError::Unsupported`. |
| `agent.set_title` | `supports_set_title` | Required `{"session_id": string, "title": string}` | `SetTitleResult` | Mapped to `SetTitleError::Unsupported`. |
| `agent.shutdown` | Always called | None | `{"ok": true}` | Ignored; host still closes `stdin`, waits `250 ms`, then kills process. |

Behavioral rules:
- **Agent ID enforcement (`agent.list_sessions`)**: sessions with an empty `agent_id` inherit the plugin manifest's `agent_id`. Sessions claiming a different `agent_id` are ignored and reported in `DashboardState::errors`.
- **Disappeared sessions**: if a `supports_poll` plugin stops returning a previously open session, the engine retains it as `"close"` (`pid = null`, `status_detail = "session closed"`).
- **Message delivery (`agent.send_message`)**:
  - Only called for sessions reported by this plugin's own poll (never for pushed-only sessions).
  - `message` is pre-sanitized by the core (CRLF/CR normalized to `\n`, control characters other than `\n`/`\t` stripped, trailing newlines trimmed, non-blank, max `16_000` characters).
  - Returning `{"ok": false, "delivery": "..."}` is reported as a delivery failure (`SendError::Delivery`).
  - The core **never** types into a terminal on a plugin's behalf (it cannot verify a plugin-reported `pid`).
- **Session launching (`agent.start_session`)**:
  - Only called when the plugin's manifest sets `supports_start_session: true`.
  - `cwd` is rejected if it contains control characters; `prompt` (when non-blank) is pre-sanitized by the core with the same rules as `agent.send_message`.
  - If the answer has no `session_id`, a factory finds its session by `title`, which is `<factory>: <unit>` (such as `Acme 2: Planner`, or `Acme 2: Factory Manager` for its Manager; at most 98 characters) and so differs for each session: report the session with exactly that `title` or `peer_name` (ASCII case is ignored), not shortened, and with the folder it was launched in as its `cwd`. A session that reports another `cwd` is not taken; one that reports none is. The same goes for `started_at_ms`: a session that reports a start more than 1 second before the launch is taken for one of an earlier factory of the same name. `panoptes` shows the unit's title alone once it has found the session. Without the title, a session can join its Unit only between 10 seconds and 2 minutes after the launch, and only if it reports that folder, is the one new session there, and no other launch of the agent is waiting there. A session whose `title` or `peer_name` starts with the name of any tab group and `: ` is never taken this way, as it may belong to another launch: a shortened or changed name is therefore worse than none.
  - A factory's sessions run `panoptes factory whoami` to find their own id and their Manager. For a plugin's session, this works only if the session reports as its `pid` a process of its own, not shared with other sessions, that is a parent of the commands it runs, or sets `PANOPTES_SESSION_ID` to its id for them.
  - Returning `{"ok": false, "launch": "..."}` is reported as a launch failure (`StartSessionError::Launch`).
- **Session resuming (`agent.resume_session`)**:
  - Only called when the plugin's manifest sets `supports_resume_session: true`, and only for a session that this plugin's own poll reported and that is `"close"` there (never for pushed-only sessions, and never for open ones: those are switched to instead).
  - The plugin should check again that the session can still be resumed (it may have been reopened or deleted since the last poll), then reopen it, typically by running the agent CLI's resume command in a new terminal. Refuse with a JSON-RPC error to explain why it cannot be resumed.
  - Returning `{"ok": false, "launch": "..."}` or any error other than `-32601` is reported as a resume failure (`ResumeSessionError::Launch`).

### 3.5 Plugin → Core Push Notifications

Notifications (`PluginNotification`) may be emitted asynchronously over `stdout`, wrapped with `"jsonrpc": "2.0"`:

| Method | `params` Payload | Engine Store Effect |
|---|---|---|
| `agent.session_upsert` | `{"session": SessionSnapshot}` | Inserts/replaces session in the display view (`updated_at_ms == 0` is stamped with current time). Polls omitting it do not close it unless a later poll observes it. Never enters `verified` send or resume targets. |
| `agent.session_remove` | `{"agent_id": string, "session_id": string}` | Marks matching session `"close"` and clears `pid`. No-op if unknown. |
| `agent.sessions_snapshot` | `{"agent_id": string, "sessions": SessionSnapshot[]}` | Fills empty `agent_id` fields, upserts listed sessions, and marks any omitted open session of that `agent_id` as `"close"`. |
| `agent.links_snapshot` | `{"agent_id": string, "links": SessionLink[]}` | Replaces all pushed links for `agent_id`. |
| `agent.conversation_snapshot` | `{"conversation": SessionConversation}` | Stores transcript in `PushedConversations` cache (used when `supports_poll == false` or polled transcript is empty). |

**A plugin pushes about its own agent only.** The `agent_id` of a notification must be the one in the plugin's handshake manifest, compared exactly. An empty one stands for the plugin's own. The core drops the rest before it reaches the engine:

- A notification about another agent is dropped whole: `session.agent_id` in `agent.session_upsert`, `conversation.agent_id` in `agent.conversation_snapshot`, and the top-level `agent_id` in the others.
- In an `agent.sessions_snapshot`, listed sessions of another agent are left out. The other sessions still count as the plugin's complete set.
- In an `agent.links_snapshot`, a link needs at least one endpoint in the plugin's own agent, and is left out otherwise. The other endpoint may be a session of any agent, so a plugin can report that its sessions talk to those of another agent.

What is dropped is logged, as a warning the first time and then each time the number of dropped notifications has doubled.

A plugin may push before it has answered `agent.handshake`. The core holds up to 8 MiB of such notifications, then checks and applies them in order once it has accepted the manifest. Those beyond 8 MiB are dropped.

Any notification targeting a session the user dismissed (`d` in the TUI) is ignored for the rest of the run.

### 3.6 Error Codes & Host Resilience

Standard JSON-RPC 2.0 error codes (`panoptes_dash_protocol::error_codes`):

| Code | Constant | Meaning |
|---|---|---|
| `-32700` | `PARSE_ERROR` | Line is not valid UTF-8 or not valid JSON (`"id": null`). |
| `-32600` | `INVALID_REQUEST` | Not a valid JSON-RPC 2.0 request object (`"id": null` if `id` is unreadable). |
| `-32601` | `METHOD_NOT_FOUND` | Method not implemented (core treats optional methods as feature disabled). |
| `-32602` | `INVALID_PARAMS` | Missing or malformed `params`. |
| `-32603` | `INTERNAL_ERROR` | Internal plugin error (e.g. failed to encode response). |
| `-32000`…`-32099` | `SERVER_ERROR` (`-32000`) | Implementation-defined plugin handler failure. |

Host behavior on plugin input and output:
- **Malformed lines**: non-UTF-8, non-JSON, invalid response objects, or unknown notifications written to `stdout` are logged at `warn` level and skipped without crashing the plugin.
- **Over-long lines**: a line of more than 64 MiB is logged at `warn` level and skipped up to its newline; the lines after it are read as usual. If it is a reply with its `id` before `result` or `error`, as in the examples above, its call fails at once with `TransportError::ReplyTooLong`. Otherwise the core cannot tell which call it answers, and that call times out.
- **Late replies**: responses arriving after their call timed out or was cancelled are dropped.
- **Slow readers**: requests always arrive as whole lines. If the plugin stops reading `stdin`, calls time out as usual. When it reads again it gets what was already in the pipe, but not the requests that were still waiting in the core when their call timed out or was cancelled, so request `id`s can skip numbers.
- **Backpressure**: notifications go through a bounded channel (`INGEST_CAPACITY = 1024`). When full, `RpcClient` pauses reading `stdout` until the engine drains room (no notification is dropped for lack of room there, and the engine continues draining `ingest_rx` during polls so replies are not deadlocked).
- **EOF**: when the plugin closes `stdout`, all waiting calls immediately fail with `TransportError::Closed`.

### 3.7 Implementing a Plugin

For a complete, step-by-step implementation playbook covering discovery, protocol mapping, templates, testing, and verification, follow [`recipes/new-protocol-implementation.md`](recipes/new-protocol-implementation.md).

#### Rust SDK (`panoptes_dash_protocol::sdk`)

1. Implement `PluginHandler` — only `manifest` and `list_sessions` are required; `list_links`, `get_conversation`, `send_message`, `start_session`, `resume_session`, `restart_session`, `list_models`, `set_model`, `set_title`, and `on_shutdown` have default implementations.
2. Start the stdio loop with `panoptes_dash_protocol::sdk::run_stdio_plugin(handler)`.
3. For background pushes, obtain a `NotificationEmitter` via `stdout_emitter()` (shares the same `Mutex` writer lock as replies, so lines never interleave).
4. Unit-test handlers with `sdk::handle_request(&mut handler, request)` or `sdk::run_plugin(handler, reader, &emitter)`.

See the complete reference implementation in [`crates/panoptes-dash-protocol/examples/mock_custom_agent.rs`](../crates/panoptes-dash-protocol/examples/mock_custom_agent.rs).

#### Non-Rust Plugins

Any executable (Python, Node.js, Go, shell) can speak the protocol directly:

1. Read `stdin` line by line (UTF-8).
2. Answer `agent.handshake` immediately with `ProviderManifest`.
3. Flush `stdout` after every JSON line (`\n`-terminated); never buffer `stdout` or write debug logs to `stdout` (write logs to `stderr` or a file).
4. Keep `agent.list_sessions` + `agent.list_links` combined well under `800 ms` (or set `"supports_poll": false` and `"supports_push": true` if purely push-driven).
5. On `agent.shutdown`, reply `{"jsonrpc":"2.0","id":<id>,"result":{"ok":true}}` and exit `0`; also exit cleanly on `stdin` EOF.

Minimal wire exchange:

```json
<- {"jsonrpc":"2.0","id":1,"method":"agent.handshake"}
-> {"jsonrpc":"2.0","id":1,"result":{"agent_id":"my-agent","display_name":"My Agent","protocol_version":"0.1.0","supports_poll":true,"supports_push":true,"supports_send_message":false,"supports_start_session":false,"supports_resume_session":false}}
<- {"jsonrpc":"2.0","id":2,"method":"agent.list_sessions","params":{"recent_hours":24}}
-> {"jsonrpc":"2.0","id":2,"result":{"sessions":[{"session_id":"s-1","agent_id":"my-agent","agent_display_name":"My Agent","title":"Refactor auth","status":"working","updated_at_ms":1796253258000}]}}
-> {"jsonrpc":"2.0","method":"agent.session_upsert","params":{"session":{"session_id":"s-1","agent_id":"my-agent","agent_display_name":"My Agent","title":"Refactor auth","status":"idle","updated_at_ms":1796253260000}}}
<- {"jsonrpc":"2.0","id":3,"method":"agent.shutdown"}
-> {"jsonrpc":"2.0","id":3,"result":{"ok":true}}
```
