# Environment Variables Reference

Every environment variable read or set at runtime across `crates/` and `components/` (excluding `node_modules/` and compile-time `env!("CARGO_*")` macros). No WASM component source under `components/` reads host environment variables directly; host values reach components only through `wasmcp:config` or configured child processes.

Sources: `crates/wasmcp-cli/src/{main,secrets}.rs`, `crates/wasmcp-dispatcher/src/{legacy_stdio,secret_refs}.rs`, `crates/wasmcp-runtime/src/program.rs`, `crates/wasmcp-mcp/tests/{agy_connect_e2e_test,opencode_connect_v2_e2e_test}.rs`.

## Runtime Variables (Read by `wasmcp`)

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `WASMCP_HOME` | path | no | `$HOME/.wasmcp`, else `.wasmcp` | any path | Bound to global `--registry` flag (CLI flag takes precedence). |
| `HOME` | path | no | none | any path | Used as fallback for registry root (`$HOME/.wasmcp`) when `--registry` / `WASMCP_HOME` are unset; also passed through to `[programs.<name>]` child processes if set. |
| `PATH` | string | no | none | any string | Passed through to `[programs.<name>]` and `[legacy_stdio.<name>]` child processes if set. |
| `WASMCP_MCP_BEARER_TOKEN` | string | no | none | whitespace-only treated as unset | Bound to `wasmcp serve --mcp-bearer-token`. Static Bearer token for MCP Streamable HTTP. |
| `WASMCP_A2A_BEARER_TOKEN` | string | no | none | whitespace-only treated as unset | Bound to `wasmcp serve --a2a-bearer-token`. Optional Bearer token for A2A Gateway `POST /`. |
| `WASMCP_ADMIN_BEARER_TOKEN` | string | conditional | none | whitespace-only treated as unset | Bound to `wasmcp serve --admin-bearer-token`. Mandatory when `--admin-port` is set. |
| `WASMCP_SECRETS_KEY` | string | no | none | valid UTF-8, 64 hex chars (32 bytes, surrounding whitespace ignored) | Master key for `secrets.wcfg`. Highest precedence over `[secrets] key_file` and `<registry>/secrets.key`. Forbidden in `legacy_stdio.<name>.inherit_env` and `programs.<name>.inherit_env`. |
| `WASMCP_PROGRAM_DEPTH` | string (presence) | no | unset | any value (checked with `env::var_os().is_some()`) | If present in the host environment when `ProgramHost` is constructed, all `[programs.<name>]` runs are denied to prevent recursive host-program invocation. |

## Runtime Variables (Set by `wasmcp`)

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `WASMCP_PROGRAM_DEPTH` | string | — | `"1"` | fixed literal `"1"` | Set on every `[programs.<name>]` child process after `env_clear()`. |

## Dynamic Child-Process Inheritance

Both `[programs.<name>]` and `[legacy_stdio.<name>]` clear the child environment (`env_clear()`) and read only explicitly listed variable names from the host environment:
- `[programs.<name>].inherit_env`: reads any listed name via `env::var_os` in addition to `PATH` and `HOME`. Rejects empty names, names containing `=` or NUL, and any name starting with `WASMCP_` (case-insensitive).
- `[legacy_stdio.<name>].inherit_env`: reads any listed name via `std::env::var` in addition to `PATH`. Rejects `WASMCP_SECRETS_KEY` (exact match). Explicit `env` and `secrets` tables are also injected.

## Test-Only Variables

Read only by integration tests; ignored by the `wasmcp` binary at runtime.

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `AGY_BIN` | path | test-only | none | absolute path to `agy` binary | Read in `crates/wasmcp-mcp/tests/agy_connect_e2e_test.rs`. |
| `WASMCP_OPENCODE_LIVE_URL` | string (URL) | test-only | none | URL | Optional live test in `crates/wasmcp-mcp/tests/opencode_connect_v2_e2e_test.rs` (skipped unless paired with `WASMCP_OPENCODE_LIVE_PASSWORD`). |
| `WASMCP_OPENCODE_LIVE_PASSWORD` | string | test-only | none | string | Optional live test password in `crates/wasmcp-mcp/tests/opencode_connect_v2_e2e_test.rs`. |

## Example

```bash
export WASMCP_HOME=/var/lib/wasmcp
export WASMCP_SECRETS_KEY="replace-with-64-hex-characters"
export WASMCP_MCP_BEARER_TOKEN="replace-with-bearer-token"
wasmcp serve --transport http --host 0.0.0.0 --port 8080
```
