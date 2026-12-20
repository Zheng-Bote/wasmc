# CLI Reference (`wasmcp`)

Sources: `crates/wasmcp-cli/src/main.rs`, `crates/wasmcp-cli/src/approvals.rs`, `crates/wasmcp-cli/src/secrets.rs`, `crates/wasmcp-mcp/src/exposure.rs`, `crates/wasmcp-runtime/src/engine.rs`.

## Synopsis

```text
wasmcp [OPTIONS] <COMMAND>
```

Global options apply to every subcommand. `help [SUBCOMMAND]` prints command help. `-h`/`--help` prints help; `-V`/`--version` prints the binary version.

## Global Options

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `--registry <REGISTRY>` | path | no | `$WASMCP_HOME`, else `$HOME/.wasmcp`, else `.wasmcp` | any path | Env binding: `WASMCP_HOME`. Global flag accepted before or after any subcommand. |

---

## Subcommands

### `wasmcp serve`

Start the MCP JSON-RPC 2.0 server (STDIO default or Streamable HTTP).

```text
wasmcp serve [OPTIONS]
```

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `--profile <PROFILE>` | string | no | none | must exist in `<registry>/profiles/*.toml` | Overrides host and workspace `default_profile`. |
| `--workspace <WORKSPACE>` | path | no | none | directory path | Bound to `$WORKSPACE` capabilities, program working directory, and `.wasmcp.toml` discovery. |
| `--transport <TRANSPORT>` | enum | no | `stdio` | `stdio`, `http` | `stdio` reserves `stdout` strictly for compact newline-delimited JSON-RPC 2.0 frames. |
| `--host <HOST>` | string (IP) | no | `127.0.0.1` | valid IPv4/IPv6 `IpAddr` | Used when `--transport http`. |
| `--port <PORT>` | integer (`u16`) | no | `8080` | `0..=65535` | Used when `--transport http`. |
| `--read-only-mode` | flag | no | `false` | boolean | Global kill switch blocking `mutating` and `destructive` tools. |
| `--shadow` | flag | no | `false` | boolean | Intercepts `mutating` and `destructive` tools as recorded no-ops. |
| `--pooling` | flag | no | `false` | boolean | Enables Wasmtime instance pooling allocator (fresh-`Store` isolation preserved). |
| `--pool-size <POOL_SIZE>` | integer (`u32`) | no | `16` (when pooling enabled) | `>= 1` | Implies `--pooling`. Other `PoolingConfig` defaults: `64` MiB/instance, `4` memories/instance, `8` tables/instance, `100000` table elements. |
| `--session-id <SESSION_ID>` | string | no | none | any string | Explicit MCP session identifier propagated on `stdio` transport. |
| `--a2a-port <A2A_PORT>` | integer (`u16`) | no | none | `0..=65535` | Enables native A2A Gateway (`/.well-known/agent-card.json` + JSON-RPC 2.0 / SSE). |
| `--a2a-host <A2A_HOST>` | string (IP) | no | `127.0.0.1` | valid IPv4/IPv6 `IpAddr` | Used when `--a2a-port` is set. |
| `--agent-name <AGENT_NAME>` | string | no | `wasmcp` | any string | Advertised in the A2A Agent Card. |
| `--agent-description <AGENT_DESCRIPTION>` | string | no | `"wasmcp multi-agent WebAssembly runtime"` | any string | Advertised in the A2A Agent Card. |
| `--a2a-bearer-token <A2A_BEARER_TOKEN>` | string | no | none | whitespace-only treated as unset | Env binding: `WASMCP_A2A_BEARER_TOKEN`. Optional Bearer token for A2A `POST /`. |
| `--admin-port <ADMIN_PORT>` | integer (`u16`) | no | none | `0..=65535` | Enables Admin & Session API (`POST/GET/DELETE /sessions`, approvals). Requires `--admin-bearer-token`. |
| `--admin-host <ADMIN_HOST>` | string (IP) | no | `127.0.0.1` | valid IPv4/IPv6 `IpAddr` | Used when `--admin-port` is set. |
| `--admin-bearer-token <ADMIN_BEARER_TOKEN>` | string | conditional | none | whitespace-only treated as unset | Env binding: `WASMCP_ADMIN_BEARER_TOKEN`. Mandatory when `--admin-port` is set. |
| `--require-session-token` | flag | no | `false` | boolean | Require valid short-TTL scoped `session_token`s on HTTP MCP & A2A endpoints. On a non-loopback address it satisfies the exposure check for MCP HTTP only; the A2A gateway on a non-loopback `--a2a-host` still needs `--a2a-bearer-token`. |
| `--mcp-bearer-token <MCP_BEARER_TOKEN>` | string | no | none | whitespace-only treated as unset | Env binding: `WASMCP_MCP_BEARER_TOKEN`. Static Bearer token required on `--transport http` requests. |
| `--insecure-bind` | flag | no | `false` | boolean | Allows non-loopback MCP HTTP / A2A listeners without auth; emits `WARN` `security.insecure_bind` per overridden listener. |

