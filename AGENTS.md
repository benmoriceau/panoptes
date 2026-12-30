# AGENTS.md

How to change this repository, for humans and coding agents alike. Read it before editing, and
go through the checklist at the end before you commit.

## The project in one minute

`panoptes` monitors live coding-agent sessions (through built-in providers and third-party
plugins) from a terminal dashboard and a CLI. There is no server. Four crates, with
dependencies pointing one way only:

```
panoptes-dash-protocol  →  panoptes-dash-core           →  panoptes-dash-providers  →  panoptes-dash
wire types, plugin SDK   interfaces, engine,           built-in agent            CLI + TUI binary
                         provider_support, plugin      providers                 (`panoptes`)
                         host, terminals
```

- `panoptes-dash-protocol` never depends on the others: it is the contract with third-party plugins.
- `panoptes-dash-core` is a library: interfaces, engine, shared provider primitives
  (`provider_support`), plugin host, and terminals. No printing, no `anyhow`, no CLI
  concerns, and no references to specific agent providers.
- `panoptes-dash-providers` holds the built-in agent providers and their registration
  (`register_builtin_providers`), keeping agent-specific discovery and parsing isolated from
  the rest of the workspace.
- `panoptes-dash` wires everything together (`bootstrap.rs`), owns all user-facing output, and
  installs the `panoptes` binary.

Further reading: `README.md` (installation, usage, flags, keybindings),
`docs/ARCHITECTURE.md` (component communication, discovery, security, logging),
`docs/PROTOCOL.md` (plugin protocol, wire types),
`docs/recipes/new-protocol-implementation.md` (step-by-step playbook for adding a new agent
provider or stdio plugin), `docs/RELEASING.md` (release process), and the `//!` paragraph at
the top of every module, which says what that module owns.

## Toolchain and the CI gate

- Rust edition 2024, MSRV **1.88** (`rust-version` in `Cargo.toml`). Don't use anything newer;
  CI checks it.
- `make ci` runs `fmt.check`, `lint` (clippy on all targets, `-D warnings`), `test` and `doc`
  (`-D warnings`). It must pass before every commit.
- The Makefile auto-detects rustup `+stable` for rustfmt, clippy, rustdoc and coverage, and
  falls back to the default `cargo` on PATH when rustup is absent. Pass `TOOLCHAIN=` to force
  the default toolchain.
- GitHub Actions (`.github/workflows/ci.yml`) runs on pushes to `main` and on pull requests:
  rustfmt, clippy, tests on Ubuntu **and** macOS, an MSRV check, a dependency audit and coverage.
  Every job uses `--locked`, so commit `Cargo.lock` together with dependency changes.
- The dependency audit is `cargo deny`, configured in `deny.toml`: security advisories,
  unmaintained and yanked crates, licenses, registries, and a second copy of crossterm. As new
  advisories appear without a commit, they are also checked every Monday
  (`.github/workflows/audit.yml`). Run `make deny` after changing a dependency; `make ci` leaves
  it out. Prefer an upgrade or another crate to an ignored advisory: an entry in `ignore` needs a
  written `reason`.
- Narrower commands while iterating:
  - `make test.core`, `make test.providers`, `make test.cli`, `make test.protocol`
  - `cargo test -p panoptes-dash --bin panoptes tui::widgets::session_tile` (unit tests by path)
  - `cargo test -p panoptes-dash --test resume` (one end-to-end test file)
  - `make coverage` (needs `cargo-llvm-cov`), `make deny` (needs `cargo-deny`)

## How to make a change

