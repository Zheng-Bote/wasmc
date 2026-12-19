# Security Model

This page explains how `wasmcp` isolates WebAssembly tool components, protects credentials, enforces dry runs and human-in-the-loop (HITL) approvals, and hardens network listeners. For exact CLI flags, configuration schemas, file permissions, and telemetry event names, see the [Reference](../reference/cli.md) pages and [Architecture (arc42)](../arc42.md).

## Defense-in-Depth Layers

| Layer | Mechanism | Enforcement Point |
| :--- | :--- | :--- |
| **1. Scoped WASI & Integrity** | SHA-256 pinning of `.wasm`, AOT `.cwasm`, and canonical manifest in `registry.lock`, verified on load into the component cache (a tampered `.cwasm` is recompiled from the verified `.wasm`, never executed; a modified manifest is refused); `0700` registry root checked by `wasmcp doctor`; explicit `$WORKSPACE` and `/state` preopens; egress `host:port` allowlists for `wasmcp:http` with raw WASI sockets disabled; `process.execute = false` (operator-configured programs are separate, declared in the manifest and mapped in host `config.toml`; [ADR 0014](../adr/0014-operator-configured-programs.md)) | Install & `wasmcp-runtime` |
| **2. Role Separation & Kill Switch** | Named Agent Profiles (`--profile <name>`) with mutually exclusive `enabled_tools` / `disabled_tools` and `max_access_level`, plus the runtime `--read-only-mode` kill switch | Load-time, `wasmcp-policy` & `wasmcp-dispatcher` |
| **3. Resource & Resilience Guardrails** | Strict JSON Schema validation (`additionalProperties: false` by default, external `$ref` refused), per-tool Circuit Breakers and Rate Limiters, Tool Shadowing (`--shadow`), fuel/memory/Epoch timeouts (`notifications/cancelled`), and `max_output_bytes` truncation | `wasmcp-policy`, `wasmcp-dispatcher` & `wasmcp-runtime` |
| **4. Credential Isolation & HTTP Hardening** | Encrypted host secret store (`wasmcp-secrets`, `secrets.wcfg`, `secret:<name>` references) with `SecretString` memory and `Debug` hygiene; `[config] secret_keys` and `wasmcp:tool@0.4.0` `secret-headers` insert credentials into allowlisted `wasmcp:http` requests without exposing them to guest memory; automatic secret redaction across logs, guest errors, and HTTP responses; fail-closed non-loopback listeners with constant-time Bearer auth, `1 MiB` request body limit (`413`), and `Origin` DNS-rebinding guard (`403`); host-only `[legacy_stdio.*]` opt-in (`WASMCP_SECRETS_KEY` blocked from `inherit_env`) | `wasmcp-secrets`, `wasmcp-runtime`, `wasmcp-dispatcher`, `wasmcp-mcp`, `wasmcp-telemetry` |
| **5. Tamper-Resistant HITL** | `destructive` and `requires_approval` tools return `ApprovalRequiredError` with a short-lived, single-use SHA-256 `approval_id` (256-bit CSPRNG nonce, fail-closed) decided strictly out of band; a rejected approval cannot be confirmed and fails the agent's retry; approvals are bound to the execution mode (dry run vs. real; [ADR 0010](../adr/0010-host-enforced-dry-runs.md)) | `wasmcp-policy` & `wasmcp-dispatcher` |
| **6. Non-Fatal Containment** | Guest traps, panics, OOMs, timeouts, legacy subprocess crashes, and policy denials return MCP `isError: true` with `retryable` metadata—never crashing the host runtime | `wasmcp-runtime`, `wasmcp-dispatcher` & `wasmcp-mcp` |

