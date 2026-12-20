# Changelog

All notable changes to `wasmcp` (`wasmc`) are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.0] - 2026-12-20

Component manifests refuse unknown keys in every table, also when an installed component is loaded, and manifest parse errors report only the line and key names, never values.

**Breaking, please read before updating:** component manifests refuse unknown keys in every table at `install`, `validate`, `sign` and when an installed component is loaded; an installed component whose manifest has such a key stops `wasmcp serve`, `call`, `list`, `info`, and `doctor` until it is reinstalled with a corrected manifest or removed. Run `wasmcp doctor` after the update; it stops at the first broken component and names it. Fix the manifest and reinstall the component (if signed, sign it again with `wasmcp sign`), or remove it with `wasmcp remove <component-id>`. Details under *Changed*. The tool ABI `wasmcp:tool@0.4.0` and the WIT contracts are unchanged; built-in components keep running without a reinstall.

### Changed

- **Breaking — Component manifests refuse unknown keys, also when loaded (`crates/wasmcp-runtime`, `crates/wasmcp-cli`, issue #150, ADR 0019):** every table of a component manifest (top level, `[permissions]` and all its sub-tables, `[limits]`, `[config]`, and `[tool_overrides.<tool>]`) now refuses unknown keys instead of silently ignoring them. `wasmcp install`, `validate`, and `sign` refuse such a manifest with an error naming the key; an already installed component whose stored manifest has such a key is refused when loaded, stopping `wasmcp serve`, `call`, `list`, `info`, and `doctor` with an error naming the component, the manifest file, and the key. Fix the manifest and reinstall the component (if signed, sign it again with `wasmcp sign`), or remove it with `wasmcp remove <component-id>` (which does not read the manifest and keeps working). See [`docs/how-to/upgrade.md`](docs/how-to/upgrade.md).
- **Manifest parse errors report no values (`crates/wasmcp-runtime`, `crates/wasmcp-cli`, issue #150):** manifest parse errors report the line and key names only, never values, and `install`, `validate`, and `sign` name the manifest file.

## [0.7.0] - 2026-12-19

Configuration strictness, host-only frame-limit events that components and A2A peers cannot fake, and reorganized Diátaxis documentation under `docs/`.

**Breaking, please read before updating:** unknown keys are refused at the top level of `~/.wasmcp/config.toml`, in agent profiles, multi-agent topologies, and `~/.wasmcp/trusted_keys.toml`, and `trusted_keys.toml` is now checked by `wasmcp doctor` and before `wasmcp serve` starts. Run `wasmcp doctor` (and `wasmcp validate` for profiles and topologies) and fix any reported unknown keys before upgrading. Details under *Changed*. The tool ABI `wasmcp:tool@0.4.0` and the WIT contracts are unchanged; installed components keep running without a reinstall.

### Security

- **Components cannot fake a limit event (`crates/wasmcp-dispatcher`, issue #136):** a local Wasm component or agent that returned an error with code `FRAME_TOO_LARGE` made `wasmcp` emit a false `resource.limit_reached` warning. After a call, the dispatcher now emits the event for this code only for remote MCP and A2A tools, whose clients set it themselves; Legacy STDIO bridges keep reporting their own frames. The error of the component or agent still reaches the client unchanged.

- **A2A agents cannot fake a limit event (`crates/wasmcp-dispatcher`, issue #133):** an A2A agent that answered its Agent Card with an error body naming `max_frame_bytes` made `wasmcp` emit a false `resource.limit_reached` warning. The event now comes from the limit the client recorded, as for remote MCP servers and Legacy STDIO bridges.

### Changed

- **Breaking — Unknown keys are refused across remaining configuration files (`crates/wasmcp-dispatcher`, `crates/wasmcp-policy`, `crates/wasmcp-runtime`, `crates/wasmcp-cli`, issue #142):** the top level of `~/.wasmcp/config.toml` (`[components.<id>]` remains an open map checked against each component manifest), agent profile files (top level and `[profile.<name>]`), multi-agent topology manifests (top level, `[topology]`, `[agents.<name>]`, and inline `[profile.<name>]`), and `~/.wasmcp/trusted_keys.toml` (top level and `[keys.<alias>]`) now refuse unknown keys instead of silently ignoring them. `config.toml` stops `wasmcp serve`, `call`, `list`, `doctor`, and every `wasmcp secrets` subcommand (`config.toml` must be fixed before `wasmcp secrets` can run); profiles fail `doctor`, `validate`, and `serve`/`call`/`list` when active; topologies fail `validate`; and `trusted_keys.toml` is now checked by `wasmcp doctor` (also without installed components) and at the start of `wasmcp serve`, besides `wasmcp install`, `wasmcp info`, and component load. A typo such as `require_signd`, `max_acess_level`, or `defualt_profile` no longer silently weakens policy; `wasmcp` refuses the file and names the offending key (without echoing values from `config.toml`). Remove or fix any unknown keys before upgrading.
- **Documentation (issues #138, #140, #143, #145, #147):** reorganized documentation into a Diátaxis structure under `docs/` (`docs/tutorial/`, `docs/how-to/`, `docs/reference/`, `docs/explanation/`, `docs/README.md`, `docs/docs.json`, `docs/adr/README.md`, `docs/roadmap.md`), revised the root `CONTRIBUTING.md`, turned `README.md` into a concise landing page, and refreshed `docs/arc42.md` (including Mermaid diagram fixes).
- `wasmcp-cli`, `wasmcp-dispatcher` (issue #142): `wasmcp serve --help` now states next to `--require-session-token` that a non-loopback A2A gateway still needs `--a2a-bearer-token`, and `[remote_a2a.<name>].tool_prefix` trims surrounding whitespace when building tool names (matching `[remote_mcp.*]` and `[legacy_stdio.*]`).
- `wasmcp-dispatcher`: `A2aClient` has the public method `limit_hit()`, which names the limit its last discovery exceeded.

## [0.6.0] - 2026-12-18

MCP `2026-07-28`: `wasmcp serve` speaks the new protocol version next to `2025-11-25`, over STDIO and Streamable HTTP, and talks to other MCP servers in the version they speak. `wasmcp` reads all pages of their tool lists. Security: `wasmtime` 51.0.2 fixes three advisories, other servers can no longer lower the access level of their tools, and calls belong to the client that started them. A Legacy STDIO server that stops reading no longer hangs a call.

**Behaviour changes, please read before updating:** tools of remote MCP servers, Legacy STDIO bridges and A2A agents count as `mutating` unless you trust the server (`trust_annotations`, `access_levels`); read-only modes and profiles may hide them now. `a2a_send_message` needs the level of the skill. An unknown key in a server table stops the start. Details under *Changed*. The tool ABI `wasmcp:tool@0.4.0` and the WIT contracts are unchanged; installed components keep running without a reinstall.

### Added

- **New `[limits]` keys `max_tool_list_pages` (default 100) and `max_tools_per_server` (default 1000)** for the tool lists of other MCP servers (`crates/wasmcp-policy`, ADR 0018).

- **MCP `2026-07-28` over STDIO and Streamable HTTP (`2026-07-28` and `2025-11-25` side by side, `crates/wasmcp-mcp`, ADR 0016):**
  - `wasmcp serve` answers `server/discover` and serves requests that carry protocol version and client capabilities in `_meta`. Claude Code and OpenCode use the new version without configuration; clients that use `initialize` keep working as before.
  - Over HTTP, the new version has no session: `Mcp-Session-Id` is ignored. Without `session_id`, the `memory` tools of such clients share the namespace `default`; before, each HTTP session had its own.
  - `MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name` and `Mcp-Param-*` headers must match the body; otherwise the request is refused with HTTP 400 and `-32020`. GET and DELETE with the new version get HTTP 405.
  - `wasmcp` asks other MCP servers with `server/discover` first and uses `2026-07-28` if they speak it, otherwise `initialize`. This applies to `[remote_mcp.*]` and `[legacy_stdio.*]`, without a configuration change. The detection may take half of `discovery_timeout_ms`; a STDIO server that exits because of it is started once more.
  - Arguments with `x-mcp-header` are sent as `Mcp-Param-*` headers. A tool of a `2026-07-28` HTTP server with an invalid annotation is left out (`remote_tool_rejected` in the telemetry). A server that asks for input (`input_required`) gets no answer; the call fails.

### Security

- **`wasmtime` 51.0.2 (RUSTSEC-2026-0691, RUSTSEC-2026-0692, RUSTSEC-2026-0693):** A guest could abort the host through a nested Wasm entry on an async fiber, corrupt host memory through Winch table operations, or make the host panic through GC on another thread. Fixed by the patch release of `wasmtime` and `wasmtime-wasi`; no configuration change. `wasmcp` compiles with Cranelift, not Winch, so RUSTSEC-2026-0692 did not apply to it. Cached `.cwasm` files are recompiled from the verified `.wasm` on first load (issue #129).
- **Other Servers Cannot Lower Their Access Level (`crates/wasmcp-dispatcher`, ADR 0017):** A server could mark a deleting tool as read-only and so pass read-only mode, profiles and approval. For A2A skills with several tags, the first one decided; now the highest one counts.
- **Messages to A2A Agents Need the Level of the Skill (`crates/wasmcp-dispatcher`, issue #123):** `a2a_send_message` could run a destructive skill without approval, and reach skills that the profile hides. It now needs the level of the named skill, and refuses hidden and unknown skills. If an agent lists the same skill id several times, the highest level counts. An agent with a blank skill id, or one with surrounding spaces, is skipped with a warning.
- **Calls Belong to One Client (`crates/wasmcp-mcp`, `crates/wasmcp-dispatcher`, `crates/wasmcp-runtime`, ADR 0016):**
  - With several HTTP clients on one server, `notifications/cancelled` could stop the call of another client that used the same request id. It now reaches only calls of the same STDIO connection or the same HTTP session.
  - With a scoped session token, a client can no longer use the session of another token: another `_meta.session_id` is refused with `-32602`, and a foreign `Mcp-Session-Id` is answered with `404`.

### Changed

- **`wasmcp-policy` library API (ADR 0018):** `HostLimits` has the public fields `max_tool_list_pages` and `max_tools_per_server`; code that builds `HostLimits` with a struct literal must set them or use `..Default::default()`. Configuration files are not affected.
- **`wasmcp-dispatcher` library API (ADR 0018):** `LegacyStdioClient::spawn_and_discover_with_limit(.., max_frame_bytes)` is now `spawn_and_discover_with_limits(.., ToolListLimits)`; `ToolListLimits` is new and public. `RemoteMcpClient` has `with_tool_list_limits` and `limit_hit`; `with_max_frame_bytes` now also bounds the tool list in all pages together. For remote MCP servers, `resource.limit_reached` at discovery now comes from the structured error, so an error text of the server can no longer trigger it.
- **Behaviour change: access levels of tools of other servers (ADR 0017).** Tools of remote MCP servers, Legacy STDIO bridges and A2A agents are no longer read-only just because the server says so; they count as `mutating`. They disappear from `--read-only-mode` and from connections and profiles with `max_access_level = "read_only"`. A read-only profile that names such a tool in `enabled_tools` no longer loads. With `--shadow`, their calls are only recorded, and profiles with `require_approval_for = ["mutating"]` demand an approval for them. To restore the old behaviour for a server you know, set `trust_annotations = true` in its table in `~/.wasmcp/config.toml`, or set single tools in its table `access_levels`.
  - A tool that `max_access_level` of its connection now hides is unknown to every profile that names it in `enabled_tools` or `disabled_tools`; such a profile no longer loads.
  - For A2A skills with several level tags, the highest one counts, also with `trust_annotations`.
  - The Agent Card of our A2A gateway and the hints in `tools/list` show the new levels.
- **Behaviour change:** `a2a_send_message` without `skill` needs the highest level among the skills of the agent, and so does every A2A call that continues a task with `task_id`. If the agent has a destructive skill, also one hidden by `max_access_level` of the connection, or its skills are unknown, such a call needs an approval; read-only mode and profiles with a lower `max_access_level` refuse it. `--shadow` and `require_approval_for` use this level too. `wasmcp call` cannot take an approval, so it can no longer send such messages, except as a dry run.
- **Behaviour change:** `a2a_send_message` with `skill` also refuses dry runs for hidden and unknown skills. A profile that lists only `a2a_send_message` in `enabled_tools` must list the tools of the skills too.
- **Behaviour change:** an unknown key in `[remote_mcp.<name>]`, `[legacy_stdio.<name>]` or `[remote_a2a.<name>]` stops the start. Until now it was ignored.
- `wasmcp-dispatcher`: the configurations of the three server kinds and `RemoteDiscovery` have new public fields, and `A2aClient::discover` returns `A2aDiscovery`.
- `notifications/tools/list_changed` is sent over STDIO only after `initialize`.
- MCP over HTTP, the A2A gateway and the Admin API refuse a request if any of several `Origin` headers is not allowed or not readable. MCP over HTTP reads the body only after authentication.
- **Behaviour change:** over HTTP, `notifications/cancelled` without `Mcp-Session-Id` has no effect.
- Remote MCP servers and A2A agents receive a request id that is unique per call instead of the id of the client.
- `Dispatcher::cancel_request` is replaced by `Dispatcher::invoke_with_cancel`.

### Fixed

- Tools on later pages of `tools/list` of a remote MCP server or Legacy STDIO bridge were missing without a message: `wasmcp` read only the first page. It now reads all pages in both protocol versions, within `discovery_timeout_ms`. A server that sends more than `max_tool_list_pages` pages, more than `max_tools_per_server` tools, or a list larger than `max_frame_bytes` in all pages together is skipped completely, and `resource.limit_reached` names the server and the limit. A server that sends a cursor twice is skipped with the discovery warning (`crates/wasmcp-dispatcher`, issue #119, ADR 0018).
- A call to a Legacy STDIO server that stopped reading its input could hang forever, and further calls to that server waited behind it. `call_timeout_ms` and cancellation now cover the whole call, including the write of the request, and `notifications/cancelled` takes at most 500 ms, as for remote HTTP servers. If a write ends in the middle of a frame, the bridge is terminated, and later calls fail at once with the non-retryable `LEGACY_PROCESS_TERMINATED` until `wasmcp` is restarted (`crates/wasmcp-dispatcher`, issue #122).
- On macOS, `wasmcp` could hang forever at startup if several Legacy STDIO servers were configured with a command without a path, such as `python3` or `npx`, or with a relative path and `working_dir`. Child processes now start one after another (`crates/wasmcp-runtime`, issue #125).
- A tool call ends when its HTTP client disconnects, and the cancellation is forwarded to remote servers.
- On STDIO, a cancellation directly after the call is no longer lost.

## [0.5.1] - 2026-12-17

Security fix: the host no longer opens files or URLs that a tool schema refers to. We recommend the update to everyone who uses remote MCP servers, Legacy STDIO bridges or components from others. Installed components do not need a reinstall.

### Security

- **No External References in Tool Schemas (`Cargo.toml`, `crates/wasmcp-policy`, `crates/wasmcp-runtime`):**
  - A `$ref` to an `http(s)://` or `file://` address in a tool schema is no longer resolved. Before, a component or a configured remote MCP or Legacy STDIO server could make the host open a local file as a schema; an HTTP address crashed the tool call, so the client got no answer.
  - Such a tool call now fails with a `ValidationError`, and `wasmcp install` refuses a component with such a schema. Local references (`#/$defs/...`) keep working.

## [0.5.0] - 2026-12-17

Operator-configured programs: a component can have the host run a program that the operator has mapped in `~/.wasmcp/config.toml`. `agy-connect` uses this to work through the `agy` CLI and replaces the HTTP connector. `wasmcp serve` and `wasmcp doctor` now say when no agent profile is active, which closes the known gap of 0.4.0.

**Breaking:** the HTTP `agy-connect` with its five tools and six configuration keys is removed; see the migration under *Changed*. The tool ABI `wasmcp:tool@0.4.0` is unchanged, and other installed components keep running without a reinstall.

### Added

- **No-Profile Notice (`crates/wasmcp-cli`, `crates/wasmcp-telemetry`, ADR 0006 decision 2):**
  - `wasmcp serve` without an active profile emits one `INFO` telemetry event `policy.no_profile` naming the highest reachable access level (`read_only` under `--read-only-mode`, `none` without tools); with an active profile no event is emitted.
  - `wasmcp doctor` prints a `profile:` line after `profiles:` with the active default profile and its source, or "no profile active" and the highest access level of the installed tools.
  - **Behaviour change:** `wasmcp doctor` now fails when the default profile does not exist, as `wasmcp serve` does.

- **Operator-Configured Programs (`wit/wasmcp-program.wit`, `crates/wasmcp-runtime`, `crates/wasmcp-cli`, `crates/wasmcp-telemetry`, ADR 0014, ADR 0015):**
  - Added the WIT package `wasmcp:program@0.1.0` (`wit/wasmcp-program.wit`, interface `programs`, world `wasmcp-program-host`) with `run` returning exit code, `stdout`, `stderr` and `truncated`, or a structured `denied`/`invalid-param`/`busy`/`failed` error. The host links it only into the tool linker, never into the agent linker; `wasmcp:tool@0.4.0` is unchanged.
  - Added `[[permissions.process.programs]]` to manifests: a program name, its operations with fixed argument lists and `{name}` placeholders, and typed parameters `choice` (`values`), `pattern` (`regex`, anchored) and `text` (`max_bytes`, at most 120000 bytes, only as `--flag={name}` or optional `stdin`). A value fills exactly one argument; there is no shell. Manifests containing `--dangerously-skip-permissions` or `kind = "agent"` with programs are refused at install and load.
  - Added host-only `[programs.<name>]` in `~/.wasmcp/config.toml` with `path` (required, absolute), `components` (required), `inherit_env` (default `[]`) and `max_parallel` (default `1`, 1 to 16). Both the manifest declaration and the operator mapping for the component are required; `.wasmcp.toml`, profiles, topologies and tool arguments cannot add or change a program, and `permissions.process.execute` stays refused.
  - Program runs start without a shell in an own process group in the workspace, with a cleared environment (`PATH`, `HOME`, `inherit_env` names and `WASMCP_PROGRAM_DEPTH=1`), bounded and redacted output (`stdout` 1 MiB, `stderr` 64 KiB), and a parallel slot limit (`busy` is retryable). Time limit, cancellation, host exit and the end of a normal run kill the whole process group via `rustix` 1.x with only the `process` feature (ADR 0015). A dry run refuses every call; a host started with `WASMCP_PROGRAM_DEPTH` starts no program; no workspace refuses the run.
  - Visibility: a component that declares a program has risk class `L4` (`starts program: <name>`); `wasmcp install` and `info` print each operation with its arguments, `wasmcp install` says when a program is not mapped yet, `wasmcp doctor` prints a `programs:` line and fails when a mapped path is missing or not executable; `wasmcp serve` and `call` install `SIGINT`/`SIGTERM`/`SIGHUP` handlers only when `[programs]` is configured.
  - Added telemetry event `program.run` with program, operation, duration, exit code and status; no parameter values and no output. A run ended by a time limit, a cancellation or the end of the host has the status `aborted`.

- **Antigravity CLI Connector (`components/agy-connect` 0.3.0):**
  - Rewrote `agy-connect` to run the `agy` CLI through the operator-configured program `agy` (no HTTP, no outbound network, no component config keys). Exported three tools: `agy_ask` (`mutating`), `agy_edit` (`mutating`, `requires_approval`) and `agy_list_models` (`read_only`).
  - `agy_ask` and `agy_edit` fix `--mode=accept-edits`, `--disable-slash-commands`, `--sandbox`, `--output-format=json` and a per-call `--settings` with `toolPermission: request-review` and deny rules `command(*)`, `mcp(*)` (plus `write_file(*)` for `agy_ask`); the connector has no parameter for the permission mode or sandbox.
  - `agy_ask` reads files of the workspace and the web but cannot change files or run commands; `agy_edit` also changes files of the workspace. Results are `answer`, `conversation_id`, `denied_actions` and `usage`; `agy_list_models` returns `models` with `id` and `name`. Exit code 3 maps to `AGY_TIMEOUT` (retryable for `agy_ask` only), a full slot to retryable `AGY_BUSY`; `AGY_DENIED`, `AGY_FAILED`, `AGY_OUTPUT_TOO_LARGE`, `AGY_INVALID_RESPONSE` and `INVALID_INPUT` are not retryable.

### Changed

- **BREAKING — HTTP `agy-connect` replaced by the CLI connector (`components/agy-connect`, ADR 0014):**
  - Removed the HTTP connector and its five tools: `agy_list_conversations`, `agy_get_conversation`, `agy_create_conversation`, `agy_update_conversation`, `agy_delete_conversation`.
  - Removed its six configuration keys: `agy_mode`, `agy_address`, `agy_csrf_token`, `agy_api_key`, `agy_default_model`, `agy_project_id`. The component no longer declares `[config]` keys or an outbound network allowlist.
  - Migration: remove the old `[components.agy-connect]` keys and the `--allow-outbound` grant for `agy-connect`, reinstall the component with `wasmcp install`, and add `[programs.agy]` (`path`, `components = ["agy-connect"]`) to `~/.wasmcp/config.toml`.

## [0.4.0] - 2026-12-16

Security hardening and usability: least-privilege workspace configuration, fail-closed network listeners, pinned and signed manifests, a local approval channel with confirm and reject, an encrypted host secret store, secret handles with tool ABI `wasmcp:tool@0.4.0`, host-enforced dry runs, host resource limits, component risk classes, the oMLX connector, and Git tools that work in cloned and packed repositories. `agy-connect` is deprecated.

After the update, reinstall the built-in components with `wasmcp install` to get the new connector and Git behaviour.

Known gap: the startup event `policy.no_profile` and the matching `wasmcp doctor` notice from ADR 0006 (decision 2) are not implemented yet. The behaviour without a profile itself is as decided there.

### Added

- **oMLX Connector (`components/omlx-connect`):**
  - Added `wasmcp_omlx_connect.wasm` (`wasmcp:tool@0.4.0`, world `wasmcp-http-tool`) for local oMLX servers (`127.0.0.1:8000` and `localhost:8000`; other ports or remote hosts via `--allow-outbound`), with `timeout_ms = 300000` for model loading and `max_output_bytes = 262144` for embeddings.
  - Exported seven tools: `omlx_list_models`, `omlx_model_status` (omits host file paths), `omlx_load_model`, `omlx_unload_model`, `omlx_chat` (`stream: false`, optional `enable_thinking` and `json` mode, separate `reasoning` field), `omlx_embed`, and `omlx_rerank` (`return_documents: false`). Load, unload, and chat support dry runs without sending HTTP requests, and model names are percent-encoded as a single path segment (`.` and `..` rejected).
  - Configured via optional `omlx_base_url` (default `http://127.0.0.1:8000`, strips trailing `/v1`), `omlx_api_key` (in `[config] secret_keys`, optional on loopback, required elsewhere, host-inserted as `Authorization: Bearer` via `secret-headers`), and workspace-overridable model keys `omlx_default_model`, `omlx_embed_model`, and `omlx_rerank_model`.

- **Computed Component Risk Class (`crates/wasmcp-runtime/src/risk.rs`, `crates/wasmcp-cli`):**
  - Added `RiskClass` (`L0`–`L4`) and `RiskAssessment::of(&Permissions)`, computed on demand from the installed manifest's permissions (including `--allow-outbound` and `--db-mode` install overrides) with every matching reason.
  - `wasmcp install` and `wasmcp info` print the class, its meaning, and its reasons; `wasmcp list` prints the class per tool (`L4` for Legacy STDIO bridges, `-` for remote servers and A2A lifecycle tools). The class is informational only and enforces nothing. Control characters in versions, tool names, descriptions and reasons are escaped in these outputs.

- **Secret Handles & Dual Tool ABI `wasmcp:tool@0.4.0` / `0.3.0` (`wit/`, `crates/wasmcp-runtime`, `crates/wasmcp-cli`, `crates/wasmcp-telemetry`, `components/*`, ADR 0007, ADR 0013):**
  - Bumped `wit/wasmcp-tool.wit` to `wasmcp:tool@0.4.0` (`config.is-set`, `http.secret-format` [`prefixed`, `basic`], `http.secret-header`, and `http-request.secret-headers`) and froze `wit/wasmcp-tool-0.3.wit` (`wasmcp:tool@0.3.0`, kept until `v1.0` at the earliest).
  - Updated the runtime linker and engine to detect and run both `wasmcp:tool@0.4.0` and `wasmcp:tool@0.3.0` from the exported interface under the same limits, permissions, dry-run rules, and error handling; components exporting neither are refused at install with an error naming both versions.
  - Added `[config] secret_keys` to `ComponentManifest` (`ConfigSpec`): entries must be declared in `required_keys` or `optional_keys`, must not appear in `workspace_overridable_keys`, and must not use plain-config suffixes (`_mode`, `_address`, `_host`, `_port`, `_model`). `wasmcp validate` prints a hint for declared keys ending in `_key`, `_token`, `_password`, or `_secret` that are omitted from `secret_keys`.
  - Added `EventType::SecuritySecretReadDeprecated` (`"security.secret_read_deprecated"`): for `wasmcp:tool@0.4.0`, `config.get` returns `none` for keys in `secret_keys` while `config.is-set` checks non-blank presence (`false` for undeclared keys); for `wasmcp:tool@0.3.0` tools and `wasmcp:agent@0.2.0` agents, `config.get` still returns the value and emits one `WARN` `security.secret_read_deprecated` event per key and invocation (naming the key, never the value).
  - Updated `HostHttpClient::send` to resolve and insert `secret-headers` (`prefixed` trimmed or RFC 7617 `basic`) only after the allowlist check, refusing undeclared/unset keys, duplicate headers, invalid header names/values, `:` in Basic usernames, and `host`/`content-length`/`transfer-encoding`/`connection` headers before sending, and redacting inserted secrets (raw, JSON-escaped, and Base64 Basic forms) from response headers, response bodies, and errors.
  - Migrated all built-in tool components (`filesystem`, `git`, `memory`, `sqlite`, `postgres`, `ref-ts`, and all five HTTP connectors) to `wasmcp:tool@0.4.0`; `agy-connect`, `claude-connect`, `ollama-connect`, `opencode-connect`, and `openrouter-connect` declare their credentials in `secret_keys`, use `config.is-set` and `secret-headers` only, and drop guest-side credential reads and scrubbing.
  - Hardened `wasmcp:http/send` for both ABIs: headers that control connection or routing (`host`, `content-length`, `transfer-encoding`, `connection`, `proxy-connection`, `proxy-authorization`, `forwarded`, `x-forwarded-host`, and others) are refused, because `host` could reach another site behind an allowlisted address; loopback targets never use a proxy of the host environment. With secret headers, `accept-encoding`, `range`, `http://` to port 443, and secrets shorter than 4 characters are refused as well.
  - Agents (`kind = "agent"`) use a separate linker and can no longer import host HTTP or database interfaces.
  - A blank-only `opencode_password` now counts as not set.
  - **Limits:** a component can send a secret to any host on its allowlist; transformed secrets echoed by a server are not detected; `http://` sends credentials unencrypted; `wasmcp:tool@0.3.0` and `wasmcp:agent@0.2.0` components can still read secret keys until `v1.0`.
  - **Migration:** already-installed `0.3.0` components keep running unchanged; reinstall the built-in HTTP connectors to activate secret-handle protection; custom manifests used with `0.4.0` connectors must list credential keys in `[config] secret_keys` or their `secret-headers` calls are refused.

- **Encrypted Host Secret Store, CLI & `secret:<name>` References (`crates/wasmcp-secrets`, `crates/wasmcp-cli`, `crates/wasmcp-dispatcher`, `crates/wasmcp-runtime`, ADR 0007, ADR 0012):**
  - Added host-only leaf crate `crates/wasmcp-secrets` (adapted from `wasm_config-mgr`, no `wasmcp-*` dependencies) implementing the `WCFG` encrypted container (`AES-256-GCM` with the 34-byte header authenticated as AAD, `Argon2id` profile 1 [19 MiB, 2 iterations, 1 lane], random salt/nonce via workspace `getrandom`, `zeroize` `KeyMaterial`, atomic `0600` writes serialized by `<registry>/secrets.lock`).
  - Added CLI subcommands `wasmcp secrets init [--passphrase]`, `wasmcp secrets set <name>` (hidden terminal prompt via `rpassword` 7 or standard input, never a CLI argument), `wasmcp secrets rm <name>`, and `wasmcp secrets list` (names only in alphabetical order); `init` never overwrites an existing store or key file.
  - Added `secret:<name>` reference resolution in `~/.wasmcp/config.toml` for component config (`components.<id>.<key>`), remote MCP and A2A `bearer_token`, and `[legacy_stdio.<name>.secrets]`, with key source precedence `WASMCP_SECRETS_KEY` → key file (default `<registry>/secrets.key` or optional absolute `[secrets] key_file` in `config.toml`, regular non-symlink `0600` file) → interactive terminal passphrase (Argon2id stores only). Configurations without references need no store or key.
  - Extended `wasmcp doctor` to verify `0600` permissions on `secrets.wcfg` and `secrets.key` and to resolve `secret:<name>` references (reporting unresolvable references by field and name, never values).

- **Fail-Closed Network Listener Flags & Diagnostics (`crates/wasmcp-cli`, `crates/wasmcp-mcp`, `crates/wasmcp-telemetry`):**
  - Added `--mcp-bearer-token` (env `WASMCP_MCP_BEARER_TOKEN`) for MCP Streamable HTTP (`POST`/`GET`/`DELETE /mcp`; under two-layer auth with `--require-session-token`, session tokens use `X-Wasmcp-Session-Token`).
  - Added `--insecure-bind` override for isolated test networks and `EventType::SecurityInsecureBind` (`"security.insecure_bind"`) emitting a `WARN` telemetry event per unauthenticated non-loopback listener at startup.
  - Added a `wasmcp doctor` network note reminding operators that listeners default to loopback, non-loopback binds require authentication (ADR 0003), and TLS must be terminated at a reverse proxy.

- **Manifest `workspace_overridable_keys` Allowlist (`crates/wasmcp-runtime`, `components/*/manifest.toml`):**
  - Added `[config].workspace_overridable_keys` to `ComponentManifest` (`ConfigSpec`) and declared non-sensitive overridable keys across built-in component manifests (`agy-connect`, `claude-connect`, `git`, `ollama-connect`, `openrouter-connect`, `ref-agent`, `ref-ts`).
- **Host-Wide `default_profile` Precedence (`crates/wasmcp-dispatcher`, `crates/wasmcp-cli`):**
  - Added `default_profile` to `~/.wasmcp/config.toml` (`HostConfigFile`) with deterministic profile resolution order: `--profile` → host `default_profile` → workspace `default_profile` → none (resolving exclusively against host profiles in `~/.wasmcp/profiles/`).
- **Four OpenCode Delegation Tools (`components/opencode-connect`):**
  - Added `opencode_wait_session` (`POST /api/experimental/session/{id}/wait`, `read_only`, retryable `OPENCODE_STILL_RUNNING` on timeout), `opencode_set_model` (`POST /api/session/{id}/model`, `mutating`, dry-run), `opencode_list_permissions` (`GET /api/session/{id}/permission`, `read_only`), and `opencode_reply_permission` (`POST /api/session/{id}/permission/{requestID}/reply`, `mutating`, HITL-gated with `requires_approval`).
  - Added OpenAPI v2.5.1 contract-validated E2E tests (`crates/wasmcp-mcp/tests/opencode_connect_v2_e2e_test.rs`) and optional live service verification (`WASMCP_OPENCODE_LIVE_URL` / `WASMCP_OPENCODE_LIVE_PASSWORD`).

### Security

- **Strict Connector Base Addresses & Bounded Error Answers (`crates/wasmcp-sdk`, `components/{agy,claude,ollama,omlx,opencode,openrouter}-connect`):**
  - Added `BaseUrl` and `shorten_error_body` in `crates/wasmcp-sdk` (`src/upstream.rs`) and replaced the separate URL checks and error-body handling across all six built-in HTTP connectors.
  - Connector base address keys now accept only plain `http://` or `https://` addresses (plus bare `host:port` for `agy_address`) without user name, query, fragment, backslash, control characters, or spaces (IPv6 hosts need brackets), and detect loopback from the parsed host (`localhost` or a loopback IP address). Any other address fails with `INVALID_CONFIG` without a request and without repeating the configured value.
  - All six HTTP connectors cut server error answers to 2048 bytes (at a UTF-8 character boundary).
  - **Compatibility:** Addresses with a user name (such as `http://user:password@host`) are now refused with `INVALID_CONFIG`. Put credentials in the connector's secret keys instead, where the host protects and inserts them.

- **Secret Memory Hygiene, `Debug` Redaction, Safe Config Parse Errors & `subtle` Comparison (`crates/wasmcp-telemetry`, `crates/wasmcp-dispatcher`, `crates/wasmcp-policy`, `crates/wasmcp-runtime`, `crates/wasmcp-cli`, ADR 0007):**
  - Added `SecretString` (`Zeroizing<String>` whose `Debug` prints `[REDACTED]` and which has no `Display`) in `wasmcp-telemetry` and stored component config, remote `bearer_token`, legacy `secrets`, invocation config, and `Redactor` secrets in `SecretString`, so `Debug` output of host config, redactor, `KeyMaterial`, and `SecretStore` never exposes secret values.
  - Seeded the process-wide `StderrSink` telemetry redactor with every resolved secret before starting the dispatcher, and marked outbound `Authorization` headers to remote MCP and A2A servers as sensitive.
  - `config.toml` TOML parse errors now report only the line number and the kind of error, never the source line or the offending value (either may be a plaintext secret), and store payload TOML parse errors drop the parser message entirely.
  - Errors returned by Wasm components and agents are redacted before they reach MCP, A2A and CLI callers. Previously only telemetry was redacted. The config values of the component are replaced, including URLs, but not values of keys ending in `_mode`, `_address`, `_host`, `_port` or `_model`. These keys cannot hold a secret reference.
  - `LegacyStdioServerConfig::validate` rejects `WASMCP_SECRETS_KEY` in `inherit_env` so a legacy STDIO bridge cannot inherit the store master key; `Dispatcher::new` and `Dispatcher::new_async` refuse any host config that still contains an unresolved `secret:<name>` reference, even when constructed without the CLI.
  - Replaced the hand-written constant-time loop in `wasmcp_policy::constant_time_token_eq` with `subtle::ConstantTimeEq` over SHA-256 digests (ADR 0007 decision 3).
  - Extended `Registry::permission_problems` to check `secrets.wcfg` and `secrets.key` (at most `0600`) alongside the registry root (`0700`) and `config.toml`.

- **Linux `aarch64` in CI (`.github/workflows/ci.yml`, issue #83):** The full Rust job (format, clippy, tests) also runs on `ubuntu-24.04-arm`.
- **Concrete Loopback Ports in Built-in Connectors & Outbound Allowlist Validation (`components/*-connect`, `crates/wasmcp-runtime`, `crates/wasmcp-cli`, issue #83):**
  - Narrowed `permissions.network.outbound` in the five built-in connector manifests from loopback wildcards (`127.0.0.1:*`, `localhost:*`) to concrete ports: `ollama-connect`, `claude-connect`, and `openrouter-connect` allow loopback port `11434` (`127.0.0.1:11434`, `localhost:11434`), `opencode-connect` allows `49374` (`127.0.0.1:49374`, `localhost:49374`), and `agy-connect` ships an empty allowlist (`[]`) because `agy_address` is mandatory and its local port changes. Cloud endpoints (`ollama.com:443`, `api.anthropic.com:443`, `openrouter.ai:443`) are unchanged.
  - Loopback wildcards (`127.0.0.1:*`, `localhost:*`, `[::1]:*`) stay valid for development manifests and explicit `--allow-outbound` grants. Egress refusals from `HostHttpClient` now name both `host:port` and `wasmcp install --allow-outbound <host:port>`.
  - `wasmcp validate`, `wasmcp sign`, and every `wasmcp install` (with or without `--allow-outbound`) now refuse invalid `permissions.network.outbound` entries (`ComponentManifest::validate_outbound`). Loading already-installed components intentionally skips that check so one bad manifest cannot stop `wasmcp serve`; tool invocation still refuses it.
  - **Behavior change:** Using a built-in connector on another local port—or `agy-connect` on any port—requires `wasmcp install ... --allow-outbound 127.0.0.1:<port>` (or knowingly `127.0.0.1:*`). Migration: already-installed components keep their manifest until reinstalled; after reinstalling, pass `--allow-outbound` for any non-default local port.

- **Explicit Denial of Raw WASI Sockets (`crates/wasmcp-runtime`, issue #75):**
  - Raw WASI sockets (`wasi:sockets` TCP connect/listen, UDP, and IP name lookup) are not supported for guest components in v0.4 and are now explicitly disabled on the WASI context (`.allow_tcp(false)`, `.allow_udp(false)`, `.allow_ip_name_lookup(false)`), in and outside a dry run. `permissions.network.outbound` governs only host-enforced `wasmcp:http`; database access goes through `wasmcp:sqlite` / `wasmcp:postgres`.
  - Removed the dead `socket_addr_check` hook (Wasmtime already disables guest TCP, UDP, and name lookup by default, so the check never ran). Guest-visible behaviour is unchanged: raw socket calls continue to fail with `"Permission denied"`, now verified for TCP connect, TCP listen, and UDP with exact and `127.0.0.1:*` allowlist entries.
  - Library API: removed the unused public function `wasmcp_runtime::wasi::is_socket_addr_allowed`.

- **Host Resource Bounds (`crates/wasmcp-policy`, `crates/wasmcp-telemetry`, `crates/wasmcp-dispatcher`, `crates/wasmcp-mcp`, `crates/wasmcp-cli`, ADR 0011):**
  - Added a host-only `[limits]` table in `~/.wasmcp/config.toml` (a workspace `.wasmcp.toml` cannot override it) with validated defaults: `max_pending_approvals`, `max_scoped_sessions`, `max_mcp_http_sessions`, `mcp_http_session_idle_secs`, `max_a2a_tasks`, `a2a_terminal_task_retention_secs`, `a2a_active_task_retention_secs`, `max_shadow_records`, `max_frame_bytes` (4 MiB), and `sweep_interval_secs`.
  - Host-side stores (pending approvals, scoped sessions, MCP HTTP sessions, A2A gateway tasks and client-tracked tasks) now have maximum entry counts; a full store first removes expired entries and then refuses with a retryable `ResourceLimitError` without evicting existing entries, emitting `resource.limit_reached`. Updating an existing entry always succeeds.
  - The shadow-mode recorder is a ring buffer of `max_shadow_records` newest records that counts dropped records and emits `resource.limit_reached` on the first drop.
  - `wasmcp serve` runs one periodic sweeper (`sweep_interval_secs`, default 60) to remove expired entries, including emitting `approval.expired` for timed-out approvals.
  - **Behavior change:** MCP HTTP sessions now expire after 1 h idle (`mcp_http_session_idle_secs`, default 3600) unless an SSE stream is open; a removed session answers `404` `SessionError` and the client re-initializes.
  - **Behavior change:** A2A gateway tasks and client-tracked tasks are dropped after their terminal (`3600` s) or active (`86400` s) retention time since their last update.
  - **Behavior change:** Peer frames are capped at `max_frame_bytes` (default 4 MiB); legacy STDIO stdout overflow terminates the bridge and fails pending/later calls with non-retryable `FRAME_TOO_LARGE`, stderr lines are truncated in the log, oversized remote MCP and A2A HTTP responses fail that call with `FRAME_TOO_LARGE`, and the host STDIO transport answers JSON-RPC `-32700` and continues. Peers sending frames over 4 MiB need a larger `max_frame_bytes`. Each overflow emits `resource.limit_reached`.
  - Library API: new `PolicyError::ResourceLimit`; `ShadowRecorder::record` returns `RecordOutcome`; `A2aClientError` gains `kind`; new `with_config_and_limits` constructors (`StreamableHttpServer`, `A2aGateway`); `HostConfigFile.limits`.

- **`ed25519-dalek` 3.0 (`crates/wasmcp-runtime`):** Upgraded from 2.2 to clear RUSTSEC-2026-0620 (`curve25519-dalek` 4.1.3 → 5.1.0) and removed its `deny.toml` ignore entry. Signatures are byte-identical: a known-answer test pins RFC 8032 TEST 1 and v1/v2 component signatures produced with 2.2, so existing signed components and `trusted_keys.toml` keep working.
- **Host-Enforced Dry Runs & Mode-Bound Approvals (`crates/wasmcp-runtime`, `crates/wasmcp-dispatcher`, `crates/wasmcp-policy`, `crates/wasmcp-mcp`, `crates/wasmcp-cli`, ADR 0010):**
  - Dry runs no longer waive HITL approval on a tool's self-declared `supports_dry_run` claim (issue #69); the claim remains a metadata hint for agents. The waiver now applies only where the host enforces the dry run.
  - Local Wasm tool and agent components run every dry run in a fresh store with read-only filesystem preopens (an existing `/state` read-only, none created), no outbound network (`wasmcp:http` denied and WASI sockets denied), and read-only SQLite/PostgreSQL aliases; `wasmcp:http/send`, `sqlite/execute`, and `postgres/execute` return explicit dry-run denial errors.
  - Remote A2A skills and the host lifecycle tools `a2a_send_message` and `a2a_cancel_task` dry runs are previewed locally without contacting the peer; remote MCP and legacy STDIO dry runs are not host-enforced, so a dry run of an approval-bound tool still requires approval.
  - Approval challenges record the execution mode (`dry_run`), bind it in the `approval_id` preimage, and refuse an `approval_id` whose mode differs while leaving it unconsumed. `wasmcp approvals list` gains a `MODE` column (`dry-run` or `real`), and the Admin API and local approval channel carry `dry_run`.

- **TypeScript Reference Component Dev Dependencies (`components/ref-ts`):** Upgraded transitive `tar` (8.x) and `minimatch` (11.x) via npm `overrides` to clear 24 build-time advisories.
- **Two-Sided HITL Decisions & Fail-Closed Approval Challenges (`crates/wasmcp-policy`, `crates/wasmcp-dispatcher`, `crates/wasmcp-mcp`, `crates/wasmcp-telemetry`):**
  - Approval challenges use a 256-bit OS CSPRNG nonce; if the CSPRNG (or the store) fails, no challenge is issued and the destructive call is refused instead of falling back to an all-zero nonce.
  - Operators can now **reject** a pending or confirmed (not yet used) `approval_id`: the agent's next call with it fails with a non-retryable `PermissionError` ("rejected by the operator") and consumes it; a rejected challenge cannot be confirmed. Expiry is reported as a separate outcome.
  - New telemetry events `approval.confirmed`, `approval.rejected` and `approval.expired` (emitted once per state change).
  - Admin API: new `GET /approvals` (pending challenges with their state; `503` if the store is unusable, never an empty list) and `POST /approvals/{id}/reject`, behind the existing Bearer and Origin checks.
  - Approval events are emitted outside the store lock, so a failing telemetry sink cannot block or poison approvals. An all-zero nonce or an out-of-range TTL is refused, and the `approval_id` preimage is now an unambiguous JSON array.
  - Library API: `ApprovalStore::issue` and `ApprovalStore::list` return `Result`; new `ApprovalStore::{with_telemetry, reject, list}`, `ApprovalState`, `ApprovalEntry`.

- **Local Out-of-Band Approval Channel & `wasmcp approvals` CLI (`crates/wasmcp-policy`, `crates/wasmcp-mcp`, `crates/wasmcp-cli`, `crates/wasmcp-telemetry`, ADR 0008, ADR 0009):**
  - Every `wasmcp serve` process (all transports, Unix only) listens on the per-process Unix domain socket `<registry>/run/approvals-<pid>.sock`. `run/` is a verified non-symlink `0700` directory owned by the registry owner (tightened if looser, refused otherwise), the socket has mode `0600`, every connection checks the peer UID against the registry owner, stale sockets are removed at startup, and the socket is removed on orderly shutdown (ADR 0008; ADR 0009, accepted, replaces the umask clause of ADR 0008 decision 1).
  - Added `wasmcp approvals list [--json]`, `wasmcp approvals confirm <id>` and `wasmcp approvals reject <id>`: the CLI fans out to all live approval sockets, merges the results (each entry and decision names the server PID), and exits non-zero when no server accepts the decision. On non-Unix platforms it points to the Admin API.
  - Added `ApprovalStore::decide` with typed `ApprovalDecisionError` kinds (`unknown`, `expired`, `conflict`, `unavailable`), mapped to machine-readable IPC error codes; the line-based JSON protocol v1 bounds request lines at 64 KiB with a 5 s timeout and bounded concurrency.
  - Added WARN telemetry event `security.approval_channel` when the local endpoint cannot be created (the server keeps running; the Admin API remains available) or a foreign peer is refused. The ADR 0008 (accepted) local out-of-band channel (`wasmcp approvals` over a Unix socket) is now implemented.

- **BREAKING — Signature Payload v2 Covering the Manifest (`crates/wasmcp-runtime`, `crates/wasmcp-cli`, `crates/wasmcp-telemetry`, ADR 0005):**
  - `wasmcp sign` now signs `wasmcp-v2:{id}:{version}:{wasm_sha256}:{manifest_sha256}`, where `manifest_sha256` is the canonical manifest digest (`signature` excluded); a signed component's capabilities can no longer be widened by editing its manifest. Both `--in-place` and the printed-lines mode sign the manifest as it reads with `sha256` and `signer_public_key` in place.
  - Install verifies the signature against the manifest as shipped and records its digest as `signed_manifest_sha256` in `registry.lock`; host install overrides (`--allow-outbound`, `--db-mode`) keep working. Load verifies against that digest.
  - **Breaking Change:** `wasmcp-v1` signatures are rejected (install and load) when `trusted_keys.toml` sets `require_signed = true`; with `require_signed = false` they are accepted with a `WARN` `security.signature_deprecated` event and listed by `wasmcp doctor` (`signatures:` line). Re-sign with `wasmcp sign`.
  - Library API: `SigningKeyPair::sign_component` takes the manifest digest; `TrustedKeyStore::verify_policy` takes it and returns `SignatureStatus`; new `canonical_signing_payload_v2`, `verify_component_signature_v2`, `canonical_manifest_sha256_of_value`.
  - The canonical manifest form rejects non-finite floats (`nan`, `inf`), which would otherwise share the JSON `null` form; all other digests are unchanged (golden test).
  - No silent downgrade: a component installed with a `wasmcp-v2` signature cannot be reinstalled from an unsigned or v1-signed manifest unless it is removed first.
  - Changes to `trusted_keys.toml` take effect on the next call of a running server (the policy file is part of the verified-load cache identity).
  - `wasmcp sign` warns when the manifest's declared `sha256` differs from the given binary, and the printed-lines mode refuses manifests that already contain signing fields.

- **Executed-Artifact Integrity: `.cwasm` and Manifest Digest Pinning (`crates/wasmcp-runtime`, `crates/wasmcp-cli`, `crates/wasmcp-telemetry`, ADR 0005):**
  - `registry.lock` now pins `cwasm_sha256` and `manifest_sha256` (canonical manifest: TOML parsed, `signature` removed, key-sorted compact JSON) next to `sha256`.
  - The AOT artifact is verified before every `unsafe` deserialization; a missing or mismatching `.cwasm` is recompiled from the verified `.wasm`, re-pinned and reported with a `WARN` `security.artifact_repinned` event. A modified installed manifest makes the call fail with `IntegrityError`.
  - Digests are verified once per load into the in-memory component cache and again only when the lock entry or a file identity (size, mtime, inode) changes, replacing the per-call `.wasm` re-hash.
  - v0.3 `registry.lock` entries are migrated on first load (fresh AOT compile, both digests pinned, `WARN` event).
  - The dispatcher reads installed manifests only through the digest check, so a modified manifest no longer drives the tool catalog or `.wasmcp.toml` validation.
  - `registry.lock` and AOT artifacts are written atomically (unique temporary file with `0600`, `fsync`, rename; symlinks are replaced, not followed) and lock updates are serialized by an advisory file lock (`registry.lock.guard`).
  - `wasmcp serve` emits a `WARN` `security.registry_permissions` event at startup when the registry root or `config.toml` is too permissive.
  - **Breaking Change:** New registry roots are created with `0700`; `wasmcp doctor` now fails when the registry root is group/other accessible or `config.toml` is looser than `0600` (fix with `chmod 700 ~/.wasmcp` and `chmod 600 ~/.wasmcp/config.toml`), and also verifies every `.cwasm` digest.

- **BREAKING — Fail-Closed Non-Loopback Listeners, Constant-Time Bearer Auth & Body Limits (`crates/wasmcp-cli`, `crates/wasmcp-mcp`, `crates/wasmcp-policy`, `crates/wasmcp-telemetry`, ADR 0003):**
  - `wasmcp serve` now refuses to start before opening any socket when MCP Streamable HTTP (`--transport http`) or A2A (`--a2a-port`) is bound to a non-loopback address (loopback = `127.0.0.0/8`, `::1`, IPv4-mapped loopback) without client authentication.
  - **Migration / Breaking Change:** Non-loopback deployments must configure `--mcp-bearer-token` / `--require-session-token` (for MCP HTTP) or `--a2a-bearer-token` (for A2A), or pass `--insecure-bind` on isolated test networks.
  - Replaced `==` with constant-time SHA-256 digest comparison (`constant_time_token_eq`) for Admin, A2A, and MCP Bearer tokens.
  - Enforced a `1 MiB` request body limit (`413 Payload Too Large`) on MCP HTTP, A2A, and Admin listeners before parsing.

- **BREAKING — Least-Privilege Merge of Project-Local `.wasmcp.toml` (`crates/wasmcp-runtime`, `crates/wasmcp-policy`, `crates/wasmcp-dispatcher`, `crates/wasmcp-cli`):**
  - Enforced requirements §7.5 rules 1–4 and 6: `.wasmcp.toml` may only set component config keys explicitly listed in `[config].workspace_overridable_keys`; host-only key suffixes (`_api_key`, `_key`, `_token`, `_password`, `_secret`, `_dsn`, `_url`, `_address`, `_host`, `_port`, `_mode`, `_username`, `_user`) are rejected by `wasmcp validate` and `wasmcp install`; project values starting with `secret:`, `env:`, or `keychain:` are refused; SQLite `databases` overrides may only rebind declared aliases inside `$WORKSPACE/` and lower `read_write` to `read_only` (PostgreSQL entries are not accepted); and `wasmcp doctor` validates `.wasmcp.toml` against installed manifests.
  - **Migration / Breaking Change:** Existing `.wasmcp.toml` files that set non-overridable keys (or target uninstalled components) now cause `wasmcp serve` and `wasmcp call` to fail at startup with an explicit `ManifestError`. Built-in components must be re-installed (`wasmcp install`) to pick up the updated manifests declaring `workspace_overridable_keys`.
- **BREAKING — Pre-Discovery `.wasmcp.toml` Validation & Strict Schema (`crates/wasmcp-dispatcher`, `crates/wasmcp-policy`, `crates/wasmcp-runtime`, `crates/wasmcp-cli`):**
  - `Dispatcher::new_async` now validates `.wasmcp.toml` against installed manifests before spawning any `legacy_stdio` subprocess or running remote MCP / A2A discovery.
  - Added registry-free static checks at parse time (`WorkspaceConfig::validate`) rejecting host-only keys, secret references (`secret:`, `env:`, `keychain:`), and database paths outside `$WORKSPACE/`; added a defense-in-depth filter in `WorkspaceConfig::overridable_config`; and updated `wasmcp validate .wasmcp.toml` to cross-check installed manifests when a registry exists.
  - **Breaking Change:** Enabled `#[serde(deny_unknown_fields)]` on `.wasmcp.toml` structs and on manifest `[permissions.sqlite]` database entries (`SqliteDatabasePermission`), rejecting unknown tables, keys, or database fields (including typos and extra fields).

### Changed

- **Git Component for Real Repositories (`components/git`, feature `git-real-repositories`):**
  - `git_status` reports files that are in the index but not in `HEAD` as `added` instead of `untracked`; `git_diff` still reports untracked files as `added`.
  - The component version is `0.2.0`.
  - `max_fuel` grows from `30_000_000` (30 million) to `2_000_000_000` (2 billion).
  - Installed components keep the old behaviour until they are reinstalled.

- **`wasmcp list` Output Column (`crates/wasmcp-cli`):**
  - **Behavior change:** `wasmcp list` now prints the risk class as a new fourth tab-separated column before the description (`<tool>\t<component>\t[<access level>]\t<class>\t<description>`). Scripts that read the description from column 4 must be updated to read column 5.

- **Secret Reference Prefix Reserved in `config.toml` (`crates/wasmcp-dispatcher`, ADR 0007):**
  - **Behavior change:** A plaintext string value in `~/.wasmcp/config.toml` starting with `secret:` (case-insensitive, ignoring leading whitespace) is now treated as a secret reference and fails startup if it is malformed, placed in a field that does not accept secret references, or cannot be resolved from the store (previously any literal string was accepted).

- **Faster CI (`.github/workflows/ci.yml`, `Cargo.toml`, issue #85):** Dependencies are built with `opt-level = 2` in dev and test builds, so Wasmtime compiles the test components faster. Pull requests run the Rust job on `ubuntu-latest` only; pushes to `main` and manual runs cover `ubuntu-latest`, `ubuntu-24.04-arm` and `macos-15`. A new push cancels the outdated run of the same pull request.
- **OpenCode Connector Defaults & Manifest (`components/opencode-connect`):**
  - Updated default local URL from `http://127.0.0.1:4096` to `http://127.0.0.1:49374` (`opencode service`), bumped manifest version to `0.3.0`, and added `[tool_overrides.opencode_wait_session] timeout_ms = 120000`.
  - Upstream error bodies are truncated to 2 KiB; agent names accept any non-empty string up to 128 characters (`INVALID_AGENT`); request logs name the target origin (`scheme://host:port`, without userinfo); `opencode_reply_permission` documents that `always` persists an allow rule in OpenCode.
  - Recorded SHA-256 provenance digests for the OpenCode v2.5.1 live `/openapi.json` document and contract test fixture in `docs/archive/design/opencode-connect-v2.md`.

### Deprecated

- **`agy-connect` (HTTP-only):** the current component speaks only HTTP to the Antigravity `ConversationService` and does not work with the `agy` CLI. It is deprecated in v0.4 and not recommended. A replacement that works only through the `agy` CLI is planned after v0.4 and needs an ADR first.

### Fixed

- **Git Tools for Real Repositories (`components/git`, feature `git-real-repositories`):**
  - Fixed `git_status`, `git_log`, and `git_diff` for cloned, packed, and larger repositories. The tools failed because the component read only loose Git objects (`GIT_OBJECT_NOT_FOUND` after `git clone` or `git gc`), loaded every file of the last commit and of the working tree into memory (out of memory with a large ignored file and fuel exhaustion at about 4 MB of text), and listed ignored files as `untracked` because `.gitignore` was not read.
  - The component now reads loose and packed objects with offset and reference deltas, index versions 2 to 4, shallow clones, and ignore rules from `.gitignore` and `.git/info/exclude`; unchanged tracked files and ignored files are not read for status and diff.

- **OpenCode v2.5.1 HTTP API Compatibility (`components/opencode-connect`):**
  - Fixed `opencode-connect` to match the OpenCode v2.5.1 HTTP API: `opencode_create_session` now sends `location.directory`, `model: { providerID, id }`, `agent`, `parentID`, and `id`; `opencode_send_prompt` switches models via `POST /api/session/{id}/model` before sending `text`, `delivery` (`steer`/`queue`), and `id`; `opencode_get_messages` supports `limit` and `order`; and `opencode_interrupt_session` sends no request body with optional `resume` query parameter.

## [0.3.1] - 2026-12-11

Host-enforced **PostgreSQL** (`wasmcp:postgres` + `components/postgres`), deny-by-default `read_only` with opt-in `read_write` modes (`--db-mode`) and 7 fine-grained tools for both **PostgreSQL & SQLite**, built-in **OpenRouter** connector (`components/openrouter-connect`), unified **Cloud & Local** support across all 5 HTTP connectors (`--allow-outbound`), and complete component documentation (`components/README.md` + per-component READMEs).

### Added

- **Host-Enforced PostgreSQL Capability & Built-in Component (`wit/wasmcp-tool.wit`, `crates/wasmcp-runtime/src/postgres.rs`, `components/postgres`):**
  - Additive `interface postgres` and `world wasmcp-postgres-tool` (linked into host superset `world wasmcp-host-tool`) supporting local TCP and Cloud TLS (`tokio-postgres` + `tokio-postgres-rustls` + `rustls` + `webpki-roots`), native `BEGIN TRANSACTION READ ONLY`, `SET LOCAL statement_timeout`, parameterized queries, and automatic connection URI/password redaction in errors and telemetry.
  - Standalone `wasm32-wasip2` component `components/postgres` (default `mode = "read_only"`) exporting 7 non-colliding tools (`pg_tables`, `pg_describe_table`, `pg_query`, `pg_insert`, `pg_update`, `pg_delete`, `pg_execute`) with strict SQL identifier validation, mandatory `where_equals` filters on `pg_update`/`pg_delete`, `mutating` + `supports_dry_run` on `pg_insert`/`pg_update`, and HITL-gated `destructive` + `requires_approval` on `pg_delete`/`pg_execute`.
- **Install-Time Egress & Database Mode Overrides (`crates/wasmcp-runtime/src/registry.rs`, `crates/wasmcp-cli`):**
  - `InstallOptions` (`extra_outbound`, `db_modes`) and `Registry::install_with_options`.
  - Repeatable CLI flags `wasmcp install --allow-outbound <HOST:PORT>` (rejecting unsafe wildcards like `*:443` or `example.com:*`) and `wasmcp install --db-mode <ALIAS=read_only|read_write>` (validating declared SQLite/PostgreSQL aliases).
- **Built-in OpenRouter Connector (`components/openrouter-connect`):**
  - Standalone `wasm32-wasip2` component targeting `wasmcp-http-tool` exposing `openrouter_list_models`, `openrouter_chat_completion`, `openrouter_get_key_info`, and `openrouter_get_credits` with host-injected `openrouter_api_key` Bearer auth, optional attribution headers (`HTTP-Referer`, `X-Title`), `dry_run`, and `retryable` HTTP 429/5xx error classification.
- **Component Catalog & Per-Component Guides (`components/README.md`, `components/*/README.md`):**
  - Usage and configuration `README.md` guides for all 12 built-in/reference components plus a central tabular overview and custom component authoring guide in `components/README.md`.

### Changed

- **SQLite Default Read-Only & 7 Granular Tools (`components/sqlite`):**
  - Changed `components/sqlite/manifest.toml` default from `mode = "read_write"` to deny-by-default `mode = "read_only"` (opt-in writes via `wasmcp install --db-mode main=read_write`).
  - Expanded from 3 to 7 fine-grained tools (`tables`, `describe_table`, `query`, `insert`, `update`, `delete`, `execute`) with lazy single-tool dispatch in `call_tool`, strict identifier validation, and mandatory `where_equals` predicates on `update`/`delete`.
- **Unified Cloud & Local Support across All 5 Connectors (`components/{agy,opencode,claude,ollama,openrouter}-connect`):**
  - Standardized host-injected `base_url` overrides, optional Cloud/Local auth, and `--allow-outbound <HOST:PORT>` install-time egress configuration across all five HTTP connectors.
- **v1.0 Roadmap Scope (`docs/requirements.md`, `README.md`, `docs/arc42.md`):**
  - Explicitly deferred Kubernetes deployment blueprints/operators out of `v1.0` to keep `v1.0` focused on local/standalone/self-hosted enterprise capabilities.

## [0.3.0] - 2026-12-11

Full Multi-Agent & A2A Protocol release: native **A2A Protocol Gateway** (`/.well-known/agent-card.json`, JSON-RPC 2.0 + SSE streaming), host-managed **`A2ATool` bridge & task lifecycle tools**, additive **`wasmcp:agent@0.2.0` WIT contract & local `AgentTool` sub-agent components**, **declarative multi-agent topology static analysis** (DAG cycles & capability overlaps), isolated **Admin & Session API** (two-layer Bearer + short-TTL `session_token` auth), and pure-Rust **Ed25519 component signing & trusted-key verification**.

### Added

- **Native A2A Protocol Gateway (`crates/wasmcp-mcp/src/a2a.rs`, `crates/wasmcp-cli`):**
  - `GET /.well-known/agent-card.json` dynamically reflecting active Agent Profiles and runtime Read-Only Kill Switch.
  - `POST /` JSON-RPC 2.0 + SSE streaming supporting `message/send`, `message/stream` (plus `tasks/send`, `tasks/sendSubscribe`), `tasks/get`, `tasks/list`, and cooperative `tasks/cancel` (wired to `Dispatcher::cancel_request`), mapping HITL `ApprovalRequiredError` to `state: "input-required"`, with localhost `Origin` DNS-rebinding protection (`403`) and optional Bearer auth (`401`).
  - Dual-protocol CLI `wasmcp serve --a2a-port <port> [--a2a-host ...] [--agent-name ...] [--agent-description ...] [--a2a-bearer-token ...]`.
- **Host-Managed Async A2A Bridge & `A2ATool` (`crates/wasmcp-dispatcher/src/a2a.rs`):**
  - Declarative `[remote_a2a.<name>]` in `~/.wasmcp/config.toml` with discovery timeout resilience (`a2a_discovery_skipped` redacted `WARN` telemetry), `A2AError` error category, per-skill `A2ATool` proxies (`<prefix>_<skill_id>`), and four auto-exposed host task lifecycle tools (`a2a_list_tasks`, `a2a_task_status`, `a2a_send_message`, `a2a_cancel_task`) governed by the full guardrail pipeline.
- **Local Sub-Agent WASM Components (`wit/wasmcp-agent.wit`, `crates/wasmcp-runtime`, `crates/wasmcp-dispatcher`, `components/ref-agent`):**
  - Additive `package wasmcp:agent@0.2.0` (`world wasmcp-agent`) independent of `wit/wasmcp-tool.wit`.
  - `ComponentKind` (`Tool` default / `Agent`), `RuntimeEngine::inspect_agent_zero_cap`, `RuntimeEngine::call_agent` (SHA-256 pinning, fresh-Store isolation, WASI P2, scoped config, redacted logging, limits), `ToolSource::LocalAgent` dispatcher routing, and standalone `wasm32-wasip2` reference component `components/ref-agent` (`triage_subagent`).
- **Declarative Multi-Agent Topology Static Analysis (`crates/wasmcp-policy/src/topology.rs`, `crates/wasmcp-cli`):**
  - `TopologyManifest` (`[topology]`, `[agents.*]`, optional inline `[profile.*]`) statically detecting dangling references, self-delegation, delegation DAG cycles (reporting exact cycle paths), `max_delegation_depth` violations, missing `max_turns` for `collaborative` patterns, and overlapping `write_resources` or shared `mutating`/`destructive` tools (unless `allow_shared_writes = true`), integrated into `wasmcp validate <topology.toml>`.
- **Isolated Admin & Session API + Two-Layer Auth (`crates/wasmcp-policy/src/session.rs`, `crates/wasmcp-mcp/src/admin.rs`, `http.rs`, `a2a.rs`):**
  - `SessionStore` minting CSPRNG short-TTL opaque `session_token`s (hashed with SHA-256 at rest), instant revocation, and `PolicyError::Session` (`SessionError`).
  - `AdminServer` on an isolated port (`--admin-port`, mandatory `--admin-bearer-token`, `Origin` guard) serving `GET /healthz`, `POST /sessions`, `GET /sessions` (summaries only), `DELETE /sessions/{id}`, and `POST /approvals/{approval_id}/confirm`.
  - Optional two-layer `SessionStore` enforcement (`--require-session-token`) across `StreamableHttpServer` and `A2aGateway` returning `401 Unauthorized` + JSON-RPC `-32002` on missing/expired/revoked tokens while propagating `session_id` into invocations.
- **Ed25519 Component Signing & Trusted Keys (`crates/wasmcp-runtime/src/signing.rs`, `crates/wasmcp-cli`):**
  - Pure-Rust Ed25519 keygen, canonical signing (`"wasmcp-v1:<id>:<version>:<sha256>"`), strict verification (`verify_strict`), and `TrustedKeyStore` (`<registry>/trusted_keys.toml`, `require_signed`) enforced in `Registry::install` & `Registry::verify_component`.
  - CLI `wasmcp keygen --out <dir>` (`0600` permissions on `signing.key`) and `wasmcp sign <component.wasm> --manifest <manifest.toml> --key <key> [--in-place]`.

## [0.2.1] - 2026-12-11

Host-enforced `wasmcp:http` WIT capability (`world wasmcp-http-tool`) and four built-in `wasm32-wasip2` agent & model connectors for **Antigravity**, **OpenCode**, **Anthropic Claude**, and **Ollama**.

### Added

- **Host-Enforced Outbound HTTP Capability (`wit/wasmcp-tool.wit`, `crates/wasmcp-runtime`):**
  - Additive `interface http`, `world wasmcp-http-tool`, and host superset `world wasmcp-host-tool` preserving 100% backwards compatibility with existing `wasmcp-tool` and `wasmcp-sqlite-tool` components.
  - `HostHttpClient` (`crates/wasmcp-runtime/src/http.rs`) enforcing `permissions.network.outbound` (exact `host:port` plus loopback-only `127.0.0.1:*` / `localhost:*` / `[::1]:*`), blocking redirects (`Policy::none()`) to prevent SSRF bypasses, enforcing invocation deadlines, cooperative cancellation (`CancellationHandle`), response-body size caps (`2 MiB`), and automatic secret redaction.
- **Built-in Agent & Model Connector Components (`components/`):**
  - **`components/agy-connect`:** Antigravity `ConversationService` Connect HTTP+JSON connector (`agy_list_conversations`, `agy_get_conversation`, `agy_create_conversation`, `agy_update_conversation`, `agy_delete_conversation` [`destructive`, HITL-gated]).
  - **`components/opencode-connect`:** OpenCode V2 HTTP Server connector with host-injected HTTP Basic Auth (`opencode_list_sessions`, `opencode_get_session`, `opencode_get_messages`, `opencode_create_session`, `opencode_send_prompt`, `opencode_interrupt_session`, `opencode_delete_session` [`destructive`, HITL-gated]).
  - **`components/claude-connect`:** Anthropic Claude API connector (`claude_list_models`, `claude_send_message`, `claude_count_tokens`) pinned to `api.anthropic.com:443` with host-injected `x-api-key` and `retryable` HTTP 429/5xx error classification.
  - **`components/ollama-connect`:** Local/proxy Ollama REST API connector (`ollama_list_models`, `ollama_list_running`, `ollama_show_model`, `ollama_embed`, `ollama_chat`, `ollama_pull_model`, `ollama_delete_model` [`destructive`, HITL-gated]) defaulting to `http://127.0.0.1:11434`, supporting optional host-injected `ollama_api_key` Bearer auth with guest+host secret scrubbing, `stream: false`, `dry_run`, and `retryable` error classification.

## [0.2.0] - 2026-12-10

Operational resilience guardrails, Streamable HTTP MCP (`2025-11-25`), Remote MCP proxying, Legacy STDIO MCP Wrapper Bridge, persistent `memory.wasm`, Wasmtime Instance Pooling, and a non-Rust TypeScript reference component validating cross-language WIT portability.

### Added

- **Operational Guardrails (`crates/wasmcp-policy`, `crates/wasmcp-dispatcher`):**
  - Per-tool **Circuit Breakers** (`Closed -> Open -> HalfOpen`) with sliding-window failure ratio, single-probe half-open gating, probe release on pre-runtime rejections, and structured `CircuitOpenError` (`retryable: true`).
  - Per-tool **Token-Bucket Rate Limiters** enforcing burst capacity and monotonic refill, returning `ResourceLimitError` (`retryable: true`).
  - **Runtime Read-Only Kill Switch** (`set_read_only_mode`, CLI `--read-only-mode`) dynamically hiding and blocking `mutating`/`destructive` tools while keeping `read_only` tools online.
  - **Tool Shadowing** (`ShadowRecorder`, CLI `--shadow`) intercepting `mutating`/`destructive` calls as recorded no-op structured responses (`shadowed: true`) without invoking the underlying WASM guest or external backend.
- **Persistent Session Memory Component (`components/memory`):**
  - Built-in `wasm32-wasip2` component declaring state-only capability (`[permissions.state] enabled = true`, zero filesystem/network/process permissions) and exporting `get_session_id`, `list_sessions`, `load_session`, `save_memory`, `retrieve_memory`, and `delete_session` (`destructive`, HITL-gated, with guest-side `ACTIVE_SESSION_GUARD` forbidding active-session deletion).
  - Session ID generation and propagation across `McpServer` (with `_meta.session_id` override) and CLI `--session-id`.
- **Streamable HTTP MCP Transport (`2025-11-25`) & Lifecycle Notifications (`crates/wasmcp-mcp`):**
  - Single `/mcp` endpoint (`POST` JSON-RPC / inline SSE, `GET` session SSE stream, `DELETE` session termination → `204 No Content`, unknown/terminated sessions → `404` + JSON-RPC `-32002` `SessionError`), DNS-rebinding `Origin` protection (`403 Forbidden`), and `GET /healthz` readiness probe.
  - CLI `wasmcp serve --transport <stdio|http> --host 127.0.0.1 --port 8080`.
  - Lifecycle notifications: `notifications/progress` (for `_meta.progressToken`) and `notifications/tools/list_changed` (`capabilities.tools.listChanged = true`) across STDIO and Streamable HTTP SSE.
- **Remote MCP Server Proxy (`crates/wasmcp-dispatcher`):**
  - Declarative `[remote_mcp.<name>]` configuration in `~/.wasmcp/config.toml` with Streamable HTTP discovery under strict `discovery_timeout_ms` resilience (`remote_discovery_skipped` `WARN` telemetry on unreachable/slow remotes) and full unified guardrail enforcement + `bearer_token` redaction.
- **Legacy STDIO MCP Wrapper Bridge (`crates/wasmcp-dispatcher`):**
  - Host-only opt-in `[legacy_stdio.<name>]` in `~/.wasmcp/config.toml` (never allowed in project-local `.wasmcp.toml`) wrapping existing Python/Node STDIO MCP servers behind `wasmcp`'s Agent Profiles, JSON Schema checks, Circuit Breakers, Shadow Mode, HITL gates, `max_output_bytes` truncation, `kill_on_drop(true)`, and redacted `stderr` telemetry.
- **Optional Wasmtime Instance Pooling (`crates/wasmcp-runtime`, `crates/wasmcp-cli`):**
  - Validated `EngineConfig` / `PoolingConfig` + `RuntimeEngine::with_config(...)` (`InstanceAllocationStrategy::Pooling`) preserving strict fresh-`Store` isolation per call, exposed via CLI `--pooling` and `--pool-size <n>`.
- **Multi-Language TypeScript Reference Component (`components/ref-ts`):**
  - Non-Rust WASI Preview 2 component authored in TypeScript and compiled via `@bytecodealliance/componentize-js` directly against unmodified `wit/wasmcp-tool.wit` (`ts_inspect_text`, `ts_format_note`), verified end-to-end on both on-demand and pooled engines and in GitHub Actions CI (`ubuntu-latest` + `macos-15`).

## [0.1.0] - 2026-12-10

Initial MVP release of `wasmcp` — a local-first, capability-sandboxed MCP runtime for WebAssembly Components (WASI Preview 2 + Wasmtime).

### Added

- **WIT Contract (`wit/wasmcp-tool.wit`):**
  - Canonical `package wasmcp:tool@0.3.0` defining `types`, `config`, `logging`, `sqlite`, `tool`, and worlds `wasmcp-tool` and `wasmcp-sqlite-tool`.
- **Structured Telemetry (`crates/wasmcp-telemetry`):**
  - SemVer-versioned (`schema_version = "1.0.0"`) compact JSON events emitted strictly to `stderr` (`StderrSink`), with automatic redaction of registered host secrets, `Bearer` tokens, API token patterns, and credential key-value assignments.
- **Registry & Wasmtime Sandbox Engine (`crates/wasmcp-runtime`):**
  - 4-stage component installation: `manifest.toml` validation, SHA-256 digest pinning in `~/.wasmcp/registry.lock`, zero-capability `get-tools()` metadata extraction + Draft 2020-12 JSON Schema validation, tightening-only `tool_overrides` enforcement, and AOT `.cwasm` caching.
  - Shared Wasmtime 51 `Engine` with fresh `Store` + `Instance` per invocation, SHA-256 verification before load (`IntegrityError`), deny-by-default WASI Preview 2 (`$WORKSPACE` canonical preopens), scoped `wasmcp:config/get`, correlated redacted `wasmcp:logging/log`, fuel budgets, `TrackingLimiter` memory caps, Epoch-Interrupted wall-clock timeouts, cooperative cancellation, and non-fatal trap containment.
  - Host-enforced `wasmcp:sqlite` interface (bundled `rusqlite`) enforcing `$WORKSPACE` path scoping, native `SQLITE_OPEN_READ_ONLY`, `SQLITE_DBCONFIG_DEFENSIVE`, `PRAGMA query_only = ON`, SQLite authorizer blocking `ATTACH`/`DETACH` and non-read-only queries, parameterized bindings, and `progress_handler` query timeout interruption.
- **Policy & Guardrail Layer (`crates/wasmcp-policy`):**
  - Declarative Agent Profiles (`[profile.<name>]`, mutually exclusive `enabled_tools`/`disabled_tools`, `max_access_level` enforcement).
  - Project-local `.wasmcp.toml` discovery and strict least-privilege limit intersection (`min`).
  - Pre-execution JSON Schema validation enforcing `additionalProperties: false` by default (rejecting unknown/"zombie" parameters).
  - UTF-8-safe post-execution `max_output_bytes` truncation with byte-count metadata.
  - Tamper-resistant out-of-band HITL `ApprovalStore` issuing single-use SHA-256 `approval_id` challenges bound to tool, canonical input JSON, active profile, CSPRNG nonce, and TTL.
- **Dispatcher, MCP STDIO Server & CLI (`crates/wasmcp-dispatcher`, `crates/wasmcp-mcp`, `crates/wasmcp-cli`):**
  - Unified flat-namespace tool catalog with collision detection, profile routing, trace/span propagation, and active `CancellationHandle` tracking.
  - Full MCP JSON-RPC 2.0 STDIO server (`initialize`, `notifications/initialized`, `ping`, `tools/list` with 1:1 `ToolAnnotations` and optional `outputSchema`, `tools/call` with optional `structuredContent` and non-fatal `isError: true`, concurrent `notifications/cancelled`).
  - Complete CLI: `serve`, `call` (with `--dry-run`), `install`, `remove`, `list`, `info`, `validate`, and `doctor`.
- **Guest Rust SDK & Built-in Components (`crates/wasmcp-sdk`, `components/`):**
  - `#[wasmcp_tool(...)]` procedural macro and `ToolRegistry` generating Draft 2020-12 JSON Schemas via `schemars` with zero host runtime dependencies.
  - Built-in `wasm32-wasip2` components: `filesystem` (`read_file`, `list_directory`, `write_file`), `git` (`git_status`, `git_log`, `git_diff` via pure-Rust `gitoxide` crates), and `sqlite` (`tables`, `query`, `execute` via host `wasmcp:sqlite`).
- **Governance & CI:**
  - Spec-Driven Development governance (`constitution.md`, `sdd.config.yaml`, foundational ADRs `0001` and `0002`, archived v0.1.0 specs, `docs/arc42.md`) and GitHub Actions CI (`sdd.yml`, `ci.yml`).
