---
feature: local-approval-ipc
status: active
archive-after:
touches:
  - crates/wasmcp-policy/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-cli/**
  - Cargo.lock
  - docs/adr/0009-approval-socket-permissions-without-umask.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
---

# Tech Spec — Local Approval Channel (Unix Socket) and `wasmcp approvals` CLI

Implements `docs/prd/local-approval-ipc.md` under ADR 0008 and ADR 0009. There is no WIT change and no new external dependency. `tokio` already has the `net` feature (`UnixListener`, `peer_cred`). `wasmcp-mcp` gains a direct dependency on the workspace crate `wasmcp-telemetry`, which is already in its graph.

## 1. Typed decisions in the store (`crates/wasmcp-policy/src/hitl.rs`), AC-3 and AC-6

```rust
pub enum ApprovalDecision { Confirm, Reject }
pub enum ApprovalErrorKind { Unknown, Expired, Conflict, Unavailable }
pub struct ApprovalDecisionError { pub kind: ApprovalErrorKind, pub message: String }
impl From<ApprovalDecisionError> for PolicyError   // → Permission(message)
impl ApprovalStore {
    pub fn decide(&self, id: &str, d: ApprovalDecision) -> Result<(), ApprovalDecisionError>;
    pub fn confirm(&self, id: &str) -> Result<(), PolicyError>;  // = decide(Confirm).map_err(Into::into)
    pub fn reject(&self, id: &str) -> Result<(), PolicyError>;   // = decide(Reject)…
}
```

The transitions, messages and events are unchanged from #67, and the Admin API and the existing tests keep working. The mapping: a poisoned lock is `Unavailable`, an expired id is `Expired`, a missing id is `Unknown`, and confirming a rejected id is `Conflict`.

## 2. Endpoint (`crates/wasmcp-mcp/src/approval_ipc.rs`, `#[cfg(unix)]`), AC-1, AC-2 and AC-4

- `prepare_run_dir(registry_root) -> Result<RunDir, String>` takes `owner_uid = metadata(registry_root).uid()`. If `run/` is missing, it is created with `DirBuilder::mode(0o700)` and then `chmod 0700`. An existing entry is examined with `symlink_metadata`: a symlink, a non-directory, or `uid != owner_uid` is an error. Mode bits in `0o077` are removed with `chmod 0700`.
- **ADR 0009 (no umask):** Between `bind` and `chmod 0600` the socket is reachable only through the verified `0700` `run/`, so no other user can connect. The peer UID check applies on top.
- `cleanup_stale(&RunDir)` looks at entries named `approvals-<digits>.sock`. When `std::os::unix::net::UnixStream::connect` fails with `ConnectionRefused` or `NotFound`, the entry is removed. Our own pid path is always removed, because a pid is unique among live processes. Other errors keep the file.
- `ApprovalIpcServer::bind(registry_root, store, telemetry) -> Result<Self, String>` runs `prepare_run_dir` and `cleanup_stale`, then `UnixListener::bind` and `chmod 0600`. `serve(self)` accepts in a loop. A `Semaphore` limits handling to 16 connections at a time; a connection beyond that waits and is subject to its own timeout. `Drop` removes the socket file, so an orderly return from `serve` (STDIO EOF, an HTTP server error, or the task being dropped) cleans up.
- **Peer check:** `peer_allowed(peer_uid, owner_uid) -> bool`. If `peer_cred()` fails or the UIDs differ, the stream is dropped without a response and a WARN `security.approval_channel` event is emitted (`message`: the peer uid).
- **Failure at startup:** `serve` emits a WARN `security.approval_channel` event and continues without the endpoint. Pending approvals can then still be decided only through the Admin API, otherwise they expire, which is fail closed.

## 3. Protocol, version 1, AC-3

- One request line and one response line, each compact JSON terminated by `\n`. The read stops at 64 KiB + 1 bytes, and both the read and the write have a 5 s timeout.
- Request: `{"v":1,"op":"list"|"confirm"|"reject","approval_id":"…"}`, where an absent `v` means 1.
- Responses:
  - `{"ok":true,"pending":[ApprovalEntry…]}` for `list`.
  - `{"ok":true}` for a decision.
  - `{"ok":false,"code":C,"error":"…"}`, with `C` one of `unknown`, `expired`, `conflict`, `unavailable`, `bad_request` (malformed JSON, missing `approval_id`, a non-object), `unsupported_version`, `unknown_op` or `too_large`.
- `handle_line(&ApprovalStore, &[u8]) -> IpcResponse` is a pure function and is tested directly.

## 4. Client and CLI, AC-5

- `approval_ipc::client::query_all(registry_root, &IpcRequest) -> Vec<ServerReply{pid, result}>`. It lists `run/approvals-*.sock` and skips any entry that is not a socket (`FileTypeExt::is_socket`), is owned by another UID, or has mode bits in `0o077`; each skip is reported on stderr. It connects with a 2 s timeout and reads with a 5 s timeout. A refused connection is reported as a stale entry and is not an error.
- `wasmcp approvals list [--json]` prints a table with the columns `PID`, `APPROVAL_ID`, `STATE`, `TOOL`, `PROFILE`, `EXPIRES_IN` and `REASON`, followed by the canonical input on an indented line. `--json` prints an array of entries, each with a `pid`. If any server answers `ok:false`, it says so on stderr and exits 1, because a failed server is never reported as "nothing pending".
- `wasmcp approvals confirm|reject <id>` succeeds (exit 0) when any server answers `ok:true`. Otherwise it exits 1: with "no running wasmcp server" when there are no live sockets, with the first error whose code is not `unknown` when one exists, and with "unknown on N servers" when all report the id as unknown.
- On other platforms (`#[cfg(not(unix))]`), every subcommand exits 1 and tells the user to use the Admin API (`--admin-port`).

## 5. Wiring (`crates/wasmcp-cli/src/main.rs`)

In `serve`, after the dispatcher is built: `ApprovalIpcServer::bind(&registry_root, Arc::clone(&approval_store), telemetry)`. On success it prints `wasmcp: approval channel on <path>` to stderr and spawns `serve` as a task. STDIO aborts that task after `serve_stdio` returns, which drops the listener and removes the file. HTTP adds the task as a fourth `try_join!` branch that never ends.

## 6. Separation, AC-6

The server holds only an `Arc<ApprovalStore>` and calls `list()` and `decide()`. A test sends `approvals/list` and `approvals/confirm` over MCP and checks for `-32601`. No tool, dispatcher method or A2A route knows the socket path.

## 7. Telemetry

`EventType::SecurityApprovalChannel` (`security.approval_channel`, WARN) covers "endpoint not created" and "peer UID mismatch". The decision events come from the store, as in #67.

## 8. Docs, AC-7

ADR 0009 is added (accepted by the owner). Requirements §7.1 (CLI) and §10.2 layer 5, arc42 (runtime view, security concept) and README (HITL section) describe the socket and the CLI, and CHANGELOG gets an entry under Unreleased.

## 9. Tests

- Unit tests in `approval_ipc.rs`: `handle_line` with every code, the peer check, `prepare_run_dir` (symlink, foreign owner by fake uid, loose mode tightened), `cleanup_stale`, and the 64 KiB limit.
- Integration tests in `crates/wasmcp-mcp/tests/local_approval_ipc_test.rs`: a real socket in a tempdir, list/confirm/reject round trips through the client, two servers with fan-out, the timeout, and socket removal on drop.
- CLI test in `cli_smoke_test.rs`: `wasmcp approvals list` with an empty registry gives exit 0 and "no running", and `confirm` gives exit 1.
