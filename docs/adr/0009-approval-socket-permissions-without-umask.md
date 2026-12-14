---
status: accepted
date: 2026-12-14
supersedes: []
references:
  - constitution.md
  - docs/adr/0008-local-approval-channel.md
---

# ADR 0009 — Approval Socket Permissions Without a umask

## Context

ADR 0008 decision 1 says the approval socket is "bound under a `0077` umask, then `chmod`, so there is no window with looser permissions". Rust's standard library has no umask call. Setting it would require `libc` as a new direct dependency, an `unsafe` FFI call, and a change to process-wide state that races with every other thread of the running server, such as the Tokio workers and the Wasmtime engine creating files. All three contradict the project's engineering rules for a guarantee that can be had without them.

## Decision

This ADR replaces only the umask clause of ADR 0008 decision 1. All other decisions of ADR 0008 remain in force.

1. Before binding, `<registry>/run/` must be a real directory (checked with `symlink_metadata`, so a symlink is refused), owned by the UID that owns the registry root, with mode `0700`. A missing `run/` is created with mode `0700`. An existing `run/` that is owned by the registry owner but more permissive is tightened to `0700`. In every other case no endpoint is created, a WARN telemetry event is emitted, and the server runs without the local channel.
2. The socket is bound inside that directory and immediately `chmod`ed to `0600`. Between `bind` and `chmod`, no other user can connect, because connecting requires search permission on `run/`.
3. The peer UID check of ADR 0008 decision 2 is unchanged and remains defense in depth.

## Consequences

- **Positive:** The guarantee is the same as with the umask (only the registry owner can connect), with no new dependency, no `unsafe` code, and no process-wide side effect.
- **Negative / Trade-offs:** The guarantee now depends on the directory check, so `run/` is verified on every start rather than created blindly. A misconfigured `run/` disables the local channel instead of being "fixed" silently.
- **Constitutional Impact:** None.
