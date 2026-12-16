---
feature: agy-cli-connect
status: active
archive-after:
touches:
  - wit/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-sdk/**
  - crates/wasmcp-mcp/tests/**
  - components/agy-connect/**
  - components/README.md
  - Cargo.toml
  - Cargo.lock
  - docs/adr/0014-operator-configured-programs.md
  - docs/adr/0015-process-group-termination.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
---

# Tech Spec — agy-connect Through the agy CLI

Implements `docs/prd/agy-cli-connect.md`, ADR 0014 and ADR 0015.

## 1. WIT — AC-1

New file `wit/wasmcp-program.wit`, package `wasmcp:program@0.1.0`:

```wit
interface programs {
    record param { name: string, value: string }
    record run-request { program: string, operation: string, params: list<param> }
    record run-output { exit-code: s32, stdout: string, stderr: string, truncated: bool }
    variant run-error {
        denied(string),
        invalid-param(string),
        busy(string),
        failed(string),
    }
    run: func(req: run-request) -> result<run-output, run-error>;
}
```

`wasmcp:tool@0.4.0` is unchanged. The host links the interface only into the tool linker, not into the agent linker. A component that imports it exports `wasmcp:tool/tool@0.4.0` as usual.

## 2. Manifest — AC-1, AC-2, AC-3

```toml
[[permissions.process.programs]]
name = "agy"

[permissions.process.programs.operations.ask]
args = ["--mode=plan", "--sandbox", "--settings={\"toolPermission\":\"proceed-in-sandbox\"}", "--output-format=json", "--print={prompt}"]

[permissions.process.programs.operations.ask.params.prompt]
type = "text"
max_bytes = 100000
```

- Parameter types: `choice` (`values`), `pattern` (`regex`, always anchored to the whole value) and `text` (`max_bytes`, at most 128 KiB). An optional `stdin = "<param>"` of an operation passes one text parameter through standard input.
- An argument holds at most one placeholder. `text` may only stand after `--flag=`. `choice` and `pattern` may also fill a whole argument; a value that starts with `-` is refused there.
- All declared parameters are required, unknown ones are refused, and values with a NUL byte are refused. An optional flag is a second operation.
- Braces that are not a placeholder (JSON in `--settings`) are kept as they are. A placeholder is `{name}` with `name` matching `[a-z][a-z0-9_]*` and declared in `params`; an undeclared one is a manifest error.
- `validate()` refuses an argument that is `--dangerously-skip-permissions` or starts with it and `=`, also with one dash. It also refuses `kind = "agent"` together with programs. Both apply at install and at load.
- `execute = true` stays refused when the component runs, as before. Unknown fields in these tables are errors.

## 3. Operator configuration — AC-1, AC-5

```toml
[programs.agy]
path = "/Users/me/.local/bin/agy"
components = ["agy-connect"]
inherit_env = []
max_parallel = 1
```

- `path` is absolute. It is checked before each run: a regular file that can be executed. Symlinks are followed, because installers use them; `doctor` shows the target.
- `inherit_env` lists names only. Names used by the host for secrets (`WASMCP_*`) are refused.
- `.wasmcp.toml` has no such table, and its strict schema refuses it.

## 4. Running — AC-2, AC-4, AC-5, AC-6

New module `crates/wasmcp-runtime/src/program.rs`.

- Order of checks: dry run, declared in the manifest, mapped for this component, parameters, recursion marker, free slot. The slot is never waited for: a busy program returns `busy`, which the connector reports as retryable.
- Start without a shell, in an own process group, in the workspace directory. Without a workspace the run is refused. `stdin` is closed, or written and then closed.
- Environment: cleared, then `PATH`, `HOME`, the listed names and `WASMCP_PROGRAM_DEPTH=1`. If the host itself runs with this marker, every run is refused, so `agy` cannot call `agy` through `wasmcp`.
- `stdout` and `stderr` are read at the same time, up to 1 MiB and 64 KiB. The rest is read and dropped, and `truncated` is set. Invalid UTF-8 is replaced. The redactor runs over both before the component gets them.
- A guard owns the process group. When it is dropped (time limit, cancellation, error), it kills the group; after a normal exit it also kills what is left in the group.
- `wasmcp serve` and `wasmcp call` handle `SIGINT`, `SIGTERM` and `SIGHUP`: they stop the runtime, so the guards run, and exit with 128 plus the signal number. The handlers are installed only if `[programs]` is configured, so `nohup` keeps its effect for every other host.
- The time limit is `timeout_ms` of the tool. It includes the time the program runs.

## 5. Visibility — AC-7

- `RiskAssessment`: every declared program gives `L4` with the reason `starts program: <name>`.
- `wasmcp install` and `info` print each operation with its arguments. `install` says when the program is not mapped yet.
- `wasmcp doctor` prints a `programs:` line and fails when a mapped path does not exist or is not executable.
- Telemetry: `program.run` with program, operation, duration, exit code and status. No parameter values, no output.

## 6. Connector — AC-8

`agy-connect` 0.3.0 replaces all HTTP tools and all `agy_*` configuration keys:

| Tool | Operation | Access |
|---|---|---|
| `agy_ask` | plan mode, optional follow-up by conversation ID | `mutating` |
| `agy_edit` | `accept-edits` mode, optional follow-up | `mutating`, `requires_approval` |
| `agy_list_models` | `agy models` | `read_only` |

- Output is the parsed JSON of `--output-format json`: answer, conversation ID and usage, if present.
- `effort` and `model` are parameters with a fixed list and a pattern.
- Exit code 3 (time limit of `agy`) and `busy` are retryable. Every other exit code is a permanent error with the last 2 KiB of `stderr`.

The exact fields and the three checks of ADR 0014 are confirmed with the real `agy` before this step is merged. If the permission mode cannot be fixed per call, `agy_ask` also gets `requires_approval`.

## 7. Documentation — AC-9

Requirements §7.5 and §10, arc42, README, `components/README.md`, the connector README and the changelog (breaking change: the HTTP tools and keys are removed).
