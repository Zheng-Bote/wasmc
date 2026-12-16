---
feature: manifest-signature-v2
status: archived
archive-after:
touches:
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-telemetry/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — Signature Payload v2 Covering the Canonical Manifest

## Problem

Component signatures use the payload `wasmcp-v1:{id}:{version}:{sha256}` and cover only the `.wasm` binary. The manifest — the component's capabilities (filesystem, network allowlist, databases, limits) — is not signed: anyone who can change a signed component's manifest before installation (download mirror, shared folder, pull request) can widen its capabilities and the signature still verifies, even with `require_signed = true`. Since #63 the installed manifest is pinned after installation (`manifest_sha256`), but nothing binds it to the publisher. ADR 0005 decision 4 (accepted) decides the fix.

## Goal

A signature vouches for the binary and the capabilities the publisher declared; v1 signatures are phased out without breaking unsigned or permissive setups.

## Scope

- Signature payload v2: `wasmcp-v2:{id}:{version}:{wasm_sha256}:{manifest_sha256}`, `manifest_sha256` = canonical manifest digest (`canonical_manifest_sha256`, the `signature` field excluded).
- `wasmcp sign` produces v2 signatures (with and without `--in-place`).
- Install and load verify v2; v1 signatures are accepted with a deprecation `WARN` while `require_signed = false` and rejected when `require_signed = true`.
- Install-time host overrides (`--allow-outbound`, `--db-mode`) stay possible: the signature is verified against the publisher's manifest; `registry.lock` records that digest (`signed_manifest_sha256`).
- Canonical form hardening (review finding 9 of #63): non-finite floats (`nan`, `inf`, all serialized as JSON `null`) are rejected, so distinct parsed values never share a canonical form; spellings of the same value (`1e3` / `1000.0`, a datetime and `toml`'s datetime sentinel table) do, by design. Existing digests are unchanged.

## Non-Goals

- Audit-log anchors (ADR 0005 decision 5, v1.0).
- Key rotation, revocation lists, transparency logs.
- Changing the canonical form for existing manifests (would invalidate every `manifest_sha256` pinned by #63).

## Acceptance Criteria

- `AC-1`: `wasmcp sign` (both modes) signs `wasmcp-v2:{id}:{version}:{wasm_sha256}:{manifest_sha256}` over the manifest as it reads after the printed or written `sha256` and `signer_public_key` are in place; a manifest signed this way installs and runs with `require_signed = true` and a trusted key.
- `AC-2`: A v2-signed manifest whose capabilities are changed afterwards (for example an added `outbound` entry) is rejected by `wasmcp install` with an integrity error, also with `require_signed = false`.
- `AC-3`: A v1 signature installs and runs with one `WARN` `security.signature_deprecated` (install and first load) while `require_signed = false`, and is rejected at install and at load with an error that names `wasmcp sign` when `require_signed = true`.
- `AC-4`: Install-time host overrides on a v2-signed manifest still install; `registry.lock` records `signed_manifest_sha256` (publisher manifest) next to `manifest_sha256` (stored effective manifest), and load verifies the signature against `signed_manifest_sha256`.
- `AC-5`: `canonical_manifest_sha256` rejects `nan` / `inf` values; digests of existing manifests are unchanged (golden digest test).
- `AC-6`: requirements, arc42 (§8, §11), README and CHANGELOG describe v2 and the v1 deprecation; `wasmcp doctor` reports components still signed with v1; all quality and SDD gates pass.
