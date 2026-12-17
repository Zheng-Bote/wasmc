//! Starting several child processes at once must not hang (issue #125).
#![cfg(unix)]

use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use tokio::sync::Barrier;
use tokio::task::JoinSet;
use wasmcp_dispatcher::{HostConfigFile, LegacyStdioClient, LegacyStdioServerConfig};
use wasmcp_telemetry::BufferSink;

/// Knows only the older protocol, and lives until its input ends.
const SERVER: &str = r#"
while read -r line; do
  id=${line##*\"id\":}; id=${id%%[,\}]*}
  case "$line" in
    *'"initialize"'*) [ "$DELAY" = 0 ] || sleep "$DELAY"; echo '{"jsonrpc":"2.0","id":'$id',"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"s","version":"1"}}}' ;;
    *'"tools/list"'*) echo '{"jsonrpc":"2.0","id":'$id',"result":{"tools":[{"name":"t","inputSchema":{"type":"object"}}]}}' ;;
    *'"id"'*) echo '{"jsonrpc":"2.0","id":'$id',"error":{"code":-32601,"message":"unknown"}}' ;;
  esac
done
"#;

fn server(delay: &str) -> LegacyStdioServerConfig {
    // Without a path, as most servers are configured: only then does the standard library wait
    // on a pipe that another process can inherit.
    let config = "[legacy_stdio.s]\ncommand = \"sh\"\ndiscovery_timeout_ms = 20000";
    let mut config = HostConfigFile::parse_toml(config).expect("config");
    let mut server = config.legacy_stdio.remove("s").expect("server");
    server.args = vec!["-c".to_owned(), SERVER.to_owned()];
    server.env = BTreeMap::from([("DELAY".to_owned(), delay.to_owned())]);
    server
}

/// Starts `servers` servers at the same moment, `rounds` times; all of a round stay alive until
/// the last one is ready. Reports every round.
fn start(servers: usize, rounds: usize, delay: &str, report: &mpsc::Sender<usize>) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(servers)
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        for round in 0..rounds {
            let barrier = Arc::new(Barrier::new(servers));
            let mut set = JoinSet::new();
            for i in 0..servers {
                let (barrier, config) = (Arc::clone(&barrier), server(delay));
                set.spawn(async move {
                    barrier.wait().await;
                    let sink = Arc::new(BufferSink::new());
                    LegacyStdioClient::spawn_and_discover(format!("s{i}"), config, sink).await
                });
            }
            for result in set.join_all().await {
                let (_client, tools) = result.expect("discovery");
                assert_eq!(tools.len(), 1);
            }
            report.send(round).expect("report");
        }
    });
}

// parallel-spawn-hang AC-1: many STDIO servers start at the same moment, again and again, without a hang
#[test]
fn test_many_servers_start_at_once() {
    const ROUNDS: usize = 600;
    let (report, rounds) = mpsc::channel();
    // A hanging start blocks its thread for good, so the time limit is checked from this one.
    std::thread::spawn(move || start(8, ROUNDS, "0", &report));
    for round in 0..ROUNDS {
        assert_eq!(rounds.recv_timeout(Duration::from_secs(30)), Ok(round));
    }
}

// parallel-spawn-hang AC-3: only the start is serialized, not the discovery
#[test]
fn test_discovery_stays_parallel() {
    let (report, rounds) = mpsc::channel();
    let begin = Instant::now();
    std::thread::spawn(move || start(8, 1, "3", &report));
    assert_eq!(rounds.recv_timeout(Duration::from_secs(60)), Ok(0));
    // One after another would take at least 24 seconds.
    let elapsed = begin.elapsed();
    assert!(elapsed < Duration::from_secs(15), "{elapsed:?}");
}
