---
feature: manifest-signature-v2
status: archived
archive-after:
release: v0.4.0
---

# Plan — Signature Payload v2 Covering the Canonical Manifest

## Tasks

- [x] AC-5 Reject non-finite floats in the canonical form; golden digest test.
- [x] AC-1, AC-3 v2 payload, `SignatureStatus`, `verify_policy` with v1 fallback and deprecation; `wasmcp sign` v2.
- [x] AC-2, AC-4 Install verifies against the publisher manifest digest, `signed_manifest_sha256` in the lock, load verification and WARN.
- [x] AC-6 Doctor signature summary, requirements, arc42, README, CHANGELOG; all gates.
