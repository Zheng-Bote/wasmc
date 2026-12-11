# `openrouter-connect` Connector (`wasmcp_openrouter_connect.wasm`)

Sandboxed **OpenRouter API** connector targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-http-tool`. Exposes OpenRouter's multi-model catalog (300+ models), key/credit inspection, per-generation cost lookup, embeddings, and non-streaming chat completions with egress strictly pinned to `openrouter.ai:443`, host-only credential injection (`wasmcp:config`), guest + host secret scrubbing, and `retryable` HTTP `429`/`5xx` classification.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.3.0` (`wasmcp-http-tool`)
- **Outbound Network Allowlist:** `["openrouter.ai:443"]` (redirects blocked via `Policy::none()`)
- **Filesystem / State / Process:** all disabled (`process.execute = false`)
- **Limits:** `timeout_ms = 30000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Host Config (`wasmcp:config`):**
  - **Required:** `openrouter_api_key`
  - **Optional:** `openrouter_base_url` *(default `https://openrouter.ai/api/v1`)*, `openrouter_default_model`, `openrouter_embed_model`, `openrouter_site_url` *(sent as `HTTP-Referer`)*, `openrouter_app_name` *(sent as `X-Title`, default `"wasmcp"`)*

## Exported Tools

| Tool | HTTP Endpoint | Access Level | Hints | Inputs |
|---|---|---|---|---|
| `openrouter_list_models` | `GET /api/v1/models` | `read_only` | `idempotent`, `open_world` | `{ "search"?: "<substring>", "limit"?: 50 }` |
| `openrouter_get_key_info` | `GET /api/v1/key` | `read_only` | `idempotent`, `open_world` | `{}` |
| `openrouter_get_generation` | `GET /api/v1/generation?id=<id>` | `read_only` | `idempotent`, `open_world` | `{ "generation_id": "<gen-...>" }` |
| `openrouter_embeddings` | `POST /api/v1/embeddings` | `read_only` | `idempotent`, `open_world` | `{ "texts": ["..."], "model"?: "...", "dimensions"?: 1536 }` |
| `openrouter_chat` | `POST /api/v1/chat/completions` | `mutating` | `open_world`, `supports_dry_run` | `{ "prompt": "<text>", "system"?: "...", "model"?: "...", "max_tokens"?: 512, "temperature"?: 0.2, "response_format"?: "json_object\|text" }` |

## Build & Install

```bash
cargo build --release --manifest-path components/openrouter-connect/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_openrouter_connect.wasm \
  --manifest components/openrouter-connect/manifest.toml
```

## Configuration Examples

### Host Configuration (`~/.wasmcp/config.toml`)

Protect `~/.wasmcp/config.toml` with `chmod 600 ~/.wasmcp/config.toml`.

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.openrouter-connect]
openrouter_api_key = "sk-or-v1-replace-with-your-key"
# Optional fallback models when omitted from tool arguments:
openrouter_default_model = "google/gemini-2.5-flash"
openrouter_embed_model = "openai/text-embedding-3-small"
# Optional attribution headers recommended by OpenRouter:
openrouter_site_url = "https://example.local/wasmcp"
openrouter_app_name = "wasmcp"
```

### Custom Enterprise Proxy / Gateway Override

If routing through an internal proxy, allowlist its `host:port` in a copy of `manifest.toml` before installing and override `openrouter_base_url`:

```toml
# manifest.toml excerpt
[permissions.network]
outbound = ["openrouter-proxy.internal:443"]
```

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.openrouter-connect]
openrouter_api_key = "sk-or-v1-replace-with-your-key"
openrouter_base_url = "https://openrouter-proxy.internal/api/v1"
```

### Agent Profile Example (`~/.wasmcp/profiles/openrouter-roles.toml`)

```toml
[profile.openrouter_auditor]
description = "Inspect models, remaining credits, and past generation costs without spending completion tokens"
max_access_level = "read_only"
enabled_tools = [
  "openrouter_list_models",
  "openrouter_get_key_info",
  "openrouter_get_generation",
]
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# Search the OpenRouter catalog (keeps output compact)
wasmcp call openrouter_list_models --input '{"search":"gemini","limit":10}'

# Inspect remaining API key budget and credit usage
wasmcp call openrouter_get_key_info --input '{}'

# Generate embeddings via OpenRouter
wasmcp call openrouter_embeddings \
  --input '{"model":"openai/text-embedding-3-small","texts":["wasmcp runtime","A2A gateway"]}'

# Preview a chat completion request without spending tokens (--dry-run)
wasmcp call openrouter_chat \
  --input '{"model":"google/gemini-2.5-flash","prompt":"Summarize WASI Preview 2","max_tokens":256}' \
  --dry-run

# Live chat completion (`stream: false`)
wasmcp call openrouter_chat \
  --input '{"model":"google/gemini-2.5-flash","system":"Be concise","prompt":"Summarize WASI Preview 2","response_format":"text"}'

# Look up exact cost and latency for a completed generation
wasmcp call openrouter_get_generation --input '{"generation_id":"gen-1733912345-abc123"}'

# Intercept mutating completions safely in shadow mode
wasmcp call openrouter_chat --input '{"model":"openai/gpt-4o-mini","prompt":"test"}' --shadow
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "openrouter_chat",
    "arguments": {
      "model": "google/gemini-2.5-flash",
      "prompt": "Return JSON with keys status and summary",
      "response_format": "json_object",
      "max_tokens": 256
    }
  }
}
```
