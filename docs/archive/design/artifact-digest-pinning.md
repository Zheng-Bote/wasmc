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

# Tech Spec — Pin and Verify the Executed Artifacts on Load

Implements `docs/prd/artifact-digest-pinning.md` and ADR 0005 decisions 1–3 under constitution Security §2. No WIT change, no new dependency.

## 1. Lock schema (`crates/wasmcp-runtime/src/registry.rs`) — AC-1, AC-5

```rust
pub struct LockedComponent {
    // ...existing fields...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwasm_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_sha256: Option<String>,
}
```

- Optional fields keep v0.3 locks readable; `REGISTRY_LOCK_VERSION` stays `1` (additive change). `None` means "not pinned yet" and triggers the migration path (§3).
- `pub fn canonical_manifest_sha256(raw: &str) -> Result<String, RuntimeError>` (`manifest.rs`): `toml::from_str::<toml::Value>`, remove top-level `signature`, convert to `serde_json::Value` (key-sorted `BTreeMap`, no `preserve_order` feature in the workspace), `serde_json::to_string` (compact), SHA-256 hex. Also used by step 3b as the signed manifest digest.
- `install_with_options` computes both digests from the bytes it writes (`cwasm_bytes`, `effective_manifest_raw`).
- `Registry::pin_artifact_digests(id, cwasm_sha256, manifest_sha256, engine_fingerprint)` updates one entry atomically (existing `save_lock`: write temp file + rename).

## 2. Verification (`registry.rs`) — AC-3

- `verify_component` (full check, used by the load path, `wasmcp info` and `wasmcp doctor`): `.wasm` digest == `sha256`; if `manifest_sha256` is pinned, the canonical digest of the stored manifest must match, else `RuntimeError::Integrity("manifest digest mismatch for component `<id>` …")`; then parse, overrides and signature policy as today.
- `verify_cwasm(&LockedComponent) -> Result<Option<Vec<u8>>, RuntimeError>`: returns the bytes only if `cwasm_sha256` is pinned and matches; `None` otherwise (missing file, mismatch or not pinned). Doctor reports `None` with a pinned digest as an error.

## 3. Load path (`crates/wasmcp-runtime/src/engine.rs`) — AC-2, AC-4, AC-5

`component_cache` becomes `loaded: RwLock<HashMap<String, LoadedComponent>>`:

```rust
struct LoadedComponent {
    locked: LockedComponent,          // lock entry as verified
    manifest: ComponentManifest,
    component: Component,
    identity: [FileIdentity; 3],      // .wasm, .cwasm, manifest
}
struct FileIdentity { len: u64, modified: Option<SystemTime>, inode: u64 /* 0 off Unix */ }
```

`execute_invocation` calls `load_component(registry, id) -> (LockedComponent, ComponentManifest, Component)`:

1. Read the lock entry and `stat` the three files (no reads, no hashing).
2. Cache hit iff an entry exists whose `locked` equals the current lock entry and whose `identity` equals the current one → return clones (AC-4).
3. Otherwise full verification: `verify_component` (`.wasm`, manifest). Then the `.cwasm`: if `engine_fingerprint` matches and `verify_cwasm` returns bytes → `deserialize`. Else recompile from the verified `.wasm` bytes, write the `.cwasm`, `pin_artifact_digests` (new `cwasm_sha256`, `manifest_sha256` if it was `None`, current fingerprint). A digest mismatch or an unpinned entry (migration) emits `WARN` `EventType::SecurityArtifactRepinned` (`"security.artifact_repinned"`) naming component and reason; a mere engine-fingerprint change re-pins without a warning.
4. Re-read the lock entry and re-`stat` after any write, store `LoadedComponent`, increment `verified_loads` (`AtomicU64`, `pub fn verified_loads(&self) -> u64` for tests and diagnostics).

`deserialize_verified_cwasm` takes only bytes returned by `verify_cwasm`; the `SAFETY` comment names that precondition (bytes equal the digest pinned at compile time by this host, same engine fingerprint).

Trust between loads (ADR 0005 decision 2): identity-based re-verification trusts mtime/inode semantics; the compensating control is the `0700` registry root (§4).

## 4. Permissions — AC-6

- `Registry::open`: if the root does not exist, create it and set `0o700` (Unix, `std::os::unix::fs::PermissionsExt`). Existing roots are not modified silently.
- `Registry::permission_problems(&self) -> Vec<String>` (Unix; empty elsewhere): root `mode & 0o077 != 0`, `config.toml` `mode & 0o177 != 0`.
- `wasmcp doctor`: prints `permissions: ok` or fails with the problems; for each component additionally checks the `.cwasm` digest (`verify_cwasm`).

## 5. Docs — AC-7

requirements §11.3 (verify-on-load replaces per-call re-hash, now implemented), §7.4 wording "planned" → implemented; arc42 §11 `.cwasm` gap removed (manifest-signing gap stays until 3b); README security section; CHANGELOG `### Security`.

## Security & Testing Strategy

Tests in `crates/wasmcp-runtime/tests/artifact_digest_pinning_test.rs` with the existing test-tool fixture and a second fixture component:

- AC-1: digests present after install; `manifest_sha256` equals `canonical_manifest_sha256` of the stored manifest; reordering keys or adding/removing `signature` does not change it, changing a capability does.
- AC-2: install A and B; copy B's `.cwasm` over A's; call A → A's result, one `security.artifact_repinned` WARN, lock pins a new digest that matches the file on disk.
- AC-3: append an outbound entry to A's stored manifest → call fails with `Integrity` naming A.
- AC-4: two calls → `verified_loads() == 1`; touch/replace the `.wasm` with different bytes → next call fails with `Integrity` (re-verified).
- AC-5: strip both digests from the lock → call succeeds, both pinned afterwards, WARN emitted, `.cwasm` replaced by a fresh compile.
- AC-6: unit tests for `permission_problems` (0755 root, 0644 config); new root created `0700`; CLI doctor test with a 0644 `config.toml` fails.
- Gates: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`, `dev-gate --pr`.
