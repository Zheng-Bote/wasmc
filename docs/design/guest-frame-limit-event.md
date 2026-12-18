---
feature: guest-frame-limit-event
status: active
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-runtime/tests/fixtures/**
  - docs/requirements.md
  - docs/arc42.md
  - CHANGELOG.md
---

# Tech Spec — Frame Limits Only for Remote Peers

Implements `docs/prd/guest-frame-limit-event.md` within ADR 0011 decision 4. No new dependency, no WIT change, no ADR needed.

## 1. Dispatcher

After a call, `lib.rs` emits `resource.limit_reached` for `FRAME_TOO_LARGE` only if the tool comes from `ToolSource::RemoteMcp`, `ToolSource::RemoteA2a` or `ToolSource::A2aLifecycle`. Their clients set the code themselves when a body exceeds `max_frame_bytes`; the text of the peer cannot set it. Legacy STDIO bridges keep reporting their own frames. For `LocalWasm` and `LocalAgent` the code comes from the guest and is passed to the client unchanged, without the event.

## 2. Tests

- `resource_bounds_dispatch_test.rs`: an oversized remote MCP and A2A response during a call give one `resource.limit_reached` each, for `remote:remote` and `a2a:peer` with the limit (AC-1).
- `guest_frame_limit_event_test.rs`: the test component's tool `fail_domain` takes an optional `code`; with `FRAME_TOO_LARGE` the client gets that error, and no `resource.limit_reached` is emitted (AC-2).
