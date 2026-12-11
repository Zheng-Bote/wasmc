# `ref-agent` Component (`wasmcp_ref_agent.wasm`)

Reference local sub-agent component (`AgentTool`, `kind = "agent"`) targeting **WASI Preview 2** (`wasm32-wasip2`) and [`wit/wasmcp-agent.wit`](../../wit/wasmcp-agent.wit) (`package wasmcp:agent@0.2.0`, `world wasmcp-agent`). Demonstrates isolated per-invocation linear memory (`Fresh Store`), host `wasmcp:config` injection, redacted `wasmcp:logging`, `dry_run`, and `retryable` vs. permanent `AgentError` classification inside `wasmcp`'s unified `Dispatcher` catalog (`ToolSource::LocalAgent`).

## Capabilities & Limits (`manifest.toml`)

- **Component Kind:** `kind = "agent"`
- **WIT World:** `wasmcp:agent@0.2.0` (`wasmcp-agent`)
- **Filesystem / Network / State / Process:** all disabled (zero OS permissions)
- **Limits:** `timeout_ms = 10000`, `max_memory_mb = 32`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Optional Host Config (`wasmcp:config`):** `agent_persona`, `agent_secret`

## Exported `AgentTool`

Extracted automatically from `get-info()` during `wasmcp install`:

| Tool | Access Level | Hints | Inputs |
|---|---|---|---|
| `triage_subagent` | `mutating` | `supports_dry_run` | `{ "message": "<instruction>", "session_id"?: "<id>", "context"?: { ... } }` |

## Build & Install

```bash
cargo build --release --manifest-path components/ref-agent/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_ref_agent.wasm \
  --manifest components/ref-agent/manifest.toml
```

## Optional Configuration (`~/.wasmcp/config.toml`)

```toml
[components.ref-agent]
agent_persona = "incident-commander"
agent_secret = "replace-with-optional-internal-token"
```

> [!NOTE]
> Values injected via `wasmcp:config` are registered in the host `Redactor` and scrubbed automatically from all `stderr` telemetry events.

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# Invoke the local sub-agent with structured JSON context
wasmcp call triage_subagent \
  --input '{"message":"Inspect elevated 5xx rate","session_id":"inc-42","context":{"service":"checkout","region":"eu-central"}}'

# Dry-run preview
wasmcp call triage_subagent \
  --input '{"message":"Restart worker pool"}' \
  --dry-run

# Shadow mode no-op recording
wasmcp call triage_subagent \
  --input '{"message":"Apply mitigation"}' \
  --shadow
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "triage_subagent",
    "arguments": {
      "message": "Summarize root cause candidates",
      "context": { "pod": "api-7f9b", "restarts": 4 }
    }
  }
}
```
