use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use reqwest::Method;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use wasmcp_telemetry::Redactor;

use crate::error::RuntimeError;
use crate::wasi::{OutboundAllowEntry, is_host_port_allowed};

/// Maximum response body size (2 MiB) buffered by the host `wasmcp:http/send` capability.
pub const MAX_HTTP_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Host-side HTTP request mirroring WIT `wasmcp:tool/http.http-request`.
#[derive(Debug, Clone)]
pub struct HostHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub timeout_ms: Option<u64>,
}

/// Host-side HTTP response mirroring WIT `wasmcp:tool/http.http-response`.
#[derive(Debug, Clone)]
pub struct HostHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Shared host HTTP client enforcing manifest egress allowlists, no-redirect SSRF protection,
/// invocation deadlines, cooperative cancellation, response size limits, and secret redaction.
pub struct HostHttpClient {
    client: reqwest::Client,
    max_response_bytes: usize,
}

impl fmt::Debug for HostHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostHttpClient")
            .field("max_response_bytes", &self.max_response_bytes)
            .finish_non_exhaustive()
    }
}

impl HostHttpClient {
    /// Creates a new `HostHttpClient` with redirects strictly disabled (`Policy::none()`).
    pub fn new() -> Result<Self, RuntimeError> {
        Self::with_max_response_bytes(MAX_HTTP_RESPONSE_BYTES)
    }

    /// Creates a `HostHttpClient` with a custom response-body size limit.
    pub fn with_max_response_bytes(max_response_bytes: usize) -> Result<Self, RuntimeError> {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .build()
            .map_err(|e| RuntimeError::Load(format!("failed to build host HTTP client: {e}")))?;
        Ok(Self {
            client,
            max_response_bytes,
        })
    }

    /// Sends an outbound HTTP request strictly within `allowlist`, bounded by `deadline`,
    /// `cancel_flag`, and `max_response_bytes`. All error messages are scrubbed through `redactor`.
    pub async fn send(
        &self,
        req: HostHttpRequest,
        allowlist: &[OutboundAllowEntry],
        deadline: Instant,
        cancel_flag: &Arc<AtomicBool>,
        redactor: &Redactor,
    ) -> Result<HostHttpResponse, String> {
        if cancel_flag.load(Ordering::SeqCst) {
            return Err("HTTP request cancelled".to_owned());
        }

        let parsed_url = reqwest::Url::parse(req.url.trim())
            .map_err(|e| redactor.redact_str(&format!("invalid HTTP URL: {e}")))?;

        let scheme = parsed_url.scheme();
        if scheme != "http" && scheme != "https" {
            return Err(format!(
                "outbound HTTP denied: unsupported URL scheme `{scheme}`"
            ));
        }

        let Some(host) = parsed_url.host_str() else {
            return Err("invalid HTTP URL: missing host".to_owned());
        };
        let Some(port) = parsed_url.port_or_known_default() else {
            return Err("invalid HTTP URL: unable to determine port".to_owned());
        };

        if allowlist.is_empty() {
            return Err(format!(
                "outbound HTTP denied: `{host}:{port}` is not permitted because the component has no `permissions.network.outbound` allowlist; grant it with `wasmcp install --allow-outbound <host:port>`"
            ));
        }

        if !is_host_port_allowed(allowlist, host, port) {
            return Err(format!(
                "outbound HTTP denied: `{host}:{port}` is not in component `permissions.network.outbound`; grant it with `wasmcp install --allow-outbound <host:port>`"
            ));
        }

        let method = parse_allowed_method(&req.method)?;

        let mut header_map = HeaderMap::new();
        for (name, value) in &req.headers {
            let h_name = HeaderName::from_bytes(name.trim().as_bytes())
                .map_err(|e| redactor.redact_str(&format!("invalid HTTP header name: {e}")))?;
            let h_val = HeaderValue::from_str(value)
                .map_err(|e| redactor.redact_str(&format!("invalid HTTP header value: {e}")))?;
            header_map.append(h_name, h_val);
        }

        let now = Instant::now();
        if now >= deadline {
            return Err("HTTP request timed out before send".to_owned());
        }
        let remaining = deadline.saturating_duration_since(now);
        let effective_timeout = match req.timeout_ms {
            Some(ms) if ms > 0 => remaining.min(Duration::from_millis(ms)),
            _ => remaining,
        };

        let mut builder = self.client.request(method, parsed_url).headers(header_map);
        if let Some(body) = req.body {
            builder = builder.body(body);
        }

        let cancel_wait = wait_for_cancel(Arc::clone(cancel_flag));
        let send_fut = async {
            let mut resp = builder
                .send()
                .await
                .map_err(|e| redactor.redact_str(&format!("HTTP transport error: {e}")))?;

            let status = resp.status();
            if status.is_redirection() {
                return Err(format!(
                    "outbound HTTP denied: redirect response ({}) is blocked to prevent SSRF",
                    status.as_u16()
                ));
            }

            let resp_headers: Vec<(String, String)> = resp
                .headers()
                .iter()
                .filter_map(|(k, v)| {
                    v.to_str()
                        .ok()
                        .map(|val| (k.as_str().to_owned(), val.to_owned()))
                })
                .collect();

            let mut buf = Vec::new();
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| redactor.redact_str(&format!("HTTP body read error: {e}")))?
            {
                if cancel_flag.load(Ordering::SeqCst) {
                    return Err("HTTP request cancelled".to_owned());
                }
                if buf.len().saturating_add(chunk.len()) > self.max_response_bytes {
                    return Err(format!(
                        "HTTP response exceeded maximum allowed size of {} bytes",
                        self.max_response_bytes
                    ));
                }
                buf.extend_from_slice(&chunk);
            }

            let body = String::from_utf8_lossy(&buf).into_owned();
            Ok(HostHttpResponse {
                status: status.as_u16(),
                headers: resp_headers,
                body,
            })
        };

        tokio::select! {
            biased;
            () = cancel_wait => Err("HTTP request cancelled".to_owned()),
            timed = tokio::time::timeout(effective_timeout, send_fut) => {
                match timed {
                    Ok(res) => res,
                    Err(_) => Err(format!(
                        "HTTP request timed out after {}ms",
                        effective_timeout.as_millis()
                    )),
                }
            }
        }
    }
}

fn parse_allowed_method(raw: &str) -> Result<Method, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "GET" => Ok(Method::GET),
        "POST" => Ok(Method::POST),
        "PUT" => Ok(Method::PUT),
        "PATCH" => Ok(Method::PATCH),
        "DELETE" => Ok(Method::DELETE),
        "HEAD" => Ok(Method::HEAD),
        other => Err(format!("unsupported HTTP method `{other}`")),
    }
}

async fn wait_for_cancel(flag: Arc<AtomicBool>) {
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
