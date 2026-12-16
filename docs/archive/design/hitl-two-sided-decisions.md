---
feature: hitl-two-sided-decisions
status: archived
archive-after:
touches:
  - crates/wasmcp-policy/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-cli/**
  - Cargo.lock
  - docs/adr/0008-local-approval-channel.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# Tech Spec — Two-Sided HITL Decisions and Fail-Closed Approval Challenges

Implements `docs/prd/hitl-two-sided-decisions.md` (requirements §10.2 layer 5). No WIT change, no new external dependency (`wasmcp-policy` gains a direct dependency on the workspace crate `wasmcp-telemetry`, already in its graph through `wasmcp-runtime`).

## 1. Store (`crates/wasmcp-policy/src/hitl.rs`) — AC-1, AC-2, AC-3

```rust
pub enum ApprovalState { Pending, Confirmed, Rejected }   // serde snake_case
pub struct ApprovalEntry { pub challenge: ApprovalChallenge, pub state: ApprovalState }
impl ApprovalStore {
    pub fn new() -> Self;                                         // no telemetry (tests)
    pub fn with_telemetry(sink: Arc<dyn TelemetrySink>) -> Self;
    pub fn issue(&self, …) -> Result<ApprovalChallenge, PolicyError>;      // AC-1
    pub fn confirm(&self, id: &str) -> Result<(), PolicyError>;
    pub fn reject(&self, id: &str) -> Result<(), PolicyError>;            // AC-2
    pub fn list(&self) -> Result<Vec<ApprovalEntry>, PolicyError>;         // AC-4
    pub fn verify_and_consume(&self, …) -> Result<(), PolicyError>;
}
```

- **Nonce:** 32 bytes from `getrandom::fill`; on error `PolicyError::Permission("cannot issue an approval challenge: OS CSPRNG unavailable …")`. The nonce source is injectable for tests (`ApprovalStore::with_nonce_source`, `#[doc(hidden)]`, a `fn(&mut [u8]) -> Result<(), getrandom::Error>`). An all-zero nonce, a TTL whose deadline overflows, or a poisoned lock is also an error. Nothing is stored on error. The `approval_id` hashes a JSON array of the five fields, so no field can shift a separator. The enforced deadline is never later than the advertised `expires_at_unix` (whole seconds for TTLs of at least one second).
- **Transitions:** confirm: Pending→Confirmed (Confirmed→Confirmed is idempotent; Rejected → error "was rejected"). reject: Pending|Confirmed→Rejected (Rejected→Rejected is idempotent). verify_and_consume: Rejected → remove, `Permission("… was rejected by the operator")`; Pending → error "not confirmed" (kept); Confirmed + matching parameters → remove, Ok.
- **Expiry:** every operation first removes expired entries it touches (`confirm`/`reject`/`verify` on that id, `list` on all) and emits `approval.expired` for each; the operation then reports "expired" for that id.
- **Events:** `approval.confirmed` (INFO), `approval.rejected` (WARN), `approval.expired` (INFO) with `tool`, `agent_profile`, `message = "approval_id=<id>"`; ids derived from the approval id. Emitted only on a state change (idempotent repeats do not re-emit) and always after the store lock is released, so a slow or panicking sink cannot stall or poison the store. `list` returns an error on a poisoned lock; the Admin API answers `503`, never an empty list.
- **Errors to the agent:** rejection and expiry are `PolicyError::Permission` → `PermissionError`, `retryable: false` (existing mapping).

## 2. Dispatcher (`crates/wasmcp-dispatcher/src/lib.rs`) — AC-1, AC-2

`issue` errors propagate as `DispatcherError::Policy` (fail closed, circuit-breaker probe cancelled as today). The CLI builds the store with `ApprovalStore::with_telemetry(telemetry)`.

## 3. Admin API (`crates/wasmcp-mcp/src/admin.rs`) — AC-4

- `GET /approvals` → `200 {"approvals":[ApprovalEntry…]}`; `503 {"error":…}` if the store is unusable.
- `POST /approvals/{id}/reject` → `200 {"rejected":true,"approval_id":…}` or `400 {"error":…}`.
- Same `check_admin_origin` / `check_admin_bearer` as the existing confirm route; body limit unchanged.

## 4. Separation — AC-5

The MCP and A2A request handlers receive only the dispatcher; neither exposes a method or tool that reaches `confirm`/`reject`. Tests assert `approvals/*` → `-32601` on both channels. `Dispatcher::approval_store()` stays the only in-process route to the store besides the Admin API and the ADR 0008 socket; no request handler may call it. A test lists the MCP `tools/list` of a server with a destructive tool and asserts no approval operation is exposed, and that a `tools/call` carrying an unconfirmed `approval_id` is refused.

## 5. Docs — AC-6

requirements §7.1 (reject endpoint implemented), §10.2 layer 5 (state that the IPC channel follows ADR 0008), §18 event taxonomy (`approval.confirmed|rejected|expired`); arc42 §8/§11 (HITL item: reject + Admin API done, IPC open); README Admin API section; CHANGELOG `### Security`; ADR 0008 added (accepted by the owner).

## Security & Testing Strategy

`crates/wasmcp-policy/tests/hitl_two_sided_test.rs` (AC-1…AC-3), `crates/wasmcp-mcp/tests/admin_api_test.rs` extensions (AC-4), a dispatcher/MCP test for AC-5, a docs test for AC-6. Gates: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`, `dev-gate --pr`.
