# `panoptes` JSON Schema Reference

Reference schemas matching `crates/panoptes-dash-protocol/src/lib.rs` printed by `panoptes list --json`, `panoptes show <id> --json`, `panoptes send --json`, `panoptes start --json`, `panoptes resume --json`, `panoptes restart --json`, and `panoptes model --json`. The bulk and factory outputs at the end are defined in `crates/panoptes-dash/src/commands/` and `factories.rs`.

Text fields carry no terminal escape sequences or control characters, except newlines and tabs in message `content`. `metadata` is passed through as the provider reported it.

## `DashboardState` (`list --json`)

```json
{
  "generated_at_ms": 1796253258000,
  "sessions": [ /* SessionSnapshot[] */ ],
  "counts": {
    "total": 5,
    "waiting_for_input": 0,
    "working": 0,
    "waiting_on_command": 0,
    "idle": 3,
    "close": 2
  },
  "providers": [ /* ProviderManifest[] */ ],
  "links": [ /* SessionLink[] */ ],
  "groups": [ /* SessionGroup[] */ ],
  "errors": []
}
```

Note: `counts.waiting_on_command` counts the `working` sessions that wait for a command; they are part of `counts.working`. `errors` is omitted when empty. An entry that starts with a provider's `agent_id` means that its sessions (or, if it mentions links, its links) may be missing or out of date.

## `SessionSnapshot`

| Field | Type | Description |
| :--- | :--- | :--- |
| `session_id` | `string` | Agent session identifier |
| `agent_id` | `string` | Provider ID (e.g. `"agent-alpha"`, `"my-plugin"`) |
| `agent_display_name` | `string` | Human-readable agent name (at most 128 characters) |
| `title` | `string` | Resolved task title / summary (at most 128 characters) |
| `status` | `string` | Exact enum string: `"waiting for input"`, `"working"`, `"idle"`, or `"close"` |
| `status_detail` | `string?` | Optional blocker/activity detail (e.g. `"permission prompt"`, `"shell command"`, `"process exited"`) |
| `waiting_kind` | `string?` | What the session waits on: `"command"` on a `working` session that only waits for a shell command (omitted otherwise). `"approval"` and `"choice"` are reserved for `waiting for input` |
| `pending_question` | `string?` | Optional pending question the agent asked the user (via a question tool or a plain-text reply without requiring tool output) |
| `cwd` | `string?` | Working directory |
| `pid` | `u32?` | Live OS process ID (omitted when closed) |
| `started_at_ms` | `u64?` | Epoch milliseconds when session started |
| `updated_at_ms` | `u64` | Epoch milliseconds of last activity |
| `peer_name` | `string?` | Short peer handle (e.g. `"worker-b0"`), at most 128 characters |
| `group_id` | `string?` | Communication cluster ID if linked to peer sessions: `"cluster:<agent_id>/<session_id>"` of the cluster's smallest member (stable while membership is unchanged) |
| `usage` | `SessionUsage?` | Context size, cumulative tokens, cost, model, and effort |
| `metadata` | `object` | Provider-specific metadata (`kind`, `entrypoint`, `surface`, `version`, `git_branch`, `project_id`, `agent_name`, `parent_session_id`, `subagent_count`, `subagent_cost_usd`) |

## `SessionUsage`

| Field | Type | Description |
| :--- | :--- | :--- |
| `context_tokens` | `u64?` | Latest active context size |
| `context_limit_tokens` | `u64?` | Context window ceiling for the model (e.g. `1000000` or `200000`) |
| `total_tokens` | `u64` | Cumulative sum: `input_tokens + output_tokens + cache_read_tokens + cache_creation_tokens` |
| `input_tokens` | `u64` | Cumulative uncached input tokens |
| `output_tokens` | `u64` | Cumulative output tokens (includes thinking tokens) |
| `cache_read_tokens` | `u64` | Cumulative prompt-cache read tokens |
| `cache_creation_tokens` | `u64` | Cumulative prompt-cache write tokens |
| `cost_usd` | `f64?` | Estimated USD cost across session turns, at public API prices (not a subscription bill). Omitted when unknown: an Antigravity session has none if any step's model has no price |
| `model` | `string?` | Primary/latest model ID |
| `effort` | `string?` | Effort level reported for that model, in the provider's own words (omitted when unknown). Claude Code: from the latest reply in the transcript. Antigravity: the level ending the model name, which `model` keeps |

## `SessionLink` & `SessionGroup`