**Exposure checks (fail-closed before startup):** Loopback addresses (`127.0.0.0/8`, `::1`, `::ffff:127.0.0.0/104`) are accepted without authentication. Non-loopback binds are refused unless authenticated or `--insecure-bind` is passed:
- MCP HTTP is considered authenticated when `--mcp-bearer-token` or `--require-session-token` is set.
- A2A Gateway is considered authenticated by the exposure check when `--a2a-bearer-token` is set (passing only `--require-session-token` attaches the session store to the gateway, but does not satisfy the non-loopback exposure check without `--a2a-bearer-token` or `--insecure-bind`).
- Admin API always requires `--admin-bearer-token` when `--admin-port` is set.

**Output format:**
- `stdio` mode: JSON-RPC 2.0 frames on `stdout`; startup status lines (`wasmcp: approval channel on ...`, `wasmcp: Admin API listening on ...`, `wasmcp: A2A Gateway listening on ...`) and structured telemetry JSON on `stderr`.
- `http` mode: additionally prints `wasmcp: Streamable HTTP MCP server listening on http://<bound>/mcp` to `stderr`.
- On Unix, binds `<registry>/run/approvals-<pid>.sock`. Failure to bind emits `WARN` `security.approval_channel` and does not stop `serve`.

---

### `wasmcp call`

Invoke a single tool directly through policy, schema validation, and the runtime.

