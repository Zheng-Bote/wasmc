---
feature: agy-cli-connect
status: archived
archive-after:
touches:
  - wit/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-sdk/**
  - crates/wasmcp-mcp/tests/**
  - components/agy-connect/**
  - components/README.md
  - Cargo.toml
  - Cargo.lock
  - docs/adr/0014-operator-configured-programs.md
  - docs/adr/0015-process-group-termination.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.5.0
---

# PRD — agy-connect Through the agy CLI

Issue #104, ADR 0014, ADR 0015.

## Problem

`agy-connect` speaks only HTTP to a service of the Antigravity app and does not work with the `agy` CLI. Components cannot start programs, so a connector through the CLI is not possible today.

## Goal

An agent can ask `agy` through `wasmcp`. The operator decides which program runs, the signed manifest fixes how it is called, and the agent only fills in values.

## Non-Goals

- No free command line and no shell for components or agents.
- No use of the Legacy STDIO bridge and no long-running `agy` process.
- No protection against what the program does after it started; it runs with the rights of the user.

## Acceptance Criteria

- `AC-1`: A component can run only operations that its manifest declares, for a program that the operator has mapped in `config.toml` for this component. Everything else is refused.
- `AC-2`: Parameter values never add or change options. No shell is used.
- `AC-3`: `--dangerously-skip-permissions` is refused in every manifest, and no tool argument or configuration can set it.
- `AC-4`: Time limit, cancellation and host exit end the program and its child processes. Output is bounded and redacted.
- `AC-5`: The environment is cleared except for `PATH`, `HOME` and names listed by the operator. Secrets are never passed.
- `AC-6`: A dry run never starts a program.
- `AC-7`: Risk class `L4`, `wasmcp install`, `info`, `doctor` and telemetry show the program.
- `AC-8`: `agy-connect` works with the real `agy` CLI, and the HTTP version is removed.
- `AC-9`: The documentation is updated; all quality and SDD gates pass.
