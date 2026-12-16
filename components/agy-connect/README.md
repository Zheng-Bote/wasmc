# `agy-connect` Connector (`wasmcp_agy_connect.wasm`)

Sandboxed connector for the Antigravity CLI `agy`, built for **WASI Preview 2** (`wasm32-wasip2`). `agy-connect` 0.3.0 does not use HTTP. It imports the host interface `wasmcp:program@0.1.0` (`wit/wasmcp-program.wit`) and runs fixed operations of the operator-configured program `agy` (ADR 0014).

## Requirements

- `agy` is installed and logged in on the host.
- The program is mapped for `agy-connect` in `[programs.agy]` of `~/.wasmcp/config.toml`.
- A workspace is set (`--workspace <dir>`). Without a workspace the host refuses every run.
- `agy` runs outside the WASM sandbox with the rights of the user. `wasmcp` limits how it is called, not what it does.

## Capabilities & Limits (`manifest.toml`)

- **WIT:** exports `wasmcp:tool@0.4.0` (`wasmcp-tool`) and imports `wasmcp:program@0.1.0`.
- **Filesystem / Network / State:** all disabled. Outbound network allowlist is `[]`.
- **Process:** `permissions.process.execute` is `false`. The component declares `[[permissions.process.programs]]` for `agy` with the operations `ask`, `edit` and `models`. The host builds every argument list; `permissions.process.execute` stays refused.
- **Limits:** `timeout_ms = 600000`, `max_memory_mb = 64`, `max_fuel = 100_000_000`, `max_output_bytes = 1048576`.
- **Risk class:** `L4` (starts program `agy`).
- **Fixed arguments:** `ask` and `edit` always pass `--mode=accept-edits`, `--disable-slash-commands`, `--sandbox`, `--settings`, `--output-format=json` and `--print-timeout=570s`. The host refuses any manifest argument that contains the permission-bypass flag (`--dangerously-skip-permissions` in any form). The connector has no parameter for the permission mode or the sandbox.

## Install

Build and install the component:

```bash
cargo build --release --manifest-path components/agy-connect/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_agy_connect.wasm \
  --manifest components/agy-connect/manifest.toml
```

`wasmcp install` and `wasmcp info` print each declared program and its operations. `wasmcp install` says when a program is not mapped in the host configuration yet.

## Host Configuration (`~/.wasmcp/config.toml`)

Two parties must agree: the component manifest declares the program and its operations, and the operator maps the program name to an executable in `~/.wasmcp/config.toml`. Without both, every call is refused. `.wasmcp.toml`, profiles, topologies and tool arguments cannot add or change a program.

```toml
# ~/.wasmcp/config.toml (chmod 600)
[programs.agy]
path = "/Users/me/.local/bin/agy"
components = ["agy-connect"]
inherit_env = []
max_parallel = 1
```

| Key | Required | Default | Meaning |
|---|---|---|---|
| `path` | yes | — | Absolute path of the executable. It is checked before each run: a regular file that can be executed. Symlinks are followed. |
| `components` | yes | — | Component IDs that may use the program. Must name at least one component. |
| `inherit_env` | no | `[]` | Names of environment variables the program inherits next to `PATH` and `HOME`. Names only; names used by the host for secrets (`WASMCP_*`) are refused. |
| `max_parallel` | no | `1` | Maximum parallel runs of the program, from 1 to 16. A run never waits for a free slot. |

`wasmcp doctor` prints a `programs:` line and fails when a mapped path does not exist or is not executable. The program at `path` is not digest-pinned, because tools like `agy` update themselves.

The child process gets a cleared environment with only `PATH`, `HOME`, the names in `inherit_env`, and `WASMCP_PROGRAM_DEPTH=1`. Its working directory is the workspace. Secrets are never passed. If the host itself runs with `WASMCP_PROGRAM_DEPTH`, every run is refused, so `agy` cannot call `agy` again through `wasmcp`.

## Tools

| Tool | Access Level | Hints | Input | Result |
|---|---|---|---|---|
| `agy_ask` | `mutating` | `open_world`, not `idempotent` | `prompt` (required), optional `conversation_id`, optional `model` | `answer`, `conversation_id`, `denied_actions`, `usage` |
| `agy_edit` | `mutating` | `open_world`, not `idempotent`, `requires_approval` | `prompt` (required), optional `conversation_id`, optional `model` | `answer`, `conversation_id`, `denied_actions`, `usage` |
| `agy_list_models` | `read_only` | `open_world`, `idempotent` | none (`{}`) | `models` |

### Parameters of `agy_ask` and `agy_edit`

