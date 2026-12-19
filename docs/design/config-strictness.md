---
feature: config-strictness
status: active
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-policy/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - docs/reference/**
  - CHANGELOG.md
---

# Tech Spec — Refuse Unknown Config Keys and Align A2A Details

Implements `docs/prd/config-strictness.md`. No new dependency, no WIT change. No ADR: the sub-tables of `config.toml` (`[secrets]`, `[limits]`, `[programs.*]`, server tables), `.wasmcp.toml` and program manifests already refuse unknown keys (ADR 0011, ADR 0014, ADR 0017); this change applies the same rule to the remaining files. It is a breaking change for configs with stray keys and is announced in the CHANGELOG.

## 1. Unknown keys (AC-1)

Add `#[serde(deny_unknown_fields)]` to:

| Struct | File | Read by |
| :--- | :--- | :--- |
| `HostConfigFile` | `crates/wasmcp-dispatcher/src/lib.rs` | `config.toml` top level |
| `ProfileBundle`, `AgentProfileSpec` | `crates/wasmcp-policy/src/profile.rs` | `~/.wasmcp/profiles/*.toml`, inline `[profile.*]` of topologies |
| `TopologyManifest`, `TopologyHeader`, `AgentNodeSpec` | `crates/wasmcp-policy/src/topology.rs` | topology manifests (`wasmcp validate`) |
| `TrustedKeyStore`, `TrustedKeyEntry` | `crates/wasmcp-runtime/src/signing.rs` | `~/.wasmcp/trusted_keys.toml` |

Errors keep their current paths and types: `config.toml` through `HostConfigFile::parse_toml`, which already reports `unknown field` messages with the line and without values; profiles and topologies as `PolicyError::Manifest`; `trusted_keys.toml` as `RuntimeError::Manifest` (`invalid trusted_keys.toml: ...`). The serde message names the key (`unknown field `x`, expected one of ...`). Every command that loads these files therefore fails as it does for other invalid content: `wasmcp serve`, `call`, `list`, `doctor` for `config.toml` and the active profile; `doctor` for every profile; `validate` for topologies and profiles; `install`/load for `trusted_keys.toml`. `[components.<id>]` stays an open map: component config keys are checked against the manifest elsewhere.

## 2. CLI help (AC-2)

Extend the doc comment of `require_session_token` in `crates/wasmcp-cli/src/main.rs`: it satisfies the non-loopback exposure check for MCP HTTP only; the A2A gateway on a non-loopback `--a2a-host` still needs `--a2a-bearer-token`. No behaviour change.

## 3. A2A tool prefix (AC-3)

In `crates/wasmcp-dispatcher/src/a2a.rs`, build tool names from `tool_prefix.trim()`, as `remote_mcp.rs` and `legacy_stdio.rs` do; a blank prefix still falls back to the server name.

## 4. Tests

- Unit tests per struct: a document with one unknown key at each level listed in AC-1 is refused, and the error names the key; the existing valid documents still parse (AC-1).
- `HostConfigFile`: the error for an unknown top-level key keeps the format `invalid host config.toml (line N): unknown field ...` and contains no value of the line (AC-1).
- A CLI test: `wasmcp doctor` with an unknown top-level key in `config.toml` exits non-zero and names the key (AC-1).
- A CLI test on `wasmcp serve --help` for the A2A sentence (AC-2).
- A dispatcher test: an A2A peer with `tool_prefix = "  peer  "` yields the same tool names as `"peer"` (AC-3).
- A documentation test: docs/reference/config-host.md, docs/reference/profiles-and-topologies.md, docs/reference/wasmcp-home.md and CHANGELOG.md state that unknown keys are refused (AC-4).

## 5. Documentation (AC-4)

docs/reference/config-host.md (top level), profiles-and-topologies.md, wasmcp-home.md (`trusted_keys.toml`), cli.md (`--require-session-token`), remote-servers.md (A2A `tool_prefix` trimmed), and a CHANGELOG entry under Unreleased with a "Breaking" note.
