//! `wasmcp approvals list | confirm <id> | reject <id>`: the operator side of the local
//! out-of-band approval channel (ADR 0008, ADR 0009).

use std::path::Path;

use clap::Subcommand;

/// Operator decisions on pending HITL approvals of running `wasmcp serve` processes.
#[derive(Debug, Subcommand)]
pub enum ApprovalsCommand {
    /// List the pending approvals of every running server.
    List {
        /// Print a JSON array (each entry carries the server `pid`).
        #[arg(long)]
        json: bool,
    },
    /// Confirm a pending approval; the agent may then retry the call with its `approval_id`.
    Confirm {
        /// The `approval_id` from the `ApprovalRequiredError`.
        approval_id: String,
    },
    /// Reject a pending or confirmed approval; the agent's next call with it fails.
    Reject {
        /// The `approval_id` from the `ApprovalRequiredError`.
        approval_id: String,
    },
}

#[cfg(not(unix))]
pub async fn run(_registry_root: &Path, _command: ApprovalsCommand) -> Result<(), String> {
    Err("the local approval channel needs Unix domain sockets; on this platform decide approvals through the Admin API (`wasmcp serve --admin-port …`, `POST /approvals/{id}/confirm|reject`)".to_owned())
}

#[cfg(unix)]
pub async fn run(registry_root: &Path, command: ApprovalsCommand) -> Result<(), String> {
    use wasmcp_mcp::approval_ipc::IpcRequest;
    use wasmcp_policy::ApprovalDecision;

    match command {
        ApprovalsCommand::List { json } => list(registry_root, json).await,
        ApprovalsCommand::Confirm { approval_id } => {
            decide(
                registry_root,
                IpcRequest::decide(ApprovalDecision::Confirm, &approval_id),
                "confirmed",
            )
            .await
        }
        ApprovalsCommand::Reject { approval_id } => {
            decide(
                registry_root,
                IpcRequest::decide(ApprovalDecision::Reject, &approval_id),
                "rejected",
            )
            .await
        }
    }
}

#[cfg(unix)]
fn report_skipped(scan: &wasmcp_mcp::approval_ipc::client::Scan) {
    for reason in &scan.skipped {
        eprintln!("wasmcp: skipped approval socket {reason}");
    }
}

#[cfg(unix)]
fn describe(err: &wasmcp_mcp::approval_ipc::client::ReplyError) -> String {
    use wasmcp_mcp::approval_ipc::client::ReplyError;
    match err {
        ReplyError::Stale => "server is gone (stale socket)".to_owned(),
        ReplyError::ForeignServer(uid) => format!("socket served by foreign uid {uid}; ignored"),
        ReplyError::Io(e) => format!("I/O error: {e}"),
        ReplyError::Protocol(e) => format!("protocol error: {e}"),
    }
}

#[cfg(unix)]
async fn list(registry_root: &Path, json: bool) -> Result<(), String> {
    use wasmcp_mcp::approval_ipc::{IpcRequest, client};

    let scan = client::query_all(registry_root, &IpcRequest::list()).await?;
    report_skipped(&scan);
    let mut rows = Vec::new();
    let mut failures = 0usize;
    let mut live = 0usize;
    for reply in scan.live() {
        live += 1;
        match &reply.result {
            Ok(resp) if resp.ok => {
                for entry in resp.pending.iter().flatten() {
                    rows.push((reply.pid, entry.clone()));
                }
            }
            Ok(resp) => {
                failures += 1;
                eprintln!(
                    "wasmcp: server pid {} cannot list approvals: {}",
                    reply.pid,
                    resp.error.as_deref().unwrap_or("unknown error")
                );
            }
            Err(e) => {
                failures += 1;
                eprintln!("wasmcp: server pid {}: {}", reply.pid, describe(e));
            }
        }
    }

    if json {
        let out: Vec<serde_json::Value> = rows
            .iter()
            .map(|(pid, entry)| {
                let mut v = serde_json::to_value(entry).unwrap_or(serde_json::Value::Null);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("pid".to_owned(), serde_json::Value::from(*pid));
                }
                v
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&out)
                .map_err(|e| format!("cannot render approvals as JSON: {e}"))?
        );
    } else if live == 0 {
        println!("no running wasmcp server with an approval channel");
    } else if rows.is_empty() && failures == 0 {
        println!("no pending approvals ({live} server(s))");
    } else {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        println!(
            "{:<8} {:<64} {:<9} {:<7} {:<24} {:<14} {:>10}  REASON",
            "PID", "APPROVAL_ID", "STATE", "MODE", "TOOL", "PROFILE", "EXPIRES_IN"
        );
        for (pid, entry) in &rows {
            let c = &entry.challenge;
            let state = serde_json::to_value(entry.state)
                .ok()
                .and_then(|v| v.as_str().map(ToOwned::to_owned))
                .unwrap_or_default();
            println!(
                "{:<8} {:<64} {:<9} {:<7} {:<24} {:<14} {:>9}s  {}",
                pid,
                c.approval_id,
                state,
                if c.dry_run { "dry-run" } else { "real" },
                c.tool,
                c.agent_profile.as_deref().unwrap_or("-"),
                c.expires_at_unix.saturating_sub(now),
                c.reason
            );
            println!("         input: {}", c.canonical_input_json);
        }
    }
    if failures > 0 {
        return Err(format!(
            "{failures} server(s) could not list their approvals; the list above is incomplete"
        ));
    }
    Ok(())
}

#[cfg(unix)]
async fn decide(
    registry_root: &Path,
    request: wasmcp_mcp::approval_ipc::IpcRequest,
    done: &str,
) -> Result<(), String> {
    use wasmcp_mcp::approval_ipc::{IpcErrorCode, client};

    let approval_id = request.approval_id.clone().unwrap_or_default();
    let scan = client::query_all(registry_root, &request).await?;
    report_skipped(&scan);
    let mut live = 0usize;
    let mut refusal: Option<String> = None;
    let mut io_errors = Vec::new();
    for reply in scan.live() {
        live += 1;
        match &reply.result {
            Ok(resp) if resp.ok => {
                println!("{done} {approval_id} (server pid {})", reply.pid);
                return Ok(());
            }
            Ok(resp) if resp.code == Some(IpcErrorCode::Unknown) => {}
            Ok(resp) => {
                refusal.get_or_insert_with(|| {
                    format!(
                        "server pid {} refused: {}",
                        reply.pid,
                        resp.error.as_deref().unwrap_or("unknown error")
                    )
                });
            }
            Err(e) => io_errors.push(format!("server pid {}: {}", reply.pid, describe(e))),
        }
    }
    for e in &io_errors {
        eprintln!("wasmcp: {e}");
    }
    if let Some(refusal) = refusal {
        return Err(refusal);
    }
    if live == 0 {
        return Err("no running wasmcp server with an approval channel".to_owned());
    }
    if !io_errors.is_empty() {
        return Err(format!(
            "approval_id `{approval_id}` was not accepted; {} of {live} server(s) could not be asked",
            io_errors.len()
        ));
    }
    Err(format!(
        "approval_id `{approval_id}` is unknown on all {live} running server(s) (expired, already consumed, or never issued)"
    ))
}
