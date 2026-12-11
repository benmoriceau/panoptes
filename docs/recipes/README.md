# `panoptes` Recipes

Step-by-step, self-contained playbooks written so an autonomous coding agent (or engineer) can execute recurring extension tasks end-to-end without missing architecture, protocol, security, or testing invariants.

## Available Recipes

| Recipe | Purpose |
|---|---|
| [`new-protocol-implementation.md`](new-protocol-implementation.md) | Add support for a new coding agent — from inspecting the target agent's state/API to implementing either a built-in `AgentAdapter` (`panoptes-dash-providers`) or an out-of-process Stdio JSON-RPC 2.0 plugin (`panoptes-dash-protocol`), with tests and full CI verification. |

## Conventions for Following or Authoring Recipes

- **Follow phases in order**: complete target discovery and protocol mapping before writing code, and run every verification gate at the end.
- **Keep invariants intact**: never invent mock data copied from a real user home directory, never bypass send-time target verification, and never skip refusal-path tests.
- **Related documentation**:
  - [`../README.md`](../README.md) — Documentation index
  - [`../ARCHITECTURE.md`](../ARCHITECTURE.md) — Internal crate boundaries, component communication, and subsystems
  - [`../PROTOCOL.md`](../PROTOCOL.md) — Canonical wire model and Stdio JSON-RPC 2.0 spec
  - [`../../AGENTS.md`](../../AGENTS.md) — Repository coding rules, testing conventions, and CI gate
