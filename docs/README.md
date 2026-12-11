# `panoptes` Documentation

Documentation for the `panoptes` multi-agent session dashboard, separated into system architecture, wire protocol specification, recipes, and release instructions.

## Documents

| Document | Scope |
|---|---|
| [`ARCHITECTURE.md`](ARCHITECTURE.md) | Crate boundaries, runtime topology, inter-component communication (channels, pipes, blocking pools), end-to-end flows (including starting and resuming sessions), internal subsystems (engine, providers, plugin host, terminal layer, Elm TUI), adding built-in adapters, security boundaries, and runtime files / logging. |
| [`PROTOCOL.md`](PROTOCOL.md) | Dedicated wire protocol specification: compatibility guarantees, canonical data model (`panoptes-dash-protocol`), and the Stdio JSON-RPC 2.0 plugin protocol and Rust SDK. |
| [`recipes/`](recipes/README.md) | Step-by-step, agent-executable playbooks for extending `panoptes` (starting with implementing support for a new coding agent). |
| [`RELEASING.md`](RELEASING.md) | Maintainer release guide for GitHub Releases, Homebrew tap updates, and crates.io publishing. |

## Where to Start

| If you want to… | Read |
|---|---|
| Install and run the dashboard or the CLI subcommands | [`../README.md`](../README.md) |
| Write a 3rd-party plugin or connect a Web UI / push client | [`PROTOCOL.md`](PROTOCOL.md) |
| Understand how components communicate or add a built-in provider | [`ARCHITECTURE.md`](ARCHITECTURE.md) |
| Follow a step-by-step playbook to support a new coding agent | [`recipes/new-protocol-implementation.md`](recipes/new-protocol-implementation.md) |
| Cut a new release (GitHub Releases, Homebrew, crates.io) | [`RELEASING.md`](RELEASING.md) |
| Follow repository coding rules, testing conventions, and the CI gate | [`../AGENTS.md`](../AGENTS.md) |
| Query `panoptes` from an AI coding agent | [`../.agents/skills/panoptes/SKILL.md`](../.agents/skills/panoptes/SKILL.md) |
