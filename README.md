# `panoptes` — Multi-Agent CLI Session Dashboard

A real-time (1-second refresh) terminal monitoring dashboard for active and recently closed coding-agent sessions, designed with a modular provider architecture (`panoptes-dash-providers`) and an out-of-process 3rd-party plugin protocol (`panoptes-dash-protocol`). Everything runs in-process: no local server or open port is needed.

![The panoptes dashboard: two linked Claude Code sessions grouped in a cluster, with status, context usage, tokens and cost on each tile](docs/images/dashboard.png)

Supported platforms: **macOS** and **Linux**.

## Installation

### Homebrew (macOS & Linux)

```bash
brew install benmoriceau/tap/panoptes
```

### Cargo (crates.io)

Requires Rust **1.88** or newer:

```bash
cargo install --locked panoptes-dash
```

Or install a prebuilt binary without compiling using [`cargo-binstall`](https://github.com/cargo-bins/cargo-binstall):

```bash
cargo binstall panoptes-dash
```

### Prebuilt Binaries (GitHub Releases)

Download a prebuilt archive and verify it against `SHA256SUMS.txt` from the [GitHub Releases](https://github.com/benmoriceau/panoptes/releases) page, then place `panoptes` on your `PATH`.

### Build from Source

```bash
# Install directly from Git
cargo install --locked --git https://github.com/benmoriceau/panoptes panoptes-dash

# Or clone and install locally
git clone https://github.com/benmoriceau/panoptes.git
cd panoptes
make install   # runs: cargo install --locked --path crates/panoptes-dash
```

## Features

- **Monitoring Tile Grid (`ratatui`)**: One card per session showing:
  - **Status**: `waiting for input`, `working`, `idle`, `close`
  - **Summary / Title**: Resolved from provider titles or initial prompt
  - **Session ID**: Full or fit-to-width session identifier
  - **Resource & Cost Meta**: Current context window usage & capacity (`Ctx: 175.8k/1M (18%)`), cumulative session tokens (`Tok: 3.96M`), and estimated spend in USD (`$4.34`, plus aggregate dashboard cost)
  - **Context**: Working directory, live PID, relative age, and live full-conversation detail modal (`Enter`)
- **Cross-Session Communication Grouping**: Automatically detects peer-to-peer traffic (and 3rd-party `agent.list_links` / `agent.links_snapshot`), renders connected 2+ session clusters as a 2D Sugiyama layered dependency graph with orthogonal Unicode wire routing (`┌`, `┐`, `┬`, `┼`, `▼`, `◄`, `►`) and message-count badges, highlights direct peers on selection, and renders peer messages inside the detail window.
- **Custom Tile Groups & Tab Bar**: Organize sessions into user-defined groups (`All`, `Ungrouped`, and one tab per group). Each tile can belong to a single group (shown as a `[Group]` label on the tile and in the detail modal) or remain ungrouped, with live per-tab counts and persistent storage in `groups.json` under the platform config directory (`~/Library/Application Support/panoptes/` on macOS, `$XDG_CONFIG_HOME/panoptes/` or `~/.config/panoptes/` on Linux).
- **Live 1-Second Refresh**: Incrementally polls built-in providers and attached plugins without re-reading unchanged logs.
- **Session Retention**: Tracks recently closed sessions (last 24h by default) and marks sessions that exit during a run as `close`.
- **Resume Closed Sessions (`s`)**: Switching to a closed session reopens it with its agent CLI's own resume command, in a new tab/pane/window of your host terminal, when its provider supports resuming (built in: Claude Code, via `claude --resume=<id>` in the directory the session started in; Antigravity CLI, via `agy --conversation=<id>`; plugins: `agent.resume_session`). Also available as `panoptes resume <session-id>`.
- **Start New Session (`+` Tile & Modal)**: A trailing `+` tile in the grid (also reachable directly via `+`) opens a dialog to launch a new coding-agent session in a chosen working directory with an optional initial prompt, opening a new tab/pane/window in your host terminal (`tmux`, WezTerm, kitty, iTerm2, or Terminal.app).
- **Extensible Multi-Agent Architecture**:
  - Core interfaces, polling engine, and shared provider support (`panoptes-dash-core`)
  - Built-in providers crate (`panoptes-dash-providers`)
  - Out-of-process JSON-RPC 2.0 stdio plugins + Rust SDK (`panoptes-dash-protocol`)

## Usage

```bash
# Launch live 1s monitoring dashboard
panoptes

# Print current sessions once (human-readable or JSON)
panoptes list
panoptes list --json
panoptes list --active-only

# Print the full conversation for a session (full ID or unique prefix)
panoptes show <session-id>
panoptes show <session-id> --json

# Send a follow-up instruction to an active session (full ID or unique prefix)
panoptes send <session-id> "Add unit tests for the new endpoint"
panoptes send <session-id> "Continue" --json

# Start a new session for a launchable provider in a new terminal tab/window
panoptes start <agent-id> --cwd /path/to/repo
panoptes start <agent-id> --cwd /path/to/repo --prompt "Audit the API routes" --json

# Resume a closed session with its agent's resume command, in a new terminal tab/window
# (full ID or unique prefix; the provider must support resuming)
panoptes resume <session-id>
panoptes resume <session-id> --json

# Attach a 3rd-party stdio plugin (see "Plugins" below)
panoptes --plugin ./target/release/examples/mock_custom_agent
```

### Options

| Option | Applies to | Default | Meaning |
|---|---|---|---|
| `--interval-ms <MS>` | all | `1000` | Refresh interval (minimum 100) |
| `--recent-hours <N>` | all | `24` | Include sessions closed within N hours (`0` disables the history scan) |
| `--provider-dir <AGENT_ID=DIR>` | all | provider default | Override a built-in provider's state directory (repeatable) |
| `--plugin <VALUE>` | all | none | Start a stdio plugin (repeatable, see [Plugins](#plugins)) |
| `--log-file <PATH>` | all | see [Logging](#logging) | Append logs to this file |

`send` exits with status `1` and prints `Error: …` on stderr (nothing on stdout, even with
`--json`) when the session is unknown, ambiguous, closed or waiting for input, the message is
empty, or the delivery fails, including a provider answering `"ok": false`.

`resume` exits the same way when the session is unknown, ambiguous or still running, its
provider cannot resume sessions (or this session, e.g. an Antigravity IDE conversation, a
Claude Code session whose transcript was deleted, or a workspace that no longer exists), or the
launch fails. Only sessions that a provider
discovered itself can be resumed; sessions pushed by plugin notifications cannot.

### Logging

| Mode | Destination | Default level |
|---|---|---|
| Dashboard (no subcommand) | `--log-file`, else `panoptes.log` in the per-user state directory: `~/Library/Caches/panoptes/` (macOS), `$XDG_STATE_HOME/panoptes/` or `~/.local/state/panoptes/` (Linux), `%LOCALAPPDATA%\panoptes\` (Windows) | `info` |
| `list`, `show`, `send`, `start`, `resume` | stderr, or `--log-file` | `warn` |

Set the level with `PANOPTES_LOG` (falls back to `RUST_LOG`), using
[`tracing` filter directives](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html#directives):
`PANOPTES_LOG=debug`, `PANOPTES_LOG=panoptes_dash_core=debug,info`. Log files are appended to
(never rotated) and created readable by your user only. The text of messages you send is not
written to the logs. An invalid filter or an unwritable log file is reported as a warning
(in the TUI for the dashboard) and never stops the program.

### Plugins

Plugins are separate processes that speak newline-delimited JSON-RPC 2.0 over stdin/stdout
(protocol: [docs/PROTOCOL.md](docs/PROTOCOL.md#3-stdio-json-rpc-20-plugin-protocol);
Rust SDK: `panoptes_dash_protocol::sdk`). They are loaded from two places:

- **Auto-discovery**: every executable file directly inside the plugin directory is started
  at launch, without a shell (paths containing spaces are fine):

  | Platform | Plugin directory |
  |---|---|
  | macOS | `~/Library/Application Support/panoptes/plugins/` |
  | Linux | `$XDG_CONFIG_HOME/panoptes/plugins/` (default `~/.config/panoptes/plugins/`) |
  | Windows | `%APPDATA%\panoptes\plugins\` |

- **`--plugin <value>`** (repeatable): a path to an existing file is executed directly; any
  other value containing spaces is run as a command line with `sh -c`
  (e.g. `--plugin "node ./my-plugin.js --verbose"`).

Messages typed in the dashboard reach a plugin session only through the plugin's own
`agent.send_message` method, and only if its handshake sets `supports_send_message`. The
dashboard never types into a terminal on a plugin's behalf. Likewise, closed plugin sessions
are resumed only through the plugin's `agent.resume_session` method, when its handshake sets
`supports_resume_session`.

### TUI Keybindings

- `← ↑ ↓ →` / `h j k l`: Navigate tiles
- `Tab` / `]` and `Shift+Tab` / `[` (or `1`-`9`): Switch between `All`, `Ungrouped`, and group tabs
- `n`: Create a new group tab
- `g`: Assign the selected tile to a group (or unassign / create & assign / delete group)
- `Enter` / `Space`: Open live full-conversation detail window (or open the "Start New Session" dialog when the `+` tile is selected)
- `+`: Open the "Start New Session" dialog directly (`←/→` or `1`-`9` chooses the agent, `Tab`/`↓`/`↑` switches between Agent, Folder and optional Prompt, `Enter` starts, `Esc` cancels)
- `i` / `m`: Open the conversation detail window and compose a message/instruction for the selected session
- `s`: Switch focus to the selected session's terminal tab/window; on a closed session whose provider can resume it, resume it in a new terminal tab/window instead (the footer hint then reads `s: Resume`)
- `d`: Delete (dismiss) the selected session from the dashboard for this run (with confirmation)
- `c`: Hide / show `close` sessions
- `f`: Cycle status filter (`all`, `open`, `waiting for input`, `working`, `idle`, `close`)
- `o`: Toggle sort order (`stable` vs `priority`)
- `r`: Force visual refresh
- `q` / `Esc` / `Ctrl+C`: Quit

Inside the conversation detail window:

- `↑ ↓` / `j k` / `PgUp` / `PgDn` / `u` / `d`: Scroll conversation
- `g` / `Home` and `G` / `End`: Jump to top or bottom (live auto-follow)
- `t`: Toggle tool call lines on/off
- `i` / `m`: Open inline message/instruction composer (`Enter` sends, `Ctrl+J` / `Shift+Enter` / `\+Enter` inserts newline, `Esc` cancels)
- `s`: Switch focus to this session's terminal tab/window (or resume it, if it is closed and its provider can)
- `Esc` / `Enter` / `q`: Close detail window

## Development & Makefile

A [Makefile](Makefile) is provided for building, installing, testing, and running the workspace:

```bash
make help             # Show all targets
make build            # Build all crates, binaries, and examples
make release          # Build all crates in release mode
make install          # Install `panoptes` into ~/.cargo/bin (--locked)
make test             # Run unit & integration tests across the workspace
make fmt              # Format with rustfmt
make fmt.check        # Fail on unformatted files
make lint             # Clippy on all targets (-D warnings)
make doc              # Build API docs (-D warnings)
make coverage         # Line coverage summary (needs cargo-llvm-cov)
make ci               # fmt.check + lint + test + doc (what CI runs)
make run              # Start the live TUI dashboard (alias: make start)
make run.list         # Run `panoptes list`
```

## Agent Skill

This repository includes a `panoptes` agent skill at [`.agents/skills/panoptes/SKILL.md`](.agents/skills/panoptes/SKILL.md).

## Documentation

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — System architecture, inter-component communication, and subsystems
- [crates/panoptes-dash-protocol/README.md](crates/panoptes-dash-protocol/README.md) — Overview of the agent protocol: the interface to implement, and how the Claude Code and Antigravity providers implement it
- [docs/PROTOCOL.md](docs/PROTOCOL.md) — Wire types and 3rd-party stdio plugin protocol specification
- [docs/recipes/new-protocol-implementation.md](docs/recipes/new-protocol-implementation.md) — Step-by-step recipe to support a new coding agent
- [docs/RELEASING.md](docs/RELEASING.md) — Maintainer release guide (GitHub Releases, Homebrew tap, crates.io)

## License

Copyright 2026 Benoit Moriceau. Licensed under the [Apache License, Version 2.0](LICENSE). See [NOTICE](NOTICE) for attribution details.
