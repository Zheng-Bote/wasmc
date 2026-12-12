---
status: accepted
date: 2026-12-12
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0003-network-transports-and-authentication.md
  - docs/adr/0005-artifact-integrity-and-signing.md
---

# ADR 0007 — Encrypted Host Secret Store and Secret Handles

## Context

Constitution Security §6 injects secrets only through `wasmcp:config` from host-managed config with `0600` permissions. Two weaknesses remain:

1. **Plaintext at rest.** API keys and DSNs sit in plaintext in `~/.wasmcp/config.toml`. Any process of the same user, backups, and dotfile sync can read them.
2. **Secrets enter the guest.** Connectors call `config::get("openrouter_api_key")` and build the `Authorization` header themselves. The secret thus lives in guest linear memory, and a buggy or malicious component can put it into a request body, a URL, or its output. Redaction helps only for values the host recognizes.

The owner's sibling project `wasm_config-mgr` (same author, MIT OR Apache-2.0) already implements a reviewed encrypted container: `WCFG` format, AES-256-GCM with the 34-byte header authenticated as AAD, Argon2id key derivation with a random 128-bit salt, CSPRNG failures as errors (`RngFailure`), `zeroize` for key material and plaintext, and `subtle` for constant-time comparison. Its review found parts that do not fit wasmcp: stdout response sealing, the Spin HTTP service, the `wasm-config:provider` WIT interface (passes secrets as parameters into a guest), static replayable client tokens, and `unwrap()`/`expect()` in production paths.

## Decision

1. **New crate `crates/wasmcp-secrets`** (host-only leaf crate below `wasmcp-runtime`: it depends on no other `wasmcp-*` crate, and `wasmcp-runtime` and `wasmcp-cli` may depend on it, so constitution Architecture §1 (downward dependencies only) already covers it without a new cross-cutting exception; never used by guest crates). It adopts from `wasm_config-mgr`, with attribution in the module header:
   - the `WCFG` container format, AES-256-GCM with header AAD, and Argon2id (parameters at least 19 MiB memory, 2 iterations, 1 lane; stored in the header so they can be raised later);
   - `KeyMaterial` with `zeroize` and redacting `Debug`.

   Adjusted for wasmcp:
   - payload is a TOML document (`secrets.toml` → `~/.wasmcp/secrets.wcfg`), not INI; the embedded `[__policy__]` is dropped because component manifests already scope config keys;
   - nonces and salts come from the workspace `getrandom` 0.4 (the `aes-gcm` `getrandom` feature is disabled), and digests use the workspace `sha2`, avoiding duplicate versions;
   - no `unwrap()`/`expect()`; all failures are `thiserror` variants;
   - response sealing, the Spin service, the provider WIT world, and client tokens are not adopted.
2. **Secret references in host config:** a value of the form `secret:<name>` in `~/.wasmcp/config.toml` resolves from the decrypted store at startup. The master key comes, in this order, from `WASMCP_SECRETS_KEY`, a keyfile with `0600` permissions, or an interactive passphrase (Argon2id). OS keychain integration is a later extension with its own dependency decision. CLI: `wasmcp secrets init | set <name> | rm <name> | list` (`list` shows names only).
3. **Constant-time comparison** with `subtle` for all bearer, session, and approval-token comparisons (implements ADR 0003 §4).
4. **Secret handles (guest never sees the value):**
   - The manifest marks keys as secret: `[config] secret_keys = ["openrouter_api_key"]`.
   - WIT `wasmcp:tool@0.4.0` adds to `interface http` a request field or function that names secret headers, e.g. `secret-headers: list<secret-header>` with `{ name, secret-key, prefix }`. The host inserts `prefix + value` into the outbound request after the egress allowlist check, only for hosts in `permissions.network.outbound`.
   - Transition: in v0.4, `config.get` on a `secret_keys` entry still works but emits a deprecation `WARN`. In v1.0 it returns `none`, and the built-in connectors use secret headers only.
5. **Memory hygiene:** decrypted secrets are held as `Zeroizing<String>` in the host config and redactor; the redactor is seeded with every resolved secret value.

## Consequences

- **Positive:** Secrets are encrypted at rest. With secret handles, a compromised component can use a credential only for allowlisted hosts and can no longer read or exfiltrate it. Existing, reviewed crypto code is reused instead of written anew.
- **Negative / Trade-offs:** New dependencies `aes-gcm`, `argon2`, `zeroize`, `subtle` (this ADR approves them). WIT minor version bump and connector migration. Unattended starts need `WASMCP_SECRETS_KEY` or a keyfile, which moves the root of trust to that key. Secret handles fit header-based auth; other schemes (signed requests, query parameters) need follow-up designs.
- **Constitutional Impact:** None to the rule text; strengthens Security §6. If the owner wants "guests never receive secret values" as a constitutional rule after the v1.0 migration, that change references this ADR (`SDD-010`).
