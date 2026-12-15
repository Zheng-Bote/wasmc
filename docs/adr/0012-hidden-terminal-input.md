---
status: accepted
date: 2026-12-15
supersedes: []
references:
  - constitution.md
  - docs/adr/0007-encrypted-host-secret-store-and-secret-handles.md
---

# ADR 0012 — Hidden Terminal Input for Passphrases and Secret Values

## Context

ADR 0007 decision 2 allows an interactive passphrase as master key and adds `wasmcp secrets set <name>`. Both read a secret from the terminal, which must not echo it. Rust's standard library cannot switch off terminal echo, the workspace forbids `unsafe`, and ADR 0007 approves only `aes-gcm`, `argon2`, `zeroize` and `subtle`.

Options:

1. **`rpassword`** (Apache-2.0, small, maintained, used only for this purpose).
2. **Running `stty -echo`:** no dependency, but the host starts an external program found on the system, and echo stays off if the process dies in between.
3. **`rustix` with `termios`:** safe API, but the same logic would have to be written and tested here.
4. **No prompt at all:** the passphrase mode of ADR 0007 would be dropped, and secret values could only be piped in.

## Decision

1. `wasmcp-cli` depends on `rpassword` 7. No other crate does.
2. It is used only for `wasmcp secrets` and for unlocking a passphrase-protected store, and only when standard input is a terminal. Otherwise nothing is prompted.

## Consequences

- **Positive:** Secrets are neither shown on screen nor passed as arguments, where shell history and process lists would expose them.
- **Negative / Trade-offs:** One more dependency in the CLI.
- **Constitutional Impact:** None.