Host-side in-memory stores (approvals, scoped sessions, MCP HTTP sessions, A2A tasks), the shadow recorder, and bridged peer frames are bounded by host-only `[limits]` in `~/.wasmcp/config.toml` ([ADR 0011](../adr/0011-host-resource-bounds.md), [ADR 0018](../adr/0018-tool-list-pages-of-other-servers.md)). A full store refuses new entries with a retryable `ResourceLimitError` without evicting existing entries; the shadow recorder is a ring buffer that counts dropped records; oversized bridged frames or STDIO lines emit `resource.limit_reached` instead of exhausting host memory. See [Host Configuration Reference](../reference/config-host.md#limits) for every key, default, and overflow behavior.

## Artifact Integrity, Signing, and Outbound Allowlists

Component artifacts are verified both by content digest and optional Ed25519 signature ([ADR 0005](../adr/0005-artifact-integrity-and-signing.md)):

- **Manifest-bound `wasmcp-v2` signatures:** `wasmcp sign` produces `wasmcp-v2` signatures over both the `.wasm` binary digest and the canonical manifest digest (all fields except `signature`), so a signed component's capabilities cannot be widened by editing its manifest.
- **Deprecated `wasmcp-v1` signatures:** Binary-only `v1` signatures still install with a deprecation warning while `trusted_keys.toml` sets `require_signed = false`, and are rejected when `require_signed = true`. Re-sign them with `wasmcp sign`.
- **Trusted keys and downgrade protection:** Whenever `trusted_keys.toml` lists any key, signed components must use a listed key; `require_signed = true` also rejects unsigned components. Independently, an installed `wasmcp-v2` component is never replaced by an unsigned or `v1`-signed manifest of the same ID unless removed first. Changes to `trusted_keys.toml` take effect on the next call, including in a running `wasmcp serve`. See [Registry Directory Reference](../reference/wasmcp-home.md#trusted_keystoml-schema-trustedkeystore) and [CLI Reference (`wasmcp sign`)](../reference/cli.md#wasmcp-sign).
- **Outbound allowlist validation:** `wasmcp validate`, `wasmcp sign`, and `wasmcp install` refuse invalid `permissions.network.outbound` entries. Loading already-installed components intentionally skips this check so one bad manifest cannot stop `wasmcp serve`, while invocation still refuses it. Built-in HTTP connectors ship concrete loopback ports (`11434` for `ollama-connect`, `claude-connect`, `openrouter-connect`; `8000` for `omlx-connect`; `49374` for `opencode-connect`); `agy-connect` has `outbound = []` because it runs the `agy` CLI through operator-configured programs. Using another local port requires `wasmcp install ... --allow-outbound 127.0.0.1:<port>`; loopback wildcards (`127.0.0.1:*`, `localhost:*`, `[::1]:*`) remain valid for development manifests and explicit `--allow-outbound` grants. Already-installed components keep their manifest until reinstalled.

## Component Risk Classes

`wasmcp` computes an informational risk class (`L0`–`L4`) on demand from an installed manifest's permissions (including install overrides such as `--allow-outbound` and `--db-mode`). The highest matching class applies:

| Class | Meaning | Rule |
| :--- | :--- | :--- |
| `L0` | isolated | none of the permissions below |
| `L1` | reads local data | filesystem read, a `read_only` SQLite database, or private persistent state |
| `L2` | changes data or uses the network | filesystem write, a `read_write` SQLite database, any PostgreSQL database, or outbound network |
| `L3` | can pass data on | a network target (outbound network or a PostgreSQL database) together with another network target or any local data access (filesystem, SQLite, private state) |
| `L4` | runs outside the sandbox | process execution, a declared program ([ADR 0014](../adr/0014-operator-configured-programs.md)), or a Legacy STDIO bridge ([ADR 0004](../adr/0004-legacy-stdio-bridge-host-process-execution.md)) |

The computed risk class appears in `wasmcp install`, `wasmcp info <component-id>`, and column 4 of `wasmcp list` (`L4` for Legacy STDIO bridges, `-` for remote MCP/A2A servers and A2A lifecycle tools). See [CLI Reference](../reference/cli.md#wasmcp-info) for output formats.

**Limits of risk classes:**

- **Enforces nothing:** the class changes no permission, policy, or approval rule.
- **Says nothing about trust:** it shows what a component may do at most, not whether its code or publisher is trustworthy.
- **Configuration is not included:** a component can read a credential that is not protected by `secret_keys`, whatever its class.
- **Remote servers show `-`:** the host does not know the permissions of remote MCP or A2A servers.

## Dry Runs and HITL

A dry run (`dry_run: true` / `--dry-run`) waives HITL approval only when the host itself enforces the dry run ([ADR 0010](../adr/0010-host-enforced-dry-runs.md)). A tool's self-declared `supports_dry_run` metadata is only a hint for agents and grants no waiver.

- **Local WASM tool and agent components:** every dry run executes in a fresh store with all filesystem preopens read-only (`/state` is mounted read-only only if it already exists; a dry run creates nothing), no outbound network (`wasmcp:http/send` and WASI sockets denied), and every SQLite/PostgreSQL alias read-only (`wasmcp:http/send`, `sqlite/execute`, and `postgres/execute` return an explicit dry-run denial). Config, secrets, logging, limits, and redaction remain unchanged; a component that ignores the flag fails on its first write.
- **Remote A2A skills and host lifecycle tools (`a2a_send_message`, `a2a_cancel_task`):** answered with a local preview without contacting the peer.
- **Remote MCP servers and Legacy STDIO servers:** never host-enforced; a dry run of an approval-bound tool still returns `ApprovalRequiredError` and, once approved, runs as the remote side implements it.
- **Operator-configured programs:** every dry run refuses program calls.

Approval challenges are bound to the execution mode: an `approval_id` confirmed for a dry run never authorizes a real call (and the reverse). A mode mismatch is refused while the approval stays unconsumed. The execution mode (dry run vs. real) is shown by `wasmcp approvals list`, the local approval channel, and the Admin API (`GET /approvals`).

## Local HITL Approvals

When a tool tagged `destructive` or `requires_approval` (or matched by a profile's `require_approval_for`) returns an `ApprovalRequiredError`, an operator must confirm or reject the `approval_id` out of band. The agent's own MCP channel can never decide an approval.

On Unix, STDIO deployments do not need a network listener ([ADR 0008](../adr/0008-local-approval-channel.md), [ADR 0009](../adr/0009-approval-socket-permissions-without-umask.md)):

- Each `wasmcp serve` process listens on `<registry>/run/approvals-<pid>.sock`.
- `run/` is a verified non-symlink `0700` directory owned by the registry owner, the socket is `0600`, and every connection checks the peer UID against the registry owner.
- `wasmcp approvals list | confirm | reject` fans out to all live approval sockets in the registry and reports the server PID for each entry or decision; `wasmcp approvals confirm` and `reject` exit non-zero when no server accepts the decision.
- **Unix only:** on Windows, operators use the Admin API (`--admin-port`, `GET /approvals`, `POST /approvals/{id}/confirm|reject`) instead.

For exact commands, flags, and output columns, see [CLI Reference (`wasmcp approvals`)](../reference/cli.md#wasmcp-approvals) and [Registry Directory Reference](../reference/wasmcp-home.md).

## Encrypted Secret Store

Credentials can be stored encrypted at rest in `<registry>/secrets.wcfg` (`WCFG` container, AES-256-GCM with a 34-byte authenticated header, mode `0600`, atomic updates under `secrets.lock`) and referenced from `~/.wasmcp/config.toml` as `"secret:<name>"` ([ADR 0007](../adr/0007-encrypted-host-secret-store-and-secret-handles.md), [ADR 0012](../adr/0012-hidden-terminal-input.md)). Configurations without `secret:` references require neither a store nor a key.

**Master key unlock precedence** (a present but unusable source is an error, never a fallback):

1. `WASMCP_SECRETS_KEY` environment variable (64 hex characters; Legacy STDIO bridges are blocked from inheriting it).
2. Key file: `[secrets] key_file` (absolute path) or default `<registry>/secrets.key` (regular non-symlink file, mode at most `0600`, 64 hex characters).
3. Interactive terminal passphrase (Argon2id, only for stores created with `wasmcp secrets init --passphrase`; unattended launches such as `wasmcp serve` started by an MCP client cannot prompt).

Plaintext credentials in `~/.wasmcp/config.toml` are replaced by `"secret:<name>"` references resolved from `secrets.wcfg`. Secret values are entered via a hidden terminal prompt or standard input—never as a CLI argument—and `wasmcp doctor` checks permissions and resolution. The key file must be backed up separately from backups or syncs that contain `secrets.wcfg`; see [CLI Reference (`wasmcp secrets`)](../reference/cli.md#wasmcp-secrets) for the initialization and store commands.

**Scope and limits:** The store protects against copied files (backups, cloud or dotfile sync, copied `config.toml` or `secrets.wcfg` without the key). It does **not** protect against another process running as the same OS user that can read the key file or `WASMCP_SECRETS_KEY`. To also keep credentials out of WASM guest memory, use secret handles below.

For allowed `secret:<name>` fields and syntax rules, see [Host Configuration Reference (`secret:<name>` Reference Rules)](../reference/config-host.md#secretname-reference-rules).

## Secret Handles and Tool ABI 0.4.0

The host runs components targeting `wasmcp:tool@0.4.0` ([`wit/wasmcp-tool.wit`](../../wit/wasmcp-tool.wit)) alongside the frozen `wasmcp:tool@0.3.0` ([`wit/wasmcp-tool-0.3.wit`](../../wit/wasmcp-tool-0.3.wit)), detecting the ABI from the exported interface and refusing components that export neither ([ADR 0007](../adr/0007-encrypted-host-secret-store-and-secret-handles.md), [ADR 0013](../adr/0013-tool-abi-0-4-and-strict-secret-handles.md)). Removal of `0.3.0` is planned for `v1.0` at the earliest. All built-in tool components use `0.4.0`.

- **Manifest `[config] secret_keys`:** Lists credential keys that the host keeps out of guest memory. Every entry must be declared in `required_keys` or `optional_keys`, must not appear in `workspace_overridable_keys`, and must not end in `_mode`, `_address`, `_host`, `_port`, or `_model`. `wasmcp validate` prints a hint when a declared key ending in `_key`, `_token`, `_password`, or `_secret` is omitted from `secret_keys`.
- **Guest config access:** On `0.4.0`, `config.get(key)` returns `none` for keys in `secret_keys`, while `config.is-set(key)` reports whether a declared key has a non-blank value (`false` for undeclared keys). On `0.3.0` tools and `wasmcp:agent@0.2.0` agents, `config.get(key)` still returns the value and emits one `WARN` `security.secret_read_deprecated` event per key and invocation (naming the key, never the value).
- **Host-inserted `secret-headers`:** `wasmcp:http/send` accepts `secret-headers` on `http-request`. Each entry names a header, a key from `secret_keys`, and a `secret-format`: `prefixed(prefix)` (prefix plus trimmed secret, e.g. `"Bearer "` or `""`) or `basic(username)` (HTTP Basic; `:` in `username` is refused). The host inserts secret headers only after the allowlist check passes. Undeclared or unset keys, duplicate headers, invalid header names or values, and `host`, `content-length`, `transfer-encoding`, or `connection` are refused before sending with an error containing no secret. Connection and routing headers (such as `host`) are refused in ordinary `headers` as well for both ABIs; `accept-encoding`, `range`, `http://` to port 443, and secrets shorter than 4 characters are refused alongside secret headers.
- **Response redaction:** Before returning to the guest, the host replaces inserted secrets (raw, JSON-escaped, and Base64 Basic forms) in response headers, response body, and errors.

**Residual limits:**

- A component can send a secret to any host on its allowlist (including loopback ports).
- A server that echoes back a transformed secret (for example reversed) is not detected.
- Over `http://` (refused on port 443), the credential is sent unencrypted.
- A short or common secret is also replaced where it appears by chance, which can alter a response. Use long random values.
- Components targeting ABI `0.3.0` (or `wasmcp:agent@0.2.0`) can still read their secret keys until `v1.0`.
- Keys not listed in `secret_keys` remain readable via `config.get`.

**Migration summary:**

- **Component authors:** list credential keys in `[config] secret_keys`, target `wit/wasmcp-tool.wit` (`wasmcp:tool@0.4.0`), switch presence checks to `config.is-set`, move credential headers from `headers` to `secret-headers`, and remove guest-side scrubbing.
- **Operators:** already-installed `0.3.0` components keep running unchanged; reinstall built-in HTTP connectors (`wasmcp install`) to activate secret-handle protection; custom manifests used with `0.4.0` connectors must list credentials in `[config] secret_keys`.

## Network Listeners and Authentication

Network listeners follow a fail-closed exposure model ([ADR 0003](../adr/0003-network-transports-and-authentication.md)):

- **Fail-closed non-loopback binds:** MCP Streamable HTTP (`--transport http`) and A2A (`--a2a-port`) default to `127.0.0.1` and refuse to start on any non-loopback address (`127.0.0.0/8`, `::1`, and IPv4-mapped loopback count as loopback) without client authentication. Configure `--mcp-bearer-token` or `--require-session-token` for MCP HTTP, and `--a2a-bearer-token` for A2A. The Admin API always requires `--admin-bearer-token`.
- **Two-layer authentication:** `--mcp-bearer-token` (env `WASMCP_MCP_BEARER_TOKEN`) requires `Authorization: Bearer <token>` on `POST`/`GET`/`DELETE /mcp` (constant-time SHA-256 digest comparison via `subtle`). When combined with `--require-session-token`, clients pass the short-TTL session token in `X-Wasmcp-Session-Token`.
- **Isolated test override (`--insecure-bind`):** Permits unauthenticated non-loopback binds on isolated test networks only and emits a `WARN` `security.insecure_bind` telemetry event per listener at startup.
- **Request body and `Origin` hardening:** MCP HTTP, A2A, and Admin listeners reject request bodies over `1 MiB` with `413 Payload Too Large` before parsing and reject disallowed or unreadable `Origin` headers with `403 Forbidden`.
- **Public endpoints:** MCP HTTP `GET /healthz` (status, version, tool count, read-only flag) and the A2A Agent Card (`GET /.well-known/agent-card.json`, which lists the exposed skills) stay unauthenticated by design; they execute nothing. Admin API `GET /healthz` requires the Admin Bearer token. Embedders using `wasmcp-mcp` directly must call `check_exposure` themselves; `wasmcp serve` enforces the fail-closed rule automatically.
- **TLS:** Native TLS is not built in; terminate TLS at a reverse proxy for non-loopback deployments (`wasmcp doctor` prints this reminder).

For listener flags and environment variable bindings, see [CLI Reference (`wasmcp serve`)](../reference/cli.md#wasmcp-serve) and [Environment Variables Reference](../reference/environment-variables.md).
