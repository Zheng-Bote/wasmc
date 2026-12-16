# `wasmcp` Built-in Components & Connectors

All built-in tool components, HTTP connectors, and reference components under `components/` compile to **WASI Preview 2** (`wasm32-wasip2`) and target the host-enforced WIT contracts in [`wit/`](../wit/) (`wasmcp:tool@0.4.0` for all built-in tool components; `wasmcp:agent@0.2.0` for `ref-agent`). Every component is isolated per invocation (`Fresh Store`), pinned by SHA-256 in `~/.wasmcp/registry.lock`, and declares deny-by-default capabilities in its `manifest.toml`.

---

## Component & Connector Catalog

### Core Local & Database Components (5)

| Component | README | WIT World | Capabilities | Tools | Description |
|---|---|---|---|---|---|
| `filesystem` | [`filesystem/README.md`](./filesystem/README.md) | `wasmcp-tool` | `$WORKSPACE` read/write | 3 (`read_file`, `list_directory`, `write_file`) | Sandboxed workspace filesystem access with symlink-escape protection |
| `git` | [`git/README.md`](./git/README.md) | `wasmcp-tool` | `$WORKSPACE` read-only | 3 (`git_status`, `git_log`, `git_diff`) | Pure-Rust `gitoxide` repository inspection without spawning `git` |
| `memory` | [`memory/README.md`](./memory/README.md) | `wasmcp-tool` | Isolated state (`~/.wasmcp/state/memory/`) | 6 (`get_session_id`, `list_sessions`, `load_session`, `retrieve_memory`, `save_memory`, `delete_session`) | Persistent session key-value memory with HITL-gated deletion & active-session guard |
| `sqlite` | [`sqlite/README.md`](./sqlite/README.md) | `wasmcp-sqlite-tool` | Host-enforced SQLite (`read_only` default; `--db-mode main=read_write`) | 7 (`tables`, `describe_table`, `query`, `insert`, `update`, `delete`, `execute`) | Native read-only / opt-in write SQLite via `wasmcp:sqlite` |
| `postgres` | [`postgres/README.md`](./postgres/README.md) | `wasmcp-postgres-tool` | Host-enforced PostgreSQL (`read_only` default; `--db-mode main=read_write`, local TCP + Cloud TLS) | 7 (`pg_tables`, `pg_describe_table`, `pg_query`, `pg_insert`, `pg_update`, `pg_delete`, `pg_execute`) | Native `BEGIN TRANSACTION READ ONLY` / opt-in write PostgreSQL via `wasmcp:postgres` |

> **Opt-in Database Write Rights:** Both `sqlite` and `postgres` default to `mode = "read_only"` (Deny-by-Default). Enable `INSERT`/`UPDATE`/`DELETE`/DDL explicitly at install time:
> ```bash
> wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_postgres.wasm \
>   --manifest components/postgres/manifest.toml \
>   --db-mode main=read_write
> ```

### Cloud & Local HTTP Connectors (5)

All five connectors target `world wasmcp-http-tool` (`wasmcp:tool@0.4.0`; zero filesystem, state, or subprocess privileges; redirects blocked via `Policy::none()`) and enforce **fail-closed authentication** on Cloud/non-loopback targets (the four dual-mode connectors switch via `<prefix>_mode = "local" | "cloud"`; `omlx-connect` targets a local server by default and reaches other hosts via `omlx_base_url` + `--allow-outbound`). Each connector declares its credentials in `[config] secret_keys`, checks presence with `config.is-set`, and passes them via `secret-headers` so the host inserts them after the allowlist check and redacts responses, errors, and telemetry without exposing credentials to guest memory.

