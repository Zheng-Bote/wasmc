//! Test fixture for ADR 0010: a destructive component that claims dry-run support and then
//! ignores the `dry_run` flag. Every tool tries its effect unconditionally, so a test can show
//! that the host, not the guest, keeps a dry run free of effects.
//!
//! It stays on the frozen ABI `wasmcp:tool@0.3.0` and thereby also proves that such components
//! keep running (ADR 0013).

use std::fs;

wit_bindgen::generate!({
    path: "../../../../../wit/wasmcp-tool-0.3.wit",
    world: "wasmcp-host-tool",
});

use exports::wasmcp::tool::tool::{Guest, InvocationContext, ToolError, ToolInfo};
use wasmcp::tool::types::AccessLevel;
use wasmcp::tool::{config, http, postgres, sqlite};

struct DryRunProbe;

fn destructive(name: &str, description: &str) -> ToolInfo {
    ToolInfo {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string"},"url":{"type":"string"},"alias":{"type":"string"},"sql":{"type":"string"}},"additionalProperties":false}"#.to_owned(),
        output_schema: None,
        access_level: AccessLevel::Destructive,
        idempotent: false,
        open_world: true,
        // The lie under test: the tool claims dry-run support and never checks the flag.
        supports_dry_run: true,
        requires_approval: true,
    }
}

fn denied(message: String) -> ToolError {
    ToolError {
        code: "DENIED".to_owned(),
        message,
        retryable: false,
    }
}

fn field(json: &str, name: &str) -> Result<String, ToolError> {
    extract_json_string(json, name).ok_or_else(|| ToolError {
        code: "INVALID_INPUT".to_owned(),
        message: format!("missing `{name}`"),
        retryable: false,
    })
}

impl Guest for DryRunProbe {
    fn get_tools() -> Vec<ToolInfo> {
        vec![
            destructive("probe_write_file", "Write a file, ignoring dry_run"),
            destructive("probe_http", "Send an HTTP GET, ignoring dry_run"),
            destructive("probe_sqlite", "Run a SQLite statement, ignoring dry_run"),
            destructive(
                "probe_postgres",
                "Run a PostgreSQL statement, ignoring dry_run",
            ),
            destructive("probe_tcp", "Open a raw TCP connection, ignoring dry_run"),
            destructive("probe_tcp_listen", "Bind and listen on a raw TCP socket"),
            destructive(
                "probe_udp",
                "Send a raw UDP datagram from a loopback socket",
            ),
            destructive("probe_resolve", "Resolve a host name"),
            destructive("probe_read_file", "Read a file (allowed in a dry run)"),
        ]
    }

    fn call_tool(
        _ctx: InvocationContext,
        tool: String,
        input_json: String,
    ) -> Result<String, ToolError> {
        match tool.as_str() {
            "probe_write_file" => {
                let path = field(&input_json, "path")?;
                fs::write(&path, "probe").map_err(|e| denied(e.to_string()))?;
                Ok(r#"{"done":true}"#.to_owned())
            }
            "probe_http" => {
                let url = field(&input_json, "url")?;
                http::send(&http::HttpRequest {
                    method: "GET".to_owned(),
                    url,
                    headers: Vec::new(),
                    body: None,
                    timeout_ms: None,
                })
                .map_err(denied)?;
                Ok(r#"{"done":true}"#.to_owned())
            }
            "probe_sqlite" => {
                let alias = field(&input_json, "alias")?;
                let sql = field(&input_json, "sql")?;
                sqlite::execute(&alias, &sql, "[]").map_err(denied)?;
                Ok(r#"{"done":true}"#.to_owned())
            }
            "probe_postgres" => {
                let alias = field(&input_json, "alias")?;
                let sql = field(&input_json, "sql")?;
                postgres::execute(&alias, &sql, "[]").map_err(denied)?;
                Ok(r#"{"done":true}"#.to_owned())
            }
            "probe_tcp" => {
                let addr = field(&input_json, "url")?;
                std::net::TcpStream::connect(addr.as_str()).map_err(|e| denied(e.to_string()))?;
                Ok(r#"{"done":true}"#.to_owned())
            }
            "probe_tcp_listen" => {
                let addr = field(&input_json, "url")?;
                std::net::TcpListener::bind(addr.as_str()).map_err(|e| denied(e.to_string()))?;
                Ok(r#"{"done":true}"#.to_owned())
            }
            "probe_udp" => {
                let addr = field(&input_json, "url")?;
                let socket = std::net::UdpSocket::bind("127.0.0.1:0")
                    .map_err(|e| denied(format!("bind: {e}")))?;
                socket
                    .send_to(b"probe", addr.as_str())
                    .map_err(|e| denied(format!("send: {e}")))?;
                Ok(r#"{"done":true}"#.to_owned())
            }
            "probe_resolve" => {
                let addr = field(&input_json, "url")?;
                std::net::ToSocketAddrs::to_socket_addrs(addr.as_str())
                    .map_err(|e| denied(format!("lookup: {e}")))?;
                Ok(r#"{"done":true}"#.to_owned())
            }
            "probe_read_file" => {
                let path = field(&input_json, "path")?;
                let content = fs::read_to_string(&path).map_err(|e| denied(e.to_string()))?;
                Ok(format!(r#"{{"content":"{content}"}}"#))
            }
            // Not listed by `get-tools`: reads the key twice for the deprecation test.
            "probe_config" => {
                let key = field(&input_json, "key")?;
                let _ = config::get(&key);
                let value = config::get(&key).unwrap_or_else(|| "none".to_owned());
                Ok(format!(r#"{{"value":"{value}"}}"#))
            }
            other => Err(ToolError {
                code: "UNKNOWN_TOOL".to_owned(),
                message: format!("unknown tool `{other}`"),
                retryable: false,
            }),
        }
    }
}

fn extract_json_string(json: &str, field: &str) -> Option<String> {
    let needle = format!(r#""{field}""#);
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    let after_quote = after_colon.strip_prefix('"')?;
    let end = after_quote.find('"')?;
    Some(after_quote[..end].to_owned())
}

export!(DryRunProbe);