```json
{
  "group_id": "cluster:agent-alpha/0b5c…",
  "members": [
    { "agent_id": "agent-alpha", "session_id": "..." }
  ],
  "links": [
    {
      "source": { "agent_id": "agent-alpha", "session_id": "..." },
      "target": { "agent_id": "agent-alpha", "session_id": "..." },
      "direction": "bidirectional",
      "message_count": 3,
      "last_message_summary": "...",
      "last_activity_ms": 1796253227007
    }
  ],
  "last_activity_ms": 1796253227007
}
```

- `direction`: `"bidirectional"` or `"source_to_target"`.
- `members`: ordered by arrival sequence ascending (oldest first, tie-breaking by endpoint).
- `groups`: ordered by highest member arrival sequence descending (tie-breaking by `group_id`).

## `SessionConversation` (`show <id> --json`)

```json
{
  "agent_id": "agent-alpha",
  "session_id": "...",
  "messages": [
    {
      "role": "user",
      "content": "...",
      "timestamp_ms": 1796253100000,
      "label": null
    }
  ]
}
```

- `role`: `"user"`, `"assistant"`, `"tool"`, `"peer"`, or `"system"`.
- `label`: optional badge (`"Bash"`, `"error"`, `"to <short-id>"`, `"from <short-id>"`, `"stderr"`), at most 128 characters. Only `panoptes`-protocol peer messages use `role: "peer"`.

## `ProviderManifest` (`list --json` → `.providers[]`)

Fields: `agent_id`, `display_name`, `protocol_version`, `supports_poll`, `supports_push`, `supports_send_message`, `supports_start_session`, `supports_resume_session` (`false` when absent: only providers with it set can resume their closed sessions), `supports_subagent_block` (`false` when absent: the agent cannot enforce that sub-agents are off).

## `SendMessageParams` & `SendMessageResult` (`send --json`)

Wire params for `agent.send_message`:

```json
{
  "session_id": "target-session-id",
  "message": "[Panoptes Peer from claude-code/sender-id] Check schema",
  "from": {
    "agent_id": "claude-code",
    "session_id": "sender-id"
  }
}
```

- `from` (`SessionEndpoint?`, omitted when `null`): set when sent via `panoptes send --from <id>`, `PANOPTES_SESSION_ID`, or auto-detection. When set, `message` is wrapped in the canonical `[Panoptes Peer from <agent_id>/<session_id>]` envelope and the confirmed delivery is persisted to `<config_dir>/panoptes/links.json`.

Result:

```json
{
  "ok": true,
  "delivery": "Terminal.app /dev/ttys005"
}
```

Failures print `Error: <reason>` on stderr instead, and exit with status `1`.

## `StartSessionParams` & `StartSessionResult` (`start --json`)

Parameters built from `--cwd`, `--prompt`, `--model`, `--effort`, and optional factory launch fields (`StartSessionParams`, all fields optional; this is also the `agent.start_session` params object sent to plugins):

```json
{
  "cwd": "/path/to/repo",
  "prompt": "Audit the API routes",
  "model": "opus",
  "effort": "high",
  "title": "Backend API",
  "allow_subagents": false,
  "context_files": ["/docs/api.md"]
}
```

Response (`StartSessionResult`):

```json
{
  "ok": true,
  "session_id": "custom-004",
  "launch": "tmux main:2"
}
```

`session_id` and `launch` are omitted when `null`. Failures print `Error: <reason>` on stderr instead, and exit with status `1`.

## `ResumeSessionResult` (`resume --json`)

```json
{
  "ok": true,
  "launch": "iTerm2 tab"
}
```

`launch` (how the session was reopened) is omitted when `null`. Failures print `Error: <reason>` on stderr instead, and exit with status `1`: `session is still running`, `provider '<agent_id>' does not support resuming sessions`, `session cannot be resumed: <reason>`, `invalid model: <reason>`, `invalid effort: <reason>`, or `resume failed: <reason>`.

`restart <id> --json` prints the same fields.

## `ModelOption` (`model --list <agent_id> --json`)

An array with one entry per model:

```json
[
  { "id": "opus", "display_name": "Opus (latest)", "effort_levels": ["low", "medium", "high"] }
]
```

- `display_name` is omitted when `null`.
- `effort_levels`: what `--effort` accepts for this model, lowest to highest, in the provider's own words. Omitted when empty: its effort cannot be chosen.

## `SetModelResult` (`model <id> --set <model> --json`)

`{ "ok": true, "detail": "..." }`: `detail` says how the change was delivered, and is omitted when `null`.

## Bulk results (`restart --all --json`, `model --all --json`)

An array with one entry per session. The exit status is `1` if any of them failed.

