use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use wasmcp_dispatcher::{DispatchRequest, Dispatcher, DispatcherError};
use wasmcp_runtime::AccessLevel;

/// Latest supported MCP protocol version advertised during negotiation.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-11-25";

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const ERR_PARSE: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;

/// Async MCP JSON-RPC 2.0 STDIO server backed by `Dispatcher`.
#[derive(Debug)]
pub struct McpServer {
    dispatcher: Arc<Dispatcher>,
    session_id: String,
    initialized: AtomicBool,
}

impl McpServer {
    /// Creates a new MCP server bound to `dispatcher` with a freshly generated session ID.
    #[must_use]
    pub fn new(dispatcher: Arc<Dispatcher>) -> Self {
        Self::with_session_id(dispatcher, generate_session_id())
    }

    /// Creates a new MCP server bound to `dispatcher` and an explicit `session_id`.
    #[must_use]
    pub fn with_session_id(dispatcher: Arc<Dispatcher>, session_id: impl Into<String>) -> Self {
        Self {
            dispatcher,
            session_id: session_id.into(),
            initialized: AtomicBool::new(false),
        }
    }

    /// Returns the active MCP server session ID propagated to tool invocations.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Returns whether `notifications/initialized` has been received.
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.initialized.load(Ordering::SeqCst)
    }

    /// Serves MCP JSON-RPC 2.0 over process `stdin` / `stdout`.
    pub async fn serve_stdio(&self) -> io::Result<()> {
        let stdin = BufReader::new(tokio::io::stdin());
        let stdout = tokio::io::stdout();
        self.serve(stdin, stdout).await
    }

    /// Serves newline-delimited compact JSON-RPC 2.0 frames over arbitrary async streams.
    pub async fn serve<R, W>(&self, mut reader: R, mut writer: W) -> io::Result<()>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();

        let writer_task = tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if writer.write_all(b"\n").await.is_err() {
                    break;
                }
                if writer.flush().await.is_err() {
                    break;
                }
            }
        });

        let mut in_flight_tasks: JoinSet<()> = JoinSet::new();
        let mut line = String::new();

        loop {
            line.clear();
            let bytes = reader.read_line(&mut line).await?;
            if bytes == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let parsed: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(err) => {
                    send_frame(
                        &tx,
                        &jsonrpc_error(Value::Null, ERR_PARSE, &format!("Parse error: {err}")),
                    );
                    continue;
                }
            };

            let Some(obj) = parsed.as_object() else {
                send_frame(
                    &tx,
                    &jsonrpc_error(
                        Value::Null,
                        ERR_INVALID_REQUEST,
                        "Invalid Request: expected JSON object",
                    ),
                );
                continue;
            };

            let id = obj.get("id").cloned();
            let is_valid_version = obj.get("jsonrpc").and_then(Value::as_str) == Some("2.0");
            let method = obj.get("method").and_then(Value::as_str);

            if !is_valid_version || method.is_none() {
                send_frame(
                    &tx,
                    &jsonrpc_error(
                        id.unwrap_or(Value::Null),
                        ERR_INVALID_REQUEST,
                        "Invalid Request: missing `jsonrpc: \"2.0\"` or `method`",
                    ),
                );
                continue;
            }

            let method = method.expect("checked above");
            let params = obj.get("params").cloned().unwrap_or(Value::Null);

            match method {
                "notifications/initialized" => {
                    self.initialized.store(true, Ordering::SeqCst);
                }
                "notifications/cancelled" => {
                    if let Some(req_id) = params.get("requestId").and_then(normalize_request_id) {
                        let _ = self.dispatcher.cancel_request(&req_id);
                    }
                }
                "initialize" => {
                    if let Some(req_id) = id {
                        let requested = params
                            .get("protocolVersion")
                            .and_then(Value::as_str)
                            .unwrap_or(DEFAULT_PROTOCOL_VERSION);
                        let negotiated = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
                            requested
                        } else {
                            DEFAULT_PROTOCOL_VERSION
                        };
                        let result = json!({
                            "protocolVersion": negotiated,
                            "capabilities": {
                                "tools": {
                                    "listChanged": false
                                }
                            },
                            "serverInfo": {
                                "name": "wasmcp",
                                "version": env!("CARGO_PKG_VERSION")
                            }
                        });
                        send_frame(&tx, &jsonrpc_result(req_id, result));
                    }
                }
                "ping" => {
                    if let Some(req_id) = id {
                        send_frame(&tx, &jsonrpc_result(req_id, json!({})));
                    }
                }
                "tools/list" => {
                    if let Some(req_id) = id {
                        let tools: Vec<Value> = self
                            .dispatcher
                            .list_tools()
                            .iter()
                            .map(|entry| {
                                let meta = &entry.metadata;
                                let input_schema: Value = serde_json::from_str(&meta.input_schema)
                                    .unwrap_or_else(|_| json!({ "type": "object" }));
                                let mut tool_obj = json!({
                                    "name": meta.name,
                                    "description": meta.description,
                                    "inputSchema": input_schema,
                                    "annotations": {
                                        "readOnlyHint": meta.access_level == AccessLevel::ReadOnly,
                                        "destructiveHint": meta.access_level == AccessLevel::Destructive,
                                        "idempotentHint": meta.idempotent,
                                        "openWorldHint": meta.open_world
                                    }
                                });
                                if let Some(out_schema_raw) = &meta.output_schema
                                    && let Ok(out_schema) =
                                        serde_json::from_str::<Value>(out_schema_raw)
                                    && let Some(map) = tool_obj.as_object_mut()
                                {
                                    map.insert("outputSchema".to_owned(), out_schema);
                                }
                                tool_obj
                            })
                            .collect();
                        send_frame(&tx, &jsonrpc_result(req_id, json!({ "tools": tools })));
                    }
                }
                "tools/call" => {
                    let Some(req_id) = id else {
                        continue;
                    };
                    let Some(name) = params
                        .get("name")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                    else {
                        send_frame(
                            &tx,
                            &jsonrpc_error(
                                req_id,
                                ERR_INVALID_PARAMS,
                                "Invalid params: `name` must be a string",
                            ),
                        );
                        continue;
                    };

                    let arguments = params
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    let dry_run = params
                        .get("_meta")
                        .and_then(|m| m.get("dry_run"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let approval_id = params
                        .get("_meta")
                        .and_then(|m| m.get("approval_id"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    let call_session_id = params
                        .get("_meta")
                        .and_then(|m| m.get("session_id"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| self.session_id.clone());
                    let request_key = normalize_request_id(&req_id);

                    let dispatcher = Arc::clone(&self.dispatcher);
                    let tx_clone = tx.clone();

                    // Spawn concurrently so `notifications/cancelled` can be processed while tool runs.
                    in_flight_tasks.spawn(async move {
                        let response = match dispatcher
                            .invoke(DispatchRequest {
                                request_id: request_key,
                                tool_name: name,
                                arguments,
                                dry_run,
                                approval_id,
                                trace_id: None,
                                parent_span_id: None,
                                session_id: Some(call_session_id),
                            })
                            .await
                        {
                            Ok(output) => {
                                let mut result = json!({
                                    "content": [{
                                        "type": "text",
                                        "text": output.text
                                    }],
                                    "isError": false
                                });
                                if let Some(structured) = output.structured_content
                                    && let Some(map) = result.as_object_mut()
                                {
                                    map.insert("structuredContent".to_owned(), structured);
                                }
                                jsonrpc_result(req_id, result)
                            }
                            Err(DispatcherError::UnknownTool(unknown)) => jsonrpc_error(
                                req_id,
                                ERR_INVALID_PARAMS,
                                &format!("Unknown tool: {unknown}"),
                            ),
                            Err(err) => {
                                let payload = err.to_structured_json().to_string();
                                jsonrpc_result(
                                    req_id,
                                    json!({
                                        "content": [{
                                            "type": "text",
                                            "text": payload
                                        }],
                                        "isError": true
                                    }),
                                )
                            }
                        };
                        send_frame(&tx_clone, &response);
                    });
                }
                other => {
                    if let Some(req_id) = id {
                        send_frame(
                            &tx,
                            &jsonrpc_error(
                                req_id,
                                ERR_METHOD_NOT_FOUND,
                                &format!("Method not found: {other}"),
                            ),
                        );
                    }
                }
            }
        }

        // Wait for all in-flight `tools/call` tasks before closing the output stream.
        while in_flight_tasks.join_next().await.is_some() {}
        drop(tx);
        let _ = writer_task.await;
        Ok(())
    }
}

fn normalize_request_id(id: &Value) -> Option<String> {
    match id {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn send_frame(tx: &mpsc::UnboundedSender<String>, value: &Value) {
    if let Ok(line) = serde_json::to_string(value) {
        let _ = tx.send(line);
    }
}

fn generate_session_id() -> String {
    let mut buf = [0u8; 8];
    let _ = getrandom::fill(&mut buf);
    format!("sess-{}", hex::encode(buf))
}
