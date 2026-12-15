# `claude-connect` Connector (`wasmcp_claude_connect.wasm`)

Sandboxed **Anthropic Claude API** connector targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-http-tool`. Supports both **Cloud** (`https://api.anthropic.com`, default, fail-closed `x-api-key` auth) and **Local** Anthropic-compatible servers/proxies (e.g. Ollama Anthropic-compatible API, LiteLLM proxy on `127.0.0.1` / `localhost`, optional API key on loopback), plus custom enterprise gateways via `wasmcp install --allow-outbound`. `anthropic_api_key` stays in the host via `[config] secret_keys` and `secret-headers`, responses, errors, and telemetry are redacted by the host, and HTTP `429`/`529`/`5xx` upstream responses are automatically classified as `retryable: true`.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.4.0` (`wasmcp-http-tool`)
- **Outbound Network Allowlist:** `["api.anthropic.com:443", "127.0.0.1:11434", "localhost:11434"]` (redirects blocked via `Policy::none()`; add other local ports or custom gateways with `wasmcp install --allow-outbound <host:port>`)
- **Filesystem / State / Process:** all disabled (`process.execute = false`)
- **Limits:** `timeout_ms = 30000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Host Config (`wasmcp:config`):**
  - **Required:** `anthropic_api_key` is enforced fail-closed in `cloud` mode (default) or for any non-loopback `anthropic_base_url`; optional for `local` loopback endpoints
  - **Optional:** `claude_mode` *(`"cloud"` default or `"local"`)*, `anthropic_api_key`, `anthropic_base_url` *(default `https://api.anthropic.com` in cloud, `http://127.0.0.1:11434` in local)*, `anthropic_version` *(default `2023-06-01`)*, `claude_default_model` *(default `claude-sonnet-4-20250514`)*
  - **Secret keys (`secret_keys`):** `anthropic_api_key` (unreadable via `config.get`; checked with `config.is-set` and inserted by the host as `x-api-key` via `secret-headers`)
  - **Address check (`anthropic_base_url`):** accepts only a plain `http://` or `https://` address without user name, query, fragment, backslash, control characters, or spaces; IPv6 hosts need brackets. Any other address fails with `INVALID_CONFIG` without a request and without repeating the value.
  - **Error answers:** HTTP error answers from the server (`CLAUDE_UPSTREAM_ERROR`, `CLAUDE_UPSTREAM_TRANSIENT`) are cut to 2048 bytes.

## Exported Tools

| Tool | HTTP Endpoint | Access Level | Hints | Inputs |
|---|---|---|---|---|
| `claude_list_models` | `GET /v1/models` | `read_only` | `idempotent`, `open_world` | `{}` |
| `claude_count_tokens` | `POST /v1/messages/count_tokens` | `read_only` | `idempotent`, `open_world` | `{ "prompt": "<text>", "system"?: "...", "model"?: "..." }` |
| `claude_send_message` | `POST /v1/messages` | `mutating` | `open_world`, `supports_dry_run` | `{ "prompt": "<text>", "system"?: "...", "model"?: "...", "max_tokens"?: 1024, "temperature"?: 0.2 }` |

## Build & Install

```bash
cargo build --release --manifest-path components/claude-connect/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_claude_connect.wasm \
  --manifest components/claude-connect/manifest.toml
```

## Configuration Examples

### Cloud Mode — Anthropic API (`~/.wasmcp/config.toml`)

Protect `~/.wasmcp/config.toml` with `chmod 600 ~/.wasmcp/config.toml`.

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.claude-connect]
claude_mode = "cloud"
anthropic_api_key = "sk-ant-replace-with-your-key"
# Optional overrides:
claude_default_model = "claude-sonnet-4-20250514"
anthropic_version = "2023-06-01"
```

### Local Mode — Local Anthropic-Compatible Proxy / Ollama

Loopback port `11434` (`127.0.0.1:11434`, `localhost:11434`) is allowed in the default manifest and `anthropic_api_key` is optional on loopback. When targeting another local port (such as LiteLLM on `4000`), authorize that port at install time with `--allow-outbound`:

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_claude_connect.wasm \
  --manifest components/claude-connect/manifest.toml \
  --allow-outbound 127.0.0.1:4000
```

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.claude-connect]
claude_mode = "local"
# Defaults to http://127.0.0.1:11434 when omitted; override for LiteLLM/vLLM/local proxy:
anthropic_base_url = "http://127.0.0.1:4000"
claude_default_model = "qwen3-coder:30b"
# Optional: set anthropic_api_key if your local proxy requires x-api-key
```

### Self-Hosted Enterprise Proxy / Gateway Override

Authorize the gateway `host:port` at install time with `--allow-outbound` and configure `anthropic_base_url`:

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_claude_connect.wasm \
  --manifest components/claude-connect/manifest.toml \
  --allow-outbound anthropic-proxy.internal:443
```

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.claude-connect]
claude_mode = "cloud"
anthropic_api_key = "sk-ant-replace-with-your-key"
anthropic_base_url = "https://anthropic-proxy.internal"
```

### Agent Profile Example (`~/.wasmcp/profiles/claude-budget.toml`)

```toml
[profile.claude_estimator]
description = "Allow listing models and counting tokens without spending completion tokens"
max_access_level = "read_only"
enabled_tools = ["claude_list_models", "claude_count_tokens"]
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# List available Anthropic Claude models
wasmcp call claude_list_models --input '{}'

# Count input tokens before sending a large prompt
wasmcp call claude_count_tokens \
  --input '{"prompt":"Summarize the attached incident report","system":"Be concise"}'

# Dry-run preview of a message request (no API call / zero token cost)
wasmcp call claude_send_message \
  --input '{"prompt":"Explain WASI Preview 2 in two sentences","max_tokens":256}' \
  --dry-run

# Live completion call
wasmcp call claude_send_message \
  --input '{"prompt":"Explain WASI Preview 2 in two sentences","system":"Be concise","max_tokens":256,"temperature":0.2}'
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "claude_send_message",
    "arguments": {
      "prompt": "Review this diff for security issues",
      "max_tokens": 512
    }
  }
}
```
