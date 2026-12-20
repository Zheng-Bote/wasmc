# Troubleshoot `wasmcp`

Diagnose build failures, `wasmcp doctor` findings, runtime and policy errors, and remote-server discovery issues using real error categories and structured `stderr` telemetry.

All commands below default to `~/.wasmcp`; pass `--registry <dir>` or set `WASMCP_HOME` if you are debugging another registry.

## Prerequisites

- Access to the terminal or client logs showing `wasmcp` `stderr` output.
- Built `wasmcp` binary.

## Common symptoms and fixes

| Symptom | Likely cause | Fix |
| :--- | :--- | :--- |
| `error[E0463]: can't find crate for 'core'` or `target 'wasm32-wasip2' may not be installed` | System `cargo` is ahead of rustup's `cargo` on `PATH`, or the `wasm32-wasip2` target is not installed. | Check `which cargo` points to `$HOME/.cargo/bin/cargo` and run `rustup target add wasm32-wasip2`. |
| `permissions check failed: registry root ... has mode ...; expected 700` or `` `...` has mode ...; expected 600 `` (`doctor`, `security.registry_permissions`) | Registry root is accessible to group/others, or `config.toml`, `secrets.wcfg`, or `secrets.key` is looser than `0600`. | Run `chmod 700 ~/.wasmcp` and `chmod 600 ~/.wasmcp/config.toml ~/.wasmcp/secrets.wcfg ~/.wasmcp/secrets.key` (for whichever files exist). |
| `cannot resolve the secret references in config.toml (...)` | Missing `secrets.wcfg`, missing `secrets.key` / `WASMCP_SECRETS_KEY`, missing secret name, or a passphrase-protected store started without a TTY (such as from an MCP client). | Run `wasmcp secrets init` / `wasmcp secrets set <name>`, set `WASMCP_SECRETS_KEY` or `[secrets] key_file`, or use a key-file store instead of `--passphrase` for unattended MCP client starts. |
| `component <id> check failed: AOT artifact ... is missing or does not match its pinned digest` (`doctor`) | The cached `.cwasm` file was removed or modified after install. | Run any tool of `<id>` (recompiles from the verified `.wasm` and emits `WARN` `security.artifact_repinned`) or reinstall with `wasmcp install`. |
| `IntegrityError` (`SHA-256 mismatch`, `manifest digest mismatch`, or signature error) | Installed `.wasm` or `manifests/<id>.toml` changed on disk, or a signed component's key is not in `trusted_keys.toml` (or uses `wasmcp-v1` while `require_signed = true`). | Reinstall with `wasmcp install`. If signing is enabled, re-sign with `wasmcp sign` (`wasmcp-v2`) and check `~/.wasmcp/trusted_keys.toml`. |
| `component <id> missing required config key <key>` (`doctor` / `ManifestError`) | A required component key is absent from `~/.wasmcp/config.toml` (and from `.wasmcp.toml` if workspace-overridable). | Add `[components.<id>]` with `<key>` to `~/.wasmcp/config.toml`. |
| `invalid host config.toml (line N): unknown field ...`, `invalid trusted_keys.toml: ... unknown field ...`, or `unknown field` in a profile/topology (`doctor`, `validate`, startup, `secrets`, `install`, `info`) | Unknown or misspelled key at the top level of `~/.wasmcp/config.toml` (or in a typed sub-table; also fails every `wasmcp secrets` subcommand), in `~/.wasmcp/profiles/*.toml`, in a topology manifest, or in `~/.wasmcp/trusted_keys.toml` (checked by `wasmcp doctor` even without installed components, at the start of `wasmcp serve`, and on `install`, `info`, and component load). | Remove or fix the unknown key named in the error message (`config.toml` reports only the line number and key names without echoing values, and `config.toml` must be fixed before `wasmcp secrets` can run), then re-run `wasmcp doctor` or `wasmcp validate <file>`. |
| `invalid stored manifest of component ...` (`doctor`, `serve`, `call`, `list`, `info`) | An installed component's stored manifest in `~/.wasmcp/manifests/` has an unknown key (component manifests refuse unknown keys) or cannot be parsed; the error names the component, the manifest file, the key and the wrapped `invalid manifest (line N): ...` parse message without echoing values. | Fix the manifest and reinstall the component with `wasmcp install` (if it is signed, re-sign it with `wasmcp sign`), or remove it with `wasmcp remove <component-id>` (which does not read the manifest and keeps working). |
| `invalid manifest file `<path>`: invalid manifest (line N): unknown field ...` from `wasmcp install`, `validate`, or `sign` on a component manifest | The manifest has an unknown or misspelled key in the top level, `[permissions]` or its sub-tables, `[limits]`, `[config]`, or `[tool_overrides.<tool>]`; component manifests refuse unknown keys. The error names the file, line and key without echoing values. | Remove or fix the key named in the error, check the file with `wasmcp validate <manifest.toml>`, and reinstall or re-sign the component. Nothing is installed or signed on this error. |
| `workspace config check failed` or `ManifestError` naming `.wasmcp.toml` | `.wasmcp.toml` has an unknown key/table, a host-only suffix key, a `secret:`/`env:`/`keychain:` value, an uninstalled component, a SQLite path outside `$WORKSPACE/`, or attempts to widen `read_only` to `read_write`. | Run `wasmcp validate /path/to/workspace/.wasmcp.toml` and remove or narrow the rejected entry. |
| `agent profile <name> not found` or `profile <name> check failed` (`doctor` / startup) | `default_profile` or `--profile` does not exist in `~/.wasmcp/profiles/*.toml`, sets both `enabled_tools` and `disabled_tools`, allows a tool above `max_access_level`, or names a remote tool that `doctor` / `validate` cannot see (both check only local components from `registry.lock`). | Validate local-component profiles with `wasmcp validate ~/.wasmcp/profiles/<file>.toml`. For remote tools rejected as `mutating` during `wasmcp serve` / `wasmcp list` startup, set `trust_annotations` or `access_levels` in `~/.wasmcp/config.toml`; neither `wasmcp doctor` nor `wasmcp validate` discovers remote tools. |
| `program <name> check failed` (`doctor`) | `[programs.<name>].path` in `~/.wasmcp/config.toml` is not absolute, does not exist, or lacks Unix execute permission. | Set `path` to an existing absolute executable path and verify `chmod +x`. |
| `refusing to expose ... on non-loopback address ... without client authentication` | `--host` (MCP HTTP) or `--a2a-host` (A2A) is non-loopback without required authentication. | Bind to `127.0.0.1` or set `--mcp-bearer-token` / `--require-session-token` (MCP HTTP) or `--a2a-bearer-token` (A2A); `--insecure-bind` overrides this on isolated test networks. |
| `--admin-port requires --admin-bearer-token (or WASMCP_ADMIN_BEARER_TOKEN)` | `--admin-port` is set without `--admin-bearer-token` (`WASMCP_ADMIN_BEARER_TOKEN`); this check runs before any exposure check, so it fails even on `127.0.0.1`. | Set `--admin-bearer-token` or `WASMCP_ADMIN_BEARER_TOKEN` whenever `--admin-port` is used. |
| `ApprovalRequiredError` (with `approval.approval_id`) | Tool is `destructive`, has `requires_approval = true`, or matches profile `require_approval_for`. | While `wasmcp serve` is running on Unix, run `wasmcp approvals list`, then `wasmcp approvals confirm <approval_id>` (or `reject <approval_id>`), and retry with `_meta.approval_id` in the same mode (`real` vs `dry_run`). `wasmcp call` cannot accept approvals. |
| `ValidationError` | Input JSON fails tool `inputSchema`, passes an unknown parameter (`additionalProperties: false`), or a tool schema contains an external `$ref` (`http(s)://` or `file://`). | Match the tool's input schema and remove unknown keys; replace external `$ref` with local `#/$defs/...`. |
| `PermissionError` | Tool blocked by active profile (including profile `max_access_level`), `--read-only-mode`, A2A target-skill denial, missing `--workspace` or WASI/SQLite `$WORKSPACE` boundary, or rejected/expired/mismatched `approval_id`. | Check active profile and `--read-only-mode`, pass `--workspace /path/to/workspace`, or request and confirm a valid `approval_id` for the same tool, profile, parameters, and mode. |
| `InvocationError` (`outbound HTTP denied: ...`, `PATH_OUTSIDE_WORKSPACE`, `PATH_TRAVERSAL`) | A built-in HTTP connector called a `host:port` outside its `permissions.network.outbound` allowlist, or a guest filesystem tool received a path outside `/workspace`. | Reinstall the HTTP connector with `wasmcp install ... --allow-outbound <host:port>`, or use a relative path or one under `/workspace`. |
| `ResourceLimitError`, `resource.limit_reached`, `FRAME_TOO_LARGE`, or `LEGACY_PROCESS_TERMINATED` | Per-tool rate limit, full host store (`approvals`, `scoped_sessions`, `mcp_http_sessions`, `a2a_*`), Wasmtime fuel/memory limit (`retryable: false`), or a frame/tool-list over `[limits]`. | Retry transient store/rate errors or raise host `[limits]` (`max_frame_bytes`, `max_tool_list_pages`, `max_tools_per_server`, store caps) in `~/.wasmcp/config.toml`. Restart `wasmcp serve` after `LEGACY_PROCESS_TERMINATED`. |
| `CircuitOpenError` or `TimeoutError` | Repeated failures opened the tool's circuit breaker, or the call exceeded `timeout_ms` / `call_timeout_ms`. | Wait `retry_after_ms`, inspect `stderr` telemetry for the root `error.occurred` event, and check upstream or guest health. |
| `remote_discovery_skipped`, `legacy_discovery_skipped`, or `a2a_discovery_skipped` (`WARN` on `stderr`) | Server unreachable, bad `command`/`url`/auth, `discovery_timeout_ms` expired, blank/padded A2A skill ID, repeated cursor, or tool-list limit hit. | Read the event's `message` on `stderr`, fix connectivity/config or raise `discovery_timeout_ms` / `[limits]`, and restart `wasmcp serve`. |
| `SessionError`, HTTP `401`, `403`, or `404` on `/mcp` or A2A | Missing/invalid Bearer or `X-Wasmcp-Session-Token` (`401`), non-localhost browser `Origin` (`403`), or expired/unknown `Mcp-Session-Id` (`404`, idle > `mcp_http_session_idle_secs`). | Check auth headers, re-initialize the MCP session, or omit non-localhost `Origin` headers. |

