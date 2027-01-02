---
name: panoptes
description: >-
  Query and monitor active and recently closed coding-agent sessions using the
  panoptes CLI. Use when asked what running agent sessions are doing, which
  sessions are working/idle/waiting for input, to inspect a session's
  conversation transcript, to message, start or resume a session, to trace
  cross-session peer communication links or groups, or to check per-session
  context window usage, token consumption, and USD cost.
---

# `panoptes` Session Monitor

## Overview

Non-intrusively inspect live coding-agent sessions discovered by built-in providers and attached 3rd-party agent plugins via the `panoptes` CLI (`list` / `show` / `send` / `start` / `resume` / `restart` / `model` / `summary`). Each command polls once and exits; there is no server to query. Pass `--provider-dir <AGENT_ID>=<DIR>` (repeatable) to override a built-in provider's default state directory.

## 1. Locate the Binary

```bash
BIN="$(command -v panoptes || true)"
[ -z "$BIN" ] && [ -x ./target/release/panoptes ] && BIN=./target/release/panoptes
[ -z "$BIN" ] && [ -x ./target/debug/panoptes ] && BIN=./target/debug/panoptes
# If missing inside the repo, build it:
# make release && BIN=./target/release/panoptes
```

## 2. Workflows

### List & Filter Sessions

```bash
# Human-readable overview (totals, est USD cost, communication groups, per-session usage)
"$BIN" list
"$BIN" list --active-only
"$BIN" list --recent-hours 48 --active-only

# Machine-readable DashboardState JSON (write to a file if there are many sessions)
"$BIN" list --json > /tmp/panoptes-state.json
```

Useful `panoptes list --json` queries:
- Counts & status breakdown: `.counts` (`waiting_for_input`, `working`, `waiting_on_command`, which is part of `working`, `idle`, `close`)
- Sessions blocked on user confirmation or waiting for an answer: `.sessions[]` where `status == "waiting for input"` (check `status_detail`, e.g. `"permission prompt"`, and `pending_question` for unanswered questions)
- Sessions that only wait for a shell command (no user action needed): `.sessions[]` where `waiting_kind == "command"`. Their `status` is `"working"`, they can be sent messages, and `list` prints them as `waiting on command`
- Open vs closed sessions: filter `status != "close"`
- Completeness: `list` exits `0` even when a provider fails or needs longer than 10 s. Check `.errors` (e.g. `"claude-code: still loading sessions"`), or the table's last line (`The list is incomplete: no answer from ...`), before concluding that a session does not exist. `show`, `send`, `resume`, `restart`, `model` and `title` print such errors as `warning: ...` on stderr

### Inspect a Session's Full Conversation

Use the full `session_id` or a unique prefix (from `list`):

```bash
# Readable transcript
"$BIN" show <session-id-or-prefix>

# Structured JSON transcript (roles: user, assistant, tool, peer, system)
"$BIN" show <session-id-or-prefix> --json
```

### Send a Message / Peer Communication (Mandatory Panoptes Protocol)

**ALL** cross-session communication — Coordinator ↔ Worker and Worker ↔ Worker, including cross-agent messages (Claude Code ↔ Antigravity ↔ plugins) — **MUST** go exclusively through `panoptes send`:

```bash
# Preferred: identify the sending session with --from (or PANOPTES_SESSION_ID)
"$BIN" send --from <your-session-id> <target-session-id-or-prefix> "Add unit tests for edge cases"
"$BIN" send --from <your-session-id> <target-session-id-or-prefix> "Continue" --json

# Manual / human instruction with no sender session
"$BIN" send <session-id-or-prefix> "Continue"
```

- **NEVER use agent-native peer messaging tools** (Claude Code `SendMessage`, `/tmp/cc-socks`, agent teams, Antigravity `send_message` or `swarm`, or any other agent-specific messaging transport). Every session-to-session connection must go through `panoptes` so it is persisted, merged across agents, and rendered visibly in the dashboard UI.
- Direct peer-to-peer messages between workers are supported and encouraged via `panoptes send --from <your-session-id> <peer-session-id> "<message>"`; keep any group Control Plane informed of handoffs and blockers.
- Delivered peer messages are wrapped in the canonical envelope `[Panoptes Peer from <agent_id>/<session_id>] <message>`.
- When `--from` is omitted, `panoptes send` reads `PANOPTES_SESSION_ID`, or walks ancestor PIDs, to attribute session-initiated calls automatically. The variable the agent sets (`CLAUDE_CODE_SESSION_ID`, `ANTIGRAVITY_CONVERSATION_ID`) decides only if several sessions share that process or the PIDs cannot tell. If the session is still unclear, the message has no sender: pass `--from`.

`send` exits with status `1` and prints `Error: ...` on stderr (nothing on stdout, even with `--json`) when the message was not delivered (including self-sends, unknown/ambiguous `--from`, closed or waiting-for-input targets, or `"ok": false`).

