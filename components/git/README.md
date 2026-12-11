# `git` Component (`wasmcp_git.wasm`)

Pure-Rust, read-only Git inspection component targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-tool`. Built on `gitoxide` (`gix-object`, `gix-hash`, `flate2`, `no-mmap`) so it inspects repositories directly inside the WASI sandbox without spawning a `git` subprocess.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.3.0` (`wasmcp-tool`)
- **Filesystem:** `read = ["$WORKSPACE"]`, `write = []` (strictly read-only)
- **Network / State / Process:** disabled (`outbound = []`, `process.execute = false`)
- **Limits:** `timeout_ms = 15000`, `max_memory_mb = 64`, `max_fuel = 30_000_000`, `max_output_bytes = 65536` (`git_diff` override: `131072`)
- **Optional Host Config (`wasmcp:config`):** `default_branch`

## Exported Tools

| Tool | Access Level | Hints | Inputs |
|---|---|---|---|
| `git_status` | `read_only` | `idempotent` | `{ "path"?: "<repo-subpath>" }` |
| `git_log` | `read_only` | `idempotent` | `{ "path"?: "<repo-subpath>", "limit"?: 10 }` |
| `git_diff` | `read_only` | `idempotent` | `{ "path"?: "<repo-subpath>", "file"?: "<file-filter>" }` |

## Build & Install

```bash
cargo build --release --manifest-path components/git/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_git.wasm \
  --manifest components/git/manifest.toml
```

## Optional Configuration

Set an optional fallback branch name in `~/.wasmcp/config.toml` or project-local `.wasmcp.toml`:

```toml
# <workspace>/.wasmcp.toml
[components.git.config]
default_branch = "main"
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# Repository branch, HEAD, and dirty file status
wasmcp call git_status --input '{}' --workspace .

# Recent 5 commits
wasmcp call git_log --input '{"limit":5}' --workspace .

# Unified diff for a specific file
wasmcp call git_diff --input '{"file":"README.md"}' --workspace .
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "git_log",
    "arguments": { "limit": 5 }
  }
}
```
