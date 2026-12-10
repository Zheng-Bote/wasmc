---
feature: mvp-sdk-and-builtin-tools
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - crates/wasmcp-sdk/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-mcp/tests/**
  - components/**
release: v0.1.0
---

# PRD — MVP Rust SDK, Host SQLite Capability & Built-in Components (`mvp-sdk-and-builtin-tools`)

Tracks GitHub Issue #9.

## Problem

Features 1 and 2 delivered the full `wasmcp` host stack (WIT ABI, telemetry, verified registry, Wasmtime sandbox, policy guardrails, dispatcher, MCP STDIO server, and CLI). To complete the v0.1 MVP, tool authors need a compile-time-safe Guest Rust SDK (`#[wasmcp_tool]` + `schemars`) that preserves the component as Single Source of Truth, the host runtime needs the `wasmcp:sqlite` capability interface for safe read-only SQL enforcement, and users need operational built-in reference components (`filesystem.wasm`, `git.wasm`, `sqlite.wasm`).

## Goal

Complete the `wasmcp` v0.1 MVP by delivering:

- **`crates/wasmcp-sdk`** (plus `crates/wasmcp-sdk/macros`): Compile-time-safe Guest Rust SDK with `#[wasmcp_tool(...)]` generating `ToolInfo` metadata and Draft 2020-12 JSON Schemas (`input_schema` / optional `output_schema`) automatically from Rust structs via `schemars`, strictly decoupled from host crates.
- **Host `wasmcp:sqlite` & Dual-World Support in `crates/wasmcp-runtime`**: Seamless support for both `wasmcp-tool` and `wasmcp-sqlite-tool` worlds, with host-enforced `rusqlite` implementing alias scoping, `$WORKSPACE` path containment, native `SQLITE_OPEN_READ_ONLY`, parameterized bindings, and query timeout interruption.
- **Built-in WASI Preview 2 Components (`components/`):**
  - `components/filesystem` (`read_file`, `list_directory`, `write_file`)
  - `components/git` (`git_status`, `git_log`, `git_diff`)
  - `components/sqlite` (`tables`, `query`, `execute`)
- End-to-end MCP STDIO + Agent Profile verification exercising all three built-in components together.

## Users

- **AI Developers & MCP Hosts:** Install and run `filesystem.wasm`, `git.wasm`, and `sqlite.wasm` out of the box under role-separated profiles (`analyzer` vs. `fixer`).
- **Rust Tool Authors:** Write minimal, strongly typed `wasm32-wasip2` MCP tools using `#[wasmcp_tool]` without hand-writing JSON Schemas or WIT boilerplate.

## Scope

- `crates/wasmcp-sdk` & `crates/wasmcp-sdk/macros`: `#[wasmcp_tool]`, `ToolSpec`, `ToolRegistry`, `AccessLevel`, `ToolError`, `InvocationContext`, and `schemars` Draft 2020-12 schema helpers.
- `crates/wasmcp-runtime`: `sqlite.rs` host implementation (`rusqlite` bundled), `wasmcp-sqlite-tool` world linking in `RuntimeEngine`, and database permission scoping.
- `components/filesystem` (`manifest.toml` + `wasm32-wasip2` component): `read_file`, `list_directory`, `write_file` (with `dry_run` preview).
- `components/git` (`manifest.toml` + `wasm32-wasip2` component): `git_status`, `git_log`, `git_diff` (`gitoxide` WASI-compatible read-only backend).
- `components/sqlite` (`manifest.toml` + `wasm32-wasip2` component): `tables`, `query`, `execute` (with `dry_run` preview & `requires_approval`) targeting `wasmcp-sqlite-tool`.
- Integration & end-to-end tests covering all acceptance criteria (`AC-1`–`AC-7`).

## Non-Goals

- `memory.wasm` built-in component (slated for v0.2).
- Multi-language reference component (Go/TinyGo or TypeScript/`jco`, slated for v0.2).
- Tool shadowing and fault-injection SDK harness (slated for v0.2).
- Streamable HTTP MCP transport and A2A Gateway (v0.2 / v0.3).

## Acceptance Criteria

- **AC-1** `crates/wasmcp-sdk` and `#[wasmcp_tool]` generate valid Draft 2020-12 `input_schema` and optional `output_schema` JSON Schemas via `schemars`, map safety attributes (`access`, `idempotent`, `open_world`, `supports_dry_run`, `requires_approval`) into `ToolSpec`, and dispatch typed JSON inputs/outputs without depending on any host runtime crate.
- **AC-2** `crates/wasmcp-runtime` seamlessly installs and executes components targeting either `wasmcp-tool` or `wasmcp-sqlite-tool`.
- **AC-3** Host `wasmcp:sqlite` enforces database alias scoping (`$WORKSPACE` containment), native `SQLITE_OPEN_READ_ONLY` + defensive config on `read_only` databases and on all `query` calls (blocking `INSERT`/`DROP`/`PRAGMA`/`ATTACH` write bypasses), parameterized SQL bindings, and query timeout/cancellation interruption.
- **AC-4** `components/filesystem` compiles to `wasm32-wasip2`, installs via `Registry::install`, and executes `read_file`, `list_directory`, and `write_file` (including `dry_run = true` preview without mutating disk) strictly within `$WORKSPACE`.
- **AC-5** `components/git` compiles to `wasm32-wasip2`, installs via `Registry::install`, and executes `git_status`, `git_log`, and `git_diff` read-only against a real Git repository inside `$WORKSPACE`.
- **AC-6** `components/sqlite` targets `wasmcp-sqlite-tool`, compiles to `wasm32-wasip2`, installs via `Registry::install`, and executes `tables`, `query` (host-enforced read-only), and `execute` (`destructive`, `supports_dry_run`, `requires_approval`) against a scoped SQLite database inside `$WORKSPACE`.
- **AC-7** End-to-end MCP STDIO + Agent Profile integration test verifies all three built-in components together: `analyzer` exposes only read-only tools across `filesystem`/`git`/`sqlite`, while `fixer` executes `write_file` and HITL-confirmed `execute`.
