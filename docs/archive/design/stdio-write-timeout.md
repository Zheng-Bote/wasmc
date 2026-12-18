---
feature: stdio-write-timeout
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - docs/arc42.md
  - CHANGELOG.md
release: v0.6.0
---

# Tech Spec — Time Limit for Writes to STDIO Servers

Implements `docs/prd/stdio-write-timeout.md`. Only `crates/wasmcp-dispatcher/src/legacy_stdio.rs` changes. No new dependency, no change to `wit/`, no ADR needed.

## 1. One deadline for the whole call — AC-1, AC-2

`call_tool` takes the deadline `now + call_timeout_ms` before it waits for the lock on stdin. Waiting for the lock, writing the request and waiting for the response all race against this deadline and against the cancellation. So a call that queues behind a blocked write ends on time as well.

## 2. Writes that can be interrupted — AC-1, AC-4

A frame is written with `AsyncWriteExt::write` in a loop that counts the bytes. `write` is cancel-safe: if the call ends while it waits, no byte of that attempt was written, so the count is exact.

A guard watches the write. If the write ends early after at least one byte, the guard terminates the bridge: it records the reason and kills the process. If it ends before the first byte, the pipe is unchanged and the bridge stays usable. This holds for a write error as well: if the process closes its input after part of a frame, the bridge is terminated. A write error before the first byte does not terminate the bridge; the call fails with `LEGACY_PROCESS_EXITED`, and the reader of stdout notices the exit as before.

After termination, every call fails at once with the non-retryable `LEGACY_PROCESS_TERMINATED`, also a call that waited for the lock on stdin at that moment: the check runs again once the lock is held. The bridge is not restarted (non-goal); a restart of `wasmcp` starts it again.

The reason of a termination now carries its error code, because there are two: `FRAME_TOO_LARGE` (ADR 0011) and `LEGACY_PROCESS_TERMINATED`. The first reason stays; a later one does not replace it.

## 3. `notifications/cancelled` — AC-3

After a timeout or a cancellation, the notification is written under its own limit of 500 ms, like for remote HTTP servers. If this write is interrupted after the first byte, the guard of §2 terminates the bridge.

The notification is sent only if the request was written whole, and only if the waiter for the response is still registered. If the reader of stdout has taken it already, the response has arrived, and the call returns the timeout or the cancellation without the notification.

## 4. Discovery

Discovery uses the same writes. Its limit `discovery_timeout_ms` already drops the whole discovery; an interrupted write there terminates a bridge that is dropped anyway.

## 5. Tests — AC-1 to AC-4

`stdio_write_timeout_test.rs` starts a shell server that answers discovery and then stops reading its input without closing it. Calls with a request of 1 MiB must end after `call_timeout_ms`, or at once on cancellation, and a later call must fail with `LEGACY_PROCESS_TERMINATED` instead of hanging. A loop of calls that time out or are cancelled fills the pipe with requests above `PIPE_BUF` (4096 bytes on Linux, where smaller writes into a pipe are all or nothing), until a write ends in the middle of a frame. The loop writes more than 1 MiB, the largest default pipe (Linux with 64 KiB pages). Every call must end within `call_timeout_ms` + 500 ms plus a margin. Upper time limits leave 1.5 s for loaded CI runners.

Unit tests in `legacy_stdio.rs` write into a `tokio::io::duplex` pipe with a small buffer: a frame larger than the buffer reports the bytes written when the write is dropped, a frame that fits is written whole, and a dropped wait for room in a full pipe writes nothing. More unit tests use a recording server: no notification once the waiter is gone; a notification that cannot get stdin is given up after 500 ms, after a timeout and after a cancellation, without terminating the bridge (§3); a call that waits for stdin ends after its own `call_timeout_ms`, or at once when cancelled (§1); the first reason of a termination stays (§2).

## 6. Documentation — AC-5

CHANGELOG (Fixed) and arc42 (cooperative cancellation) describe the time limit, the limit of the notification and `LEGACY_PROCESS_TERMINATED`.
