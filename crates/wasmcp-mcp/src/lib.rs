pub mod a2a;
pub mod admin;
#[cfg(unix)]
pub mod approval_ipc;
mod auth;
mod calls;
pub mod exposure;
pub mod http;
pub mod limits;
mod modern;

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use wasmcp_dispatcher::frame::{LineRead, Overflow, read_bounded_line};
use wasmcp_dispatcher::{DispatchRequest, Dispatcher, DispatcherError};
use wasmcp_runtime::{AccessLevel, CancellationHandle};
use wasmcp_telemetry::resource_limit_event;

use crate::calls::RunningCalls;

pub use a2a::{A2aGateway, A2aGatewayConfig, ERR_A2A_TASK_NOT_FOUND};
pub use admin::{AdminConfig, AdminServer, SESSION_TOKEN_HEADER};
#[cfg(unix)]
pub use approval_ipc::ApprovalIpcServer;
pub use exposure::{Exposure, ListenerKind, check_exposure, is_loopback};
pub use http::{StreamableHttpConfig, StreamableHttpServer};
pub use limits::spawn_sweeper;

/// Maximum request body accepted by every HTTP listener (requirements §10.3, ADR 0003).
pub const MAX_REQUEST_BODY_BYTES: usize = 1024 * 1024;

/// Latest legacy MCP protocol version, offered by `initialize`; see [`modern`] for `2026-07-28`.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-11-25";

