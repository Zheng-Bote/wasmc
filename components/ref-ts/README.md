# `ref-ts` Component (`wasmcp_ref_ts.wasm`)

Non-Rust **TypeScript** reference component compiled to **WASI Preview 2** (`wasm32-wasip2`) via `@bytecodealliance/componentize-js` against the unmodified [`wit/wasmcp-tool.wit`](../../wit/wasmcp-tool.wit) contract. Continuously proves language-independent WIT portability, fresh-Store isolation, scoped `wasmcp:config`, redacted `wasmcp:logging`, and `ToolError` retryability across both on-demand and pooled Wasmtime engines.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.4.0` (`wasmcp-tool`)
- **Filesystem / Network / State / Process:** all disabled (zero OS permissions)
- **Limits:** `timeout_ms = 10000`, `max_memory_mb = 64`, `max_fuel = 100_000_000`, `max_output_bytes = 65536`
- **Optional Host Config (`wasmcp:config`):** `greeting_prefix`

## Exported Tools

| Tool | Access Level | Hints | Inputs |
|---|---|---|---|
| `ts_inspect_text` | `read_only` | `idempotent` | `{ "text": "<utf8>", "simulate_transient"?: false }` |
| `ts_format_note` | `mutating` | `idempotent`, `supports_dry_run` | `{ "title": "<heading>", "body": "<text>" }` |

## Build & Install

Requires Node.js + `npm`:

```bash
npm --prefix components/ref-ts ci
npm --prefix components/ref-ts run build

wasmcp install target/wasm-components/wasmcp_ref_ts.wasm \
  --manifest components/ref-ts/manifest.toml
```

## Optional Configuration (`~/.wasmcp/config.toml`)

```toml
[components.ref-ts]
greeting_prefix = "Hello"
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# Inspect text word/line/byte counts
wasmcp call ts_inspect_text \
  --input '{"text":"WebAssembly Components\nwith WASI Preview 2"}'

# Format a note with dry-run preview
wasmcp call ts_format_note \
  --input '{"title":"Release","body":"v0.3.0 verified"}' \
  --dry-run

# Run under Wasmtime Instance Pooling
wasmcp call ts_inspect_text --input '{"text":"pooled check"}' --pooling
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "ts_format_note",
    "arguments": {
      "title": "Status",
      "body": "All checks green"
    }
  }
}
```