| Connector | README | Default Egress Allowlist | Local & Cloud Modes | Tools | Description |
|---|---|---|---|---|---|
| `ollama-connect` | [`ollama-connect/README.md`](./ollama-connect/README.md) | `127.0.0.1:11434`, `localhost:11434`, `ollama.com:443` | `ollama_mode`: `local` (`127.0.0.1:11434`, 0-config) / `cloud` (`https://ollama.com`, Bearer) | 7 (`ollama_list_models`, `ollama_list_running`, `ollama_show_model`, `ollama_embed`, `ollama_chat`, `ollama_pull_model`, `ollama_delete_model`) | Local Ollama daemon, Ollama Cloud, or self-hosted Ollama proxy |
| `omlx-connect` | [`omlx-connect/README.md`](./omlx-connect/README.md) | `127.0.0.1:8000`, `localhost:8000` *(+ `--allow-outbound`)* | Local default (`127.0.0.1:8000`, 0-config) / remote via `omlx_base_url` (Bearer required) | 7 (`omlx_list_models`, `omlx_model_status`, `omlx_load_model`, `omlx_unload_model`, `omlx_chat`, `omlx_embed`, `omlx_rerank`) | Local oMLX OpenAI-compatible server or remote oMLX proxy |
| `claude-connect` | [`claude-connect/README.md`](./claude-connect/README.md) | `api.anthropic.com:443`, `127.0.0.1:11434`, `localhost:11434` | `claude_mode`: `cloud` (`api.anthropic.com`, `x-api-key`) / `local` (Anthropic-compat proxy / Ollama) | 3 (`claude_list_models`, `claude_count_tokens`, `claude_send_message`) | Anthropic Claude Cloud API or local Anthropic-compatible gateway |
| `openrouter-connect` | [`openrouter-connect/README.md`](./openrouter-connect/README.md) | `openrouter.ai:443`, `127.0.0.1:11434`, `localhost:11434` | `openrouter_mode`: `cloud` (`openrouter.ai/api/v1`, Bearer) / `local` (OpenAI-compat `/v1`) | 5 (`openrouter_list_models`, `openrouter_get_key_info`, `openrouter_get_generation`, `openrouter_embeddings`, `openrouter_chat`) | OpenRouter 300+ cloud models or local OpenAI-compatible server (Ollama `/v1`, LM Studio, vLLM, LiteLLM) |
| `opencode-connect` | [`opencode-connect/README.md`](./opencode-connect/README.md) | `127.0.0.1:49374`, `localhost:49374` *(+ `--allow-outbound`)* | `opencode_mode`: `local` (`127.0.0.1:49374`) / `cloud` (self-hosted HTTPS, Bearer or Basic) | 11 (`opencode_list_sessions`, `opencode_get_session`, `opencode_get_messages`, `opencode_wait_session`, `opencode_list_permissions`, `opencode_create_session`, `opencode_send_prompt`, `opencode_set_model`, `opencode_interrupt_session`, `opencode_reply_permission`, `opencode_delete_session`) | Local or remote OpenCode V2 HTTP server |

> **Non-Default Local Ports & Remote Endpoints:** Authorize another local port (`--allow-outbound 127.0.0.1:<port>`, required for any connector on a non-default local port) or a self-hosted remote `host:port` at install time without hand-editing manifests:
> ```bash
> wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_opencode_connect.wasm \
>   --manifest components/opencode-connect/manifest.toml \
>   --allow-outbound opencode.example.com:443
> ```
> Loopback wildcards (`127.0.0.1:*`, `localhost:*`, `[::1]:*`) stay valid for development manifests and `--allow-outbound`. Wildcard remote hosts (`*:443`) and non-loopback wildcard ports (`example.com:*`) are strictly rejected by `wasmcp validate`, `wasmcp sign`, and `wasmcp install` to preserve deny-by-default isolation. Egress refusals name both `host:port` and `wasmcp install --allow-outbound <host:port>`.

### Operator-Configured Program Connector (1)

| Connector | README | WIT World | Host Program | Tools | Description |
|---|---|---|---|---|---|
| `agy-connect` | [`agy-connect/README.md`](./agy-connect/README.md) | `wasmcp-tool` (`wasmcp:tool@0.4.0`) + import `wasmcp:program@0.1.0` | `[programs.agy]` in `~/.wasmcp/config.toml` (no outbound network, no config keys) | 3 (`agy_ask`, `agy_edit`, `agy_list_models`) | Runs the Antigravity CLI `agy` through the host program interface (ADR 0014). `agy_ask` is `mutating`; `agy_edit` is `mutating` and requires an approval for each call; `agy_list_models` is `read_only`. Risk class `L4`. |

> **Operator-Configured Programs:** A component declares a program and its operations in `[[permissions.process.programs]]`. The operator maps the program name to an executable path in `[programs.<name>]` of `~/.wasmcp/config.toml` and names the components that may use it. Both are required; `.wasmcp.toml` and tool arguments cannot add or change a program. `permissions.process.execute` stays refused. See [`agy-connect/README.md`](./agy-connect/README.md).

### Reference Components (2)

| Component | README | WIT World | Language | Tools | Description |
|---|---|---|---|---|---|
| `ref-agent` | [`ref-agent/README.md`](./ref-agent/README.md) | `wasmcp-agent` (`kind = "agent"`) | Rust | 1 (`triage_subagent`) | Reference local WASM `AgentTool` sub-agent component |
| `ref-ts` | [`ref-ts/README.md`](./ref-ts/README.md) | `wasmcp-tool` | TypeScript (`componentize-js`) | 2 (`ts_inspect_text`, `ts_format_note`) | Non-Rust multi-language WIT portability reference |

---

## Creating Your Own Component or Connector

### 1. Choose the Right WIT World