Several sessions can `send` to the same target at once: the messages are typed one after the other, in no particular order. A `send` waits up to 30 seconds for its turn, then fails with `another message is being delivered to this session` without typing anything; send it again.

Messages reach only sessions discovered by their own provider (whose manifest sets `supports_send_message`), never sessions pushed by plugin notifications.

### Start a New Coding-Agent Session

```bash
# Provider agent_id from `list --json` (`.providers[]` with `supports_start_session: true`)
"$BIN" start <agent_id> --cwd /path/to/repo [--model <model> [--effort <level>]]
"$BIN" start <agent_id> --cwd /path/to/repo --prompt "Audit the API routes" --json
```

`start` exits with status `1` and prints `Error: ...` on stderr (nothing on stdout, even with `--json`) on failure. Launchable providers start interactive sessions inside a new terminal tab/pane/window (`tmux`, WezTerm, kitty, iTerm2, or Terminal.app).

### Resume a Closed Session

```bash
# Closed session (status "close") of a provider with `supports_resume_session: true`
"$BIN" resume <session-id-or-prefix> [--model <model> [--effort <level>]]
"$BIN" resume <session-id-or-prefix> --json
```

Without `--model`, `resume` and `restart` keep the model the session last ran on, and a Claude Code session of a factory gets the effort it was launched with. With `--model`, that effort no longer applies, now or later: give `--effort` too, or the agent's default is used. The sub-agent block and documents its factory sets are kept either way (also by `model --set --restart`). A session whose Unit an earlier version removed gets the block but no documents. One that a newer session of its Unit, or a new Manager, has replaced keeps both. All this stays with the session if the user moves it to another group, and ends when the factory's own group is deleted.

The provider reopens the session with its agent CLI's own resume command in a new terminal tab/pane/window (built in: Claude Code sessions, via `claude --resume=<id>` in the directory the session started in; Antigravity CLI conversations, via `agy --conversation=<id>` in the conversation's workspace). `resume` exits with status `1` and prints `Error: ...` on stderr (nothing on stdout) when the session is unknown, ambiguous or still running (`Error: session is still running`; use it directly instead), its provider cannot resume sessions, the session cannot be resumed (e.g. an Antigravity IDE conversation, a Claude Code session whose transcript was deleted, or a workspace that no longer exists), or the launch fails.

### Restart Sessions & Switch Models

```bash
# Restart a single session (stops live process via SIGTERM, then resumes with optional --model)
"$BIN" restart <session-id-or-prefix> [--model <model> [--effort <level>]] [--json]

# Restart all open sessions (optionally filtered by --agent or --group)
"$BIN" restart --all [--agent <agent_id>] [--group <group>] [--model <model> [--effort <level>]] [--json]

# List available models for a provider (tab-separated: id, name, effort levels)
"$BIN" model --list <agent_id> [--json]

# Switch model live (/model <model> in terminal) or via restart (--restart)
"$BIN" model <session-id-or-prefix> --set <model> [--effort <level>] [--restart] [--json]
"$BIN" model --all --set <model> [--effort <level>] [--agent <agent_id>] [--group <group>] [--restart] [--json]
```

With `--all`, a model is refused (exit status `1`, nothing is changed) if the matching sessions belong to several agents: add `--agent`. `--effort` requires a model (`--model` or `--set`) and takes one of the levels that `model --list` shows for it; they differ per model and provider. Claude Code sessions cannot change effort live: `model --set <model> --effort <level>` fails there unless `--restart` is given. For Antigravity, a level that the model lacks, or one that contradicts a full slug such as `gemini-4-neon-high`, is refused before anything is stopped or started. Only for a model that `agy models` does not list, or if that list cannot be read, can `agy` still fail in the terminal after `panoptes` has reported success.

Everything that can refuse a restart is checked before the live process is stopped, so a session that is waiting for input or cannot be reopened (e.g. it has no conversation on disk yet, its workspace no longer exists, it is a subagent or Antigravity IDE conversation, another process also runs it, or there is no supported terminal to launch in) is refused and left running. So is a session whose process cannot be shown to be its own (`ps` or `lsof` fails, or the PID now belongs to another program): no unidentified process is ever stopped.

### Persist & Read Control-Plane Group Summaries

```bash
# Update (persist on disk) the control plane's bullet-list live status for a group:
# pass one --action per ongoing action (0 if nothing is active) and --idle for the final line
"$BIN" summary set "<group>" --action "worker-a1: implementing auth" --action "worker-b2: running tests" --idle "worker-c3" [--json]
"$BIN" summary set "<group>" --idle "worker-a1, worker-b2" [--json]

# Read the persisted summary for one group (or all groups if omitted)
"$BIN" summary get ["<group>"] [--json]

# Clear a group's persisted summary
"$BIN" summary clear "<group>" [--json]
```