| Field | Type | In | Description |
| :--- | :--- | :--- | :--- |
| `agent_id`, `session_id` | `string` | both | The session |
| `model` | `string` | `model` | Requested model |
| `effort` | `string?` | `model` | Requested effort level (omitted without `--effort`) |
| `ok` | `bool` | both | Whether it succeeded |
| `launch` | `string?` | `restart` | How it was reopened |
| `detail` | `string?` | `model` | How the change was delivered, or the session reopened |
| `error` | `string?` | both | Why it failed |

## Factories (`factory … --json`)

`create`, `add-unit`, `remove-unit` and `delete` print the blueprint. `list` prints an array of them, each with `factories` (`string[]`), the names of the factories started from it. Factories whose blueprint was deleted are not in this JSON, only in the text output. `show` prints `{ "blueprint": …, "factories": [ … ] }`:

```json
{
  "name": "Acme",
  "cwd": "/path/to/repo",
  "agent_id": "claude-code",
  "model": "opus",
  "effort": "high",
  "units": [
    {
      "title": "Backend API",
      "role": "Builds endpoints",
      "attached_documents": ["/docs/api.md"],
      "work_in_sub_unit": false,
      "agent_id": "antigravity",
      "model": "gemini-4-neon",
      "effort": "low"
    }
  ]
}
```

- The blueprint's own `agent_id`, `model` and `effort` are those of its Manager. Each unit has its own and takes nothing from the blueprint.
- The Manager's `model`, and any `effort`, are omitted when not set: the agent's default applies.
- A unit without `agent_id` or `model` comes from an earlier version: `start` refuses the blueprint until every unit has both.

Each entry of `factories` in `show` has the same `cwd`, `agent_id`, `model`, `effort` and `units`, as they were when the factory started. Here a unit without an `agent_id` runs on the factory's agent, model and effort, and one with an `agent_id` but no `model` on that agent's default. Each entry also has:

- `group` (`string`, the factory's name and tab), `blueprint_name` (`string`), `started` (`bool`) and `created_at_ms` (`u64?`, when it was started from its blueprint, omitted for factories of earlier versions).
- `unit_sessions`: `{ "unit_title", "agent_id", "session_id", "removed"?, "replaced"? }` for each session that works or has worked as a Unit, so one title can appear several times. `removed` is `true` if the Unit was removed since, `replaced` if a newer session works as the Unit now; both are omitted otherwise. A Unit's current session has neither.
- `manager_sessions`: `{ "agent_id", "session_id" }` for each session launched as the Manager, the newest last. It lacks Managers launched by earlier versions, until the user moves one to another tab.
- `launched_models`: `{ "agent_id", "session_id", "model", "effort"? }` for each session, the Manager's included, that was launched with a model. An entry goes away when another model is picked for that session.

Each list is omitted when empty.

`export` prints `{ "path": "/path/to/Acme.blueprint.json", "blueprint": "Acme" }`, and `import` prints the saved blueprint, as `create` does. The exported file wraps that blueprint:

```json
{
  "format": "panoptes-factory-blueprint",
  "version": 1,
  "blueprint": { "name": "Acme", "cwd": "/path/to/repo", "agent_id": "claude-code", "units": [] }
}
```

`blueprint` has the fields of the example above. The file is at most 1 MiB: `export` refuses to write a larger one and `import` to read one. `import` also refuses another `format` or a newer `version`.

`start` and `start-missing` print what this call launched:

```json
{
  "factory": "Acme 2",
  "blueprint": "Acme",
  "launched": [
    {
      "role": "manager",
      "title": "Factory Manager",
      "agent_id": "claude-code",
      "result": { "ok": true, "session_id": "...", "launch": "tmux main:2" }
    }
  ]
}
```

- `role`: `"manager"` or `"unit"`.
- `result.session_id` is omitted for a session that did not appear within 30 s. That session is not in the factory.

`whoami` prints the session that runs it, and the factory's sessions:

```json
{
  "factory": "Acme",
  "session": { "agent_id": "claude-code", "session_id": "..." },
  "role": "unit",
  "unit": "Backend API",
  "manager": { "agent_id": "claude-code", "session_id": "...", "status": "idle" },
  "units": [
    {
      "title": "Backend API",
      "session": { "agent_id": "claude-code", "session_id": "...", "status": "working" }
    }
  ]
}
```

- `role`: `"manager"`, `"unit"`, or `null` if the session is not part of this factory. `unit` is `null` unless it is a Unit.
- `manager` is `null` until the Manager's session is open and found. One that has not joined the factory yet is found only if its agent reports that it started after the factory; the same goes for `units[].session`.
- `units[].session` is `null` until the Unit has a session. It can be closed (`"status": "close"`).
