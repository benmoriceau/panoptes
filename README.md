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
  `waiting on command`, `waiting for input`, `idle`, `close`), title, session ID, working directory, PID and
  age. `waiting on command` is a working session that only waits for a shell command, either one in the
  background or one that has run for 10 seconds: it needs nothing from you, and you can still message it. The header counts these
  as `on command`, apart from `working`; with `--json`, their `status` is still `working`, with
  `"waiting_kind": "command"`.
  Sessions closed in the last 24 hours stay visible, and sessions that exit while you watch
  are marked `close`.
- **The connections between agents.** All cross-session messaging goes through the
  `panoptes` protocol (`panoptes send --from <sender> <target> "<message>"`) rather than
  agent-specific tools. Panoptes persists cross-agent links across Claude Code, Antigravity,
  and plugins, draws connected groups as a graph with arrows and message counts, highlights
  the arrows of the selected session, and shows `⇄ Peers:` labels even on standalone tiles whose
  peers live on another tab.
- **The full conversation, live.** Open any session to follow its transcript as it grows,
  including tool calls and the messages it exchanged with its peers.
- **Context, tokens and cost.** Context window usage (`Ctx: 175.8k/1M (18%)`), total tokens
  (`Tok: 3.96M`) and estimated spend in USD (`$4.34`) on each tile, with a total for the
  dashboard. Spend is an estimate at public API prices, not what your subscription bills. An
  Antigravity session gets one for Claude models and for `gemini-4-carbon`, `gemini-4-neon`,
  `gemini-helium` and `gemini-4-hydrogen`, and shows no cost if any of its steps ran on another
  model, such as an orchestrator. The bottom border of a tile and the conversation window show the
  model and its effort level (`claude-opus-5-6 · high`), when the agent reports them. The footer
  shows what is left of your Claude Code and Antigravity session (5-hour) and weekly quotas (see
  [Quota check](#quota-check)).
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
panoptes start <agent-id> --cwd /path/to/repo [--model <model> [--effort <level>]]
panoptes start <agent-id> --cwd /path/to/repo --prompt "Audit the API routes" --json

# Resume a closed session with its agent's resume command, in a new terminal tab/window
# (full ID or unique prefix; the provider must support resuming)
panoptes resume <session-id> [--model <model> [--effort <level>]]
panoptes resume <session-id> --json

# Restart one session (stops the live process with SIGTERM and resumes with the latest CLI)
# or restart all open sessions (optionally filtered by --agent or --group). A session that
# cannot be reopened, or whose process cannot be identified for certain, is refused and left
# running.
panoptes restart <session-id> [--model <model> [--effort <level>]]
panoptes restart --all [--agent <agent-id>] [--group <group>] [--model <model> [--effort <level>]] [--json]

# List available models for a provider (id, name and effort levels, tab-separated), or switch models live (/model) or via --restart
panoptes model --list <agent-id> [--json]
panoptes model <session-id> --set <model> [--effort <level>] [--restart] [--json]
panoptes model --all --set <model> [--effort <level>] [--agent <agent-id>] [--group <group>] [--restart] [--json]

# Persist, read, or clear a group control plane's live bullet-list status summary
panoptes summary set <group> [--action "<ongoing action>"]... [--idle "<idle sessions>"] [--json]
panoptes summary get [<group>] [--json]
panoptes summary clear <group> [--json]

# Create, inspect, start, and message factories (blueprints, restricted Manager, and Units)
panoptes factory create <name> [--cwd <dir>] [--agent <id>] [--model <model> [--effort <level>]] [--json]
panoptes factory add-unit <blueprint> --title "<tile title>" --role "<responsibilities>" --agent <id> --model <model> [--effort <level>] [--doc <path>]... [--sub-unit] [--json]
panoptes factory remove-unit <blueprint> "<unit title>" [--json]
panoptes factory list [--json]
panoptes factory show <blueprint> [--json]
panoptes factory delete <blueprint> [--json]
panoptes factory export <blueprint> <folder> [--force] [--json]
panoptes factory import <file> [--name <blueprint>] [--json]
panoptes factory start <blueprint> [--name <factory>] [--cwd <dir>] [--json]
panoptes factory start-missing <factory> [--json]
panoptes factory ask <factory> "<request>" [--json]
panoptes factory whoami <factory> [--json]

# Attach a third-party stdio plugin (see "Plugins" below)
panoptes --plugin ./target/release/examples/mock_custom_agent
```

`--effort` sets the effort level of the model given with it, in the provider's own words; `model
--list` shows the levels each model accepts. Claude Code cannot change it in a running session, so
`model --set <model> --effort <level>` fails there without `--restart`. For Antigravity, `--list` prints one
row per model with its levels (`gemini-4-neon`); full slugs such as `gemini-4-neon-high` still work as
a model.

A model belongs to one agent. `restart --all` and `model --all` with a model therefore change nothing and
exit with status `1` if the matching sessions belong to several agents: choose one with `--agent`.

The agent, model and effort of a blueprint are those of its Manager. Each Unit has its own agent and
model, and optionally an effort, and takes nothing from the Manager: without an effort, the agent's
default applies. `add-unit` needs `--agent` and `--model`. An attached document that does not exist is
skipped without a warning, and the agent gets no access to its folder. `factory show` prints a role of
several lines indented below `role:`; with `--json`, the role is given exactly as saved.

A blueprint saved by an earlier version can have Units without an agent or a model. You can still edit it,
but no new factory starts from it: `start` exits with status `1` and names those Units, and the dashboard
refuses too. Choose what is missing in the dashboard, or remove each of them with `remove-unit` and add it
again with `add-unit`. Running factories are not affected, and neither is `start-missing`: there, a Unit
without an agent still runs on its factory's agent, model and effort, and one without a model on its agent's
default.

A factory keeps the blueprint as it was at its start. Editing, renaming or deleting the blueprint, in the
dashboard or with `add-unit`, `remove-unit` and `delete`, changes nothing in the factory, not even for
sessions launched or restarted later. To add a Unit to a running factory, press `+` on its tab: it joins
that factory only, and not the blueprint. Nothing else in a running factory can be changed, but `M` and
`R` still work on each session.

One blueprint can have several factories, each with its own tab, Manager and Units: press `F`, then `Enter`
on the blueprint, or run `factory start <blueprint> --name <factory>`. Without `--name`, a factory gets its
blueprint's name, and `start` refuses, with exit status `1`, if the blueprint has a factory already. A name
that another tab has is refused too. `--cwd` gives the factory another folder than the blueprint's. If your
factories change files, give each a folder of its own, such as a git worktree: factories in one folder share
its files and its checkout. A status summary left by an earlier tab of the same name is deleted.

`ask`, `whoami`, `start-missing`, `summary` and every `--group` take the factory's name; `create`,
`add-unit`, `remove-unit`, `show`, `delete`, `export` and `start` take the blueprint's. `factory list` also shows
factories whose blueprint was deleted, but not with `--json`.

`factory export <blueprint> <folder>` writes a blueprint to `<folder>/<name>.blueprint.json`, to keep it or
to take it to another machine. The folder must exist, and an existing file is left as it is unless you give
`--force`. In the file name, characters other than letters, digits, spaces, `-`, `_` and `.` become `-`.
Only the blueprint is exported, not its factories or their sessions. `factory import <file>` saves it as a
new blueprint and starts nothing. It never overwrites one: if the name is taken, give another with
`--name`. Neither command takes a file larger than 1 MiB: `export` refuses a blueprint that would need
one. `import` also refuses a file in another format or from a newer format version. In the
dashboard, press `F`, then `E` on a blueprint or `I`; the export there never overwrites.

An exported file holds the roles of the Units and local paths (the folder and the attached documents), so
check it before you share it. Check an imported blueprint with `factory show` before you start it: its roles
are instructions to your agents, and its folder and documents decide where they work and what they can
read. The paths are kept as written, so on another machine you may have to change them.

Each session is launched under the name `<factory>: <title>`, such as `Acme 2: Planner`. Links, the top edge
of a tile and the output of `send` show that name for Claude Code; the title in the tile is just `Planner`.

`factory start-missing` launches the Manager and Units of a factory that have no open session, from the
factory's own definition. Both it and `factory start` launch nothing if an agent the factory needs is not
available or cannot receive messages, or if the factory cannot be saved. They then wait up to 30 seconds for
the sessions they launched to appear and add them to the factory; with `--json`, `result.session_id` names
each one. They warn on stderr about any they did not find, and still exit with status `0`. Look at the window
of such a session before you run `start-missing`, as it may be asking a question: it is not part of the
factory, so that would launch it a second time. A Unit whose session is in the factory and open is never
launched again. If a launch fails, the command exits with status `1`; the factory and the sessions launched
before it stay, and `start-missing` launches the rest.

A session stays in its factory when you move it to another tab: the Manager still gets what you type in the
Manager Input bar or send with `factory ask`, and `start-missing` launches no second one while it is open.
Only in the factory's own tab does its tile show that it is the Manager.

Before you start a factory, check two things:

- The sessions run `panoptes` themselves, to find each other, to report and to publish the status summary.
  The `panoptes` on their `PATH` must have `factory whoami`, or the Units cannot find their Manager. The
  0.1.0 release does not have it. A newer build can show the same version number, so check that `panoptes
  factory whoami --help` works.
- Antigravity asks whether you trust a folder that is new to it, and the sessions wait for your answer. If
  that takes longer than the 30 seconds, they never join the factory. Trust the folder first, by running
  `agy` in it once, or start the factory from the dashboard, which looks for its sessions for 30 minutes
  while it stays open.

Antigravity can also ask for approval before a session runs `panoptes`, for example `panoptes send`. That
session then waits until you answer in its window, unless you allow the command permanently there.

The dashboard can stay open meanwhile. It shows what a command changed in the factories and tab groups at
its next update, and neither undoes what the other has saved. If both change the same blueprint, factory
or tile at the same moment, the last save counts for all of it. The sessions of a factory are kept one by
one, so none that either has added is lost. Do not start a factory under the same name in the dashboard and
with a command within the same second: both can succeed, and one then replaces the other. A dashboard of an
earlier version does undo what others saved: restart it after an update of Panoptes.

`factory whoami` is for those sessions. It prints which session runs it, its part in the factory, and the
sessions of the Manager and of each Unit. Those that have not joined the factory yet are found by their
name, but only if their agent reports that they started after the factory: an older one belongs to an
earlier factory of the same name. With `--json`, `manager` is `null` until the Manager is open and found.

The calling session is the one that `PANOPTES_SESSION_ID` names. If that is not set, it is the open session
found through the parent processes. The variable its agent sets (`CLAUDE_CODE_SESSION_ID` or
`ANTIGRAVITY_CONVERSATION_ID`) decides if several sessions share that process, if the processes cannot be
read, or if its session has no known process. It does not count if the processes show that the command runs
outside that session: a shell opened from one can still have it. The command exits with status `1` if this
finds no session, or cannot tell which one it is.

The Manager never has sub-agents, nor does a Unit without `--sub-unit`. Claude Code enforces this.
Antigravity cannot, so there it is only a rule in the prompt; the editors, `factory create`, `add-unit`,
`show` and every start say so. Those three commands do not start plugins, so for a plugin's agent they
say that it is checked at start.

Resuming runs the agent CLI's own resume command in a new tab, pane or window of your terminal:
`claude --resume=<id>` in the directory the session started in for Claude Code,
`agy --conversation=<id>` for the Antigravity CLI, and `agent.resume_session` for plugins.
Without `--model`, the session keeps the model it last ran on: Claude Code restores it, and for
Antigravity `panoptes` passes it, with its effort level, if `agy` still lists it. A session of a factory
also gets its access to the attached documents back and, in Claude Code, its sub-agent block and its
effort: the one it was launched with. If you do pick a model, that effort no longer applies, now or later:
without `--effort`, the agent's default does. `panoptes` cannot tell if you changed the model inside the
session, with `/model` for example. The block and the documents stay either way. A session whose Unit an
earlier version of `panoptes` removed from the factory is reopened without sub-agents, even if the Unit
allowed them, and without the documents. A closed session that a newer one of the same Unit (or a new
Manager) has replaced still counts as part of the factory, and gets all of this back too. So does one that
you moved to another tab, as long as the factory's own tab exists: deleting that tab ends it. Restarting
works the same way, and so do the dashboard's `s`, `R` and `M`.

### Options

| Option | Applies to | Default | Meaning |
|---|---|---|---|
| `--interval-ms <MS>` | all | `1000` | Refresh interval (minimum 100) |
| `--recent-hours <N>` | all | `24` | Include sessions closed within N hours (`0` disables the history scan) |
| `--provider-dir <AGENT_ID=DIR>` | all | provider default | Override a built-in provider's state directory (repeatable) |
| `--plugin <VALUE>` | all | none | Start a stdio plugin (repeatable, see [Plugins](#plugins)) |
| `--no-quota` | dashboard | off | Turn the [quota check](#quota-check) off. Subcommands accept the flag, but never check quotas |
| `--log-file <PATH>` | all | see [Logging](#logging) | Append logs to this file |

### Exit codes

The dashboard exits with status `0` when you quit it and `1` on an error. `SIGTERM`, `SIGHUP`
(closing its terminal window) and `SIGINT` also restore the terminal and shut the plugins down
first, then give the usual status of 128 plus the signal number: `143`, `129` and `130`. A second
signal ends it at once. The subcommands do not handle signals: one that is interrupted stops where
it is.

`list` and the commands that look a session up wait for every provider, up to 10 seconds: the
first read of a large session history can take a while. If a provider fails or needs longer,
`list` still exits with status `0`, but says that the list is incomplete and names the provider
(with `--json`, see `errors`).

`send` accepts `--from <session-id>` (or `PANOPTES_SESSION_ID`) to identify the sending session
for cross-session peer messaging; when omitted, Panoptes finds the session as `factory whoami`
does (see above). If it cannot tell, the message is sent without a sender. Self-sends are
refused. `send` exits with status `1` and prints `Error: …` on stderr (nothing on stdout, even
with `--json`) when the session is unknown, ambiguous, closed or waiting for input, the message
is empty, or the delivery fails, including a provider answering `"ok": false`.

Messages sent to one terminal at the same moment, even by separate `panoptes` processes, are
typed one after the other, in no particular order. `send` waits up to 30 seconds for its turn,
then fails without typing anything.

`resume` exits the same way when the session is unknown, ambiguous or still running, its
provider cannot resume sessions (or this session, e.g. an Antigravity IDE conversation, a
Claude Code session whose transcript was deleted, or a workspace that no longer exists), or the
launch fails. Only sessions that a provider discovered itself can be resumed; sessions pushed
by plugin notifications cannot.

### Keybindings

On the dashboard:

| Key | Action |
|---|---|
| `← ↑ ↓ →` / `h j k l` | Move between tiles |
| `Tab` / `]`, `Shift+Tab` / `[`, `1`-`9` | Switch between the `All`, `Ungrouped` and group tabs |
| `n` | Create a new group tab (optionally toggle **Start control plane session** with `Tab`/`Space` to launch a coordinator session for the group, choosing its agent and folder; new sessions started in that group automatically receive instructions to register with it) |
| `F` | Open the **Factories** modal (create/edit/delete saved factory blueprints, export the highlighted one to a folder with `E` or import one from a file with `I`, define Units with title, role, optional attached documents, and `Work in sub-unit`, choose the agent, model and effort of the Manager on the blueprint's **Manager** row and those of each Unit on its **Runs on** row, where a Unit needs an agent and a model, write each Unit's **Role** in a box of several lines, and start a factory with its fixed dispatch-only **Factory Manager**). Below each blueprint are the factories started from it, with how many of their sessions are open. `Enter` on a blueprint starts a factory; if it has one already, or a tab has its name, a dialog asks for the **Name** and **Folder** of the new one. A blueprint with Units that lack an agent or a model, from an earlier version, is not started until you choose them. `differs from blueprint` means that the two no longer have the same Units, agent or models, because the blueprint was edited or a Unit was added with `+`. `Enter` on a factory starts the sessions it is missing, and on its tab `F` highlights it. A factory is deleted with its tab (`D`). On a Factory tab, `m`/`i` focuses the inline **Manager Input** bar directly below the Summary section, `+` adds a new Unit to that factory only (not to its blueprint), and direct messaging to individual Units is blocked. If an agent asks whether to trust the folder, answer in each window it opened: the session joins its tile once it has started (up to 30 minutes later) |
| `D` | Delete the active group tab and move its tiles back to `Ungrouped` (asks for confirmation) |
| `g` | Assign the selected tile to a group (or unassign, create and assign, or delete a group) |
| `Enter` / `Space` | Open the live conversation window (on the `+` tile: open the "Start New Session" dialog) |
| `+` | Open the "Start New Session" dialog (sessions started from a group tab are automatically attached to that group): `←/→` or `1`-`9` chooses the agent, `Tab`/`↓`/`↑` moves between Agent, Folder and the optional Prompt, `Enter` starts, `Esc` cancels |
| `i` / `m` | Open the conversation window and write a message to the selected session |
| `s` | Switch to the selected session's terminal tab/window; on a closed session that its provider can resume, resume it in a new tab/window instead (the footer then reads `s: Resume`) |
| `R` | Open the "Restart Session" dialog (selected session or all eligible sessions in the active tab, with an optional model and effort level: `↑/↓` picks the model, `←/→` in the Effort field one of the levels it supports). If you pick a model for the whole tab, only sessions of the selected session's agent are restarted, and the dashboard says how many it left out |
| `M` | Open the "Select Model" dialog (selected session or all eligible sessions in the active tab): pick a model and optionally an effort level, then apply them live (`/model`) or by a restart (`--model`). For the whole tab, that is every session of the selected session's agent; the dashboard says how many others it left out. Picking an effort level moves the mode to Restart if the agent can restart sessions, because not every agent can change it live. You can move it back: Antigravity then changes both live, while Claude Code refuses. In Claude Code, a live switch also saves the model as the default for new sessions; a restart does not |
| `x` | Dismiss the selected session tile for this run (asks for confirmation; completely detached from `D` group deletion) |
| `c` | Hide / show `close` sessions |
| `f` | Cycle the status filter (`all`, `open`, `waiting for input`, `working`, `waiting on command`, `idle`, `close`) |
| `o` | Toggle the sort order (`stable` or `priority`) |
| `a` | Toggle app-only mode (show only sessions created through Panoptes during this run) |
| `r` | Force a redraw |
| `q` / `Esc` / `Ctrl+C` | Quit |

Quitting closes the dashboard at once and stops whatever only the dashboard needed, such as a
quota check. An action that is still in progress is finished first: a message being typed, a
session being started, resumed or restarted, or a file being saved. If that takes a moment, a
line in the terminal says so, and `Ctrl+C` quits without waiting.

In the dialogs, text longer than its one-line field scrolls with the cursor, with `…` where it is hidden.
A Unit's **Role** has a box of several lines with a `used/2000` counter: `Enter`, `Shift+Enter`, `Alt+Enter`
or `Ctrl+J` starts a new line, `↑`/`↓` move between the lines as displayed, and `Ctrl+S` saves the Unit. A
Unit title has at most 64 characters, and the name of a factory or tab at most 32. In the name, folder,
file, title, role and document fields of the factory and new-tab dialogs, a paste that would exceed the limit
is cut there, and the dialog says how many characters were not pasted.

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
| `Esc` / `Enter` / `q` | Close the window |

Tab groups are saved in `groups.json`, factory blueprints and active instances in `factories.json`,
and control-plane status summaries in `summaries/` in the platform config directory:
`~/Library/Application Support/panoptes/` on macOS, `$XDG_CONFIG_HOME/panoptes/` or
`~/.config/panoptes/` on Linux.

If one of the files there is damaged (or was written by a newer Panoptes), Panoptes starts
without its content, warns you, and leaves it in place so that you can repair it and restart.
The next change that Panoptes saves to that file first moves the damaged one to
`<file>.corrupt-<time>` next to it. A file that Panoptes has no permission to read is never
saved over. Once it can read `groups.json` or `factories.json` again, the next save adds its changes
to what is in there.

Empty lock files in `locks/`, in the per-user state directory that also holds the
[log file](#logging), keep messages sent at the same moment apart. Those next to the files above
(`<file>.lock`, on macOS and Linux) do the same for saves. They can all stay there.

### Logging

| Mode | Destination | Default level |
|---|---|---|
| Dashboard (no subcommand) | `--log-file`, else `panoptes.log` in the per-user state directory: `~/Library/Caches/panoptes/` (macOS), `$XDG_STATE_HOME/panoptes/` or `~/.local/state/panoptes/` (Linux), `%LOCALAPPDATA%\panoptes\` (Windows) | `info` |
| `list`, `show`, `send`, `start`, `resume`, `restart`, `model`, `summary`, `title`, `factory` | stderr, or `--log-file` | `warn` |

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
30 seconds:

- **Claude Code**, if `claude` is on your `PATH`: it reads your Claude Code OAuth token from
  `~/.claude/.credentials.json` (or the directory set with `--provider-dir claude-code=DIR`). On
  macOS, if it can't read that file, it reads the `Claude Code-credentials` Keychain item
  instead. It then has `curl` request `https://api.anthropic.com/api/oauth/usage` with that
  token. The token is passed to `curl` over stdin, so it never shows up in the process list, and
  it is never logged or saved. Without a token, or with an expired one, no request is made.
- **Antigravity**: it runs `agy usage --json`, which may contact Antigravity's own service.

When a check fails (for example while you are offline), the footer keeps the last figures and
shows their age once they are more than a minute old: `(3m old)`. After 15 minutes without a
successful check it drops them. It also drops a figure whose session or week has ended since it
was read. Logging out of Claude Code, or uninstalling either tool, removes its figures at the
next check.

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
  starting and resuming simulated sessions, dismissing tiles, and persisting tab groups across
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