`summary set` requires `<group>` to exist and have a registered control plane; it writes atomically under `<config_dir>/panoptes/summaries/` so the dashboard's `Summary` header updates live and survives restarts.

### Set, Read, & Clear Functional Session Titles (Max 5 Words)

```bash
# Set a concise functional role title (max 5 words, 128 characters) for a session
"$BIN" title set <session-id-or-prefix> "Refactor OAuth token refresh" [--json]

# Print the current title for a session
"$BIN" title get <session-id-or-prefix> [--json]

# Clear a persisted title override
"$BIN" title clear <session-id-or-prefix> [--json]
```

### Manage Factories (Blueprints, Manager & Units)

```bash
# Create, inspect, and update saved factory blueprints (stored in factories.json)
"$BIN" factory create "<name>" [--cwd <dir>] [--agent <id>] [--model <model> [--effort <level>]] [--json]
"$BIN" factory add-unit "<blueprint>" --title "<tile title>" --role "<responsibilities>" --agent <id> --model <model> [--effort <level>] [--doc <path>]... [--sub-unit] [--json]
"$BIN" factory remove-unit "<blueprint>" "<unit title>" [--json]
"$BIN" factory list [--json]
"$BIN" factory show "<blueprint>" [--json]
"$BIN" factory delete "<blueprint>" [--json]

# Copy a blueprint to <folder>/<name>.blueprint.json, or save one from such a file
"$BIN" factory export "<blueprint>" <folder> [--force] [--json]
"$BIN" factory import <file> [--name "<blueprint>"] [--json]

# Start a new factory from a blueprint (launches its restricted Factory Manager and all defined Units)
"$BIN" factory start "<blueprint>" [--name "<factory>"] [--cwd <dir>] [--json]

# Start the sessions that a running factory is missing
"$BIN" factory start-missing "<factory>" [--json]

# Send work to a running factory's Factory Manager (dispatches to Units or refuses if no Unit matches)
"$BIN" factory ask "<factory>" "<request>" [--json]

# From a session of a factory: your own session id, your Manager and every Unit's session
"$BIN" factory whoami "<factory>" [--json]
```

The Manager runs on the blueprint's agent (default `claude-code`), model and effort. Each Unit has its own and takes nothing from the Manager: `add-unit` needs `--agent` and `--model`, and without `--effort` the agent's default applies. A blueprint of an earlier version can have Units without an agent or a model: `start` refuses it (exit status `1`) and names them. Note each one's title, role, documents and `work_in_sub_unit` from `show --json`, ask the user which agent and model it should have, then replace it with `remove-unit` and `add-unit`, or let the user edit it in the dashboard. Running factories are not affected: `start-missing` starts such a Unit on its factory's agent, model and effort, or on its agent's default if it lacks only the model. A factory keeps the blueprint as it was at its start: `add-unit`, `remove-unit` and `delete` change the blueprint only, never a running factory, and `start-missing` still uses that factory's own definition. One blueprint can have several factories, each with its own tab, Manager and Units. `start` always makes a new one. It gets the blueprint's name unless you give `--name`, which is required once the blueprint has a factory; `--cwd` gives it another folder, so that two factories do not change the same files. A name that another tab has is refused, and a status summary left under that name is deleted. `list` shows each blueprint's factories; those whose blueprint was deleted are in its text output only, not in `--json`. `ask` and `start-missing` also find the Manager and the Units after the user has moved them to another group. Use the factory's name, not the blueprint's, for `ask`, `whoami`, `start-missing`, `summary` and `--group`. Only the user can add a Unit to a running factory, with `+` on its tab in the dashboard. `start` and `start-missing` launch nothing if a needed agent is unavailable or cannot receive messages, or if the factory cannot be saved (exit status `1`). They wait up to 30 s for the new sessions, give each one's `result.session_id` with `--json`, and warn on stderr about any they did not find (the exit status is still `0`): check that terminal (it may be asking a question) before you run `start-missing`, which would launch it twice. Before `start`, check that the `panoptes` on the sessions' `PATH` has `factory whoami`, which the Units need to find their Manager (`panoptes factory whoami --help` must work; the 0.1.0 release does not have it, and a newer build can show the same version). If you are a session of a factory, use `factory whoami` and never pick a Manager or a Unit by its title: another factory can have the same titles. Repeat it every few seconds while `manager` is `null`. It exits with status `1` if it cannot tell which session runs it, for example if several share one process: set `PANOPTES_SESSION_ID` then. For Antigravity, ask the user to trust the folder first, by running `agy` in it once: sessions that wait at the trust question for longer than the 30 s never join the factory. If an Antigravity factory stays silent after the start, `agy` is probably asking in a Unit's window whether it may run `panoptes`; only the user can answer that, or allow the command permanently. The user's dashboard can stay open: it shows your changes at its next update. Only one of an earlier version undoes them with its next save, so ask the user to restart it if Panoptes was updated while it ran. Documents that do not exist are skipped without a warning. `show` prints a role of several lines indented below `role:`; `show --json` gives its exact text. `create`, `add-unit` and `start` print `warning: …` on stderr when an agent cannot block sub-agents itself (Antigravity); `show` marks it `disabled (prompt rule only)`. For a plugin's agent, `create`, `add-unit` and `show` only say that this is checked at start.

