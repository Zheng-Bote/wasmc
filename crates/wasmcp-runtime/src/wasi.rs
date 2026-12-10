use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder};

use crate::error::RuntimeError;
use crate::manifest::Permissions;

/// Builds a deny-by-default WASI Preview 2 context for zero-capability install inspection.
#[must_use]
pub fn build_zero_capability_wasi_ctx() -> WasiCtx {
    WasiCtxBuilder::new().build()
}

/// Builds a deny-by-default WASI Preview 2 context populated strictly with manifest-granted
/// scoped capabilities. Never inherits host stdio, environment variables, CLI args, or network.
pub fn build_scoped_wasi_ctx(
    permissions: &Permissions,
    workspace_dir: Option<&Path>,
    state_dir: Option<&Path>,
) -> Result<WasiCtx, RuntimeError> {
    if permissions.process.execute {
        return Err(RuntimeError::Permission(
            "process execution capability is denied in MVP".to_owned(),
        ));
    }

    let mut builder = WasiCtxBuilder::new();

    // Merge read and write directory preopens so a directory granted both read & write
    // is preopened once with full permissions (write implies read+write on that path).
    let mut mount_perms: BTreeMap<String, (PathBuf, bool)> = BTreeMap::new();

    for raw in &permissions.filesystem.read {
        let (host_path, guest_path) = resolve_scoped_path(raw, workspace_dir)?;
        mount_perms.entry(guest_path).or_insert((host_path, false));
    }

    for raw in &permissions.filesystem.write {
        let (host_path, guest_path) = resolve_scoped_path(raw, workspace_dir)?;
        mount_perms.insert(guest_path, (host_path, true));
    }

    for (guest_path, (host_path, writable)) in mount_perms {
        let perms = if writable {
            FsPerms::ReadWrite
        } else {
            FsPerms::ReadOnly
        };
        builder
            .preopened_dir(&host_path, &guest_path, perms)
            .map_err(|e| {
                RuntimeError::Permission(format!(
                    "failed to preopen directory `{}` as `{guest_path}`: {e}",
                    host_path.display()
                ))
            })?;
    }

    if permissions.state.enabled {
        let Some(state_root) = state_dir else {
            return Err(RuntimeError::Permission(
                "component requires state directory, but no state root was provided".to_owned(),
            ));
        };
        std::fs::create_dir_all(state_root)?;
        let canonical_state = std::fs::canonicalize(state_root)?;
        builder
            .preopened_dir(canonical_state, "/state", FsPerms::ReadWrite)
            .map_err(|e| {
                RuntimeError::Permission(format!("failed to preopen state directory: {e}"))
            })?;
    }

    if !permissions.network.outbound.is_empty() {
        let allowlist = parse_outbound_allowlist(&permissions.network.outbound)?;
        builder.socket_addr_check(move |addr: SocketAddr, _use| {
            let allowed = is_socket_addr_allowed(&allowlist, addr);
            Box::pin(async move { allowed })
        });
    }

    Ok(builder.build())
}

/// Resolves a manifest filesystem path (supporting `$WORKSPACE` and `$WORKSPACE/<subdir>`)
/// and verifies canonical containment inside the bound workspace root.
pub fn resolve_scoped_path(
    raw: &str,
    workspace_dir: Option<&Path>,
) -> Result<(PathBuf, String), RuntimeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RuntimeError::Permission(
            "filesystem capability path must not be empty".to_owned(),
        ));
    }

    let Some(suffix) = trimmed.strip_prefix("$WORKSPACE") else {
        return Err(RuntimeError::Permission(format!(
            "filesystem capability `{trimmed}` must be scoped under `$WORKSPACE`"
        )));
    };

    let Some(workspace_root) = workspace_dir else {
        return Err(RuntimeError::Permission(format!(
            "filesystem capability `{trimmed}` requires `--workspace` to be configured"
        )));
    };

    let canonical_root = std::fs::canonicalize(workspace_root).map_err(|e| {
        RuntimeError::Permission(format!(
            "workspace root `{}` is invalid: {e}",
            workspace_root.display()
        ))
    })?;

    if suffix.is_empty() {
        return Ok((canonical_root, "/workspace".to_owned()));
    }

    let Some(rel) = suffix.strip_prefix('/') else {
        return Err(RuntimeError::Permission(format!(
            "invalid `$WORKSPACE` path `{trimmed}`"
        )));
    };

    let candidate = canonical_root.join(rel);
    let canonical_target = std::fs::canonicalize(&candidate).map_err(|e| {
        RuntimeError::Permission(format!(
            "scoped path `{}` cannot be resolved: {e}",
            candidate.display()
        ))
    })?;

    if !canonical_target.starts_with(&canonical_root) {
        return Err(RuntimeError::Permission(format!(
            "scoped path `{trimmed}` escapes workspace root"
        )));
    }

    let relative_canonical = canonical_target
        .strip_prefix(&canonical_root)
        .map_err(|_| RuntimeError::Permission("path escape detected".to_owned()))?;
    let guest_path = if relative_canonical.as_os_str().is_empty() {
        "/workspace".to_owned()
    } else {
        format!("/workspace/{}", relative_canonical.to_string_lossy())
    };

    Ok((canonical_target, guest_path))
}

/// Parsed `host:port` entry from `permissions.network.outbound`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundAllowEntry {
    pub host: String,
    pub port: u16,
}

/// Validates and parses `host:port` entries from `permissions.network.outbound`.
pub fn parse_outbound_allowlist(raw: &[String]) -> Result<Vec<OutboundAllowEntry>, RuntimeError> {
    let mut entries = Vec::with_capacity(raw.len());
    for item in raw {
        let Some((host, port_str)) = item.rsplit_once(':') else {
            return Err(RuntimeError::Manifest(format!(
                "invalid outbound network entry `{item}`: expected `host:port`"
            )));
        };
        let port: u16 = port_str.parse().map_err(|_| {
            RuntimeError::Manifest(format!("invalid port in outbound network entry `{item}`"))
        })?;
        let host = host.trim().trim_start_matches('[').trim_end_matches(']');
        if host.is_empty() || port == 0 {
            return Err(RuntimeError::Manifest(format!(
                "invalid outbound network entry `{item}`"
            )));
        }
        entries.push(OutboundAllowEntry {
            host: host.to_ascii_lowercase(),
            port,
        });
    }
    Ok(entries)
}

/// Checks whether a target `SocketAddr` is permitted by an outbound allowlist.
#[must_use]
pub fn is_socket_addr_allowed(allowlist: &[OutboundAllowEntry], addr: SocketAddr) -> bool {
    let ip_str = addr.ip().to_string();
    let port = addr.port();
    allowlist.iter().any(|entry| {
        entry.port == port
            && (entry.host == ip_str
                || std::net::ToSocketAddrs::to_socket_addrs(&(entry.host.as_str(), entry.port))
                    .map(|mut addrs| addrs.any(|resolved| resolved == addr))
                    .unwrap_or(false))
    })
}