All WIT contracts live in [`wit/wasmcp-tool.wit`](../wit/wasmcp-tool.wit) and [`wit/wasmcp-agent.wit`](../wit/wasmcp-agent.wit):

- **`wasmcp-tool`** — Pure compute, scoped workspace filesystem, or isolated persistent state (`wasmcp:config` + `wasmcp:logging`).
- **`wasmcp-http-tool`** — Cloud/Local HTTP connectors (`wasmcp:http` host-enforced allowlist, no redirects, timeout + size caps).
- **`wasmcp-sqlite-tool`** — Database tools delegating SQL execution to host `wasmcp:sqlite`.
- **`wasmcp-postgres-tool`** — Database tools delegating SQL execution (local TCP & Cloud TLS) to host `wasmcp:postgres`.
- **`wasmcp-agent`** — Local sub-agent components (`kind = "agent"` in `manifest.toml`).
- **`wasmcp:program@0.1.0`** — Optional host import for operator-configured programs (`[[permissions.process.programs]]` in the manifest, `[programs.<name>]` in host `config.toml`); not available to agent components (ADR 0014).

### 2. Scaffold a Standalone Rust Component

Built-in components are standalone crates excluded from the root Rust workspace (so `wasm32-wasip2` targets stay decoupled from host targets):

```bash
mkdir -p components/my-connector/src
```

1. **Add `"components/my-connector"`** to `[workspace].exclude` in the root [`Cargo.toml`](../Cargo.toml).
2. **Create `components/my-connector/Cargo.toml`**:

```toml
[package]
name = "wasmcp-my-connector"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]

[dependencies]
schemars = "1"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
wasmcp-sdk = { path = "../../crates/wasmcp-sdk" }
wit-bindgen = "0.61"
```

3. **Create `components/my-connector/manifest.toml`** (Deny-by-Default):

```toml
id = "my-connector"
version = "0.1.0"
component = "wasmcp_my_connector.wasm"

[permissions.filesystem]
read = []
write = []

[permissions.network]
# Pin explicit cloud and local host:port entries (loopback wildcards such as
# "127.0.0.1:*" are valid for development manifests, not shipped connectors):
outbound = ["api.example.com:443", "127.0.0.1:8080", "localhost:8080"]

[permissions.state]
enabled = false

[permissions.process]
execute = false

[limits]
timeout_ms = 20000
max_memory_mb = 64
max_fuel = 25_000_000
max_output_bytes = 65536

[config]
required_keys = []
optional_keys = ["my_mode", "my_base_url", "my_api_key"]
secret_keys = ["my_api_key"]
```

### 3. Implement Tools with `wasmcp-sdk` (`src/lib.rs`)

Use `#[wasmcp_tool(...)]` so `get-tools()` serves as the **Single Source of Truth** for tool names, JSON Schemas (`inputSchema` / `outputSchema`), and safety hints (`access`, `idempotent`, `open_world`, `supports_dry_run`, `requires_approval`):

```rust
use serde_json::Value;
use wasmcp_sdk::{
    AccessLevel as SdkAccessLevel, BaseUrl, Deserialize, InvocationContext as SdkInvocationContext,
    JsonSchema, Serialize, ToolError as SdkToolError, ToolRegistry, shorten_error_body,
    wasmcp_tool,
};

wit_bindgen::generate!({
    path: "../../wit/wasmcp-tool.wit",
    world: "wasmcp-http-tool", // or "wasmcp-tool"
});

use exports::wasmcp::tool::tool::{Guest, InvocationContext, ToolError, ToolInfo};
use wasmcp::tool::config;
use wasmcp::tool::http::{self, HttpHeader, HttpRequest, SecretFormat, SecretHeader};
use wasmcp::tool::logging::{self, Level as LogLevel};
use wasmcp::tool::types::AccessLevel;

#[derive(Deserialize, JsonSchema)]
struct PingInput {
    /// Optional message echoed back by the target service.
    #[serde(default)]
    message: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct PingOutput {
    ok: bool,
    dry_run: bool,
    reply: Value,
}

#[wasmcp_tool(
    description = "Send a sandboxed request to MyService (supports dry-run)",
    access = "mutating",
    idempotent = false,
    open_world = true,
    supports_dry_run = true
)]
fn my_ping(ctx: &SdkInvocationContext, input: PingInput) -> Result<PingOutput, SdkToolError> {
    if ctx.dry_run {
        return Ok(PingOutput {
            ok: true,
            dry_run: true,
            reply: serde_json::json!({ "preview": input.message }),
        });
    }
    let base = config::get("my_base_url")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "https://api.example.com".to_owned());
    // Strict check: connector and host must see the same target
    let base = BaseUrl::parse("my_base_url", &base)?;
    let has_api_key = config::is_set("my_api_key");

    // Fail-closed auth on non-loopback/cloud targets
    if !has_api_key && !base.is_loopback() {
        return Err(SdkToolError::permanent("MISSING_CONFIG", "missing `my_api_key` for cloud endpoint"));
    }

    logging::log(LogLevel::Info, "my-connector GET /ping");
    let headers = vec![HttpHeader { name: "accept".into(), value: "application/json".into() }];
    let secret_headers = if has_api_key {
        vec![SecretHeader {
            name: "authorization".into(),
            secret_key: "my_api_key".into(),
            format: SecretFormat::Prefixed("Bearer ".into()),
        }]
    } else {
        Vec::new()
    };

    let resp = http::send(&HttpRequest {
        method: "GET".into(),
        url: format!("{}/ping", base.as_str()),
        headers,
        secret_headers,
        body: None,
        timeout_ms: None,
    })
    .map_err(|e| SdkToolError::retryable("MY_HTTP_ERROR", e))?;

    // The host limits only successful outputs
    let detail = format!("HTTP {}: {}", resp.status, shorten_error_body(&resp.body));
    if resp.status == 429 || resp.status >= 500 {
        return Err(SdkToolError::retryable("MY_UPSTREAM_TRANSIENT", detail));
    }
    if resp.status >= 400 {
        return Err(SdkToolError::permanent("MY_UPSTREAM_ERROR", detail));
    }

    let reply = serde_json::from_str(&resp.body)
        .map_err(|e| SdkToolError::permanent("MY_INVALID_RESPONSE", e.to_string()))?;
    Ok(PingOutput { ok: true, dry_run: false, reply })
}
```

