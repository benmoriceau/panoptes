# Panoptes

**See all your coding agents working together, live, from one terminal dashboard.**

[![CI](https://github.com/benmoriceau/panoptes/actions/workflows/ci.yml/badge.svg)](https://github.com/benmoriceau/panoptes/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/panoptes-dash.svg)](https://crates.io/crates/panoptes-dash)
[![MSRV 1.88](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](https://www.rust-lang.org)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

![The panoptes dashboard: two linked Claude Code sessions grouped in a cluster, with status, context usage, tokens and cost on each tile](docs/images/dashboard.png)

Panoptes brings observability to coding agents. It shows every agent session on your machine,
which ones are working and which are waiting for you, which ones talk to each other, and what
each one costs. It refreshes every second, in your terminal, with no server and no account.

[Why](#why-panoptes) · [Features](#features) · [Quick start](#quick-start) ·
[Installation](#installation) · [Usage](#usage) · [Plugins](#plugins) ·
[Documentation](#documentation)

## Why Panoptes?

More and more software is written by coding agents. One agent in one terminal is easy to follow.
A complex project rarely stays that simple: you run several agents side by side, one plans
while others implement, test or review, and they hand work to each other. Soon you have a dozen
terminal tabs and no single place that tells you:

- which agent is working, which one is idle, and which one stopped to wait for your answer;
- which sessions are talking to each other, and whether the ones that should be connected
  really are;
- how much context and money each session is using.

Agents produce code faster than anyone can review it. Before you read a single diff, you should
be able to watch the work happen: which agent did what, with whom, and where something got
stuck. Panoptes turns that pile of terminal tabs into one live picture of your agents. You
catch a stalled session, a broken hand-off or a runaway bill while it happens, and you start
the review already knowing how the output was made.

### Why the name?

In Greek mythology, Argus Panoptes was a giant with a hundred eyes. *Panoptes* means
"all-seeing": only a few of his eyes ever slept at once, so the goddess Hera made him her
watchman. This program keeps the same kind of watch over your agents, so you can see all of
them working together from one place.

## Features

- **Every session at a glance.** One tile per session: status (`working`,
  `waiting for input`, `idle`, `close`), title, session ID, working directory, PID and age.
  Sessions closed in the last 24 hours stay visible (see [`--recent-hours`](#options)), and
  sessions that exit while you watch are marked `close`.
- **The connections between agents.** All cross-session messaging goes through the
  `panoptes` protocol (`panoptes send --from <sender> <target> "<message>"`) rather than
  agent-specific tools. Panoptes persists cross-agent links across Claude Code, Antigravity,
  and plugins, draws connected groups as a graph with arrows and message counts, highlights
  direct peers when selected, and shows `⇄ Peers:` labels even on standalone tiles whose
  peers live on another tab.
- **The full conversation, live.** Open any session to follow its transcript as it grows,
  including tool calls and the messages it exchanged with its peers.
- **Context, tokens and cost.** Context window usage (`Ctx: 175.8k/1M (18%)`), total tokens
  (`Tok: 3.96M`) and estimated spend in USD (`$4.34`) on each tile, with a total for the
  dashboard. The footer shows what is left of your Claude Code and Antigravity session (5-hour)
  and weekly quotas (see [Quota check](#quota-check)).
- **Act without hunting for the right tab.** Jump to a session's terminal, send it a follow-up
  instruction, start a new session in a chosen folder, or resume a closed one. Works with
  `tmux`, WezTerm, kitty, iTerm2 and Terminal.app.
- **Your own tab groups.** Sort sessions into named groups that are saved between runs, then
  filter and sort by status.
- **Scriptable.** Everything the dashboard shows is also available from the CLI, with
  `--json` output. An [agent skill](#agent-skill) lets your agents query Panoptes themselves.
- **Local and private.** Panoptes works from the session files your agents already write. It
  opens no port, and types into a terminal only when you ask it to (see [Security](#security)).
  The one network request it makes itself is the dashboard's [quota check](#quota-check), which
  uses your Claude Code login and which `--no-quota` turns off.
- **Extensible.** Claude Code and Antigravity are built in. Any other agent can be added as a
  plugin that speaks JSON-RPC over stdin/stdout.

### Supported agents

| Agent | How it is supported | Reads |
|---|---|---|
| Claude Code | Built in | `~/.claude` |
| Antigravity | Built in | `~/.gemini` |
| Any other agent | A [plugin](#plugins) you write or install | Whatever the plugin reports |

Both built-in providers can send messages to a session, start new sessions and resume closed
ones. Override where a provider reads its state with `--provider-dir <AGENT_ID=DIR>`. The
dashboard's [quota check](#quota-check) can also read the Claude Code login from the macOS
Keychain.

## Quick start

```bash
brew install benmoriceau/tap/panoptes   # or: cargo install --locked panoptes-dash
panoptes                                # open the live dashboard
```

Keep working with your agents as usual: their sessions appear on their own. Use the arrow keys
to move, `Enter` to read a conversation, `s` to jump to a session's terminal, and `q` to quit.

## Installation

### Homebrew (macOS and Linux)

```bash
brew install benmoriceau/tap/panoptes
```

### Cargo (crates.io)

Requires Rust **1.88** or newer:

```bash
cargo install --locked panoptes-dash
```

Or install a prebuilt binary without compiling, using
[`cargo-binstall`](https://github.com/cargo-bins/cargo-binstall):

```bash
cargo binstall panoptes-dash
```

### Prebuilt binaries (GitHub Releases)

Download a prebuilt archive from the
[GitHub Releases](https://github.com/benmoriceau/panoptes/releases) page, verify it against
`SHA256SUMS.txt`, then place `panoptes` on your `PATH`.

### Build from source

```bash
# Install directly from Git
cargo install --locked --git https://github.com/benmoriceau/panoptes panoptes-dash

# Or clone and install locally
git clone https://github.com/benmoriceau/panoptes.git
cd panoptes
make install   # runs: cargo install --locked --path crates/panoptes-dash
```

## Usage

```bash
# Launch the live dashboard (refreshes every second)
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
panoptes start <agent-id> --cwd /path/to/repo [--model <model>]
panoptes start <agent-id> --cwd /path/to/repo --prompt "Audit the API routes" --json

# Resume a closed session with its agent's resume command, in a new terminal tab/window
# (full ID or unique prefix; the provider must support resuming)
panoptes resume <session-id> [--model <model>]
panoptes resume <session-id> --json

# Restart one session (stops the live process with SIGTERM and resumes with the latest CLI)
# or restart all open sessions (optionally filtered by --agent or --group, which must exist; the
# name of a group is matched ignoring case). A session that cannot be reopened, or whose process
# cannot be identified for certain, is refused and left running.
panoptes restart <session-id> [--model <model>]
panoptes restart --all [--agent <agent-id>] [--group <group>] [--model <model>] [--json]

# List available models for a provider, or switch models live (/model) or via --restart
panoptes model --list <agent-id> [--json]
panoptes model <session-id> --set <model> [--restart] [--json]
panoptes model --all --set <model> [--agent <agent-id>] [--group <group>] [--restart] [--json]

# Persist, read, or clear a group control plane's live bullet-list status summary
panoptes summary set <group> [--action "<ongoing action>"]... [--idle "<idle sessions>"] [--json]
panoptes summary get [<group>] [--json]
panoptes summary clear <group> [--json]

# Attach a third-party stdio plugin (see "Plugins" below)
panoptes --plugin ./target/release/examples/mock_custom_agent
```

Resuming runs the agent CLI's own resume command in a new tab, pane or window of your terminal:
`claude --resume=<id>` in the directory the session started in for Claude Code,
`agy --conversation=<id>` for the Antigravity CLI, and `agent.resume_session` for plugins.

### Options

Options go before or after the command. The values of a repeatable one add up, also when some are
given before the command and some after it.

| Option | Applies to | Default | Meaning |
|---|---|---|---|
| `--interval-ms <MS>` | all | `1000` | Refresh interval (minimum 100) |
| `--recent-hours <N>` | all | `24` | Include sessions closed within N hours (`0` disables the history scan). A session that closes while the dashboard is open also stays for N hours, and for at least one |
| `--provider-dir <AGENT_ID=DIR>` | all | provider default | Override a built-in provider's state directory (repeatable) |
| `--plugin <VALUE>` | all | none | Start a stdio plugin (repeatable, see [Plugins](#plugins)) |
| `--no-quota` | dashboard | off | Turn the [quota check](#quota-check) off. Subcommands accept the flag, but never check quotas |
| `--log-file <PATH>` | all | see [Logging](#logging) | Append logs to this file |

### Exit codes

The dashboard exits with status `0` when you quit it and `1` on an error. `SIGTERM`, `SIGHUP`
(closing its terminal window) and `SIGINT` also restore the terminal and shut the plugins down
first, then give the usual status of 128 plus the signal number: `143`, `129` and `130`. A second
signal ends it at once. A subcommand that is interrupted stops where it is, along with the external
commands (`osascript`, `tmux`…) it was running.

`list` and the commands that look a session up wait for every provider, up to 10 seconds: the
first read of a large session history can take a while. If a provider fails or needs longer,
`list` still exits with status `0`, but says that the list is incomplete and names the provider
(with `--json`, see `errors`).

`send` accepts `--from <session-id>` (or `PANOPTES_SESSION_ID`) to identify the sending
session for cross-session peer messaging; when omitted, Panoptes checks ancestor PIDs
automatically. Self-sends are refused. `send` exits with status `1` and prints `Error: …` on
stderr (nothing on stdout, even with `--json`) when the session is unknown, ambiguous, closed
or waiting for input, the message is empty, or the delivery fails, including a provider
answering `"ok": false`.

A session runs text that starts with `!` (a shell command) or `/` (a slash command) at once
instead of reading it, so `send` refuses such a message, also with spaces in front, unless you
pass `--allow-command`:

```bash
panoptes send --allow-command <session-id> "/compact"
```

A message from another session needs no flag: it starts with the name of its sender, which makes
it plain text. Neither does what you type in the dashboard's composer.

Messages sent to one terminal at the same moment, even by separate `panoptes` processes, are
typed one after the other, in no particular order. `send` waits up to 30 seconds for its turn,
then fails without typing anything.

An Antigravity session is refused while its conversation index or transcript cannot be read (it
is locked, or neither `sqlite3` nor `python3` works), because it may be waiting for a
confirmation that the message would answer. Try again in a moment.

`resume` exits the same way when the session is unknown, ambiguous or still running, its
provider cannot resume sessions (or this session, e.g. an Antigravity IDE conversation, a
Claude Code session whose transcript was deleted, or a workspace that no longer exists), its
plugin has stopped, or the launch fails. Only sessions that a provider discovered itself can be resumed; sessions pushed
by plugin notifications cannot.

### Keybindings

The bottom line shows the keys you need most, as many as fit. `?` lists all of them.

On the dashboard:

| Key | Action |
|---|---|
| `← ↑ ↓ →` / `h j k l` | Move between tiles |
| `PgUp` / `PgDn` | Move one screen up or down |
| `Home` / `End` | Go to the first or the last tile |
| `Tab` / `]`, `Shift+Tab` / `[`, `1`-`9` | Switch between the `All`, `Ungrouped` and group tabs |
| `N` | Create a new group tab (optionally toggle **Start control plane session** with `Tab`/`Space` to launch a coordinator session for the group, choosing its agent and folder; new sessions started in that group automatically receive instructions to register with it) |
| `D` | Delete the active group tab and move its tiles back to `Ungrouped` (asks for confirmation) |
| `g` | Assign the selected tile to a group: `Enter` or `1`-`9` assigns, `0` / `u` unassigns, `N` creates a group and assigns the tile to it, `D` deletes the highlighted group (asks for confirmation) |
| `Enter` / `Space` | Open the live conversation window (on the `+` tile: open the "Start New Session" dialog) |
| `n` / `+` | Open the "Start New Session" dialog (sessions started from a group tab are automatically attached to that group): `←/→` or `1`-`9` chooses the agent, `Tab`/`↓`/`↑` moves between Agent, Folder and the optional Prompt, `Enter` starts, `Esc` cancels |
| `i` / `m` | Open the conversation window and write a message to the selected session |
| `s` | Switch to the selected session's terminal tab/window; on a closed session that its provider can resume, resume it in a new tab/window instead (the footer then reads `s: Resume`) |
| `R` | Open the "Restart Session" dialog (the selected session, which is reopened if it is closed, or all open sessions shown in the active tab whose provider can restart them, with optional `--model` override) |
| `M` | Open the "Select Model" dialog (the selected session, or all open sessions shown in the active tab whose provider supports the chosen mode; live `/model` switch or restart with `--model`) |
| `x` | Hide the selected session until you close the dashboard (asks for confirmation; its files and its process stay untouched) |
| `c` | Hide / show all `close` sessions |
| `/` | Search the sessions by title, folder, id, peer name or agent (ignoring case; with several words, all must match). The tiles follow as you type, `Enter` keeps the search and `Esc` clears it. It works together with the tabs, the status filter and app-only mode |
| `Esc` | Clear the search (it never quits) |
| `f` | Cycle the status filter (`all`, `open`, `waiting for input`, `working`, `idle`, `close`) |
| `o` | Toggle the sort order (`stable` or `priority`) |
| `a` | Toggle app-only mode (show only sessions created through Panoptes during this run) |
| `e` | Show the errors since the dashboard started, in full and with their age. A failure stays at the bottom of the screen for 15 seconds, a provider error for as long as it lasts |
| `?` | Show every keyboard shortcut (also in the conversation window); `?`, `Esc` or `q` closes the list |
| `q` / `Ctrl+C` | Quit |

Quitting closes the dashboard at once and stops whatever only the dashboard needed, such as a
quota check. An action that is still in progress is finished first: a message being typed, a
session being started, resumed or restarted, or a file being saved. If that takes a moment, a
line in the terminal says so, and `Ctrl+C` quits without waiting.

In the conversation window:

| Key | Action |
|---|---|
| `↑ ↓` / `j k` / `PgUp` / `PgDn` / `u` / `d` | Scroll the conversation |
| `g` / `Home`, `G` / `End` | Jump to the top or the bottom (the bottom follows new messages) |
| `t` | Show / hide tool call lines |
| `i` / `m` | Write a message: `Enter` sends, `Ctrl+J` / `Shift+Enter` / `\+Enter` inserts a newline, `Esc` cancels |
| `s` | Switch to this session's terminal tab/window (or resume it, if it is closed and its provider can) |
| `R` | Open the "Restart Session" dialog |
| `M` | Open the "Select Model" dialog |
| `e` | Show the errors since the dashboard started |
| `?` | Show every keyboard shortcut |
| `Esc` / `Enter` / `q` | Close the window |

Tab groups are saved in `groups.json` (and control-plane status summaries in `summaries/`) in the platform config directory:
`~/Library/Application Support/panoptes/` on macOS, `$XDG_CONFIG_HOME/panoptes/` or
`~/.config/panoptes/` on Linux.

If one of the files there is damaged (or was written by a newer Panoptes), Panoptes starts
without its content, warns you, and leaves it in place so that you can repair it and restart.
The next change that Panoptes saves to that file first moves the damaged one to
`<file>.corrupt-<time>` next to it. A file that Panoptes has no permission to read is never
saved over.

Empty lock files in `locks/`, in the per-user state directory that also holds the
[log file](#logging), keep messages sent at the same moment apart. They can stay there.

On macOS and Linux only your user can open the files and directories Panoptes creates. A state
file from an older Panoptes gets these permissions at its next save. A directory that already
exists keeps its own.

### Logging

| Mode | Destination | Default level |
|---|---|---|
| Dashboard (no subcommand) | `--log-file`, else `panoptes.log` in the per-user state directory: `~/Library/Caches/panoptes/` (macOS), `$XDG_STATE_HOME/panoptes/` or `~/.local/state/panoptes/` (Linux), `%LOCALAPPDATA%\panoptes\` (Windows) | `info` |
| `list`, `show`, `send`, `start`, `resume`, `restart`, `model`, `summary` | stderr, or `--log-file` | `warn` |

Set the level with `PANOPTES_LOG` (falls back to `RUST_LOG`), using
[`tracing` filter directives](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html#directives):
`PANOPTES_LOG=debug`, `PANOPTES_LOG=panoptes_dash_core=debug,info`. Log files are appended to
(never rotated) and created readable by your user only. The text of messages you send is not
written to the logs. An invalid filter or an unwritable log file is reported as a warning
(in the TUI for the dashboard) and never stops the program.

If a background task of the dashboard crashes, the dashboard goes on and the details are written
to the log only; set `RUST_BACKTRACE=1` to include a backtrace.

## Plugins

Plugins add support for agents that are not built in. A plugin reports its sessions, the links
between them and their conversations, and can opt in to sending messages, starting sessions and
resuming closed ones. Plugins are separate processes that speak
newline-delimited JSON-RPC 2.0 over stdin/stdout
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

If a plugin stops while the dashboard is running, its sessions are shown as closed and it is
started again after a second, then after longer and longer waits. After 5 restarts in a row that
do not keep it running for a minute, it stays stopped until you restart the dashboard. The
dashboard shows the reason among its errors. A message or a session launch that was in progress
fails and is not repeated.

To build a plugin or a new built-in provider step by step, follow
[docs/recipes/new-protocol-implementation.md](docs/recipes/new-protocol-implementation.md).

## Security

Panoptes types text into real terminals and launches agent CLIs, so it is careful about when
it does:

- It opens no listening socket. The only network request it makes itself is the dashboard's
  [quota check](#quota-check).
- A message is typed into a session only through the provider that discovered that session,
  only if that provider supports sending, and only after it checks again that the session is
  still live and not waiting on a confirmation prompt. Messages are sanitized and capped in
  length first.
- `panoptes send` refuses a message that the session would run as a shell or slash command,
  unless `--allow-command` is given, so an agent that sends messages does not run commands in
  another session unnoticed.
- Messages typed in the dashboard reach a plugin session only through the plugin's own
  `agent.send_message` method, and only if its handshake sets `supports_send_message`. The
  dashboard never types into a terminal on a plugin's behalf. Likewise, closed plugin sessions
  are resumed only through the plugin's `agent.resume_session` method, when its handshake sets
  `supports_resume_session`.
- Transcripts and plugin output are untrusted text. Terminal escape sequences and other control
  characters are removed before anything is displayed, so content that an agent read cannot
  write your clipboard, rename your window or redraw your screen.

The full set of rules is in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#7-security-boundaries-runtime-files--logging).

### Quota check

To show your remaining quotas in the footer, the dashboard does this when it opens, then every
30 seconds, or less often while it fails:

- **Claude Code**, if `claude` is on your `PATH`: it reads your Claude Code OAuth token from
  `~/.claude/.credentials.json` (or the directory set with `--provider-dir claude-code=DIR`). On
  macOS, if it can't read that file, it reads the `Claude Code-credentials` Keychain item
  instead. It then has `curl` request `https://api.anthropic.com/api/oauth/usage` with that
  token, naming itself `panoptes/<version>`. The token is passed to `curl` over stdin, so it
  never shows up in the process list, and it is never logged or saved. Without a token, or with
  an expired one, no request is made.
- **Antigravity**: it runs `agy usage --json`, which may contact Antigravity's own service.

When a check fails (for example while you are offline), the footer keeps the last figures and
shows their age once they are more than a minute old: `(3m old)`. After 15 minutes without a
successful check it drops them. It also drops a figure whose session or week has ended since it
was read. Logging out of Claude Code, or uninstalling either tool, removes its figures at the
next check.

After a failure, the dashboard tries again 30 seconds later. If that fails too, it waits twice as
long each time, up to 5 minutes, until a check succeeds. Claude Code and Antigravity are counted
separately. So figures can take up to 5 minutes to come back once you are online or logged in
again; restart the dashboard to check at once.

Nothing about your sessions is sent, and Panoptes makes no other network request itself. The
agent CLIs it runs for you (to start or resume a session, or to list models with `agy models`)
and the plugins you install do their own networking.

To turn the check off, start the dashboard with `panoptes --no-quota`. It then reads no
credentials, runs neither `curl` nor `agy usage`, and leaves the quotas out of the footer.
`list`, `show` and the other subcommands never check quotas.

## Agent Skill

This repository includes a `panoptes` agent skill at
[`.agents/skills/panoptes/SKILL.md`](.agents/skills/panoptes/SKILL.md). It teaches a coding
agent to use the `panoptes` CLI to list sessions, read their conversations, follow the links
between them, and check their context, token and cost usage.

## Development

Panoptes is a Rust workspace of four crates: `panoptes-dash-protocol` (wire types and plugin
SDK), `panoptes-dash-core` (polling engine, plugin host and terminal integration),
`panoptes-dash-providers` (the built-in agents) and `panoptes-dash` (the `panoptes` CLI and
dashboard). A [Makefile](Makefile) wraps the common tasks:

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
make deny             # Audit the dependencies: advisories, licenses, sources (needs cargo-deny)
make ci               # fmt.check + lint + test + doc (what CI runs)
make run              # Start the live TUI dashboard (alias: make start)
make run.list         # Run `panoptes list`
```

### Testing

`make test` runs unit, snapshot, property, and end-to-end tests without touching your real home
directory, real terminal, or any LLM API (zero tokens consumed):

- **CLI end-to-end tests** (`crates/panoptes-dash/tests/*.rs`, including `e2e_cli.rs`): run the
  compiled `panoptes` binary in an isolated temporary `HOME`/XDG environment against a live
  zero-token simulated `claude` process (with an interactive fake `ps`/`tmux` on an isolated
  `PATH`) and a stateful POSIX `sh` stdio JSON-RPC plugin.
- **TUI end-to-end tests** (`crates/panoptes-dash/tests/e2e_tui.rs`, Unix): spawn the real
  `panoptes` TUI attached to a pseudo-terminal (`rustix::pty`), render its output into an
  in-memory VT100 screen buffer, and exercise live status updates, detail-view messaging,
  starting and resuming simulated sessions, hiding tiles, and persisting tab groups across
  restarts.

Run just the simulated-agent end-to-end suites with:

```bash
cargo test -p panoptes-dash --test e2e_cli --test e2e_tui
```

Contributions are welcome. Read [AGENTS.md](AGENTS.md) first: it covers where code lives, the
coding and testing rules, and the checklist to go through before you commit.

## Documentation

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): system architecture, how components
  communicate, and subsystems
- [crates/panoptes-dash-protocol/README.md](crates/panoptes-dash-protocol/README.md): overview
  of the agent protocol, the interface to implement, and how the Claude Code and Antigravity
  providers implement it
- [docs/PROTOCOL.md](docs/PROTOCOL.md): wire types and the third-party stdio plugin protocol
- [docs/recipes/new-protocol-implementation.md](docs/recipes/new-protocol-implementation.md):
  step-by-step recipe to support a new coding agent
- [docs/RELEASING.md](docs/RELEASING.md): maintainer release guide (GitHub Releases, Homebrew
  tap, crates.io)

## License

Copyright 2026 Benoit Moriceau. Licensed under the [Apache License, Version 2.0](LICENSE). See
[NOTICE](NOTICE) for attribution details.
