---
status: proposed
date: 2026-12-12
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0002-sandbox-and-capability-isolation.md
---

# ADR 0005 — Artifact Integrity: AOT Cache, Manifest Signing, and Audit Anchors

## Context

Constitution Security §2 pins every installed `.wasm` by SHA-256 in `registry.lock`. v0.3 added Ed25519 component signing (`ed25519-dalek`) without an ADR. Three gaps remain:

1. **AOT artifact.** The runtime verifies the `.wasm` digest and then deserializes `cache/*.cwasm` with the `unsafe` `Component::deserialize`. The `.cwasm` contains native machine code and is not digest-checked. Anyone who can write to `~/.wasmcp/cache/` can execute native code in the host process and bypass the WASM sandbox. The `SAFETY` comment in `engine.rs` assumes an integrity guarantee that does not exist.
2. **Manifest not signed.** The signature payload is `wasmcp-v1:{id}:{version}:{sha256}` and covers only the binary. The capabilities live in the manifest (filesystem, network, databases, limits). A correctly signed component can be installed with a manifest that widens its capabilities. This becomes critical with OCI distribution (v1.0 checklist §3).
3. **Audit chain anchor.** The planned hash-chained audit log (v1.0 checklist §2) detects tampering only if the chain head is kept outside the attacker's reach; a writer of the file can otherwise recompute the whole chain.

In addition, the `.wasm` digest is recomputed on every invocation (requirements §11.3), which costs noticeable latency for large components such as `git.wasm`.

## Decision

All decisions are **planned for v0.4** unless marked otherwise; none is implemented in v0.3.1.

1. **Pin the executable artifact:** `registry.lock` stores `cwasm_sha256` and `manifest_sha256` (canonical manifest, see 4) next to `sha256` (the `.wasm` digest); a manifest whose digest no longer matches is refused at load. Before every `Component::deserialize`, the runtime verifies the `.cwasm` digest. On mismatch it discards the file, recompiles from the verified `.wasm`, re-pins the new digest, and emits a `WARN` event.
2. **Verify on load, not on every call:** digests are verified when a component enters the in-memory `Component` cache. Later invocations re-verify only if the file identity (size, mtime, inode) differs from the one recorded at verification. This deliberately replaces the per-invocation `.wasm` re-hash that requirements §11.3 required for v0.3 (`crates/wasmcp-runtime/src/registry.rs`); §11.3 is updated accordingly.
3. **Registry root permissions:** `~/.wasmcp/` is created with `0700`, `config.toml` with `0600`; `wasmcp doctor` reports looser permissions as an error.
4. **Signature payload v2:** `wasmcp-v2:{id}:{version}:{wasm_sha256}:{manifest_sha256}`, where `manifest_sha256` is computed over the canonical manifest (TOML parsed, the `signature` field removed, serialized as canonical JSON). The `signature` moves out of the signed content. `v1` signatures are still accepted with a deprecation warning while `require_signed = false`, and rejected when `require_signed = true`.
5. **Audit anchors (planned v1.0, with the audit log):** the audit log (when implemented) periodically writes a signed checkpoint `{seq, head_hash, timestamp}` with the host Ed25519 key, and can export checkpoints to an external sink. `wasmcp audit verify` checks the chain against the latest checkpoint and reports truncation after it.

## Consequences

- **Positive:** Every artifact that the host executes or trusts is integrity-bound. Signed components cannot be granted extra capabilities by manifest edits. Per-call hashing cost disappears from the hot path.
- **Negative / Trade-offs:** `registry.lock` format change (migration: recompute `cwasm_sha256` on first start). Publishers must re-sign with payload v2. Identity-based re-verification trusts the filesystem's mtime/inode semantics between loads; the `0700` registry root is the compensating control.
- **Constitutional Impact:** None to the rule text. Strengthens Security §2 by extending it to the executed `.cwasm` and to manifests. If the human owner prefers to name `.cwasm` and manifest digests explicitly in the constitution, that change references this ADR (`SDD-010`).