`export` writes only the blueprint, not its factories or sessions, into a folder that must exist, and refuses to overwrite a file without `--force`, or to write one over 1 MiB, which `import` would not read. `import` saves a new blueprint, starts nothing and never overwrites one: use `--name` if the name is taken. Both exit with status `1` on failure. The file holds Unit roles and local paths, so tell the user to check it before sharing it. Read an imported blueprint with `show` before you start it, as its roles are instructions to agents and its folder and documents decide what they can reach.

`title set` validates the functional title limits (5 words, 128 characters), calls `agent.set_title` when the provider declares `supports_set_title`, and persists the title atomically under `<config_dir>/panoptes/titles.json` so `list` and the dashboard update live across all coding agents.

If a file under `<config_dir>/panoptes/` is damaged, commands treat it as empty and print a warning on stderr. The next save (`summary set`, `title set`, …) first moves it to the `<file>.corrupt-<unix ms>` backup named in that warning; report the backup to the user rather than deleting it. Saving fails with exit status `1` if the file cannot be read or backed up.

### Analyze Context Window, Token Usage, & Cost

Inspect `session.usage` from `list --json`:
- **Context pressure**: compare `usage.context_tokens` against `usage.context_limit_tokens` (`1_000_000` or `200_000`). Flag sessions at `>= 80%` approaching auto-compaction.
- **Session spend**: read `usage.total_tokens` (`input_tokens + output_tokens + cache_read_tokens + cache_creation_tokens`), `usage.cost_usd`, `usage.model`, and `usage.effort` (omitted when unknown). Sum `cost_usd` across `.sessions[]` for workspace total. It is an estimate at public API prices, not a subscription bill, and is omitted when unknown (e.g. an Antigravity session with a step on an unpriced model), so the sum leaves those sessions out.

### Trace Multi-Session Communication (`groups` & `links`)

Check `.groups[]` and `.links[]` (plus per-session `.peer_name` and `.group_id`):
- Connections come strictly from the `panoptes` protocol (persisted cross-agent links in `<config_dir>/panoptes/links.json` plus panoptes-protocol transcript evidence — never agent-specific messaging tools).
- Each `SessionGroup` lists connected `members` (`agent_id`, `session_id`) and their `links`.
- Each `SessionLink` includes `source`, `target`, `direction` (`"bidirectional"` or `"source_to_target"`), `message_count`, `last_message_summary`, and `last_activity_ms`.
- To read the actual peer messages exchanged, run `"$BIN" show <session-id>` and inspect entries with `role == "peer"` (`label`: `"to <short-id>"` / `"from <short-id>"`).

For full JSON field definitions and enum values, read [references/schema.md](./references/schema.md).

## 3. Common Pitfalls

- **Never run bare `panoptes` without a subcommand** from an agent shell tool: bare `panoptes` enters full-screen `ratatui` alternate-screen raw mode and blocks waiting for keyboard input. Always use `list`, `show`, `send`, `start`, `resume`, `restart`, or `model`.
- **Account quotas are dashboard-only**: the interactive dashboard checks the user's remaining Claude Code and Antigravity quotas every 30 s, using the user's Claude Code OAuth token; `panoptes --no-quota` turns that off. Subcommands accept `--no-quota` but never check quotas, so `list --json` has no `.quotas`.
- **Exact status strings**: serialized `status` values are lowercase (`"waiting for input"`, `"working"`, `"idle"`, `"close"`). `waiting on command` is not one of them: it is `"working"` with `"waiting_kind": "command"`.
- **Prefix ambiguity in `show` / `send` / `resume`**: if a short ID prefix matches multiple sessions, pass more characters of `session_id` (the error lists the matches).
- **No server**: there is no `serve` subcommand, HTTP API, `--port`, `--no-server`, `--allow-api-send` or `--allow-origin` flag any more; they are usage errors. Use the CLI subcommands.
- **Logs**: subcommands log warnings to stderr (`PANOPTES_LOG=debug` for more, or `--log-file <path>`); the dashboard logs to `panoptes.log` in `~/Library/Caches/panoptes/` (macOS) or `~/.local/state/panoptes/` (Linux).
- **Optional `usage` on 3rd-party plugins**: older or minimal external plugins may omit `usage` (`null` / absent); guard field access accordingly.
