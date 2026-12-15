# `openrouter-connect` Connector (`wasmcp_openrouter_connect.wasm`)

Sandboxed **OpenRouter API** connector targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-http-tool`. Supports both **Cloud** (`https://openrouter.ai/api/v1`, default, fail-closed Bearer auth) and **Local** OpenAI-/OpenRouter-compatible servers (e.g. Ollama `/v1`, LM Studio, vLLM, LiteLLM on `127.0.0.1` / `localhost`, optional API key on loopback), plus custom enterprise gateways via `wasmcp install --allow-outbound`. Exposes model catalog search, key/credit inspection, per-generation cost lookup, embeddings, and non-streaming chat completions. `openrouter_api_key` stays in the host via `[config] secret_keys` and `secret-headers`, responses, errors, and telemetry are redacted by the host, and HTTP `429`/`5xx` responses are classified as `retryable`.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.4.0` (`wasmcp-http-tool`)
- **Outbound Network Allowlist:** `["openrouter.ai:443", "127.0.0.1:11434", "localhost:11434"]` (redirects blocked via `Policy::none()`; add other local ports or custom gateways with `wasmcp install --allow-outbound <host:port>`)
- **Filesystem / State / Process:** all disabled (`process.execute = false`)
- **Limits:** `timeout_ms = 30000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Host Config (`wasmcp:config`):**
  - **Required:** `openrouter_api_key` is enforced fail-closed in `cloud` mode (default) or for any non-loopback `openrouter_base_url`; optional for `local` loopback endpoints
  - **Optional:** `openrouter_mode` *(`"cloud"` default or `"local"`)*, `openrouter_api_key`, `openrouter_base_url` *(default `https://openrouter.ai/api/v1` in cloud, `http://127.0.0.1:11434/v1` in local)*, `openrouter_default_model`, `openrouter_embed_model`, `openrouter_site_url` *(sent as `HTTP-Referer`)*, `openrouter_app_name` *(sent as `X-Title`, default `"wasmcp"`)*
  - **Secret keys (`secret_keys`):** `openrouter_api_key` (unreadable via `config.get`; checked with `config.is-set` and inserted by the host as `Authorization: Bearer ...` via `secret-headers`)
  - **Address check (`openrouter_base_url`):** accepts only a plain `http://` or `https://` address without user name, query, fragment, backslash, control characters, or spaces; IPv6 hosts need brackets. Any other address fails with `INVALID_CONFIG` without a request and without repeating the value.
  - **Error answers:** HTTP error answers from the server (`OPENROUTER_UPSTREAM_ERROR`, `OPENROUTER_UPSTREAM_TRANSIENT`) are cut to 2048 bytes.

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

### Cloud Mode — OpenRouter Cloud (`~/.wasmcp/config.toml`)

Protect `~/.wasmcp/config.toml` with `chmod 600 ~/.wasmcp/config.toml`.

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.openrouter-connect]
openrouter_mode = "cloud"
openrouter_api_key = "sk-or-v1-replace-with-your-key"
# Optional fallback models when omitted from tool arguments:
openrouter_default_model = "google/gemini-2.5-flash"
openrouter_embed_model = "openai/text-embedding-3-small"
# Optional attribution headers recommended by OpenRouter:
openrouter_site_url = "https://example.local/wasmcp"
openrouter_app_name = "wasmcp"
```

### Local Mode — Local OpenAI-Compatible Server (Ollama `/v1`, LM Studio, vLLM, LiteLLM)

Loopback port `11434` (`127.0.0.1:11434`, `localhost:11434`) is allowed in the default manifest and `openrouter_api_key` is optional on loopback. When targeting another local port (such as LM Studio on `1234` or LiteLLM on `4000`), authorize that port at install time with `--allow-outbound`:

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_openrouter_connect.wasm \
  --manifest components/openrouter-connect/manifest.toml \
  --allow-outbound 127.0.0.1:1234
```

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.openrouter-connect]
openrouter_mode = "local"
# Defaults to http://127.0.0.1:11434/v1 when omitted; override for LM Studio (1234) or LiteLLM (4000):
openrouter_base_url = "http://127.0.0.1:1234/v1"
openrouter_default_model = "qwen3-coder:30b"
# Optional: set openrouter_api_key if your local gateway requires Bearer auth
```

### Self-Hosted Enterprise Proxy / Gateway Override

Authorize the gateway `host:port` at install time with `--allow-outbound` and set `openrouter_base_url`:

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_openrouter_connect.wasm \
  --manifest components/openrouter-connect/manifest.toml \
  --allow-outbound openrouter-proxy.internal:443
```

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.openrouter-connect]
openrouter_mode = "cloud"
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
