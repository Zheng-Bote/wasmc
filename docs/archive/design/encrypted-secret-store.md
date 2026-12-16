---
feature: encrypted-secret-store
status: archived
archive-after:
touches:
  - crates/wasmcp-secrets/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-policy/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-mcp/tests/**
  - Cargo.toml
  - Cargo.lock
  - docs/adr/0012-hidden-terminal-input.md
  - docs/requirements.md
  - docs/arc42.md
  - docs/docs.json
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# Tech Spec — Encrypted Host Secret Store

Implements `docs/prd/encrypted-secret-store.md` and ADR 0007 decisions 1, 2, 3 and 5. Decision 4 (secret handles) is a separate feature. No WIT change. New dependencies: `aes-gcm` 0.11, `argon2` 0.6, `zeroize` 1, `subtle` 2 (ADR 0007) and `rpassword` 7 in the CLI (ADR 0012).

## 1. Crate `wasmcp-secrets` — AC-1

Host-only leaf crate without any `wasmcp-*` dependency. Only `wasmcp-cli` depends on it in this feature. The module header names `wasm_config-mgr` as origin (same author, MIT OR Apache-2.0).

Container, 34-byte header followed by ciphertext and 16-byte tag:

| Offset | Length | Content |
| ---: | ---: | :--- |
| 0 | 4 | `WCFG` |
| 4 | 1 | version `0x01` |
| 5 | 1 | key derivation: `0x00` raw key, `0x01` Argon2id profile 1 |
| 6 | 16 | salt (zero for a raw key) |
| 22 | 12 | nonce |

The whole header is authenticated as AAD. The key derivation byte names a fixed parameter profile; profile 1 is 19 MiB, 2 iterations, 1 lane. Stronger parameters get a new number, and old containers stay readable. This is how ADR 0007's "stored in the header so they can be raised later" is met: free parameters in the header would let a manipulated file demand any amount of memory before its tag is checked.

Salt and nonce come from the workspace `getrandom`; the `getrandom` features of `aes-gcm` and `argon2` stay off. Every write uses a new random nonce. Fallible conversions replace every `unwrap()` of the original.

Payload, a TOML document held as `Zeroizing<String>`:

```toml
version = 1
[secrets]
openrouter_api_key = "..."
```

Names match `[A-Za-z0-9_.-]{1,128}`. Values are 4 bytes to 64 KiB, because the redactor ignores shorter ones. The file is limited to 1 MiB before it is read. Errors are `thiserror` variants without values or payload excerpts; a TOML parse error is reported without its message, because that quotes the source line.

## 2. Master key — AC-2

1. `WASMCP_SECRETS_KEY`: 64 hex characters.
2. Key file: `[secrets] key_file` in `config.toml` (absolute path), default `<registry>/secrets.key`. Same format. It must be a regular file (checked without following symlinks) with no group or other permissions.
3. Passphrase: prompted only if the store uses Argon2id and standard input is a terminal.

The header byte decides between key and passphrase. A store with a raw key never prompts; a passphrase store asks only if neither the variable nor a key file is present, and reports a present key as a mismatch. An invalid value in a present source ends the search with an error.

The check on standard input keeps `wasmcp serve` over STDIO from prompting: there standard input is the JSON-RPC stream. The prompt itself goes to the terminal device, never to `stdout`.

## 3. CLI — AC-3

- `init [--passphrase]`: creates an empty store. Default: uses `WASMCP_SECRETS_KEY` if set, otherwise generates a key file. `--passphrase` asks twice and needs at least 12 characters. An existing store or key file is an error.
- `set <name>`: hidden prompt on a terminal, otherwise standard input with one trailing line break removed. There is no value argument.
- `rm <name>`: an unknown name is an error.
- `list`: names in alphabetical order.

Writers take an exclusive lock on `<registry>/secrets.lock` around read, change and write. The new content goes to a temporary file in the same directory, created with mode `0600`, is synced and then renamed.

`init` prints that the key file must be backed up separately and kept out of backups and syncs that contain the store: whoever has both files has the secrets.

## 4. References — AC-4, AC-5

`HostConfigFile` gets the method `resolve_secrets`, which takes a lookup function. The dispatcher therefore does not depend on `wasmcp-secrets`, as ADR 0007 decision 1 requires. The CLI opens the store only if the config contains at least one reference.

| Field | `secret:<name>` |
| :--- | :--- |
| `components.<id>.<key>`, except keys ending in `_mode`, `_address`, `_host`, `_port`, `_model` | resolved |
| `remote_mcp.<n>.bearer_token`, `remote_a2a.<n>.bearer_token` | resolved |
| `legacy_stdio.<n>.secrets.<VAR>` | resolved |
| every other string | refused when the config is parsed |

Only a whole value is a reference; there is no interpolation and no escape. Resolved values are not resolved again. A plaintext value that starts with `secret:` was valid before and now fails with a clear error; the CHANGELOG says so.

`Dispatcher` construction refuses a host config that still contains a reference in any text field, whoever built it. A failed resolution changes nothing. `legacy_stdio` validation refuses `WASMCP_SECRETS_KEY` in `inherit_env`; the child environment is already cleared.

References from `.wasmcp.toml` remain refused (requirements §7.5 rule 3).

## 5. Redaction and memory — AC-6

- `wasmcp-telemetry` gets the type `SecretString`, a `Zeroizing<String>` whose `Debug` prints `[REDACTED]` and which has neither `Display` nor `Serialize`. The host config (component config, `bearer_token`, legacy `secrets`), the config of one invocation and the redactor hold values only in this type, so a derived `Debug` cannot show them.
- A parse error of `config.toml` names the line but quotes neither the line nor the value, because both may be a plaintext secret.
- An error that a component returns is redacted before it reaches the caller, not only in telemetry. The config values of the component are replaced, except for keys that end in `_mode`, `_address`, `_host`, `_port` or `_model`: they hold no secret, and replacing `local` or a `host:port` would damage the text, including the `--allow-outbound` hint. URLs are replaced, because they can contain tokens. Successful output is not changed.
- `Authorization` headers to remote servers are marked as sensitive.
- The telemetry sink of the process is seeded with every resolved value before the dispatcher starts, in addition to the redactors per invocation.
- Limit: copies made by the WASM guest, HTTP headers and the child environment cannot be wiped by the host. Secret handles reduce this for guests.

## 6. Token comparison — AC-7

`constant_time_token_eq` keeps hashing both values to SHA-256 and compares the digests with `subtle::ConstantTimeEq`. It is the only place where a presented token is compared with an expected one. Session tokens are found by their SHA-256 hash, and an `approval_id` is shown to the agent and is not a credential.

## 7. Doctor and documentation — AC-8

`Registry::permission_problems` also covers `secrets.wcfg` and `secrets.key`. A key file named in `config.toml` is checked by `doctor` itself. `doctor` resolves references like `serve` and names the failing field, never a value.

Documentation states what the store protects against (backups, syncs, copied config files) and what it does not: a process of the same user that can read the key file or the environment can decrypt it.

## 8. Tests

Container tests flip every header byte and a ciphertext byte, truncate at every length up to header plus tag, and check a fixed test vector so the format cannot change unnoticed. CLI tests run the real binary with a temporary registry. The fixed vectors come from an independent implementation (Python `cryptography` and `argon2-cffi`). A leak test searches all output and the raw store file for the test value.
