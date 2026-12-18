---
feature: parallel-spawn-hang
status: archived
archive-after:
touches:
  - crates/wasmcp-runtime/**
  - crates/wasmcp-dispatcher/**
  - clippy.toml
  - docs/arc42.md
  - CHANGELOG.md
release: v0.6.0
---

# PRD — Starting Several Servers Must Not Hang

Issue #125.

## Problem

On macOS, `wasmcp` can hang forever at startup if two or more Legacy STDIO servers are configured. `discovery_timeout_ms` does not help. Commands without a path, such as `python3` or `npx`, are affected, and that is how most servers are configured. So are relative paths together with `working_dir`. A program that a component starts at the same moment can cause it as well.

## Goal

Starting child processes never blocks because of another child process.

## Non-Goals

- The time limit for writes to a server (#122).

## Acceptance Criteria

- `AC-1`: Starting many Legacy STDIO servers at once never hangs.
- `AC-2`: Legacy STDIO servers and programs of components start through the same lock, and a direct start does not pass the quality gates. Waiting for the lock blocks no thread.
- `AC-3`: Discovery of several servers still runs in parallel.
- `AC-4`: Changelog and arc42 describe the fix; all quality and SDD gates pass.
