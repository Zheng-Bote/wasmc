---
feature: config-strictness
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-policy/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - docs/reference/**
  - docs/how-to/**
  - docs/tutorial/**
  - CHANGELOG.md
release: v0.7.0
---

# PRD — Refuse Unknown Config Keys and Align A2A Details

## Problem

Unknown keys are silently ignored at the top level of `~/.wasmcp/config.toml`, in profile files, in topology manifests and in `trusted_keys.toml`, while the typed sub-tables of `config.toml` and `.wasmcp.toml` refuse them. A typo such as `defualt_profile`, `max_acess_level` or `require_signd` has no effect and no warning; for `require_signed` and `max_access_level` this silently weakens policy. Two smaller inconsistencies came up in the same review: the `--require-session-token` help text does not say that the A2A gateway on a non-loopback address still needs `--a2a-bearer-token`, and `[remote_a2a.<name>].tool_prefix` is not trimmed when tool names are built, unlike the other two server kinds. Issue #142.

## Goal

Every configuration file `wasmcp` reads refuses keys it does not know, with an error that names the key, and the A2A details match the other server kinds and the CLI help.

## Non-goals

- No new configuration keys, no change to the exposure rule, no change to the error format of `config.toml` (line and key name, never values).
- `registry.lock` (written by `wasmcp`) and component manifests are not in scope. Component manifests still ignore unknown keys in several tables; that is a follow-up issue.

## Acceptance criteria

- **AC-1:** An unknown key at the top level of `config.toml`, in a profile file (`[profile.<name>]` or top level), in a topology manifest (`[topology]`, `[agents.<name>]`, `[profile.<name>]` or top level) or in `trusted_keys.toml` (top level or `[keys.<alias>]`) is refused with an error that names the key, by every command that reads the file: `config.toml` stops `wasmcp serve`, `call`, `list`, `doctor` and `secrets`; a profile fails `wasmcp doctor` and `validate`, and `serve`, `call` and `list` when it is active; a topology fails `wasmcp validate`; `trusted_keys.toml` fails `wasmcp doctor` and the start of `wasmcp serve` (also without installed components), `install` and `info`.
- **AC-2:** `wasmcp serve --help` says next to `--require-session-token` that the A2A gateway on a non-loopback address still needs `--a2a-bearer-token`.
- **AC-3:** A `[remote_a2a.<name>]` `tool_prefix` with surrounding spaces yields the same tool names as the trimmed prefix.
- **AC-4:** docs/reference and CHANGELOG describe the new behaviour, the CHANGELOG as a breaking change for configs with stray keys.
