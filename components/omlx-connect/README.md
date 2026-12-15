# `omlx-connect` Connector (`wasmcp_omlx_connect.wasm`)

Sandboxed **oMLX** connector targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-http-tool`. Connects to a local oMLX server (`http://127.0.0.1:8000`, zero required config) or another port or remote host via `wasmcp install --allow-outbound`. Always sends `stream: false`, strips host file paths from `omlx_model_status`, keeps `omlx_api_key` in the host via `[config] secret_keys` and `secret-headers`, and relies on host redaction for responses, errors, and telemetry.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.4.0` (`wasmcp-http-tool`)
- **Outbound Network Allowlist:** `["127.0.0.1:8000", "localhost:8000"]` (redirects blocked via `Policy::none()`; add other local ports or remote hosts with `wasmcp install --allow-outbound <host:port>`)
- **Filesystem / State / Process:** all disabled (`process.execute = false`; risk class `L2`)
- **Limits:** `timeout_ms = 300000`, `max_memory_mb = 64`, `max_fuel = 60_000_000`, `max_output_bytes = 262144`
  - **Long timeout (`timeout_ms = 300000`, 5 minutes):** loading a large model takes about 1.4 seconds per GB and can exceed one minute, and the first `omlx_chat` call also loads the model if it is not loaded yet.
  - **Output limit (`max_output_bytes = 262144`, 256 KiB):** sized for long embedding vectors returned by `omlx_embed`.
- **Host Config (`wasmcp:config`):**
  - **Required:** none on loopback addresses (`127.0.0.1`, `localhost`, `::1`); `omlx_api_key` is required fail-closed for any non-loopback `omlx_base_url`
  - **Optional:**
    - `omlx_base_url` *(default `http://127.0.0.1:8000`; a trailing `/v1` is stripped because tool paths already include `/v1`; accepts only a plain `http://` or `https://` address without user name, query, fragment, backslash, control characters, or spaces; IPv6 hosts need brackets; any other address fails with `INVALID_CONFIG` without a request and without repeating the value)*
    - `omlx_api_key` *(Bearer token; optional on loopback, required elsewhere)*
    - `omlx_default_model` *(fallback model for `omlx_chat`, and for `omlx_embed` / `omlx_rerank` when their own key is unset)*
    - `omlx_embed_model` *(fallback model for `omlx_embed`)*
    - `omlx_rerank_model` *(fallback model for `omlx_rerank`)*
  - **Secret keys (`secret_keys`):** `omlx_api_key` (unreadable via `config.get`; checked with `config.is-set` and inserted by the host as `Authorization: Bearer ...` via `secret-headers`)
  - **Workspace-overridable keys (`workspace_overridable_keys`):** `omlx_default_model`, `omlx_embed_model`, `omlx_rerank_model` (`omlx_base_url` and `omlx_api_key` stay host-only)
  - There is no `omlx_mode` key; oMLX is a local server.

## Exported Tools

| Tool | HTTP Endpoint | Access Level | Hints | Inputs |
|---|---|---|---|---|
| `omlx_list_models` | `GET /v1/models` | `read_only` | `idempotent`, `open_world` | `{}` |
| `omlx_model_status` | `GET /v1/models/status` | `read_only` | `idempotent`, `open_world` | `{}` |
| `omlx_load_model` | `POST /v1/models/{id}/load` | `mutating` | `idempotent`, `open_world`, `supports_dry_run` | `{ "model": "<name>" }` |
| `omlx_unload_model` | `POST /v1/models/{id}/unload` | `mutating` | `idempotent`, `open_world`, `supports_dry_run` | `{ "model": "<name>" }` |
| `omlx_chat` | `POST /v1/chat/completions` | `mutating` | `open_world`, `supports_dry_run` | `{ "prompt": "<text>", "system"?: "...", "model"?: "...", "temperature"?: 0.2, "max_tokens"?: 512, "enable_thinking"?: false, "json"?: true }` |
| `omlx_embed` | `POST /v1/embeddings` | `read_only` | `idempotent`, `open_world` | `{ "texts": ["..."], "model"?: "...", "dimensions"?: 768 }` |
| `omlx_rerank` | `POST /v1/rerank` | `read_only` | `idempotent`, `open_world` | `{ "query": "<text>", "documents": ["..."], "model"?: "...", "top_n"?: 3 }` |

Notes:
- `omlx_model_status` returns selected fields only (`memory_limit`, `memory_used`, and per-model state/size/context fields) and omits host file paths.
- `omlx_load_model` and `omlx_unload_model` percent-encode `model` as one path segment and reject `.` and `..`. `omlx_unload_model` removes the model from memory while keeping its files installed. oMLX confirms the request at once and frees the memory shortly afterwards, so check the result with `omlx_model_status`. If the model is not loaded, oMLX answers with HTTP 400 (`OMLX_UPSTREAM_ERROR`, "Model not loaded").
- `omlx_chat` sends `stream: false`, maps `json: true` to `response_format: { "type": "json_object" }`, and returns `reasoning` separately if the model provides it.
- `omlx_embed` sends `encoding_format: "float"` and returns vectors in input order. One call fits about 11 vectors with 1024 dimensions into the output limit; split larger lists.
- `omlx_embed`, `omlx_rerank`, and `omlx_chat` can make oMLX load a model that is not in memory yet, also under a `read_only` profile in the case of the first two.
- Over `http://` to a remote host, the key and all texts travel unencrypted.
- `omlx_rerank` sends `return_documents: false` and returns `{ index, relevance_score }` sorted best score first.