```text
wasmcp call [OPTIONS] <TOOL>
```

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<TOOL>` | string (arg) | yes | — | must match a registered tool | Tool name (including any `tool_prefix`). |
| `--input <INPUT>` | string (JSON) | no | `{}` | valid JSON | Parsed with `serde_json::from_str`. |
| `--profile <PROFILE>` | string | no | none | must exist in `<registry>/profiles/*.toml` | Overrides host and workspace `default_profile`. |
| `--workspace <WORKSPACE>` | path | no | none | directory path | Workspace root directory. |
| `--dry-run` | flag | no | `false` | boolean | Requests dry-run preview mode. |
| `--read-only-mode` | flag | no | `false` | boolean | Global read-only kill switch. |
| `--shadow` | flag | no | `false` | boolean | Tool shadowing mode. |
| `--pooling` | flag | no | `false` | boolean | Enables Wasmtime instance pooling. |
| `--pool-size <POOL_SIZE>` | integer (`u32`) | no | `16` (when pooling enabled) | `>= 1` | Implies `--pooling`. |
| `--session-id <SESSION_ID>` | string | no | none | any string | Propagated into `InvocationContext`. |

**Output format:**
- Success: prints `output.text` to `stdout`.
- Tool error: prints `wasmcp error: <structured JSON>` to `stderr` (with `error_category`, `message`, `retryable`, and error-specific fields) and exits with `1`.
- Note: `call` always uses `request_id = "cli-call"`, `approval_id = None`, and a fresh in-memory `ApprovalStore` (tools requiring approval cannot be confirmed across invocations of `call`).

---

### `wasmcp install`

Validate, SHA-256 pin, AOT-cache, and install a WASM component.

```text
wasmcp install [OPTIONS] <COMPONENT>
```

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<COMPONENT>` | path (arg) | yes | — | readable `.wasm` file | Compiled WASM component binary. |
| `--manifest <MANIFEST>` | path | no | `<component_stem>.toml` | readable valid manifest TOML | Capability manifest path. |
| `--allow-outbound <HOST:PORT>` | string (repeatable) | no | none | valid `host:port` or loopback `host:*` | Appended to stored manifest `permissions.network.outbound` (deduplicated). |
| `--db-mode <ALIAS=MODE>` | string (repeatable) | no | none | non-empty alias; `read_only` or `read_write` (case-insensitive) | Overrides mode for a declared SQLite or PostgreSQL alias. |

Component manifests refuse unknown keys in every table (top level, `[permissions]` and its sub-tables, `[limits]`, `[config]`, and `[tool_overrides.<tool>]`); `wasmcp install` refuses such a manifest with an error naming the key and installs nothing.

**Output format:**
- `stdout`:
  - ``installed component `<id>` v<version> (sha256: <hex>, <n> tools)`` (with `; `-joined `extra outbound: ...` and/or `db modes: ...` appended when overrides are given).
  - `risk: <RiskAssessment>`
  - If the manifest declares `[[permissions.process.programs]]`, one `program:   <name> (<state>)` line plus `  - <operation>: <args_json>[ stdin={<param>}]` lines.
- `stderr`: warning line if the component uses a deprecated `wasmcp-v1` signature.

---

### `wasmcp remove`

Remove an installed component from the registry.

```text
wasmcp remove <COMPONENT_ID>
```

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<COMPONENT_ID>` | string (arg) | yes | — | must be installed | Fails with exit code `1` if not installed. |

**Output format:** `` removed component `<component_id>` `` on `stdout`. See [wasmcp-home.md](wasmcp-home.md) for what files are deleted versus retained.

---

### `wasmcp list`

List available tools across installed components and configured remote servers/bridges, filtered by the active profile.

```text
wasmcp list [OPTIONS]
```

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `--profile <PROFILE>` | string | no | none | must exist in `<registry>/profiles/*.toml` | Overrides host and workspace `default_profile`. |
| `--workspace <WORKSPACE>` | path | no | none | directory path | Used for `.wasmcp.toml` validation (fail-closed) and `default_profile`. |

**Output format:** `stdout` prints `no tools available` when empty, or one tab-separated line per tool:
```text
<tool_name>\t<component_id>\t[<access_level>]\t<risk_class_or_->\t<description>
```
Local components show their computed risk class (L0–L4), legacy STDIO bridges show L4, and remote MCP/A2A servers and A2A lifecycle tools show `-`.

---

### `wasmcp info`

Inspect an installed component's digest, capabilities, limits, and tools. Verifies binary and manifest digests first.

```text
wasmcp info <COMPONENT_ID>
```

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<COMPONENT_ID>` | string (arg) | yes | — | must be installed | Fails if missing or integrity check fails. |

**Output format:** `stdout` key-value lines:
```text
component: <id>
version:   <version>
sha256:    <hex>
cwasm:     <relative_path>
risk:      <RiskAssessment>
limits:    timeout_ms=<n> max_memory_mb=<n> max_fuel=<n> max_output_bytes=<n>
tools (<n>):
  - <name> [<access_level>] (idempotent=<bool>, open_world=<bool>, dry_run=<bool>, approval=<bool>)
```
Declared `programs` lines appear between `limits:` and `tools:` when present.

---

### `wasmcp validate`

Validate a workspace config, multi-agent topology manifest, profile bundle, or component manifest.

```text
wasmcp validate <PATH>
```

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<PATH>` | path (arg) | yes | — | readable UTF-8 TOML file | File type is detected in the order below. |

**Detection order and `stdout` output:**
1. Filename is `.wasmcp.toml` → parses `WorkspaceConfig`. If `<registry>/registry.lock` exists, cross-checks installed manifests:
   - `valid workspace config: <path> (checked against <n> installed components)`
   - Otherwise: `valid workspace config: <path> (no registry; static checks only)`
2. File text contains `[topology]` → parses `TopologyManifest`, validates against `<registry>/profiles` and (if `registry.lock` exists) the installed tool catalog:
   - `valid multi-agent topology: <path> (name=<n>, pattern=<p>, agents=<c>, depth=<d>, order=<a -> b>)`
   *(Note: `wasmcp validate --help` does not mention topology manifests in its short help text, although the command supports them.)*
3. File text contains `[profile.` → parses `ProfileBundle`, cross-checks installed tool catalog if `registry.lock` exists:
   - `valid agent profile bundle: <path>`
4. Otherwise → parses `ComponentManifest` and runs `validate_outbound()`:
   - `valid component manifest: <path> (id=<id>)`
   - Component manifests refuse unknown keys in every table (top level, `[permissions]` and its sub-tables, `[limits]`, `[config]`, and `[tool_overrides.<tool>]`) with an error naming the key.
   - Prints `hint:` lines to `stderr` for declared config keys ending in `_key`, `_token`, `_password`, or `_secret` that are not listed in `[config] secret_keys`.

---

### `wasmcp doctor`

Verify Wasmtime engine initialization, permissions, secret references, `trusted_keys.toml`, installed component integrity, required config keys, workspace config, profiles, bridges, and configured programs. Stops on the first error and exits with `1`.

```text
wasmcp doctor [OPTIONS]
```

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `--workspace <WORKSPACE>` | path | no | none | directory path | Includes `.wasmcp.toml` validation and `default_profile` resolution. |
| `--pooling` | flag | no | `false` | boolean | Verifies Wasmtime instance pooling initialization. |
| `--pool-size <POOL_SIZE>` | integer (`u32`) | no | `16` (when pooling enabled) | `>= 1` | Implies `--pooling`. |

**Output lines (`stdout`, in exact order):**
1. `engine: ok (allocator=<pooling|on-demand>, fingerprint=<16-hex-prefix>)`
2. `permissions: ok (registry root 0700, config.toml at most 0600)` — checks registry root mode (`mode & 0o077 == 0`) and `config.toml`, `secrets.wcfg`, `secrets.key` (`mode & 0o177 == 0`) on Unix.
3. `secrets:  ok (<n> references resolved)` — also verifies `[secrets] key_file` via `read_key_file` if set.
4. `trusted_keys: ok (<n> trusted keys, require_signed = <bool>)` — loads and validates `<registry>/trusted_keys.toml` if present, independent of installed components.
5. `workspace: ok (.wasmcp.toml within host-approved limits)` — omitted if `--workspace` is unset or no `.wasmcp.toml` exists.
6. `registry: ok (<n> components verified, <m> tools)` — verifies `.wasm` SHA-256, manifest digest, signature policy, pinned `.cwasm` digest (if present), and that every `required_keys` entry is satisfied by `config.toml` or an overridable workspace key.
7. `signatures: <v2> wasmcp-v2, <v1> deprecated wasmcp-v1, <unsigned> unsigned` — followed by a two-space-indented `` warning: component `<id>`: <deprecation notice>` `` line for each `v1` component.
8. `profiles: ok (<n> profiles verified)` — loads `<registry>/profiles/*.toml` and validates each against the installed local tool catalog.
9. ``profile:  `<name>` active by default (from config.toml)`` / ``profile:  `<name>` active by default (from .wasmcp.toml)`` / ``profile:  no profile active (all installed tools are exposed, highest access level: <level>; set `default_profile` in config.toml or use --profile)`` — fails if the resolved default profile does not exist.
10. `bridges:  ok (<r> remote_mcp, <l> legacy_stdio configured; <a> remote_a2a)`
11. `programs: ok (none configured)` or `programs: ok (<entries joined by "; ">)` — verifies each configured program path is an executable regular file and notes any manifest-declared program not enabled for its component.
12. `network:  listeners default to loopback; non-loopback binds require client authentication (ADR 0003); TLS is not built in, terminate TLS at a reverse proxy`

---

### `wasmcp approvals`

List, confirm, or reject pending HITL approvals of running `wasmcp serve` processes over `<registry>/run/approvals-<pid>.sock` (Unix only). On non-Unix platforms, every subcommand returns an error directing operators to the Admin API.

#### `wasmcp approvals list`

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `--json` | flag | no | `false` | boolean | Prints a pretty-printed JSON array; each object includes `pid`. |

**Output format (without `--json`):**
- No live servers: `no running wasmcp server with an approval channel`
- No pending approvals (and no query failures): `no pending approvals (<n> server(s))`
- Otherwise: fixed-width table with columns `PID`, `APPROVAL_ID`, `STATE`, `MODE` (`dry-run` or `real`), `TOOL`, `PROFILE` (`-` if none), `EXPIRES_IN` (`<n>s`), `REASON`, followed by an indented `         input: <canonical_input_json>` line per row.
- If any live server fails to answer, exits with `1` after printing partial results.

#### `wasmcp approvals confirm <APPROVAL_ID>`

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<APPROVAL_ID>` | string (arg) | yes | — | non-empty, `<= 256` bytes | `approval_id` from `ApprovalRequiredError`. |

**Output format:** `confirmed <approval_id> (server pid <pid>)` on `stdout`.

#### `wasmcp approvals reject <APPROVAL_ID>`

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<APPROVAL_ID>` | string (arg) | yes | — | non-empty, `<= 256` bytes | Rejects a pending or already-confirmed approval. |

**Output format:** `rejected <approval_id> (server pid <pid>)` on `stdout`.

---

### `wasmcp secrets`

Manage the encrypted secret store `<registry>/secrets.wcfg` used by `secret:<name>` references in `config.toml`. Creates the registry directory (`0700` on Unix) if absent.

#### `wasmcp secrets init`

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `--passphrase` | flag | no | `false` | requires a TTY; cannot be combined with `WASMCP_SECRETS_KEY`, `[secrets] key_file`, or an existing key file | Prompts twice without echo; minimum 12 Unicode scalar values. |

Without `--passphrase`: uses `WASMCP_SECRETS_KEY` if set (no key file created), otherwise generates a random 256-bit key in `[secrets] key_file` or `<registry>/secrets.key` (`0600`). Fails if `secrets.wcfg` already exists, or (when generating a key file) if the target key file already exists; neither file is overwritten.

#### `wasmcp secrets set <NAME>`

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<NAME>` | string (arg) | yes | — | `[A-Za-z0-9_.-]{1,128}` | Referenced as `secret:<name>` in `config.toml`. |

Value is prompted without echo when `stdin` is a terminal, or read from `stdin` (valid UTF-8, strips one trailing `\n` or `\r\n`, `4..=65536` bytes, must not start with `secret:` case-insensitively after trimming leading whitespace). **Output:** ``added secret `<name>` (use it as "secret:<name>" in config.toml)`` or ``replaced secret `<name>` (use it as "secret:<name>" in config.toml)``.

#### `wasmcp secrets rm <NAME>`

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<NAME>` | string (arg) | yes | — | `[A-Za-z0-9_.-]{1,128}` | Fails if the secret does not exist. |

**Output:** `` removed secret `<name>` `` on `stdout`.

#### `wasmcp secrets list`

No subcommand-specific options. **Output:** secret names in alphabetical order, one per line, on `stdout` (empty output if none).

---

### `wasmcp keygen`

Generate a fresh Ed25519 signing keypair (`signing.key` with mode `0600` on Unix, and `signing.pub`).

```text
wasmcp keygen [OPTIONS]
```

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `--out <OUT>` | path | no | `.` | creatable directory | Created with `create_dir_all` if missing. |

**Output format (`stdout`):**
```text
generated Ed25519 keypair:
  private_key: <out>/signing.key
  public_key:  <out>/signing.pub
  public_hex:  <64-lowercase-hex>
```

---

### `wasmcp sign`

Sign a compiled `.wasm` component and its canonical manifest using Ed25519 (`wasmcp-v2:<id>:<version>:<sha256>:<manifest_sha256>`).

```text
wasmcp sign [OPTIONS] --key <KEY> <COMPONENT>
```

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<COMPONENT>` | path (arg) | yes | — | readable `.wasm` file | Binary being signed. |
| `--key <KEY>` | path | yes | — | readable file with 64 hex chars (32-byte seed) | Private key file (`signing.key`). |
| `--manifest <MANIFEST>` | path | no | `<component_stem>.toml` | readable valid manifest TOML | Outbound allowlist is also validated. |
| `--in-place` | flag | no | `false` | boolean | Rewrites the manifest in normalized pretty TOML (drops comments) with `sha256`, `signer_public_key`, and `signature`. |

Component manifests refuse unknown keys in every table (top level, `[permissions]` and its sub-tables, `[limits]`, `[config]`, and `[tool_overrides.<tool>]`); `wasmcp sign` refuses such a manifest with an error naming the key and signs nothing (`--in-place` leaves the manifest unchanged).

**Output format:**
- If the manifest already declares a `sha256` that differs from the given binary, prints a `warning:` line to `stderr` and signs the given binary.
- With `--in-place`: ``signed manifest `<path>` for `<id>` v<version> (sha256=<hex>)`` on `stdout`.
- Without `--in-place`: fails if the manifest already contains `sha256`, `signer_public_key`, or `signature`; otherwise prints the three top-level TOML lines (prefixed by two `#` comment lines) to `stdout`.

---

## Exit Codes

| code | scope | meaning |
| :--- | :--- | :--- |
| `0` | all commands | Command completed without error. |
| `1` | all commands | Runtime, validation, configuration, integrity, or tool error (`wasmcp error: <msg>` on `stderr`). |
| `2` | all commands | CLI argument parsing error (clap). |
| `129` | Unix `serve` / `call` with non-empty `[programs]` | `SIGHUP` received (shuts down runtime with a 1 s timeout to kill program process groups). |
| `130` | Unix `serve` / `call` with non-empty `[programs]` | `SIGINT` received under the same condition as `129`. |
| `143` | Unix `serve` / `call` with non-empty `[programs]` | `SIGTERM` received under the same condition as `129`. |

When `[programs]` is empty or on non-Unix platforms, signals use the operating system default behavior.

## Example

```bash
WASMCP_HOME=/srv/wasmcp wasmcp doctor --workspace /srv/repo
```
