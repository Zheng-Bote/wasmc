---
feature: opencode-connect-v2
status: archived
archive-after:
release: v0.4.0
---

# Plan — `opencode-connect` for the OpenCode v2.5 HTTP API

Ordered implementation steps. Each task names the acceptance criteria it fulfills.

## Tasks

- [x] AC-6 Extract the OpenCode v2.5.1 OpenAPI fixture (used operations + referenced component schemas) into `crates/wasmcp-mcp/tests/fixtures/opencode-openapi-v2.5.1.json`; add `jsonschema` as a dev-dependency of `wasmcp-mcp`.
- [x] AC-1, AC-2, AC-5 Fix request bodies in `components/opencode-connect/src/lib.rs` (create: `location`/`model`/`agent`/`parentID`/`id`; prompt: `text`/`delivery`/`id` plus model switch; messages: `limit`/`order`; interrupt without body); default URL `127.0.0.1:49374`.
- [x] AC-3, AC-4 Add `opencode_wait_session`, `opencode_set_model`, `opencode_list_permissions`, `opencode_reply_permission`; manifest `0.3.0` with `tool_overrides.opencode_wait_session`.
- [x] AC-1–AC-6 Add `crates/wasmcp-mcp/tests/opencode_connect_v2_e2e_test.rs` (strict contract-validating mock, HITL, dry-run, timeout, redaction, optional live test); update tool counts in existing connector tests.
- [x] AC-7 Update `components/opencode-connect/README.md`; run all quality and SDD gates.
