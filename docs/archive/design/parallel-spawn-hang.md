---
feature: parallel-spawn-hang
status: archived
archive-after:
touches:
  - crates/wasmcp-runtime/**
  - crates/wasmcp-dispatcher/**
  - clippy.toml
  - docs/arc42.md
  - CHANGELOG.md
release: v0.6.0
---

# Tech Spec — Starting Several Servers Must Not Hang

Implements `docs/prd/parallel-spawn-hang.md`. No new dependency, no ADR needed.

## 1. Cause

For a command without a path and with its own `PATH`, and for a relative path with `working_dir`, the Rust standard library uses `fork` and `exec`. The host then waits on an internal pipe that closes when `exec` succeeds. macOS cannot create a pipe and mark it close-on-exec in one step. A process that starts in between inherits the write end, and the host waits until that process exits. A server never does, because it waits for the host. The wait blocks the thread, so no timeout of Tokio applies.

Linux creates such pipes in one step.

## 2. One lock for all starts — AC-1, AC-2

`wasmcp_runtime::process::spawn` holds a lock of the whole process while it starts a child. `legacy_stdio.rs` and `program.rs` use it. The lock guards no data. It is static because pipes are inherited across all parts of the process, so a lock per dispatcher would not be enough.

The lock is asynchronous: whoever waits blocks no thread, and timeouts and cancellation apply. The start itself still blocks one thread, as before, so on a machine with a single worker thread the timeouts apply only after it. If the operating system takes long for one start, for example on a network drive, the others wait.

`clippy.toml` forbids `spawn`, `output`, `status`, `as_std_mut` and `into_std` of `tokio::process::Command` everywhere else. The integration tests use `std::process::Command`, so a test and not Clippy checks that the sources of the host do not.

Resolving the path of the command first would avoid the internal pipe, but other pipes could still be inherited, and it would change how commands are found.

Limit: the lock keeps starts apart, not a start and any other part of the host that opens a socket at that moment. A child could inherit such a socket on macOS. This cannot block a start and is not changed here.

## 3. Parallel discovery — AC-3

Only the start itself is serialized; it takes about a millisecond. The conversation with the servers stays parallel.

## 4. Tests and documentation — AC-4

`parallel_spawn_test.rs` in both crates starts processes at the same moment, many times, and checks the time from another thread. On macOS, the test in `wasmcp-runtime` hangs without the lock in every run so far. On Linux, the tests pass with and without it.
