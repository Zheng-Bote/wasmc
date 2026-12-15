//! Helpers for components that call a configurable HTTP server.

use std::net::{Ipv4Addr, Ipv6Addr};

use crate::ToolError;

/// Longest part of an error answer that is passed on. The host limits only successful outputs.
const MAX_ERROR_BODY: usize = 2048;

/// A checked base address from the host configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseUrl {
    url: String,
    loopback: bool,
}

impl BaseUrl {
    /// Checks the address in the config key `key`.
    ///
    /// Strict on purpose: the host parses the final URL again, and both must see the same target.
    ///
    /// # Errors
    /// `INVALID_CONFIG` unless `raw` is a plain `http://` or `https://` address. The message does
    /// not repeat the value, because it may contain a password.
    pub fn parse(key: &str, raw: &str) -> Result<Self, ToolError> {
        let invalid = || {
            ToolError::permanent(
                "INVALID_CONFIG",
                format!(
                    "host config key `{key}` must be an http:// or https:// address without user name, query, fragment, backslash or spaces"
                ),
            )
        };
        let url = raw.trim();
        if url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\\' | '?' | '#' | '@'))
        {
            return Err(invalid());
        }
        let (scheme, rest) = url.split_once("://").ok_or_else(invalid)?;
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return Err(invalid());
        }
        let authority = rest.split('/').next().unwrap_or_default();
        let (host, port, loopback) = match authority.strip_prefix('[') {
            Some(v6) => {
                let (host, port) = v6.split_once(']').ok_or_else(invalid)?;
                let ip: Ipv6Addr = host.parse().map_err(|_| invalid())?;
                (host, port, ip.is_loopback())
            }
            None => {
                let (host, port) =
                    authority.split_at(authority.find(':').unwrap_or(authority.len()));
                let loopback = host.eq_ignore_ascii_case("localhost")
                    || host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback());
                (host, port, loopback)
            }
        };
        let port_ok = port.is_empty()
            || port
                .strip_prefix(':')
                .is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok());
        if host.is_empty() || !port_ok {
            return Err(invalid());
        }
        Ok(Self {
            url: url.trim_end_matches('/').to_owned(),
            loopback,
        })
    }

    /// The address without trailing slashes.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.url
    }

    /// The address without `suffix` at the end of its path. The host is never changed.
    #[must_use]
    pub fn without_path_suffix(&self, suffix: &str) -> &str {
        let (origin, path) = self.url.split_at(self.origin().len());
        path.strip_suffix(suffix).map_or(&self.url, |rest| {
            self.url[..origin.len() + rest.len()].trim_end_matches('/')
        })
    }

    /// Whether the host is `localhost` or a loopback IP address.
    #[must_use]
    pub fn is_loopback(&self) -> bool {
        self.loopback
    }

    /// `scheme://host:port` without the path, for logs.
    #[must_use]
    pub fn origin(&self) -> &str {
        let start = self.url.find("://").map_or(0, |i| i + 3);
        let end = self.url[start..]
            .find('/')
            .map_or(self.url.len(), |i| start + i);
        &self.url[..end]
    }
}

/// Cuts an error answer of a server at a character boundary, so that a large error page does not
/// flood the model context and the telemetry.
#[must_use]
pub fn shorten_error_body(body: &str) -> String {
    if body.len() <= MAX_ERROR_BODY {
        return body.to_owned();
    }
    let mut end = MAX_ERROR_BODY;
    while !body.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [truncated, {} bytes total]", &body[..end], body.len())
}
