---
feature: guest-frame-limit-event
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-runtime/tests/fixtures/**
  - docs/requirements.md
  - docs/arc42.md
  - CHANGELOG.md
release: v0.7.0
---

# Tech Spec — Frame Limits Only for Remote Peers

Implements `docs/prd/guest-frame-limit-event.md` within ADR 0011 decision 4. No new dependency, no WIT change, no ADR needed.

## 1. Dispatcher

After a call, `lib.rs` emits `resource.limit_reached` for `FRAME_TOO_LARGE` only if `host_sets_frame_code` holds for the tool's source: `ToolSource::RemoteMcp`, `ToolSource::RemoteA2a` or `ToolSource::A2aLifecycle`. Their clients set the code themselves when a body exceeds `max_frame_bytes`; the text of the peer cannot set it. Legacy STDIO bridges keep reporting their own frames. For `LocalWasm` and `LocalAgent` the code comes from the guest and is passed to the client unchanged, without the event.

## 2. Tests

- `resource_bounds_dispatch_test.rs`: an oversized response during a call of a remote MCP tool, an A2A skill and the lifecycle tool `a2a_send_message` gives exactly one `resource.limit_reached` each, for `remote:remote`, `a2a:peer` and `a2a:bridge`, with the limit (AC-1).
- A unit test of `host_sets_frame_code` in `lib.rs` covers every `ToolSource`, including `LocalAgent` (AC-2).
- `guest_frame_limit_event_test.rs`: the test component's tool `fail_domain` takes an optional `code`; with `FRAME_TOO_LARGE` the client gets that error, and no `resource.limit_reached` is emitted (AC-2).
