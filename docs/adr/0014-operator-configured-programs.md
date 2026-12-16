---
status: accepted
date: 2026-12-16
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0002-sandbox-and-capability-isolation.md
  - docs/adr/0004-legacy-stdio-bridge-host-process-execution.md
  - docs/adr/0010-host-enforced-dry-runs.md
---

# ADR 0014 — Operator-Configured Programs as a Host Capability

## Context

`agy-connect` speaks HTTP to a service of the Antigravity app. It does not work with the `agy` CLI, which is how `agy` is used in practice, and is deprecated since v0.4.0. The owner decided on 2026-12-16 that the connector works only through the CLI, stays a WASM component, and does not use the Legacy STDIO bridge.

A WASM component cannot start a program today. `permissions.process.execute` is refused by the runtime, and no host interface exists. ADR 0004 covers only complete MCP servers that the host starts, and excludes any parameter from an agent.

`agy` is itself an agent. It reads and writes files, runs shell commands and uses the network with the rights of the user. Its saved settings can approve all of this without asking (`toolPermission: always-proceed`). Refusing `--dangerously-skip-permissions` alone is therefore not enough: a call without that flag can have the same effect.

## Decision

1. **New host interface in its own package.** `wasmcp:program@0.1.0` offers one function: run a named operation of a named program with named parameters. The result is exit code, `stdout` and `stderr`, or a structured error. `wasmcp:tool@0.4.0` does not change, and installed components keep running. Agent components (`wasmcp:agent`) do not get the interface.
2. **Two parties must agree.** The component manifest declares the program name and its operations. The host operator maps the name to an absolute path in `~/.wasmcp/config.toml` and names the components that may use it. Without both, every call is refused. `.wasmcp.toml`, profiles, topologies and tool arguments can never add or change a program. `permissions.process.execute` stays refused.
3. **The host builds the argument list.** An operation is a fixed list of arguments with placeholders, part of the manifest and so covered by its digest and signature. Each placeholder has a type: one of a fixed list, a pattern, or free text. A value fills exactly one argument and never adds one. Free text is only allowed as `--flag=<value>` or through standard input, so that it cannot be read as an option. There is no shell.
4. **Permission bypass is not configurable.** The host refuses manifests whose operations contain `--dangerously-skip-permissions`, at install and at load. The manifest of `agy-connect` also fixes the permission mode of each call with `--settings` and `--sandbox`, so that a saved `always-proceed` does not apply. The connector has no parameter for either.
5. **Limits of the child process.** Cleared environment with `PATH`, `HOME` and names listed by the operator; secrets are never passed. The working directory is the workspace. Time limit, cancellation and host exit end the whole process group. `stdout` and `stderr` are bounded while they are read, and redacted. The number of parallel runs per program is limited, by default to one. A marker in the environment stops a program from calling itself again through `wasmcp`.
6. **No dry run.** In a dry run the interface refuses every call (ADR 0010).
7. **Visible as unsandboxed.** A component that declares a program has risk class `L4`. `wasmcp install`, `info` and `doctor` name the program and its path. Every run emits a telemetry event with program, operation, duration and exit code, without parameter values.
8. **`agy-connect` is replaced.** The HTTP component and its configuration keys are removed in the same release that brings the CLI version. Tools that let `agy` change files need an approval for each call (`requires_approval`). Tools in plan mode are `mutating` and need none by default.

## Alternatives

- **Free argument list from the component, with a list of forbidden flags:** rejected. The host would have to know every dangerous option of every program, also of later versions.
- **Templates in `config.toml` instead of the manifest:** rejected. Every operator would have to write and maintain them, and an error there would not be covered by the signature.
- **Legacy STDIO bridge (ADR 0004):** rejected by the owner. It adds an unsandboxed MCP server between `wasmcp` and `agy`.
- **`agy acp` (Agent Client Protocol over standard input and output):** deferred. It needs a program that keeps running and a session in the host, while components are created for each call (Constitution, Architecture §4).
- **Keep HTTP:** rejected by the owner. There is no documented way to a token.

## Consequences

- **Positive:** `agy-connect` uses the same CLI as the owner's scripts. The connector code stays in the sandbox, and the manifest shows exactly which commands can run. Other programs can be added without new host code.
- **Negative / Trade-offs:** The program itself runs outside the sandbox with the rights of the user. `wasmcp` limits how it is called, not what it does. `agy --sandbox` and its permission modes are protections of `agy`; `wasmcp` cannot verify them. A program at the configured path can be replaced by anyone who can write there; its digest is not pinned, because tools like `agy` update themselves. Prompts passed as an argument are visible to other local users in the process list.
- **Constitutional Impact:** None. Security §1 already requires declaration in the manifest and permission by the host configuration, and process execution stays disabled by default. ADR 0004 stays valid; this ADR adds a second, narrower way to start a process.

## To verify before implementation

- With `--settings` and `--sandbox`, a saved `always-proceed` does not apply, and an unanswered permission request in print mode is refused and not approved.
- Whether the prompt can be passed through standard input, so that it does not appear in the process list.
- The fields of `--output-format json`, including the conversation ID for follow-up questions.

These checks need a working `agy`. If the first one fails, `agy-connect` offers only tools that need an approval for each call.
