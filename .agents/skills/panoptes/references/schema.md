# `panoptes` JSON Schema Reference

Reference schemas matching `crates/panoptes-dash-protocol/src/lib.rs` printed by `panoptes list --json`, `panoptes show <id> --json`, `panoptes send --json`, `panoptes start --json`, and `panoptes resume --json`.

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
    "idle": 3,
    "close": 2
  },
  "providers": [ /* ProviderManifest[] */ ],
  "links": [ /* SessionLink[] */ ],
  "groups": [ /* SessionGroup[] */ ],
  "errors": []
}
```

Note: `errors` is omitted when empty. An entry that starts with a provider's `agent_id` means that its sessions (or, if it mentions links, its links) may be missing or out of date.

## `SessionSnapshot`

| Field | Type | Description |
| :--- | :--- | :--- |
| `session_id` | `string` | Agent session identifier |
| `agent_id` | `string` | Provider ID (e.g. `"agent-alpha"`, `"my-plugin"`) |
| `agent_display_name` | `string` | Human-readable agent name |
| `title` | `string` | Resolved task title / summary |
| `status` | `string` | Exact enum string: `"waiting for input"`, `"working"`, `"idle"`, or `"close"` |
| `status_detail` | `string?` | Optional blocker/activity detail (e.g. `"permission prompt"`, `"shell command"`, `"process exited"`) |
| `pending_question` | `string?` | Optional pending question the agent asked the user (via a question tool or a plain-text reply without requiring tool output) |
| `cwd` | `string?` | Working directory |
| `pid` | `u32?` | Live OS process ID (omitted when closed) |
| `started_at_ms` | `u64?` | Epoch milliseconds when session started |
| `updated_at_ms` | `u64` | Epoch milliseconds of last activity |
| `peer_name` | `string?` | Short peer handle (e.g. `"worker-b0"`) |
| `group_id` | `string?` | Communication cluster ID if linked to peer sessions: `"cluster:<agent_id>/<session_id>"` of the cluster's smallest member (stable while membership is unchanged) |
| `usage` | `SessionUsage?` | Context size, cumulative tokens, cost, and model |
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
| `cost_usd` | `f64?` | Estimated USD cost across session turns |
| `model` | `string?` | Primary/latest model ID |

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
- `label`: optional badge (`"Bash"`, `"error"`, `"to <short-id>"`, `"from <short-id>"`, `"stderr"`). Only `panoptes`-protocol peer messages use `role: "peer"`.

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

- `from` (`SessionEndpoint?`, omitted when `null`): set when sent via `panoptes send --from <id>`, `PANOPTES_SESSION_ID`, or ancestor-PID auto-detection. When set, `message` is wrapped in the canonical `[Panoptes Peer from <agent_id>/<session_id>]` envelope and the confirmed delivery is persisted to `<config_dir>/panoptes/links.json`.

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

`launch` (how the session was reopened) is omitted when `null`. Failures print `Error: <reason>` on stderr instead, and exit with status `1`: `session is still running`, `provider '<agent_id>' does not support resuming sessions`, `session cannot be resumed: <reason>`, or `resume failed: <reason>`.
