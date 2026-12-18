//! A STDIO server that stops reading its input must not hang a call (issue #122).
#![cfg(unix)]

use std::future::Future;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wasmcp_dispatcher::{HostConfigFile, LegacyStdioClient, LegacyStdioServerConfig};
use wasmcp_runtime::{CancellationHandle, RuntimeError};
use wasmcp_telemetry::BufferSink;

/// Answers discovery, then stops reading its input without closing it.
const DEAF_SERVER: &str = r#"
while read -r line; do
  id=${line##*\"id\":}; id=${id%%[,\}]*}
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":'$id',"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"s","version":"1"}}}' ;;
    *'"tools/list"'*) echo '{"jsonrpc":"2.0","id":'$id',"result":{"tools":[{"name":"t","inputSchema":{"type":"object"}}]}}'; exec sleep 600 ;;
    *'"id"'*) echo '{"jsonrpc":"2.0","id":'$id',"error":{"code":-32601,"message":"unknown"}}' ;;
  esac
done
"#;

fn deaf_server(call_timeout_ms: u64) -> LegacyStdioServerConfig {
    let config = format!("[legacy_stdio.s]\ncommand = \"sh\"\ncall_timeout_ms = {call_timeout_ms}");
    let mut config = HostConfigFile::parse_toml(&config).expect("config");
    let mut server = config.legacy_stdio.remove("s").expect("server");
    server.args = vec!["-c".to_owned(), DEAF_SERVER.to_owned()];
    server
}

async fn start(call_timeout_ms: u64) -> Arc<LegacyStdioClient> {
    let sink = Arc::new(BufferSink::new());
    let (client, tools) =
        LegacyStdioClient::spawn_and_discover("s".to_owned(), deaf_server(call_timeout_ms), sink)
            .await
            .expect("discovery");
    assert_eq!(tools.len(), 1);
    client
}

/// Runs `fut` on a thread of its own: a write that blocks for good would hang the test, so the
/// time limit is checked from this thread.
fn within<T: Send + 'static>(limit: Duration, fut: impl Future<Output = T> + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let _ = tx.send(runtime.block_on(fut));
    });
    rx.recv_timeout(limit).expect("the call hung")
}

fn args(bytes: usize) -> Value {
    json!({ "text": "x".repeat(bytes) })
}

fn assert_terminated(result: Result<impl std::fmt::Debug, RuntimeError>) {
    match result {
        Err(RuntimeError::Invocation {
            code, retryable, ..
        }) => {
            assert_eq!(code, "LEGACY_PROCESS_TERMINATED");
            assert!(!retryable);
        }
        other => panic!("expected LEGACY_PROCESS_TERMINATED, got {other:?}"),
    }
}

// stdio-write-timeout AC-1: a request larger than the pipe buffer ends after call_timeout_ms with a timeout error
// stdio-write-timeout AC-4: the interrupted write terminates the bridge, and the next call fails at once with a clear error
#[test]
fn test_large_request_times_out_and_terminates_the_bridge() {
    within(Duration::from_secs(20), async {
        let client = start(300).await;
        let begin = Instant::now();
        let result = client
            .call_tool("t", &args(1 << 20), &CancellationHandle::new())
            .await;
        let elapsed = begin.elapsed();
        assert!(
            matches!(result, Err(RuntimeError::Timeout { timeout_ms: 300 })),
            "{result:?}"
        );
        assert!(elapsed >= Duration::from_millis(300), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");

        let begin = Instant::now();
        assert_terminated(
            client
                .call_tool("t", &args(10), &CancellationHandle::new())
                .await,
        );
        assert!(begin.elapsed() < Duration::from_millis(1500));
    });
}

// stdio-write-timeout AC-2: cancelling a call whose write blocks ends it at once
#[test]
fn test_cancel_ends_a_blocked_write() {
    within(Duration::from_secs(20), async {
        let client = start(60_000).await;
        let cancel = CancellationHandle::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            trigger.cancel();
        });
        let begin = Instant::now();
        let result = client.call_tool("t", &args(1 << 20), &cancel).await;
        let elapsed = begin.elapsed();
        assert!(
            matches!(result, Err(RuntimeError::Cancelled(_))),
            "{result:?}"
        );
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    });
}

// stdio-write-timeout AC-1: a call that waits for the write of another call ends after its own call_timeout_ms
#[test]
fn test_queued_call_ends_on_time() {
    within(Duration::from_secs(20), async {
        let client = start(400).await;
        let blocked = Arc::clone(&client);
        let first = tokio::spawn(async move {
            blocked
                .call_tool("t", &args(1 << 20), &CancellationHandle::new())
                .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let begin = Instant::now();
        let second = client
            .call_tool("t", &args(10), &CancellationHandle::new())
            .await;
        let elapsed = begin.elapsed();
        // The first call terminates the bridge when its write is interrupted, while the second
        // still waits for stdin; it must not reach the server behind half a frame.
        if !matches!(second, Err(RuntimeError::Timeout { .. })) {
            assert_terminated(second);
        }
        assert!(elapsed < Duration::from_millis(400 + 1500), "{elapsed:?}");
        let first = first.await.expect("first call");
        assert!(
            matches!(first, Err(RuntimeError::Timeout { .. })),
            "{first:?}"
        );
    });
}

// stdio-write-timeout AC-3: with the pipe filling up, notifications/cancelled never delays a timed-out or cancelled result by more than 500 ms
#[test]
fn test_notification_never_delays_the_result() {
    within(Duration::from_secs(60), async {
        let client = start(100).await;
        // Requests stay above PIPE_BUF (4096 bytes on Linux), so a write into a nearly full
        // pipe can end in the middle of a frame instead of not starting at all. 40 calls write
        // more than 1 MiB, the largest default pipe (Linux with 64 KiB pages). Every other call
        // is cancelled after the request went out whole. The unit tests in legacy_stdio.rs
        // check a notification that cannot be written.
        for i in 0..40 {
            let cancel = CancellationHandle::new();
            if i % 2 == 1 {
                let trigger = cancel.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    trigger.cancel();
                });
            }
            let begin = Instant::now();
            let result = client.call_tool("t", &args(40_000 + i), &cancel).await;
            let elapsed = begin.elapsed();
            assert!(
                elapsed < Duration::from_millis(100 + 500 + 1500),
                "{elapsed:?}"
            );
            match result {
                Err(RuntimeError::Timeout { .. } | RuntimeError::Cancelled(_)) => {}
                other => {
                    assert_terminated(other);
                    return;
                }
            }
        }
        panic!("the pipe never filled up");
    });
}

// stdio-write-timeout AC-5: changelog and arc42 describe the behaviour
#[test]
fn test_docs_describe_the_behaviour() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (file, text) in [
        ("CHANGELOG.md", "LEGACY_PROCESS_TERMINATED"),
        ("docs/arc42.md", "LEGACY_PROCESS_TERMINATED"),
    ] {
        let content = std::fs::read_to_string(root.join(file)).expect(file);
        assert!(content.contains(text), "{file}");
    }
}