> Wire `impl Guest for MyComponent` (`get_tools` + `call_tool` + `export!(MyComponent);`) following [`components/openrouter-connect/src/lib.rs`](./openrouter-connect/src/lib.rs) or [`components/ollama-connect/src/lib.rs`](./ollama-connect/src/lib.rs).

### 4. Security & Connector Best Practices

- **Keep secrets out of guest memory:** Declare credential keys in `[config] secret_keys`, check presence with `config::is_set`, and pass credentials in `HttpRequest.secret_headers` (`SecretFormat::Prefixed` or `SecretFormat::Basic`). Never put secrets in tool schemas or arguments; `wasmcp validate` hints if a credential-shaped key is missing from `secret_keys`.
- **Host-side redaction:** The host redacts inserted secrets from HTTP response headers, response bodies, errors, and `stderr` telemetry before they reach the component or caller. Guest-side scrubbing is unnecessary for `secret_keys`.
- **Support both Local & Cloud modes:** Declare a `<prefix>_mode` (`"local"` | `"cloud"`) key, allow zero-auth on loopback (`127.0.0.1`, `localhost`, `[::1]`) when appropriate, and fail closed with permanent `MISSING_CONFIG` on non-loopback/cloud endpoints.
- **Check addresses with `BaseUrl`:** Never compare URL prefixes yourself: `http://127.0.0.1.example.com` starts like a loopback address. `BaseUrl::parse` refuses ambiguous addresses with `INVALID_CONFIG`, and `is_loopback()` judges the parsed host. Cut error answers with `shorten_error_body`.
- **Classify errors accurately:** Return `SdkToolError::retryable(...)` for network timeouts and HTTP `429`/`5xx`; return `SdkToolError::permanent(...)` for input validation, missing config, and HTTP `4xx`.
- **Mark safety hints honestly:** Set `access = "destructive"` and `requires_approval = true` for irreversible operations (enabling host HITL confirmation) and `supports_dry_run = true` on mutating tools.

### 5. Build, Lint, Install, and Test

```bash
# Ensure wasm32-wasip2 target is installed once
rustup target add wasm32-wasip2

# Lint and build your component
cargo clippy --manifest-path components/my-connector/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components --all-targets -- -D warnings

cargo build --release --manifest-path components/my-connector/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

# Validate manifest and install (optionally authorizing a self-hosted remote host)
wasmcp validate components/my-connector/manifest.toml
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_my_connector.wasm \
  --manifest components/my-connector/manifest.toml \
  --allow-outbound my-service.internal:443

# Verify registry integrity, config keys, and execute a dry-run call
wasmcp doctor
wasmcp call my_ping --input '{"message":"hello"}' --dry-run
```

### 6. Non-Rust Components (TypeScript / Python / Go / C)

Because `wasmcp` uses **WIT** as its sole component ABI, you can author components in any language compiling to WASI Preview 2 (`wasm32-wasip2`). See [`components/ref-ts/README.md`](./ref-ts/README.md) for a complete TypeScript example built with `@bytecodealliance/componentize-js`.
