use std::fs;
use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};

wit_bindgen::generate!({
    path: "../../../../../wit/wasmcp-tool.wit",
    world: "wasmcp-http-tool",
});

/// The old config interface, imported by a component that exports the current ABI.
mod old_config {
    wit_bindgen::generate!({
        path: "../../../../../wit/wasmcp-tool-0.3.wit",
        inline: "package test:old-config; world old { import wasmcp:tool/config@0.3.0; }",
        world: "test:old-config/old",
        generate_all,
    });
}

use exports::wasmcp::tool::tool::{Guest, InvocationContext, ToolError, ToolInfo};
use wasmcp::tool::config;
use wasmcp::tool::http;
use wasmcp::tool::logging::{self, Level};
use wasmcp::tool::types::AccessLevel;

static CALL_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestTool;

impl Guest for TestTool {
    fn get_tools() -> Vec<ToolInfo> {
        #[cfg(feature = "invalid-schema")]
        let echo_schema = r#"{"type": "not-a-valid-json-schema-type"}"#.to_owned();

        #[cfg(not(feature = "invalid-schema"))]
        let echo_schema =
            r#"{"type":"object","properties":{},"additionalProperties":false}"#.to_owned();

        vec![
            ToolInfo {
                name: "bump_counter".to_owned(),
                description: "Increment an in-memory counter to test fresh-store isolation".to_owned(),
                input_schema: echo_schema,
                output_schema: Some(
                    r#"{"type":"object","properties":{"count":{"type":"integer"}},"required":["count"]}"#
                        .to_owned(),
                ),
                access_level: AccessLevel::ReadOnly,
                idempotent: false,
                open_world: false,
                supports_dry_run: false,
                requires_approval: false,
            },
            ToolInfo {
                name: "read_workspace_file".to_owned(),
                description: "Read a UTF-8 file from the sandboxed filesystem".to_owned(),
                input_schema: r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}"#.to_owned(),
                output_schema: None,
                access_level: AccessLevel::ReadOnly,
                idempotent: true,
                open_world: false,
                supports_dry_run: false,
                requires_approval: false,
            },
            ToolInfo {
                name: "write_workspace_file".to_owned(),
                description: "Write a UTF-8 file inside the sandboxed filesystem".to_owned(),
                input_schema: r#"{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"],"additionalProperties":false}"#.to_owned(),
                output_schema: None,
                access_level: AccessLevel::Mutating,
                idempotent: true,
                open_world: false,
                supports_dry_run: true,
                requires_approval: false,
            },
            ToolInfo {
                name: "read_config".to_owned(),
                description: "Read a scoped host config key via wasmcp:config/get".to_owned(),
                input_schema: r#"{"type":"object","properties":{"key":{"type":"string"}},"required":["key"],"additionalProperties":false}"#.to_owned(),
                output_schema: None,
                access_level: AccessLevel::ReadOnly,
                idempotent: true,
                open_world: false,
                supports_dry_run: false,
                requires_approval: false,
            },
            ToolInfo {
                name: "emit_log".to_owned(),
                description: "Emit a guest log message via wasmcp:logging/log".to_owned(),
                input_schema: r#"{"type":"object","properties":{"message":{"type":"string"}},"required":["message"],"additionalProperties":false}"#.to_owned(),
                output_schema: None,
                access_level: AccessLevel::ReadOnly,
                idempotent: true,
                open_world: false,
                supports_dry_run: false,
                requires_approval: false,
            },
            ToolInfo {
                name: "spin_forever".to_owned(),
                description: "Infinite CPU loop to test fuel, timeout, and cancellation guardrails".to_owned(),
                input_schema: r#"{"type":"object","properties":{},"additionalProperties":false}"#.to_owned(),
                output_schema: None,
                access_level: AccessLevel::ReadOnly,
                idempotent: true,
                open_world: false,
                supports_dry_run: false,
                requires_approval: false,
            },
            ToolInfo {
                name: "allocate_memory".to_owned(),
                description: "Allocate linear memory to test memory limit enforcement".to_owned(),
                input_schema: r#"{"type":"object","properties":{"megabytes":{"type":"integer"}},"required":["megabytes"],"additionalProperties":false}"#.to_owned(),
                output_schema: None,
                access_level: AccessLevel::ReadOnly,
                idempotent: true,
                open_world: false,
                supports_dry_run: false,
                requires_approval: false,
            },
            ToolInfo {
                name: "trigger_panic".to_owned(),
                description: "Intentionally panic inside the guest to test trap containment".to_owned(),
                input_schema: r#"{"type":"object","properties":{},"additionalProperties":false}"#.to_owned(),
                output_schema: None,
                access_level: AccessLevel::ReadOnly,
                idempotent: true,
                open_world: false,
                supports_dry_run: false,
                requires_approval: false,
            },
            ToolInfo {
                name: "fail_domain".to_owned(),
                description: "Return a structured domain tool-error with configurable retryable flag".to_owned(),
                input_schema: r#"{"type":"object","properties":{"retryable":{"type":"boolean"},"code":{"type":"string"}},"required":["retryable"],"additionalProperties":false}"#.to_owned(),
                output_schema: None,
                access_level: AccessLevel::Destructive,
                idempotent: false,
                open_world: true,
                supports_dry_run: false,
                requires_approval: true,
            },
        ]
    }

    fn call_tool(
        _ctx: InvocationContext,
        tool: String,
        input_json: String,
    ) -> Result<String, ToolError> {
        match tool.as_str() {
            "bump_counter" => {
                let next = CALL_COUNTER.fetch_add(1, Ordering::SeqCst) + 1;
                Ok(format!(r#"{{"count":{next}}}"#))
            }
            "read_workspace_file" => {
                let path = extract_json_string(&input_json, "path").ok_or_else(|| ToolError {
                    code: "INVALID_INPUT".to_owned(),
                    message: "missing `path`".to_owned(),
                    retryable: false,
                })?;
                match fs::read_to_string(&path) {
                    Ok(content) => Ok(format!(r#"{{"content":"{}"}}"#, escape_json(&content))),
                    Err(e) => Err(ToolError {
                        code: "FS_DENIED".to_owned(),
                        message: e.to_string(),
                        retryable: false,
                    }),
                }
            }
            "write_workspace_file" => {
                let path = extract_json_string(&input_json, "path").ok_or_else(|| ToolError {
                    code: "INVALID_INPUT".to_owned(),
                    message: "missing `path`".to_owned(),
                    retryable: false,
                })?;
                let content =
                    extract_json_string(&input_json, "content").ok_or_else(|| ToolError {
                        code: "INVALID_INPUT".to_owned(),
                        message: "missing `content`".to_owned(),
                        retryable: false,
                    })?;
                match fs::write(&path, content) {
                    Ok(()) => Ok(r#"{"written":true}"#.to_owned()),
                    Err(e) => Err(ToolError {
                        code: "FS_DENIED".to_owned(),
                        message: e.to_string(),
                        retryable: false,
                    }),
                }
            }
            "read_config" => {
                let key = extract_json_string(&input_json, "key").ok_or_else(|| ToolError {
                    code: "INVALID_INPUT".to_owned(),
                    message: "missing `key`".to_owned(),
                    retryable: false,
                })?;
                match config::get(&key) {
                    Some(val) => Ok(format!(r#"{{"value":"{}"}}"#, escape_json(&val))),
                    None => Ok(r#"{"value":null}"#.to_owned()),
                }
            }
            "emit_log" => {
                let message = extract_json_string(&input_json, "message")
                    .unwrap_or_else(|| "empty".to_owned());
                logging::log(Level::Info, &message);
                Ok(r#"{"logged":true}"#.to_owned())
            }
            "spin_forever" => {
                let mut acc: u64 = 0;
                loop {
                    acc = black_box(acc.wrapping_add(1));
                }
            }
            "allocate_memory" => {
                let mb = extract_json_u64(&input_json, "megabytes").unwrap_or(16) as usize;
                let bytes = mb.saturating_mul(1024 * 1024);
                let mut buf = vec![0u8; bytes];
                for chunk in buf.chunks_mut(4096) {
                    chunk[0] = 0xAA;
                }
                let checksum = black_box(buf.len());
                Ok(format!(r#"{{"allocated":{checksum}}}"#))
            }
            "trigger_panic" => {
                panic!("intentional guest panic for containment test");
            }
            "fail_domain" => {
                let retryable = input_json.contains("true");
                // A careless component that puts a config value into its error.
                let leaked = extract_json_string(&input_json, "leak_key")
                    .and_then(|key| config::get(&key))
                    .map(|value| format!(" for {value}"))
                    .unwrap_or_default();
                // A component may choose any error code, also one the host uses itself.
                let code =
                    extract_json_string(&input_json, "code").unwrap_or_else(|| "E_DOMAIN".to_owned());
                Err(ToolError {
                    code,
                    message: format!("simulated domain failure{leaked}"),
                    retryable,
                })
            }
            // Not listed by `get-tools`: they exist only for tests that call the engine directly.
            "read_old_config" => {
                let key = extract_json_string(&input_json, "key").unwrap_or_default();
                let value = old_config::wasmcp::tool::config::get(&key);
                Ok(format!(r#"{{"readable":{}}}"#, value.is_some()))
            }
            "config_is_set" => {
                let key = extract_json_string(&input_json, "key").unwrap_or_default();
                Ok(format!(r#"{{"set":{}}}"#, config::is_set(&key)))
            }
            "send_secret" => {
                let field = |name| extract_json_string(&input_json, name);
                let format = match field("username") {
                    Some(username) => http::SecretFormat::Basic(username),
                    None => http::SecretFormat::Prefixed("Bearer ".to_owned()),
                };
                http::send(&http::HttpRequest {
                    method: "GET".to_owned(),
                    url: field("url").unwrap_or_default(),
                    headers: Vec::new(),
                    secret_headers: vec![http::SecretHeader {
                        name: "authorization".to_owned(),
                        secret_key: field("key").unwrap_or_default(),
                        format,
                    }],
                    body: None,
                    timeout_ms: None,
                })
                .map(|resp| resp.body)
                .map_err(|message| ToolError {
                    code: "E_HTTP".to_owned(),
                    message,
                    retryable: false,
                })
            }
            other => Err(ToolError {
                code: "UNKNOWN_TOOL".to_owned(),
                message: format!("unknown tool `{other}`"),
                retryable: false,
            }),
        }
    }
}

export!(TestTool);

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

fn extract_json_u64(json: &str, field: &str) -> Option<u64> {
    let needle = format!(r#""{field}""#);
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let digits: String = rest[colon + 1..]
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

fn escape_json(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}