## Read structured telemetry on `stderr`

Every `wasmcp` command writes compact, newline-delimited JSON telemetry events to `stderr` (and never to `stdout`), with registered secrets and common credential patterns automatically redacted. See [Telemetry Events Reference](../reference/telemetry-events.md) for the full schema and event list.

1. Capture `stderr` separately from `stdout` (important for `wasmcp serve` over STDIO, where `stdout` carries JSON-RPC frames):

   ```bash
   wasmcp call read_file --input '{"path":"LICENSE"}' --workspace /path/to/workspace \
     2> /tmp/wasmcp-telemetry.jsonl
   ```

2. Filter warnings, errors, or a single trace with `jq` (ignoring non-JSON startup status lines with `fromjson?`):

   ```bash
   # Show only WARN and ERROR telemetry events
   jq -R 'fromjson? | select(.level == "WARN" or .level == "ERROR")' /tmp/wasmcp-telemetry.jsonl

   # Follow every event belonging to one trace_id
   jq -R --arg t "<trace_id>" 'fromjson? | select(.trace_id == $t)' /tmp/wasmcp-telemetry.jsonl
   ```

3. Log detail note: `wasmcp` emits all telemetry levels (`DEBUG`, `INFO`, `WARN`, `ERROR`), including guest `wasmcp:logging` calls, unconditionally to `stderr`. There is no CLI verbosity flag or `RUST_LOG` environment variable to increase or filter log output inside `wasmcp`; filter the `stderr` JSON stream externally instead.

## Verify

1. Run `wasmcp doctor` against your workspace and confirm exit code `0`:

   ```bash
   wasmcp doctor --workspace /path/to/workspace
   ```

2. Re-run the failing `wasmcp call` or client request and confirm `stderr` shows `event_type: "tool.complete"` with `status: "ok"`.

## Related

- [Telemetry Events Reference](../reference/telemetry-events.md)
- [CLI Reference](../reference/cli.md)
- [Host Configuration Reference](../reference/config-host.md)
- [Workspace Configuration Reference](../reference/config-workspace.md)
- [Registry Directory Reference](../reference/wasmcp-home.md)
