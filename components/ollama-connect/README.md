# `ollama-connect` Connector (`wasmcp_ollama_connect.wasm`)

Sandboxed **Ollama REST API** connector targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-http-tool`. Supports both **Local** Ollama daemons (`http://127.0.0.1:11434`, zero required config) and **Ollama Cloud** (`https://ollama.com` with fail-closed Bearer auth) as well as self-hosted remote instances via `wasmcp install --allow-outbound`. Enforces `stream: false`, protects model deletion behind HITL approval, keeps `ollama_api_key` in the host via `[config] secret_keys` and `secret-headers`, and relies on host redaction for responses, errors, and telemetry.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.4.0` (`wasmcp-http-tool`)
- **Outbound Network Allowlist:** `["127.0.0.1:11434", "localhost:11434", "ollama.com:443"]` (redirects blocked via `Policy::none()`; add other local ports or custom remote hosts with `wasmcp install --allow-outbound <host:port>`)
- **Filesystem / State / Process:** all disabled (`process.execute = false`)
- **Limits:** `timeout_ms = 60000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Host Config (`wasmcp:config`):**
  - **Required:** none for local loopback (`ollama_api_key` is enforced fail-closed in `cloud` mode or for any non-loopback `ollama_base_url`)
  - **Optional:** `ollama_mode` *(`"local"` default or `"cloud"`)*, `ollama_base_url` *(default `http://127.0.0.1:11434` in local, `https://ollama.com` in cloud)*, `ollama_api_key` *(Bearer token)*, `ollama_default_model`, `ollama_embed_model`
  - **Secret keys (`secret_keys`):** `ollama_api_key` (unreadable via `config.get`; checked with `config.is-set` and inserted by the host as `Authorization: Bearer ...` via `secret-headers`)
  - **Address check (`ollama_base_url`):** accepts only a plain `http://` or `https://` address without user name, query, fragment, backslash, control characters, or spaces; IPv6 hosts need brackets. Any other address fails with `INVALID_CONFIG` without a request and without repeating the value.
  - **Error answers:** HTTP error answers from the server (`OLLAMA_UPSTREAM_ERROR`, `OLLAMA_UPSTREAM_TRANSIENT`) are cut to 2048 bytes.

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

### Local Mode (`~/.wasmcp/config.toml`)

No `~/.wasmcp/config.toml` entry is required when Ollama runs on `http://127.0.0.1:11434` and you pass `"model"` in tool calls. If your local Ollama daemon listens on another port, authorize it at install time with `--allow-outbound 127.0.0.1:<port>` (loopback wildcards like `127.0.0.1:*` stay valid for development manifests and `--allow-outbound`). Recommended local configuration:

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.ollama-connect]
ollama_mode = "local"
ollama_base_url = "http://127.0.0.1:11434"
# Fallback models used when `model` is omitted from tool calls:
ollama_default_model = "qwen3-coder:30b"
ollama_embed_model = "nomic-embed-text:latest"
# Optional Bearer token if local Ollama sits behind an authenticated proxy:
# ollama_api_key = "replace-with-proxy-bearer-token"
```

### Cloud Mode — Ollama Cloud (`https://ollama.com`)

`ollama.com:443` is already allowed in the default manifest. Set `ollama_mode = "cloud"` and provide `ollama_api_key` (enforced fail-closed):

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.ollama-connect]
ollama_mode = "cloud"
ollama_api_key = "replace-with-ollama-cloud-api-key"
ollama_default_model = "qwen3-coder:480b-cloud"
```

### Self-Hosted Remote / Reverse-Proxy Ollama Server

Authorize your explicit `host:port` at install time with `--allow-outbound` (no manual manifest editing required):

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_ollama_connect.wasm \
  --manifest components/ollama-connect/manifest.toml \
  --allow-outbound ollama.internal:11434
```

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.ollama-connect]
ollama_mode = "cloud"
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