1. Find the module that owns the behaviour (table below, or the module's `//!` doc). Put new code
   next to its siblings; don't create catch-all `utils` modules.
2. Write or update tests in the same change (see [Testing](#testing)). A bug fix starts with a
   test that fails without it.
3. Keep files focused. When a file grows past roughly 800 lines of non-test code, or mixes
   unrelated concerns, split it into a module directory the way `engine/`, `plugin_host/`,
   built-in providers, and `tui/` are split. Move tests into a sibling `tests.rs` when they dwarf
   the code.
4. No compatibility shims: when you move or rename something, update every caller in the same
   change instead of leaving a re-export behind.
5. Update the docs the change touches (see [Docs checklist](#docs-checklist)).
6. Run `make ci`.
7. Commit in small, focused commits. Subject line: `area: what changed`, imperative mood, with a
   lower-case area such as `tui:`, `core:`, `cli:`, `protocol:`, `plugin host:`, `providers:`,
   `docs:` or `deps:`. Example: `core: bound the plugin notification queue`. Never
   commit secrets, binaries, `.env`, `*.snap.new` / `*.pending-snap` files, or data copied from
   a real user home directory.

## Where things live

| To change… | Go to |
|---|---|
| Wire types (sessions, usage, links, conversations, JSON-RPC) | `crates/panoptes-dash-protocol/src/{session,provider,link,conversation,dashboard,action,notification,json_rpc,methods,error_codes}.rs`, all exported from `lib.rs` |
| The plugin SDK loop | `crates/panoptes-dash-protocol/src/sdk.rs`, plus `examples/mock_custom_agent.rs` |
| Polling, merging, closing and dismissing sessions | `crates/panoptes-dash-core/src/engine/{mod,poll,store}.rs` |
| How long closed sessions stay, and how many sessions and transcripts a plugin can push | `crates/panoptes-dash-core/src/engine/{retention,pushed_conversations}.rs` |
| Account quota checks, and how long their figures are kept | `crates/panoptes-dash-core/src/engine/quotas.rs`; the lookups are `crates/panoptes-dash-providers/src/*/quota.rs` |
| Stripping terminal control codes and disguising invisible characters from displayed text, and limiting its length | `crates/panoptes-dash-core/src/display_text.rs`, applied to each field in `engine/display.rs` |
| The transcript as the providers, the engine and the dashboard share it | `crates/panoptes-dash-core/src/conversation.rs` |
| Communication links and clusters | `crates/panoptes-dash-core/src/engine/{links,clustering}.rs` |
| Message routing, session launch, resume and restart, model and title changes, and their trust policy | `crates/panoptes-dash-core/src/engine/{send,start,resume,restart,model,title,conversation}.rs` |
| Shared provider primitives (JSONL reader, text helpers, PID liveness, blocking pool) | `crates/panoptes-dash-core/src/provider_support/*` |
| Built-in agent providers | `crates/panoptes-dash-providers/src/*`, registered in `panoptes_dash_providers::register_builtin_providers` |
| A new built-in agent | a new module under `crates/panoptes-dash-providers/src/` (playbook: `docs/recipes/new-protocol-implementation.md`) |
| Hosting third-party plugins, and restarting those that stop | `crates/panoptes-dash-core/src/plugin_host/{mod,supervisor,process,rpc,lines,discovery,push_gate}.rs` |
| Focusing, typing into, or launching sessions in terminals | `crates/panoptes-dash-core/src/terminal/` (`focus.rs`, `deliver.rs`, `launch.rs`, `shell_line.rs`, `backends/<terminal>.rs`) |
| Typed errors | `crates/panoptes-dash-core/src/error.rs`, `terminal/error.rs`, `plugin_host/error.rs` |
| Flags and subcommands | `crates/panoptes-dash/src/cli.rs`, then `commands/<command>.rs` |
| Process wiring, log destination | `crates/panoptes-dash/src/bootstrap.rs`, `bootstrap/{logging,paths}.rs` |
| Status icons, token/cost/age formatting | `crates/panoptes-dash/src/format.rs` (shared by CLI and TUI) |
| Measuring, truncating, wrapping text | `crates/panoptes-dash/src/text.rs` |
| Loading and saving the JSON state files, keeping damaged ones | `crates/panoptes-dash-core/src/state_file.rs` |
| Creating files and directories that only the user can open (use it for every one panoptes creates) | `crates/panoptes-dash-core/src/private_files.rs` |
| Persisting the user's tab groups | `crates/panoptes-dash/src/tab_groups.rs` |
| Anything in the dashboard UI | `crates/panoptes-dash/src/tui/` (see [TUI rules](#tui-rules)) |

Vocabulary:

- A **cluster** is a set of sessions the engine found talking to each other
  (`DashboardState::groups`, id `cluster:<agent_id>/<session_id>`).
- A **tab group** is a tab the user created in the TUI (`tab_groups.rs`).
- A session is identified by a `SessionEndpoint` (`agent_id` + `session_id`), never by
  `session_id` alone.

## Rust rules

- Lints are defined once in `[workspace.lints]`; every crate opts in with
  `[lints] workspace = true`. Don't silence a lint with `#[allow]` unless there is no reasonable
  fix, and explain why in a comment beside it.
- No `unsafe`. The workspace forbids `unsafe_code`, so not even an `#[allow]` lets it compile; use
  safe wrappers such as `rustix`.
- Errors: the library crates return concrete `thiserror` enums that callers can match on;
  `anyhow` is for `panoptes-dash` only. No `Result<_, String>`, no matching on error text.
- `unwrap` and `expect` belong in tests. Production code propagates with `?`, and uses `expect`
  only for a real invariant, with a message that states it.
- Public items in `panoptes-dash-protocol`, `panoptes-dash-core`, and `panoptes-dash-providers` need
  doc comments (`#![warn(missing_docs)]`), and `cargo doc` must stay warning-free: a broken
  intra-doc link fails CI. Every module starts with a `//!` paragraph saying what it owns.
- Async code never blocks the Tokio runtime. File-system and other blocking work goes through
  `tokio::task::spawn_blocking` (via `provider_support::run_blocking`) and `tui/effects.rs`.
  Each crate enables only the tokio features it uses.
- Channels fed from outside the process (plugin notifications) are bounded
  (`engine::INGEST_CAPACITY`). When full, the producer waits for room rather than growing
  memory.
- A poll on the blocking pool can't be cancelled. Never start a second one of the same kind for the
  same adapter while one is running (`engine/poll.rs`, `engine/quotas.rs`).
- Core code reads the time through `clock::now_ms` or a `Clock`, so tests can fix it; never call
  `SystemTime::now()` directly.
- Terminal code runs every external command through `terminal::CommandRunner`, which enforces a
  timeout and can be faked in tests; never `std::process::Command` directly. Untrusted values are
  passed as argv, never spliced into a shell or AppleScript string (`backends/osascript.rs`).
- Plugins are started directly, without a shell. The one exception is a `--plugin` value that
  contains whitespace and names no existing file: it is a command line typed by the user, and runs
  with `sh -c` (`plugin_host/process.rs`).
- Text shown in a terminal is measured in display columns with `text.rs`, never with `len()` or
  `chars().count()`, so emoji and CJK text don't overflow.
- New dependencies go in `[workspace.dependencies]` and are referenced with
  `{ workspace = true }`.
- Keep provider-specific details strictly inside `crates/panoptes-dash-providers/`.

## TUI rules

The TUI follows the Elm architecture. Keep it that way:

```
key ─► component.handle_key ─► Action ─► App::update ─► Vec<Effect> ─► effects.rs (background)
       (resolved via keymap)            (pure, sync)                        │
dashboard update / tick / effect result ─► AppEvent ─► App::handle_event ◄──┘

each frame: layout::update (geometry) ─► view.rs + widgets (render only)
```

- **Every UI element is its own widget.** One file under `tui/widgets/` (dialogs in
  `widgets/modals/`, detail-view parts in `widgets/detail/`), holding a struct that borrows what
  it needs plus `&Theme` and implements ratatui's `Widget` (or `StatefulWidget`). `view.rs` only
  composes widgets. Rendering never mutates `App`. `widgets/status_badge.rs` is a small example
  to copy.
- Geometry is computed in `tui/layout/`. `layout::update` is the only place that writes layout
  results (selection index, tile rectangles, scroll) back into the app.
- `App::update` and `App::handle_event` are pure and synchronous: no I/O, no `.await`, no
  terminal access. Anything slow (loading a conversation, sending a message, focusing a
  terminal, saving tab groups) is an `Effect`. `effects.rs` runs it in the background and it
  comes back as an `AppEvent`.
- Colours and icons come from `Theme` (`tui/theme.rs`); widgets never name a `Color`.
- Keys come from `tui/keymap/`, the single source of truth: add a `Binding` to the table for that
  mode (in `dashboard.rs`, `detail.rs` or `dialogs.rs`), handle its command, and describe it in
  `tui/help.rs`. Footer, tab bar and dialog hints and the help overlay are derived from those
  tables; never hard-code hint text.
- Overlays are variants of `state::modal::Modal`, so only one can be open at a time. Add a
  variant rather than another `Option` or boolean.
- The selection is anchored to a session (`state/selection.rs`). Act on the anchored session,
  never on a raw list index.
- The TUI owns the terminal: no `println!` or `eprintln!`. Use `tracing`; in dashboard mode,
  logs go to `panoptes.log`.

## Security and sending rules

`panoptes` types text into real terminals and launches agent CLIs in them. These invariants are
deliberate. Don't weaken them without an explicit decision from the maintainer:

- `panoptes` opens no listening socket. Adding one (an HTTP API, a WebSocket, a control socket)
  is a maintainer decision that comes with its own access-control rules.
- A message is only delivered through the registered adapter for the session's `agent_id`, only
  if that adapter's manifest sets `supports_send_message`, and only to the session as that
  adapter's own poll reported it. Sessions pushed by plugin notifications, and PIDs reported by
  plugins, are never typed into. There is no raw-terminal fallback.
- A session is only resumed through the registered adapter for its `agent_id`, only if that
  adapter's manifest sets `supports_resume_session`, only if that adapter's own poll reported it
  closed, and with the adapter's own copy of it. Before launching, providers re-check on disk
  that it is still closed and resumable, and run the agent's resume command with the session id
  as argv, in the session's own workspace (or refuse).
- Before typing, providers re-verify live target readiness and refuse closed sessions, sessions
  waiting on a confirmation prompt, and PIDs that now belong to another process.
- A message is sanitized once (`terminal::sanitize_message` → `SanitizedMessage`, at most
  `MAX_MESSAGE_CHARS`) and passed on in that form.
- A message whose typed text would start with `!` or `/` is a command, and is refused
  (`SendError::Command`) unless the caller passes `CommandPolicy::Allow`. Only the dashboard's
  composer, where a person types, and `send --allow-command` do.
- Every message typed into a session goes through `terminal::deliver_message`, which holds the
  terminal's delivery lock and runs the provider's check again under it. Never call a backend's
  `send_text` from outside `terminal/`.
- Before stopping a process, providers require positive evidence, checked directly before the
  signal, that the PID is still the session's own agent. Evidence that can't be obtained (`ps` or
  `lsof` fails) is a refusal.
- A plugin may push only about its own `agent_id` (a link needs one end in it). Its notifications
  pass `plugin_host/push_gate.rs`; handle every new kind of push there.
- Text from transcripts, plugins and external commands never reaches the terminal with control codes
  in it, or with invisible characters that disguise it (`display_text::is_deceptive`). Clean every
  new displayed field in `engine/display.rs`. Ids with either are refused, never altered.

Any change to `engine/send.rs`, `engine/resume.rs`, a provider's `send.rs` or `resume.rs`, or
`terminal/` needs tests for the refusal paths, not only the happy path.

To add a built-in agent: implement `AgentAdapter` (`crates/panoptes-dash-core/src/adapter.rs`)
inside `crates/panoptes-dash-providers` using `panoptes_dash_core::provider_support`, keep blocking
work off the runtime, register it in `panoptes_dash_providers::register_builtin_providers`, set
`supports_send_message` only if the adapter can verify its target at send time (and
`supports_resume_session` only if it can re-verify a closed session at resume time), and test it
against a temporary directory, never the real home directory.

## Protocol rules

`panoptes-dash-protocol` is a wire contract with plugins that are built outside this repository:

- Don't rename or remove serialized fields, or change their meaning. New fields are `Option` or
  `#[serde(default)]`, so that older plugins still parse.
- Public enums are `#[non_exhaustive]`. Enums read off the wire keep an `Unknown` fallback
  (`#[serde(other)]`), and every `match` on them in the other crates handles it.
- A breaking wire change bumps `PROTOCOL_VERSION` and is documented in
  `docs/PROTOCOL.md`.
- Keep `examples/mock_custom_agent.rs` and the doc tests compiling and up to date.

## CLI rules

- Flags, subcommands, `--json` output and exit codes are a user-facing contract, documented in
  the README and in the `panoptes` agent skill. Change them deliberately and update both.
- stdout carries command output only. Logs go to stderr. `send`, `start`, `resume`, `restart` and
  `model` exit non-zero when what they were asked to do fails, with `--all` also when it fails for
  only some of the sessions.
- Each command renders through `impl Write`, so tests can render it into a buffer.

## Testing

Every change comes with tests. Pick the cheapest level that proves the behaviour:

| What | Where and how |
|---|---|
| Pure logic | `#[cfg(test)] mod tests` beside the code, or a sibling `tests.rs`; `rstest` `#[case]` tables for input/output variations |
| Invariants over many inputs | `proptest`; commit the `proptest-regressions/*.txt` files it writes |
| One widget | render with `tui::test_support::{render_widget, buffer_text}`, check with `insta::assert_snapshot!` |
| A whole screen | `tui::test_support::render_screen` |
| Keys and app behaviour | `tui/app/tests.rs` with `press`, `act`, `type_text`, `open_detail`; assert on the state and on the returned `Effect`s |
| Terminal backends | `terminal::testing::FakeRunner`: scripted command output, assertions on the exact argv |
| Built-in providers | isolated `TempDir` fixtures and `FakeRunner` inside `crates/panoptes-dash-providers/` |
| The plugin host | `plugin_host/fake_plugin.rs`: POSIX `sh` scripts, no Node required |
| The CLI end to end | `crates/panoptes-dash/tests/*.rs` with `common::Fixture` (isolated `HOME` and XDG directories, scripted plugin, `assert_cmd`); a built-in provider that launches runs with `common::terminal::FakeTerminal` as its whole `PATH`; `e2e_cli.rs` exercises full stateful lifecycles against `common::sim_claude::SimRig` (simulated `claude` + interactive fake `tmux`) and `common::sim_plugin` |
| The TUI end to end | `crates/panoptes-dash/tests/e2e_tui.rs` (`#[cfg(unix)]`): spawns the real `panoptes` binary in a `rustix::pty` (`common::pty::PtySession` + `common::screen::Screen`) against zero-token simulated agents (`common::sim_claude`, `common::sim_terminal`, `common::sim_plugin`) |
| Timers and timeouts | `#[tokio::test(start_paused = true)]` instead of real sleeps |

Shared builders live in each crate's `test_support.rs`; reuse them instead of building
`SessionSnapshot`s by hand.

Tests never touch the real environment: no real user state, config, or plugin directories, no
typing into a real terminal, no network beyond loopback. They must pass on Linux and macOS.

A test that writes a script and then runs it writes it with its crate's `write_executable`
helper, never with `fs::write` followed by `chmod`. On Linux, a process that a parallel test
spawns at the wrong moment keeps the file open for writing, and the exec then fails with
`ETXTBSY` ("Text file busy").

Snapshots: after an intentional UI change, regenerate them with
`INSTA_UPDATE=always cargo test -p panoptes-dash` (or `cargo insta review` if `cargo-insta` is
installed), then read the `.snap` diff in `git diff` before committing. A snapshot change you
can't explain is a bug.

## Docs checklist

Update these in the same change as the behaviour:

- `README.md`: installation, features, flags and options, keybindings, logging, Makefile targets.
- `docs/ARCHITECTURE.md`: component communication, discovery, subsystems, security, runtime files, logging.
- `docs/PROTOCOL.md`: wire types, stdio plugin protocol.
- The agent skill: `.agents/skills/panoptes/` (`SKILL.md`, plus `references/schema.md` for JSON fields).
- A module's `//!` doc when its responsibility changes.

## Before you commit

- [ ] `make ci` passes: fmt, clippy with `-D warnings`, every test, docs.
- [ ] New behaviour and bug fixes have tests; snapshot diffs were read.
- [ ] The security invariants still hold, and refusal paths are tested if you touched them.
- [ ] No new `unsafe`, production `unwrap`, blocking call on the runtime, unbounded channel fed
      from outside, hard-coded colour or hard-coded key hint.
- [ ] Protocol changes are backward compatible, or `PROTOCOL_VERSION` is bumped and documented.
- [ ] README, architecture doc, and `.agents/skills/panoptes/` are updated if behaviour or flags changed.
- [ ] Commits are focused, have `area: summary` subjects, and contain no secrets, binaries, or `.snap.new` files.
