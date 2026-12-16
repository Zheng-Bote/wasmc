---
status: proposed
date: 2026-12-16
supersedes: []
references:
  - docs/adr/0014-operator-configured-programs.md
---

# ADR 0015 — `rustix` for Ending Process Groups

## Context

ADR 0014 decision 5 requires that a time limit, a cancellation and the exit of the host end a program together with its child processes. `agy` starts shells and other tools. If only `agy` itself is killed, they keep running with the rights of the user.

The standard library and Tokio can start a program in its own process group, but they can only kill the program itself. The workspace forbids `unsafe`, so the system call `killpg` cannot be used directly.

## Decision

`crates/wasmcp-runtime` uses `rustix` 1.x with only the `process` feature, for `kill_process_group` on Unix. `rustix` is already in `Cargo.lock` as a dependency of other crates, so no new code enters the build. Other uses need their own decision.

## Alternatives

- **Start `/bin/kill -KILL -- -<pgid>`:** no dependency, but it starts another program in the moment of cleanup, can fail when the process limit is reached, and is hard to test.
- **`libc` or `nix`:** `libc` needs `unsafe`. `nix` is safe, but would be a second library for the same purpose.
- **Kill only the program itself:** rejected, see Context.

## Consequences

- **Positive:** Programs end completely, without `unsafe` in this workspace.
- **Negative / Trade-offs:** A process that leaves the group on purpose (`setsid`) is not reached. If the host itself is killed with `SIGKILL`, it cannot clean up.
- **Constitutional Impact:** None.
