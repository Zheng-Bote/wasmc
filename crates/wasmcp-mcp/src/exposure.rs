//! Fail-closed exposure rule for network listeners (ADR 0003 decision 2).

use std::fmt;
use std::net::{IpAddr, SocketAddr};

/// The network listeners `wasmcp serve` can open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenerKind {
    /// MCP Streamable HTTP (`--transport http`).
    McpHttp,
    /// A2A gateway (`--a2a-port`).
    A2a,
    /// Admin & Session API (`--admin-port`).
    Admin,
}

impl ListenerKind {
    fn auth_hint(self) -> &'static str {
        match self {
            Self::McpHttp => "--mcp-bearer-token (or --require-session-token)",
            Self::A2a => "--a2a-bearer-token",
            Self::Admin => "--admin-bearer-token",
        }
    }
}

impl fmt::Display for ListenerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::McpHttp => "MCP HTTP",
            Self::A2a => "A2A",
            Self::Admin => "Admin API",
        })
    }
}

/// Why a listener may start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exposure {
    /// Bound to a loopback address.
    Loopback,
    /// Non-loopback, with client authentication configured.
    Authenticated,
    /// Non-loopback without authentication, allowed only by `--insecure-bind`.
    InsecureOverride,
}

/// True for `127.0.0.0/8`, `::1` and IPv4-mapped loopback (`::ffff:127.0.0.1`).
#[must_use]
pub fn is_loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

/// Decides whether a listener on `addr` may start.
///
/// # Errors
/// Returns a message naming the listener, the address and the flag to add when a
/// non-loopback listener has no client authentication and `insecure_bind` is not set.
pub fn check_exposure(
    kind: ListenerKind,
    addr: SocketAddr,
    authenticated: bool,
    insecure_bind: bool,
) -> Result<Exposure, String> {
    if is_loopback(addr.ip()) {
        Ok(Exposure::Loopback)
    } else if authenticated {
        Ok(Exposure::Authenticated)
    } else if insecure_bind {
        Ok(Exposure::InsecureOverride)
    } else {
        Err(format!(
            "refusing to expose {kind} on non-loopback address {addr} without client authentication: set {} or bind to 127.0.0.1 (--insecure-bind overrides this for isolated test networks)",
            kind.auth_hint()
        ))
    }
}