pub(crate) const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub(crate) const ERR_PARSE: i64 = -32700;
pub(crate) const ERR_INVALID_REQUEST: i64 = -32600;
pub(crate) const ERR_METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const ERR_INVALID_PARAMS: i64 = -32602;
pub(crate) const ERR_INTERNAL: i64 = -32603;
pub(crate) const ERR_SESSION_INVALID: i64 = -32002;
/// JSON-RPC server error for a full host store (`ResourceLimitError`, ADR 0011).
pub(crate) const ERR_RESOURCE_LIMIT: i64 = -32000;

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

        // Forward catalog change notifications (`notifications/tools/list_changed`) over STDIO.
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let mut tools_changed_rx = self.dispatcher.subscribe_tools_changed();
        let tx_notify = tx.clone();
        // Modern clients get no notification that they did not subscribe to (ADR 0016).
        let legacy_client = Arc::new(AtomicBool::new(false));
        let notify_allowed = Arc::clone(&legacy_client);
        let notify_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = &mut shutdown_rx => break,
                    evt = tools_changed_rx.recv() => {
                        match evt {
                            Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                if notify_allowed.load(Ordering::SeqCst) {
                                    send_frame(
                                        &tx_notify,
                                        &build_tools_list_changed_notification(),
                                    );
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });

        let mut in_flight_tasks: JoinSet<()> = JoinSet::new();
        let calls = Arc::new(RunningCalls::default());
        let max_frame_bytes = self.dispatcher.host_limits().max_frame_bytes;

        loop {
            // ADR 0011: one frame is at most `max_frame_bytes`; a longer line is answered with
            // a parse error and skipped, and the server keeps serving.
            let line = match read_bounded_line(&mut reader, max_frame_bytes, Overflow::DiscardRest)
                .await?
            {
                LineRead::Line(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                LineRead::Eof => break,
                LineRead::TooLong { .. } => {
                    self.dispatcher.telemetry().emit(&resource_limit_event(
                        "stdio",
                        max_frame_bytes,
                        "STDIO frame too large; answered with a parse error",
                    ));
                    send_frame(
                        &tx,
                        &jsonrpc_error(
                            Value::Null,
                            ERR_PARSE,
                            &format!(
                                "Parse error: frame exceeds max_frame_bytes ({max_frame_bytes})"
                            ),
                        ),
                    );
                    continue;
                }
            };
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

            let modern = modern::is_modern(method, &params);
            if modern
                && let Some(req_id) = &id
                && let Err(error) = modern::check_request(req_id, method, &params)
            {
                send_frame(&tx, &error);
                continue;
            }

            match method {
                "server/discover" => {
                    if let Some(req_id) = id {
                        send_frame(
                            &tx,
                            &jsonrpc_result(req_id, modern::build_discover_result()),
                        );
                    }
                }
                "notifications/initialized" => {
                    self.initialized.store(true, Ordering::SeqCst);
                }
                "notifications/cancelled" => {
                    if let Some(req_id) = params.get("requestId").and_then(normalize_request_id) {
                        calls.cancel(&req_id);
                    }
                }
                "initialize" => {
                    if let Some(req_id) = id {
                        let requested = params
                            .get("protocolVersion")
                            .and_then(Value::as_str)
                            .unwrap_or(DEFAULT_PROTOCOL_VERSION);
                        legacy_client.store(true, Ordering::SeqCst);
                        send_frame(
                            &tx,
                            &jsonrpc_result(req_id, build_initialize_result(requested)),
                        );
                    }
                }
                "ping" => {
                    if let Some(req_id) = id {
                        send_frame(&tx, &jsonrpc_result(req_id, json!({})));
                    }
                }
                "tools/list" => {
                    if let Some(req_id) = id {
                        let mut result = build_tools_list_result(&self.dispatcher);
                        if modern {
                            result = modern::cacheable(result);
                        }
                        send_frame(&tx, &jsonrpc_result(req_id, result));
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
                    let call_session_id =
                        requested_session_id(&params).unwrap_or_else(|| self.session_id.clone());
                    let progress_token = extract_progress_token(&params);
                    let request_key = normalize_request_id(&req_id);

                    // Registered before the next frame is read, so a cancellation that follows
                    // directly is not lost.
                    let cancel = CancellationHandle::new();
                    let running = request_key
                        .clone()
                        .map(|key| calls.register(key, cancel.clone()));

                    let dispatcher = Arc::clone(&self.dispatcher);
                    let tx_clone = tx.clone();
                    let cancelled = cancel.clone();
                    // A modern client gets nothing more for a call that it cancelled; a legacy
                    // client still gets the `CancelledError` result.
                    let send = move |frame: &Value| {
                        if !(modern && cancelled.is_cancelled()) {
                            send_frame(&tx_clone, frame);
                        }
                    };

                    // Reap finished calls so the set holds only running ones (ADR 0011).
                    while in_flight_tasks.try_join_next().is_some() {}
                    // Spawn concurrently so `notifications/cancelled` can be processed while tool runs.
                    in_flight_tasks.spawn(async move {
                        let _running = running;
                        if let Some(token) = &progress_token {
                            send(&build_progress_notification(
                                token,
                                0,
                                100,
                                &format!("invoking {name}"),
                            ));
                        }

                        let outcome = dispatcher
                            .invoke_with_cancel(
                                DispatchRequest {
                                    request_id: request_key,
                                    tool_name: name.clone(),
                                    arguments,
                                    dry_run,
                                    approval_id,
                                    trace_id: None,
                                    parent_span_id: None,
                                    session_id: Some(call_session_id),
                                },
                                cancel,
                            )
                            .await;

                        if let Some(token) = &progress_token {
                            send(&build_progress_notification(
                                token,
                                100,
                                100,
                                &format!("completed {name}"),
                            ));
                        }

                        let mut response = build_tool_call_response(req_id, outcome);
                        if modern && let Some(result) = response.get_mut("result") {
                            *result = modern::complete(result.take());
                        }
                        send(&response);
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
        let _ = shutdown_tx.send(());
        let _ = notify_task.await;
        drop(tx);
        let _ = writer_task.await;
        Ok(())
    }
}

pub(crate) fn build_initialize_result(requested: &str) -> Value {
    let negotiated = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
        requested
    } else {
        DEFAULT_PROTOCOL_VERSION
    };
    json!({
        "protocolVersion": negotiated,
        "capabilities": {
            "tools": {
                "listChanged": true
            }
        },
        "serverInfo": server_info()
    })
}

pub(crate) fn server_info() -> Value {
    json!({ "name": "wasmcp", "version": env!("CARGO_PKG_VERSION") })
}

pub(crate) fn build_tools_list_result(dispatcher: &Dispatcher) -> Value {
    let tools: Vec<Value> = dispatcher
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
                && let Ok(out_schema) = serde_json::from_str::<Value>(out_schema_raw)
                && let Some(map) = tool_obj.as_object_mut()
            {
                map.insert("outputSchema".to_owned(), out_schema);
            }
            tool_obj
        })
        .collect();
    json!({ "tools": tools })
}

pub(crate) fn build_tool_call_response(
    req_id: Value,
    outcome: Result<wasmcp_dispatcher::DispatchOutput, DispatcherError>,
) -> Value {
    match outcome {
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
    }
}

/// The session named by the client in `_meta.session_id`, if any.
pub(crate) fn requested_session_id(params: &Value) -> Option<String> {
    params
        .get("_meta")
        .and_then(|m| m.get("session_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) fn extract_progress_token(params: &Value) -> Option<Value> {
    params
        .get("_meta")
        .and_then(|m| m.get("progressToken"))
        .filter(|v| v.is_string() || v.is_number())
        .cloned()
}

pub(crate) fn build_progress_notification(
    token: &Value,
    progress: u64,
    total: u64,
    message: &str,
) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/progress",
        "params": {
            "progressToken": token,
            "progress": progress,
            "total": total,
            "message": message
        }
    })
}

pub(crate) fn build_tools_list_changed_notification() -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/tools/list_changed"
    })
}

pub(crate) fn normalize_request_id(id: &Value) -> Option<String> {
    match id {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub(crate) fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

pub(crate) fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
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

pub(crate) fn generate_session_id() -> String {
    let mut buf = [0u8; 8];
    let _ = getrandom::fill(&mut buf);
    format!("sess-{}", hex::encode(buf))
}
