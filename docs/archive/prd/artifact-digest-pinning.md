---
feature: artifact-digest-pinning
status: archived
archive-after:
touches:
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-dispatcher/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — Pin and Verify the Executed Artifacts (`.cwasm`, Manifest) on Load

## Problem

`registry.lock` pins only the `.wasm` digest. Before every invocation the runtime re-hashes the `.wasm`, then deserializes `cache/*.cwasm` with the `unsafe` `Component::deserialize` without checking it. The `.cwasm` is native machine code: anyone who can write to `~/.wasmcp/cache/` runs native code in the host process and bypasses the WASM sandbox, and the `SAFETY` comment in `engine.rs` claims a guarantee that does not exist. The installed manifest (capabilities: filesystem, network, databases, limits) is re-read on every call but not pinned, so an edit widens a component's capabilities silently. The per-call `.wasm` re-hash costs latency for large components. The registry root is created with default permissions. ADR 0005 decisions 1–3 (accepted) decide the fix.

## Goal

Every artifact the host executes or trusts is digest-bound, digests are verified once per load instead of per call, and the registry root is private.

## Scope

- `registry.lock` pins `cwasm_sha256` and `manifest_sha256` (canonical manifest) next to `sha256`.
- `.cwasm` digest verified before every deserialization; mismatch → discard, recompile from the verified `.wasm`, re-pin, `WARN` event.
- Manifest digest verified at load; mismatch → the component is refused.
- Verify on load into the in-memory cache; re-verify only when a file identity (size, mtime, inode) changes.
- Migration of v0.3 lock entries without the new digests.
- Registry root `0700`; `wasmcp doctor` reports a looser root or a `config.toml` looser than `0600` as an error and checks all three digests.
- requirements §11.3 and §7.4, arc42, README, CHANGELOG.

## Non-Goals

- Signature payload v2 over the manifest digest (ADR 0005 decision 4) — separate PR (step 3b).
- Audit-log anchors (ADR 0005 decision 5, v1.0).
- Windows ACLs (permissions are enforced on Unix only).

## Acceptance Criteria

- `AC-1`: `wasmcp install` writes `sha256`, `cwasm_sha256` and `manifest_sha256` to `registry.lock`; `manifest_sha256` is the SHA-256 of the canonical manifest (TOML parsed, `signature` removed, serialized as key-sorted compact JSON) of the stored effective manifest.
- `AC-2`: If the `.cwasm` does not match `cwasm_sha256` (for example the `.cwasm` of another component copied over it), the runtime never deserializes it: it recompiles from the verified `.wasm`, re-pins the new digest in `registry.lock`, emits one `WARN` `security.artifact_repinned` event, and the call returns the original component's result.
- `AC-3`: If the stored manifest does not match `manifest_sha256` (for example a widened `outbound` allowlist), the call fails with an integrity error naming the component; the manifest is not used.
- `AC-4`: After a successful verification, further calls of the same component do not re-hash any file while size, mtime and inode of `.wasm`, `.cwasm` and manifest are unchanged; a change of any of them triggers a full re-verification before the next call.
- `AC-5`: A v0.3 `registry.lock` entry without `cwasm_sha256` / `manifest_sha256` keeps working: on first load the `.cwasm` is recompiled from the verified `.wasm` (never deserialized unverified), both digests are pinned, and a `WARN` `security.artifact_repinned` event names the migration.
- `AC-6`: `Registry::open` creates the registry root with mode `0700` (Unix); `wasmcp doctor` fails with an error when the root is group/other accessible or `config.toml` is looser than `0600`, and verifies `.wasm`, `.cwasm` and manifest digests of every component.
- `AC-7`: requirements §7.4/§11.3, arc42 §11, README and CHANGELOG describe the behavior; the `SAFETY` comment states the real precondition; all quality and SDD gates pass.
