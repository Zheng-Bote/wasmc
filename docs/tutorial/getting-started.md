# Getting Started with `wasmcp`

Build `wasmcp` and its core WebAssembly components from a fresh checkout, install them into a local registry, verify integrity, run two tool calls, start the MCP server over STDIO, and connect Claude Code over STDIO.

By default, every command uses `~/.wasmcp` as the component registry. To use a separate or temporary registry instead, pass `--registry <dir>` or set `WASMCP_HOME`.

## Prerequisites

- Git checkout of `wasmc` (for example at `/path/to/wasmc`).
- Rust installed via [`rustup`](https://rustup.rs/). The repository's [`rust-toolchain.toml`](../../rust-toolchain.toml) selects `stable` with `rustfmt`, `clippy`, and the `wasm32-wasip2` target.
- Make sure `cargo` resolves to rustup's Cargo (`$HOME/.cargo/bin/cargo`), not a system package manager Cargo:

```bash
which cargo
rustup target list --installed
```

Expected output:

```text
/Users/you/.cargo/bin/cargo
aarch64-apple-darwin
wasm32-wasip2
```

If `wasm32-wasip2` is not listed, run `rustup target add wasm32-wasip2`.

## 1. Build the `wasmcp` CLI

From `/path/to/wasmc`, build the release binary of the host CLI:

```bash
cargo build --release -p wasmcp-cli
```

Expected output (shortened):

```text
   Compiling wasmcp-cli v0.6.0 (/path/to/wasmc/crates/wasmcp-cli)
    Finished `release` profile [optimized] target(s) in 9.35s
```

Verify the binary version:

```bash
./target/release/wasmcp --version
```

Expected output:

```text
wasmcp 0.6.0
```

## 2. Build the core components

Compile the four core WASI Preview 2 components (`filesystem`, `git`, `sqlite`, `memory`) into `target/wasm-components`:

```bash
for comp in filesystem git sqlite memory; do
  cargo build --release --manifest-path "components/$comp/Cargo.toml" \
    --target wasm32-wasip2 --target-dir target/wasm-components
done
```

Expected output (shortened):

```text
   Compiling wasmcp-filesystem v0.1.0 (/path/to/wasmc/components/filesystem)
    Finished `release` profile [optimized] target(s) in 0.78s
   Compiling wasmcp-git v0.2.0 (/path/to/wasmc/components/git)
    Finished `release` profile [optimized] target(s) in 1.10s
   Compiling wasmcp-sqlite v0.1.0 (/path/to/wasmc/components/sqlite)
    Finished `release` profile [optimized] target(s) in 0.49s
   Compiling wasmcp-memory v0.1.0 (/path/to/wasmc/components/memory)
    Finished `release` profile [optimized] target(s) in 0.39s
```

## 3. Install the components

Install each compiled `.wasm` binary with its capability manifest. Each install extracts tool metadata in a zero-capability sandbox, pins SHA-256 digests in `registry.lock`, and writes an AOT `.cwasm` cache entry:

```bash
./target/release/wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_filesystem.wasm \
  --manifest components/filesystem/manifest.toml
./target/release/wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_git.wasm \
  --manifest components/git/manifest.toml
./target/release/wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_sqlite.wasm \
  --manifest components/sqlite/manifest.toml
./target/release/wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_memory.wasm \
  --manifest components/memory/manifest.toml
```

Expected output (SHA-256 digests depend on your build):

```text
installed component `filesystem` v0.1.0 (sha256: 45972ece..., 3 tools)
risk: L2 (changes data or uses the network): filesystem read: $WORKSPACE; filesystem write: $WORKSPACE
installed component `git` v0.2.0 (sha256: 7423b47b..., 3 tools)
risk: L1 (reads local data): filesystem read: $WORKSPACE
installed component `sqlite` v0.3.0 (sha256: 4a5a191b..., 7 tools)
risk: L1 (reads local data): sqlite read: main
installed component `memory` v0.1.0 (sha256: 50f70e6b..., 6 tools)
risk: L1 (reads local data): private persistent state
```

## 4. Check the registry with `wasmcp doctor`

Verify the Wasmtime engine, registry permissions, secrets, component digests, and profiles:

```bash
./target/release/wasmcp doctor --workspace .
```

Expected output:

```text
engine: ok (allocator=on-demand, fingerprint=c4b0ece4636bd666)
permissions: ok (registry root 0700, config.toml at most 0600)
secrets:  ok (0 references resolved)
trusted_keys: ok (0 trusted keys, require_signed = false)
registry: ok (4 components verified, 19 tools)
signatures: 0 wasmcp-v2, 0 deprecated wasmcp-v1, 4 unsigned
profiles: ok (0 profiles verified)
profile:  no profile active (all installed tools are exposed, highest access level: destructive; set `default_profile` in config.toml or use --profile)
bridges:  ok (0 remote_mcp, 0 legacy_stdio configured; 0 remote_a2a)
programs: ok (none configured)
network:  listeners default to loopback; non-loopback binds require client authentication (ADR 0003); TLS is not built in, terminate TLS at a reverse proxy
```

## 5. List the installed tools

Print the unified tool catalog (columns: tool name, component, access level, risk class, description):

```bash
./target/release/wasmcp list
```

Expected output (shortened; 19 tools total; tab-separated, aligned here for readability):

```text
delete          sqlite      [destructive] L1  Delete matching rows from a SQLite table ...
delete_session  memory      [destructive] L1  Delete a persisted memory session ...
git_diff        git         [read_only]   L1  Compute read-only line diff ...
git_log         git         [read_only]   L1  Inspect recent Git commits ...
git_status      git         [read_only]   L1  Get read-only Git repository status ...
list_directory  filesystem  [read_only]   L2  List entries in a workspace directory
read_file       filesystem  [read_only]   L2  Read a UTF-8 file inside the scoped workspace
write_file      filesystem  [mutating]    L2  Write a UTF-8 file inside the scoped workspace ...
```

## 6. Run your first tool calls

Call `read_file` to read `LICENSE` inside the current workspace:

```bash
./target/release/wasmcp call read_file --input '{"path":"LICENSE"}' --workspace .
```

Expected output (structured JSON telemetry lines go to `stderr`; the tool result JSON goes to `stdout`, shortened here):

```text
{"schema_version":"1.0.0","timestamp":"...","level":"INFO","event_type":"tool.invoke","trace_id":"...","span_id":"...","correlation_id":"cli-call","component":"filesystem","tool":"read_file","access_level":"read_only","status":"started"}
{"schema_version":"1.0.0","timestamp":"...","level":"INFO","event_type":"tool.complete","trace_id":"...","span_id":"...","correlation_id":"cli-call","component":"filesystem","tool":"read_file","access_level":"read_only","duration_ms":2,"fuel_consumed":742997,"status":"ok"}
{"path":"LICENSE","content":"                                 Apache License\n                           Version 2.0, January 2004\n...","bytes":11357}
```

Next, call `git_status` against the repository workspace:

```bash
./target/release/wasmcp call git_status --input '{}' --workspace .
```

Expected output (shortened):

```text
{"schema_version":"1.0.0","timestamp":"...","level":"INFO","event_type":"tool.invoke",...,"component":"git","tool":"git_status","access_level":"read_only","status":"started"}
{"schema_version":"1.0.0","timestamp":"...","level":"INFO","event_type":"tool.complete",...,"component":"git","tool":"git_status","access_level":"read_only","duration_ms":61,"fuel_consumed":39459571,"status":"ok"}
{"branch":"main","head":"...","dirty":false,"changed_files":[]}
```

## 7. Start `wasmcp serve` over STDIO

Start the MCP server on STDIO so you can confirm it initializes cleanly. Over STDIO, `stdout` carries only newline-delimited JSON-RPC 2.0 frames and all startup lines and telemetry go to `stderr`:

```bash
./target/release/wasmcp serve --workspace .
```

Expected `stderr` output:

```text
{"schema_version":"1.0.0","timestamp":"...","level":"INFO","event_type":"policy.no_profile","trace_id":"...","span_id":"...","status":"no_profile","message":"no agent profile active: 19 tools exposed, highest reachable access level: destructive; destructive and requires_approval tools still need approval"}
wasmcp: approval channel on /Users/you/.wasmcp/run/approvals-12345.sock (wasmcp approvals list|confirm|reject)
```

Press `Ctrl-C` to stop the server.

## 8. Connect Claude Code over STDIO

Register the built binary as a user-scope MCP server so Claude Code launches `wasmcp serve` over STDIO:

```bash
claude mcp add --transport stdio --scope user wasmcp -- \
  /path/to/wasmc/target/release/wasmcp serve --workspace /path/to/workspace
```

Check that the server is registered:

```bash
claude mcp list
```

Confirm `wasmcp` is listed.

## Next steps

- Connect MCP clients: [Connect Claude Code](../how-to/connect-claude-code.md), [Connect OpenCode](../how-to/connect-opencode.md)
- Put `wasmcp` on your `PATH`, build more components, or uninstall cleanly: [Install and Remove `wasmcp`](../how-to/install-and-remove.md)
- Connect remote MCP servers, legacy STDIO servers, or A2A peers:
  - [Connect a Remote MCP Server](../how-to/connect-remote-mcp.md)
  - [Bridge a Legacy STDIO MCP Server](../how-to/bridge-legacy-stdio.md)
  - [Connect A2A Agents](../how-to/connect-a2a-agents.md)
- Upgrade between releases: [Upgrade `wasmcp`](../how-to/upgrade.md)
- Diagnose errors and read `stderr` telemetry: [Troubleshoot `wasmcp`](../how-to/troubleshoot.md)
- Full flag and file specifications: [CLI Reference](../reference/cli.md), [Registry Directory Reference](../reference/wasmcp-home.md)
