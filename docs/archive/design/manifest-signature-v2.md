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

# Tech Spec — Signature Payload v2 Covering the Canonical Manifest

Implements `docs/prd/manifest-signature-v2.md` and ADR 0005 decision 4. No WIT change, no new dependency.

## 1. Payloads and verification (`crates/wasmcp-runtime/src/signing.rs`) — AC-1, AC-3

- `canonical_signing_payload` (v1) stays for verification of old signatures; new `canonical_signing_payload_v2(id, version, wasm_sha256, manifest_sha256)`.
- `SigningKeyPair::sign_component(id, version, wasm_sha256, manifest_sha256)` signs v2 only.
- New `pub enum SignatureStatus { Unsigned, V1Deprecated, V2 }`.
- `TrustedKeyStore::verify_policy(id, version, sha256, manifest_sha256: Option<&str>, signer_public_key, signature) -> Result<SignatureStatus>`:
  - signature + key: if `manifest_sha256` is given and the v2 payload verifies → `V2`; else if the v1 payload verifies → `V1Deprecated`, or `Integrity` error when `require_signed = true` ("re-sign with `wasmcp sign`"); else `Integrity` error. Trust-store check unchanged for both.
  - The two payloads have distinct domain prefixes (`wasmcp-v1:` / `wasmcp-v2:`), so trying v2 first cannot confuse the versions; no new manifest field is needed.

## 2. Install and load (`registry.rs`, `engine.rs`) — AC-2, AC-3, AC-4

- `LockedComponent.signed_manifest_sha256: Option<String>` (serde default, skipped if `None`): canonical digest of the manifest as given to `install` (before host overrides), set only for `V2`.
- `install_with_options` verifies against `canonical_manifest_sha256(manifest_raw)` of the original file → an edited signed manifest fails (AC-2); host overrides change only the stored effective manifest (`manifest_sha256`).
- `verify_component_artifacts` passes `locked.signed_manifest_sha256` and returns the `SignatureStatus` in `VerifiedComponent.signature`.
- Engine: on a full verification with `V1Deprecated`, emit `WARN` `EventType::SecuritySignatureDeprecated` (`"security.signature_deprecated"`). Install: CLI prints the same warning to stderr (install returns the status via `LockedComponent` — v1 ⇔ `signature.is_some() && signed_manifest_sha256.is_none()`).

## 3. `wasmcp sign` (`crates/wasmcp-cli/src/main.rs`) — AC-1

- `--in-place`: set `sha256` and `signer_public_key` on the parsed manifest, serialize, compute `canonical_manifest_sha256` of that text, sign v2, set `signature`, write. The canonical form excludes `signature`, so the written file verifies.
- Without `--in-place`: parse the file as `toml::Value`, insert `sha256` / `signer_public_key` at top level, compute the digest (`canonical_manifest_sha256_of_value`), print the three lines with a note that they belong before the first `[table]`.

## 4. Canonical form (`manifest.rs`) — AC-5

`canonical_manifest_sha256` walks the parsed value and returns `RuntimeError::Manifest` for non-finite floats (`nan`, `inf` → JSON `null`, ambiguous). Everything else is unchanged; datetimes already serialize distinctly from strings (`{"$__toml_private_datetime": …}`), and `ComponentManifest` has no float or free-form value fields. A golden test pins the digest of a fixed manifest so the form cannot drift.

## 5. Doctor and docs — AC-6

`doctor` prints `signatures: N v2, M v1 (deprecated: re-sign with wasmcp sign), K unsigned`. requirements §7.4 / roadmap line, arc42 §8 (ADR 0005 summary) and §11 (remove the "Manifest Not Covered" gap), README security table and `wasmcp sign` text, CHANGELOG `### Security` (BREAKING for `require_signed = true` with v1 signatures).

## Security & Testing Strategy

Tests in `crates/wasmcp-runtime/tests/manifest_signature_v2_test.rs` plus updated `signing_test.rs` and a CLI test:
- AC-1: CLI `keygen` → `sign --in-place` → `install` with `require_signed = true` → `call`; and `sign` without `--in-place`, pasted lines, install.
- AC-2: sign v2, then append an `outbound` entry → install fails `Integrity` (with and without `require_signed`).
- AC-3: v1 signature (built from `canonical_signing_payload`) → install ok + one deprecation WARN on load; with `require_signed = true` → install fails; flipping `require_signed` after install → load fails.
- AC-4: v2 manifest + `--allow-outbound` → lock has both digests, they differ, call succeeds.
- AC-5: `nan` / `inf` rejected; golden digest unchanged.
- Gates: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`, `dev-gate --pr`.
