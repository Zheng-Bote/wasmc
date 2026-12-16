---
feature: dry-run-hitl-waiver
status: archived
archive-after:
touches:
  - crates/wasmcp-policy/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
  - docs/adr/0010-host-enforced-dry-runs.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# Tech Spec — Host-Enforced Dry Runs and Mode-Bound Approvals

Implements `docs/prd/dry-run-hitl-waiver.md` under ADR 0010. There is no WIT change and no new dependency.

## 1. Waiver decision (`crates/wasmcp-dispatcher/src/lib.rs`), AC-1 and AC-2

```rust
pub fn host_enforces_dry_run(tool: &RegisteredTool) -> bool
```

| `ToolSource` | Result | Why |
|---|---|---|
| `LocalWasm`, `LocalAgent` | `true` | The runtime reduces the capabilities of every dry-run call (section 2). |
| `RemoteA2a` | `true` | Step 9 answers a dry run with a local preview and never calls the peer. |
| `A2aLifecycle` | `metadata.supports_dry_run` | Host-authored metadata; `a2a_send_message` and `a2a_cancel_task` claim it, and both are previewed locally. |
| `RemoteMcp`, `LegacyStdio` | `false` | The remote side decides what a dry run does. |

Step 7 changes from `!(effective_dry_run && entry.metadata.supports_dry_run)` to `!(effective_dry_run && host_enforces_dry_run(entry))`. A challenge raised for a dry run says so in its `reason`.

## 2. Enforced dry runs in the runtime (`crates/wasmcp-runtime`), AC-3 and AC-4

`RuntimeEngine::execute_invocation` checks `req.context.dry_run`. When it is set:

- `restrict_for_dry_run` sets every resolved SQLite and PostgreSQL alias to `ReadOnly` and clears the HTTP egress allowlist. This is the guarantee: the existing read-only paths (`query_only`, no `execute`, `READ ONLY` transactions) and the empty-allowlist denial apply.
- `build_dry_run_wasi_ctx` builds the same preopens as `build_scoped_wasi_ctx`, all with `FsPerms::ReadOnly`; `/state` is mounted read-only only if it exists, and a dry run never creates it. Raw WASI sockets and name lookup are denied in every context, dry run or not (issue #75).
- `HostStateConfig::dry_run` makes `wasmcp:http/send`, `sqlite/execute` and `postgres/execute` return an explicit "denied during a dry run" error before touching the reduced capabilities, so a guest gets a clear message.

Config, secrets, logging, limits and redaction are unchanged. Install-time inspection is unaffected (`dry_run: false`, zero capabilities).

## 3. Mode-bound approvals (`crates/wasmcp-policy/src/hitl.rs`), AC-5

- `ApprovalChallenge.dry_run: bool` with `#[serde(default)]`, so payloads without it read as a real call.
- `issue_for_mode(.., dry_run, ..)` and `verify_and_consume_for_mode(.., dry_run)`. `issue` and `verify_and_consume` keep their signatures and mean a real call.
- The mode is part of the approval-id preimage. A mode mismatch is refused with a `Permission` error naming both modes, after the tool, profile and argument checks, and the entry stays unconsumed.
- The dispatcher issues and verifies with `effective_dry_run`.
- `ApprovalEntry` flattens the challenge, so the Admin API and the local channel carry `dry_run` without further change. `wasmcp approvals list` gets a `MODE` column (`dry-run` or `real`).

## 4. Tests

- `crates/wasmcp-dispatcher/tests/dry_run_waiver_test.rs`: waiver per backend (AC-1); legacy STDIO dry run needs an approval bound to its mode (AC-1, AC-5); A2A skill and `a2a_send_message` dry runs are previewed without contacting the peer (AC-2); the #69 case end to end with the probe component (AC-3).
- `crates/wasmcp-runtime/tests/dry_run_enforcement_test.rs` with the fixture `tests/fixtures/dry-run-probe` (a destructive component that claims dry-run support and ignores the flag): workspace and `/state` writes, outbound HTTP, SQLite `execute` and PostgreSQL `execute` are refused in a dry run and succeed without one (AC-3).
- Existing dry-run e2e tests of the built-in and connector components stay green (AC-4).
- `crates/wasmcp-policy/tests/hitl_two_sided_test.rs` and `crates/wasmcp-cli/tests/cli_smoke_test.rs`: mode binding, serde default, `MODE` column and `--json` field (AC-5).
- `test_docs_describe_host_enforced_dry_runs` (dispatcher tests): ADR 0010 accepted, and requirements, arc42, README and CHANGELOG cite it (AC-6).

## 5. Documentation, AC-6

requirements §10.2 (layer 5 and the dry-run flag), arc42 (HITL and sandbox sections, ADR list), README (dry-run semantics) and CHANGELOG (`### Security`) describe host-enforced dry runs, the backends that are and are not waived, and mode-bound approvals. ADR 0010 is accepted by the owner.