## Build & Install

```bash
cargo build --release --manifest-path components/omlx-connect/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_omlx_connect.wasm \
  --manifest components/omlx-connect/manifest.toml
```

## Configuration Examples

### Local Server (`~/.wasmcp/config.toml`)

No `~/.wasmcp/config.toml` entry is required when oMLX runs on `http://127.0.0.1:8000` without auth and you pass `"model"` in tool calls. If your oMLX server uses an API key, store it in the encrypted host secret store first:

```bash
wasmcp secrets set omlx_api_key
```

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.omlx-connect]
omlx_base_url = "http://127.0.0.1:8000"
# Optional on loopback, required on non-loopback hosts:
omlx_api_key = "secret:omlx_api_key"
# Fallback models used when `model` is omitted from tool calls:
omlx_default_model = "qwen3-coder-30b"
omlx_embed_model = "bge-m3"
omlx_rerank_model = "bge-reranker-v2-m3"
```

### Other Local Port or Remote oMLX Server

Authorize the explicit `host:port` at install time with `--allow-outbound` (no manual manifest editing required):

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_omlx_connect.wasm \
  --manifest components/omlx-connect/manifest.toml \
  --allow-outbound omlx.internal:8000
```

Store the key with `wasmcp secrets set omlx_api_key` and configure the endpoint (`omlx_api_key` is enforced fail-closed on non-loopback hosts):

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.omlx-connect]
omlx_base_url = "https://omlx.internal:8000"
omlx_api_key = "secret:omlx_api_key"
omlx_default_model = "qwen3-coder-30b"
```

### Agent Profile Example (`~/.wasmcp/profiles/omlx-roles.toml`)

```toml
[profile.omlx_reader]
description = "Inspect models, embed, and rerank only (no chat or load/unload)"
max_access_level = "read_only"
enabled_tools = [
  "omlx_list_models",
  "omlx_model_status",
  "omlx_embed",
  "omlx_rerank",
]
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# List available models and inspect loaded models and memory use
wasmcp call omlx_list_models --input '{}'
wasmcp call omlx_model_status --input '{}'

# Preview loading or unloading a model without sending HTTP (--dry-run)
wasmcp call omlx_load_model --input '{"model":"qwen3-coder-30b"}' --dry-run
wasmcp call omlx_unload_model --input '{"model":"qwen3-coder-30b"}' --dry-run

# Load a model into memory (can take minutes for large models)
wasmcp call omlx_load_model --input '{"model":"qwen3-coder-30b"}'

# Preview a chat request without contacting oMLX (--dry-run)
wasmcp call omlx_chat \
  --input '{"model":"qwen3-coder-30b","prompt":"Explain WASI P2 in 2 sentences","temperature":0.2}' \
  --dry-run

# Live chat completion (`stream: false`)
wasmcp call omlx_chat \
  --input '{"model":"qwen3-coder-30b","system":"Be concise","prompt":"Explain WASI P2 in 2 sentences","enable_thinking":false}'

# Generate embeddings
wasmcp call omlx_embed \
  --input '{"model":"bge-m3","texts":["wasmcp runtime","WASI Preview 2"]}'

# Rerank documents by relevance
wasmcp call omlx_rerank \
  --input '{"model":"bge-reranker-v2-m3","query":"WASI sandboxing","documents":["WASI Preview 2 capabilities","Unrelated note"],"top_n":1}'
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "omlx_chat",
    "arguments": {
      "model": "qwen3-coder-30b",
      "prompt": "Return a JSON object with a short release checklist",
      "json": true
    }
  }
}
```

## Error Codes

| Code | `retryable` | Cause |
|---|---|---|
| `INVALID_INPUT` | `false` | Empty `model`, `prompt`, `query`, `texts`, or `documents`, blank list item, or `.` / `..` as model name |
| `MISSING_MODEL` | `false` | No `model` argument and no configured fallback model key |
| `INVALID_CONFIG` | `false` | `omlx_base_url` is not an accepted plain `http://` or `https://` address (rejected without a request and without repeating the value) |
| `MISSING_CONFIG` | `false` | `omlx_api_key` is not set for a non-loopback `omlx_base_url` |
| `OMLX_UPSTREAM_ERROR` | `false` | oMLX returned HTTP `4xx` (other than `429`); error answers are cut to 2048 bytes |
| `OMLX_INVALID_RESPONSE` | `false` | Non-JSON body, missing expected list or answer, unexpected schema, or mismatched embedding count |
| `OMLX_HTTP_ERROR` | `true` | Transport error, timeout, or host egress refusal |
| `OMLX_UPSTREAM_TRANSIENT` | `true` | oMLX returned HTTP `429` or `5xx`; error answers are cut to 2048 bytes |

## Deliberately Not Supported

- The oMLX admin API.
- Web search, web fetch, and MCP execution through oMLX: they would reach targets outside the component's permissions.
- Audio, streaming (`stream: false` is always sent), image input, and tool calls.
