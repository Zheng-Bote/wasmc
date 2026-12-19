# Registry Directory Reference (`WASMCP_HOME`)

The registry directory holds installed components, AOT caches, configuration, profiles, secrets, integrity pins, persistent component state, and local approval sockets.

Sources: `crates/wasmcp-cli/src/main.rs`, `crates/wasmcp-cli/src/secrets.rs`, `crates/wasmcp-runtime/src/registry.rs`, `crates/wasmcp-runtime/src/signing.rs`, `crates/wasmcp-secrets/src/{key,store}.rs`, `crates/wasmcp-mcp/src/approval_ipc.rs`.

## Resolution (`--registry` / `WASMCP_HOME`)

1. `--registry <PATH>` CLI flag (global, binds to `WASMCP_HOME`).
2. `WASMCP_HOME` environment variable.
3. `$HOME/.wasmcp` (if `HOME` is set).
4. `.wasmcp` (relative to current working directory).

## Directory Layout and Permissions

When `Registry::open` creates a missing root directory on Unix, it sets mode `0700` and creates `manifests/`, `tools/`, `cache/`, and `state/`. Existing root directories are not modified automatically.

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<registry>/` | directory | created on demand | mode `0700` (if newly created) | Unix: `mode & 0o077 == 0` | Checked by `wasmcp doctor` and `serve` startup (warns `security.registry_permissions`). Must not be group/other writable for `run/` creation. |
| `config.toml` | file (TOML) | optional | absent | Unix: `mode & 0o177 == 0` (at most `0600`) | Host configuration. See [config-host.md](config-host.md). |
| `registry.lock` | file (TOML) | created on first install | version `1` | mode `0600` (atomic write) | Pins SHA-256 digests and cached tool metadata for installed components. |
| `registry.lock.guard` | file (lock) | created on lock write | empty | advisory exclusive lock | Serializes concurrent `install`, `remove`, and digest re-pinning. |
| `trusted_keys.toml` | file (TOML) | optional | absent (`require_signed = false`) | `deny_unknown_fields`; valid 64-hex Ed25519 keys | Trusted component signer policy. Checked by `wasmcp doctor` (even without installed components), at the start of `wasmcp serve`, and on `install`, `info`, and component load. |
| `secrets.wcfg` | file (binary `WCFG`) | optional | absent | mode `0600`; Unix check `mode & 0o177 == 0`; `<= 1 MiB` | AES-256-GCM encrypted secret store. |
| `secrets.key` | file (text) | optional | absent | mode `0600`; Unix check `mode & 0o177 == 0` (registry/`doctor` check), `mode & 0o077 == 0` when unlocking via `read_key_file`; regular file, not symlink, `<= 256` bytes, 64 hex chars | Default master key file (overridable via `[secrets] key_file` or `WASMCP_SECRETS_KEY`). |
| `secrets.lock` | file (lock) | created on secret write | empty | mode `0600`; advisory exclusive lock | Serializes `wasmcp secrets init/set/rm`. Transient `secrets.wcfg.tmp-<16-hex>` files are renamed atomically over `secrets.wcfg`. |
| `tools/<id>.wasm` | file (binary) | per installed component | — | mode `0600` (atomic write) | Copied component binary. Verified against `registry.lock` `sha256` before loading. |
| `manifests/<id>.toml` | file (TOML) | per installed component | — | mode `0600` (atomic write) | Effective stored manifest (including `--allow-outbound` and `--db-mode` overrides). Verified against `manifest_sha256`. |
| `cache/<id>-<sha16>.cwasm` | file (binary) | per installed component | — | mode `0600` (atomic write) | Pre-compiled Wasmtime AOT artifact (`<sha16>` = first 16 hex chars of `.wasm` SHA-256). Verified against `cwasm_sha256` and `engine_fingerprint`; recompiled from verified `.wasm` if missing or mismatched. |
| `state/<id>/` | directory | per component using state | — | created when state is accessed | Component-private persistent state directory (only exposed when manifest sets `[permissions.state] enabled = true`). |
| `profiles/*.toml` | directory / files | optional | absent | `.toml` extension only | Agent profile bundles. Not created by `Registry::open`. |
| `run/` | directory | Unix `serve` only | created on `serve` | mode `0700`, real directory (not symlink), owned by registry owner UID | Loose owned `run/` is tightened to `0700`; foreign owner or symlink is refused. |
| `run/.lock` | file (lock) | Unix `serve` only | created on bind | mode `0600`; advisory exclusive lock | Serializes startup cleanup and socket bind. |
| `run/approvals-<pid>.sock` | Unix socket | per running `serve` | — | mode `0600`; peer UID must equal registry owner UID | Local out-of-band approval channel (`wasmcp approvals`). Removed on orderly shutdown; stale sockets are cleaned up on next `serve` bind. |

Atomic writes in `registry.rs` write to `.<name>.<pid>.<seq>.tmp` (mode `0600`, `create_new` so symlinks are never followed), `sync_all`, rename over the target, and `sync_all` the parent directory.

## `registry.lock` Schema (`RegistryLock`)

Current `REGISTRY_LOCK_VERSION` is `1`. Other versions are rejected.

### Top-Level

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `version` | integer (`u32`) | yes | `1` | must equal `1` | Lockfile schema version. |
| `components` | table (`<id>` → `LockedComponent`) | no | `{}` | — | Keyed by component ID. |

### `[components.<id>]` (`LockedComponent`)

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `id` | string | yes | — | `^[a-z0-9][a-z0-9_-]*$` | Component identifier. |
| `version` | string | yes | — | non-empty | Component version from manifest. |
| `kind` | enum | no | `tool` | `tool`, `agent` | Component ABI kind. |
| `sha256` | string | yes | — | 64 lowercase hex chars | SHA-256 of `tools/<id>.wasm`. |
| `signer_public_key` | string | no | none | 64 hex chars | Ed25519 verifying key if signed. |
| `signature` | string | no | none | 128 hex chars | Ed25519 signature if signed. |
| `wasm_file` | string | yes | — | relative path | `tools/<id>.wasm`. |
| `manifest_file` | string | yes | — | relative path | `manifests/<id>.toml`. |
| `cwasm_file` | string | yes | — | relative path | `cache/<id>-<sha16>.cwasm`. |
| `engine_fingerprint` | string | yes | — | hex string | Fingerprint of the Wasmtime engine that compiled `cwasm_file`. |
| `cwasm_sha256` | string | no | none | 64 lowercase hex chars | SHA-256 of `cwasm_file` (`None` for legacy v0.3 entries; pinned on first load). |
| `manifest_sha256` | string | no | none | 64 lowercase hex chars | Canonical SHA-256 of the stored effective manifest (`signature` excluded, compact sorted-key JSON; `None` for legacy v0.3 entries, pinned on first load). |
| `signed_manifest_sha256` | string | no | none | 64 lowercase hex chars | Canonical SHA-256 of the publisher-signed manifest before install-time overrides (`wasmcp-v2` only). |
| `tools` | array of `ToolMetadata` | no | `[]` | — | Cached `get-tools()` metadata after `tool_overrides` (`name`, `description`, `input_schema`, optional `output_schema`, `access_level`, `idempotent`, `open_world`, `supports_dry_run`, `requires_approval`). |

## `trusted_keys.toml` Schema (`TrustedKeyStore`)

Unknown keys are refused at the top level and in `[keys.<alias>]` (`TrustedKeyStore` and `TrustedKeyEntry` set `#[serde(deny_unknown_fields)]`), failing with `invalid trusted_keys.toml: ...` naming the unknown key. `trusted_keys.toml` is checked by `wasmcp doctor` (also without installed components) and at the start of `wasmcp serve` (before building the dispatcher and binding listeners), besides `wasmcp install`, `wasmcp info`, and component load/verification (`wasmcp serve` / `wasmcp call`). Because `trusted_keys.toml` holds no secrets (at most public keys), parse errors keep the full TOML diagnostic and quote the offending TOML source line—unlike `config.toml`, whose errors give only the line number and key names.

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `require_signed` | boolean | no | `false` | `true`, `false` | When `true`, rejects unsigned components, deprecated `wasmcp-v1` signatures, and unlisted signer keys. |
| `keys.<alias>.public_key` | string | yes (per entry) | — | 64 hex chars (32 bytes), valid Ed25519 verifying key | Matched case-insensitively after trimming. |
| `keys.<alias>.description` | string | no | `""` | any string | Human-readable label for the key. |

**Signature policy behavior:**
- Declaring only `signature` or only `signer_public_key` is always rejected.
- If `require_signed = false` and `keys` is empty, unsigned and valid self-signed (`v1`/`v2`) components are accepted.
- If `keys` is non-empty, any signed component must be signed by a key listed in `keys` (even when `require_signed = false`).
- Replacing an installed `wasmcp-v2` component with an unsigned or `v1`-signed version of the same ID is refused unless `wasmcp remove <id>` is run first.

## `wasmcp remove` Behavior

- **Deleted:** the `components.<id>` entry in `registry.lock`, `tools/<id>.wasm`, `manifests/<id>.toml`, and the single `cache/<id>-<sha16>.cwasm` referenced by the lock entry.
- **Retained:** `state/<id>/`, `[components.<id>]` in `config.toml`, references in `[programs.<name>].components`, `profiles/*.toml`, `trusted_keys.toml`, entries in `secrets.wcfg`, and any older `.cwasm` files in `cache/` from previous upgrades of `<id>`.

## Example

```toml
# ~/.wasmcp/trusted_keys.toml
require_signed = true

[keys.release]
public_key = "0000000000000000000000000000000000000000000000000000000000000000"
description = "Primary release signing key"
```
