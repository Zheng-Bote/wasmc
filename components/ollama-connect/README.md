# `ollama-connect` Connector (`wasmcp_ollama_connect.wasm`)

Sandboxed **Ollama REST API** connector targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-http-tool`. Works out-of-the-box with zero required config keys against a local Ollama daemon (`http://127.0.0.1:11434`), supports optional Bearer authentication for protected proxies, enforces `stream: false`, protects model deletion behind HITL approval, and scrubs optional API keys in both guest errors and host telemetry.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.3.0` (`wasmcp-http-tool`)
- **Outbound Network Allowlist:** `["127.0.0.1:*", "localhost:*"]` (loopback only; redirects blocked via `Policy::none()`)
- **Filesystem / State / Process:** all disabled (`process.execute = false`)
- **Limits:** `timeout_ms = 60000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Host Config (`wasmcp:config`):**
  - **Required:** none (`required_keys = []`)
  - **Optional:** `ollama_base_url` *(default `http://127.0.0.1:11434`)*, `ollama_api_key` *(optional Bearer token)*, `ollama_default_model`, `ollama_embed_model`

## Exported Tools

| Tool | HTTP Endpoint | Access Level | Hints | Inputs |
|---|---|---|---|---|
| `ollama_list_models` | `GET /api/tags` | `read_only` | `idempotent`, `open_world` | `{}` |
| `ollama_list_running` | `GET /api/ps` | `read_only` | `idempotent`, `open_world` | `{}` |
| `ollama_show_model` | `POST /api/show` | `read_only` | `idempotent`, `open_world` | `{ "model": "<name>", "verbose"?: false }` |
| `ollama_embed` | `POST /api/embed` | `read_only` | `idempotent`, `open_world` | `{ "texts": ["..."], "model"?: "...", "truncate"?: true, "dimensions"?: 768, "keep_alive"?: "5m" }` |
| `ollama_chat` | `POST /api/chat` | `mutating` | `open_world`, `supports_dry_run` | `{ "prompt": "<text>", "system"?: "...", "model"?: "...", "temperature"?: 0.2, "num_predict"?: 512, "format"?: "json", "keep_alive"?: "5m" }` |
| `ollama_pull_model` | `POST /api/pull` | `mutating` | `idempotent`, `open_world`, `supports_dry_run` | `{ "model": "<name:tag>", "insecure"?: false }` |
| `ollama_delete_model` | `DELETE /api/delete` | `destructive` | `open_world`, `supports_dry_run`, `requires_approval` | `{ "model": "<name:tag>" }` *(HITL-gated)* |

## Build & Install

```bash
cargo build --release --manifest-path components/ollama-connect/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_ollama_connect.wasm \
  --manifest components/ollama-connect/manifest.toml
```

## Configuration Examples

### Zero-Config Local Default

No `~/.wasmcp/config.toml` entry is required when Ollama runs on `http://127.0.0.1:11434` and you pass `"model"` in tool calls.

### Recommended Host Configuration (`~/.wasmcp/config.toml`)

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.ollama-connect]
ollama_base_url = "http://127.0.0.1:11434"
# Fallback models used when `model` is omitted from tool calls:
ollama_default_model = "qwen3-coder:30b"
ollama_embed_model = "nomic-embed-text:latest"
# Optional Bearer token for authenticated reverse proxies / gateways:
# ollama_api_key = "replace-with-proxy-bearer-token"
```

### Remote LAN / Reverse-Proxy Ollama Server

To allow a non-loopback host, update `[permissions.network].outbound` in a custom `manifest.toml` before installing:

```toml
# manifest.toml excerpt
[permissions.network]
outbound = ["ollama.internal:11434"]
```

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.ollama-connect]
ollama_base_url = "https://ollama.internal:11434"
ollama_api_key = "replace-with-bearer-token"
ollama_default_model = "llama3.2:latest"
```

### Agent Profile Example (`~/.wasmcp/profiles/ollama-roles.toml`)

```toml
[profile.ollama_reader]
description = "Inspect models and generate embeddings only (no pulls or deletions)"
max_access_level = "read_only"
enabled_tools = [
  "ollama_list_models",
  "ollama_list_running",
  "ollama_show_model",
  "ollama_embed",
]
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# List locally installed models and currently loaded models
wasmcp call ollama_list_models --input '{}'
wasmcp call ollama_list_running --input '{}'

# Inspect a model's capabilities and Modelfile
wasmcp call ollama_show_model --input '{"model":"qwen3-coder:30b"}'

# Generate vector embeddings
wasmcp call ollama_embed \
  --input '{"model":"nomic-embed-text:latest","texts":["wasmcp runtime","WASI Preview 2"]}'

# Preview a chat request without contacting Ollama (--dry-run)
wasmcp call ollama_chat \
  --input '{"model":"qwen3-coder:30b","prompt":"Explain WASI P2 in 2 sentences","temperature":0.2}' \
  --dry-run

# Live chat completion (`stream: false`)
wasmcp call ollama_chat \
  --input '{"model":"qwen3-coder:30b","system":"Be concise","prompt":"Explain WASI P2 in 2 sentences"}'

# Preview pulling a model
wasmcp call ollama_pull_model --input '{"model":"llama3.2:latest"}' --dry-run

# Destructive delete requires out-of-band HITL confirmation (or preview with --dry-run / --shadow)
wasmcp call ollama_delete_model --input '{"model":"old-model:latest"}' --dry-run
wasmcp call ollama_delete_model --input '{"model":"old-model:latest"}' --shadow
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "ollama_chat",
    "arguments": {
      "model": "qwen3-coder:30b",
      "prompt": "Generate a brief release checklist",
      "format": "json"
    }
  }
}
```
