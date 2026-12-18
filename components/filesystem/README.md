# `filesystem` Component (`wasmcp_filesystem.wasm`)

Sandboxed workspace filesystem tool component targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-tool`. All file access is strictly confined to the host-bound `$WORKSPACE` directory via WASI preopens with symlink-escape protection.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.4.0` (`wasmcp-tool`)
- **Filesystem:** `read = ["$WORKSPACE"]`, `write = ["$WORKSPACE"]`
- **Network / State / Process:** disabled (`outbound = []`, `process.execute = false`)
- **Limits:** `timeout_ms = 10000`, `max_memory_mb = 64`, `max_fuel = 20_000_000`, `max_output_bytes = 65536`

## Exported Tools

| Tool | Access Level | Hints | Inputs |
|---|---|---|---|
| `read_file` | `read_only` | `idempotent` | `{ "path": "<relative-path>" }` |
| `list_directory` | `read_only` | `idempotent` | `{ "path"?: "<relative-dir>" }` |
| `write_file` | `mutating` | `idempotent`, `supports_dry_run` | `{ "path": "<relative-path>", "content": "<utf8-text>" }` |

## Build & Install

```bash
cargo build --release --manifest-path components/filesystem/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_filesystem.wasm \
  --manifest components/filesystem/manifest.toml
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# List workspace root directory
wasmcp call list_directory --input '{}' --workspace .

# Read a UTF-8 file inside --workspace
wasmcp call read_file --input '{"path":"README.md"}' --workspace .

# Preview a write without modifying disk (--dry-run)
wasmcp call write_file \
  --input '{"path":"notes.txt","content":"hello from wasmcp\n"}' \
  --workspace . --dry-run

# Write a file inside the scoped workspace
wasmcp call write_file \
  --input '{"path":"notes.txt","content":"hello from wasmcp\n"}' \
  --workspace .
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "read_file",
    "arguments": { "path": "Cargo.toml" }
  }
}
```

> [!TIP]
> Pair with a `read_only` Agent Profile or `--read-only-mode` to expose only `read_file` and `list_directory` while blocking `write_file` at the runtime layer.