- `prompt` (string, required): the request. It must not be empty or whitespace only and is at most 100000 bytes.
- `conversation_id` (string, optional): continue an earlier conversation with the `conversation_id` of a previous result. The value is a UUID or empty (empty means "not set" for `agy`).
- `model` (string, optional): a model ID from `agy_list_models`. Lowercase letters, digits, dots and hyphens, starting with a letter or digit, at most 64 characters, or empty (empty means "not set" for `agy`). The effort is part of the model ID. Without a value `agy` uses its own default.

The host checks `conversation_id` and `model` against anchored patterns and refuses any other value with `INVALID_INPUT`. A value fills exactly one argument and never adds an option.

### Result fields of `agy_ask` and `agy_edit`

- `answer` (string): the answer of `agy` from `--output-format=json`.
- `conversation_id` (string): the conversation ID for a follow-up call.
- `denied_actions` (array of strings): actions that `agy` wanted to take and that its permissions refused. With a refused action the answer may be empty.
- `usage` (object): `input_tokens`, `output_tokens`, `total_tokens`.

### Result fields of `agy_list_models`

- `models` (array of objects): each entry has `id` and `name`, from the `agy models` output. Progress messages are ignored. An empty list is an error.

### What `agy` may and may not do

Both prompt tools run with the same fixed flags and a `--settings` value for that one call. `--settings` overrides the saved settings of `agy` and does not change the settings file. Print mode refuses what would need a question.

- `agy_ask`: `agy` may read files of the workspace and the web. Its deny rules are `write_file(*)`, `command(*)` and `mcp(*)`. It cannot change files, run shell commands or call MCP tools.
- `agy_edit`: `agy` needs an approval for each call (`requires_approval`). It may change files of the workspace. Its deny rules are `command(*)` and `mcp(*)`. It cannot run shell commands or call MCP tools.
- Files outside the workspace cannot be read or written, because that would need a question, and print mode refuses it.

## Error Codes

| Code | Retryable | Meaning |
|---|---|---|
| `INVALID_INPUT` | no | An argument is empty or does not fit the declared parameter. |
| `AGY_DENIED` | no | The host refused the run: no `[programs.agy]` entry for `agy-connect`, no workspace, a dry run, the recursion marker, or an undeclared operation. The message names `[programs.agy]` when the mapping is missing. |
| `AGY_BUSY` | yes | All parallel runs of `agy` are in use (`max_parallel`). Trying again later is safe. |
| `AGY_TIMEOUT` | `agy_ask`: yes; `agy_edit`: no | `agy` ended with exit code 3 (its `--print-timeout`). Retrying `agy_edit` is not safe because files may already have changed. |
| `AGY_FAILED` | no | Another non-zero exit code, or `agy` reported a status other than `SUCCESS`. The message contains the last 2000 characters of `stderr`. |
| `AGY_OUTPUT_TOO_LARGE` | no | The answer of `agy` was longer than the host limit for `stdout` (1 MiB). |
| `AGY_INVALID_RESPONSE` | no | The output is not the expected JSON, or `agy models` listed no models. |

`agy_list_models` can return `AGY_DENIED`, `AGY_BUSY`, `AGY_FAILED` and `AGY_INVALID_RESPONSE`.

## Known Limits

- The prompt is part of the argument list and can be seen by other processes of the same computer while `agy` runs.
- `agy` can send what it reads to the web and to its provider.
- `agy_ask` cannot list or search files, because `agy` uses shell commands for that, and shell commands are denied. Name the files in the prompt.
- `agy --sandbox` and its permission modes are protections of `agy`; `wasmcp` cannot verify them.
- The program at the configured path can be replaced by anyone who can write there; its digest is not pinned.
- The whole process group is ended on time limit, cancellation and host exit (ADR 0015). A process that leaves the group on purpose (`setsid`) is not reached, and a host killed with `SIGKILL` cannot clean up.

## Test with the Real Program

The test with the real program is `test_real_agy`. It is ignored by default because it needs a logged-in `agy` and uses quota:

```bash
AGY_BIN=/absolute/path/to/agy cargo test -p wasmcp-mcp --test agy_connect_e2e_test -- --ignored
```

`AGY_BIN` must be the absolute path of the `agy` executable. The other tests in that file use a shell stub and need no `agy`.

## Migration from 0.2

`agy-connect` 0.3.0 replaces the HTTP connector. All HTTP tools and all `agy_*` configuration keys are removed. The component has no outbound network and no component config keys, so `--allow-outbound` and `[components.agy-connect]` entries for the old connector are no longer used. Remove those entries, reinstall the component with `wasmcp install`, and add `[programs.agy]` to `~/.wasmcp/config.toml` as shown above.
