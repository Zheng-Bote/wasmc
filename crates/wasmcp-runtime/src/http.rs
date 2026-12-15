use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use reqwest::Method;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use wasmcp_telemetry::{Redactor, SecretString};

use crate::error::RuntimeError;
use crate::wasi::{OutboundAllowEntry, is_host_port_allowed};

/// Maximum response body size (2 MiB) buffered by the host `wasmcp:http/send` capability.
pub const MAX_HTTP_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Headers that control the connection or the routing. With `host`, a component could reach another
/// site behind the same permitted address, so the allowlist would no longer decide the target.
const FORBIDDEN_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
    "proxy-authorization",
    "proxy-connection",
    "forwarded",
    "x-forwarded-host",
];

/// Headers that make a server return its answer compressed or in pieces. A returned secret could
/// then not be recognized, so they are refused together with secret headers.
const FORBIDDEN_WITH_SECRETS: &[&str] = &["accept-encoding", "range"];

/// Shorter secrets are refused: replacing them in a response would destroy normal text.
const MIN_SECRET_LEN: usize = 4;

/// Limits for texts of the component next to a secret. Together with the header limit of a
/// server, an unlimited text would reveal the length of the secret.
const MAX_PREFIX_LEN: usize = 64;
const MAX_USERNAME_LEN: usize = 256;

/// How a secret becomes a header value, mirroring WIT `http.secret-format`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretFormat {
    /// This prefix followed by the secret.
    Prefixed(String),
    /// HTTP Basic with this user name and the secret as password.
    Basic(String),
}

/// A header whose value comes from a host-held secret.
#[derive(Debug, Clone)]
pub struct HostSecretHeader {
    pub name: String,
    pub secret: SecretString,
    pub format: SecretFormat,
}

/// Host-side HTTP request mirroring WIT `wasmcp:tool/http.http-request`.
#[derive(Debug, Clone)]
pub struct HostHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub secret_headers: Vec<HostSecretHeader>,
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
    /// For loopback targets: never uses a proxy of the host environment.
    loopback_client: reqwest::Client,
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
        let build = |builder: reqwest::ClientBuilder| {
            builder
                .redirect(Policy::none())
                .build()
                .map_err(|e| RuntimeError::Load(format!("failed to build host HTTP client: {e}")))
        };
        Ok(Self {
            client: build(reqwest::Client::builder())?,
            loopback_client: build(reqwest::Client::builder().no_proxy())?,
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

        // The allowlist names only host and port. Port 443 means HTTPS, so that a component
        // cannot send a secret unencrypted to a host that was permitted for HTTPS.
        if !req.secret_headers.is_empty() && scheme == "http" && port == 443 {
            return Err(format!(
                "outbound HTTP denied: a secret is not sent unencrypted to `{host}:443`; use `https://`"
            ));
        }
        let client = if is_loopback_host(host) {
            &self.loopback_client
        } else {
            &self.client
        };

        let method = parse_allowed_method(&req.method)?;

        let mut header_map = HeaderMap::new();
        for (name, value) in &req.headers {
            let h_name = HeaderName::from_bytes(name.trim().as_bytes())
                .map_err(|e| redactor.redact_str(&format!("invalid HTTP header name: {e}")))?;
            if FORBIDDEN_HEADERS.contains(&h_name.as_str()) {
                return Err(format!(
                    "HTTP header `{h_name}` is controlled by the host and must not be set"
                ));
            }
            if !req.secret_headers.is_empty() && FORBIDDEN_WITH_SECRETS.contains(&h_name.as_str()) {
                return Err(format!(
                    "HTTP header `{h_name}` is not allowed together with secret headers"
                ));
            }
            let h_val = HeaderValue::from_str(value)
                .map_err(|e| redactor.redact_str(&format!("invalid HTTP header value: {e}")))?;
            header_map.append(h_name, h_val);
        }
        // After the allowlist check: a secret is never prepared for a host that is not permitted.
        let inserted = insert_secret_headers(&mut header_map, &req.secret_headers)?;

        let now = Instant::now();
        if now >= deadline {
            return Err("HTTP request timed out before send".to_owned());
        }
        let remaining = deadline.saturating_duration_since(now);
        let effective_timeout = match req.timeout_ms {
            Some(ms) if ms > 0 => remaining.min(Duration::from_millis(ms)),
            _ => remaining,
        };

        let mut builder = client.request(method, parsed_url).headers(header_map);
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
                .filter(|(k, _)| !contains_secret(k.as_str(), &inserted))
                .filter_map(|(k, v)| {
                    v.to_str()
                        .ok()
                        .map(|val| (k.as_str().to_owned(), remove_secrets(val, &inserted)))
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

            let body = remove_secrets(&String::from_utf8_lossy(&buf), &inserted);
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
                    Ok(res) => res.map_err(|e| remove_secrets(&e, &inserted)),
                    Err(_) => Err(format!(
                        "HTTP request timed out after {}ms",
                        effective_timeout.as_millis()
                    )),
                }
            }
        }
    }
}

/// Adds the secret headers and returns every text form of the secrets that a server could echo.
fn insert_secret_headers(
    headers: &mut HeaderMap,
    secret_headers: &[HostSecretHeader],
) -> Result<Vec<SecretString>, String> {
    let mut forms = Vec::new();
    for header in secret_headers {
        let name = HeaderName::from_bytes(header.name.trim().as_bytes())
            .map_err(|_| "invalid secret header name".to_owned())?;
        if FORBIDDEN_HEADERS.contains(&name.as_str())
            || FORBIDDEN_WITH_SECRETS.contains(&name.as_str())
        {
            return Err(format!("secret header `{name}` is not allowed"));
        }
        if headers.contains_key(&name) {
            return Err(format!("header `{name}` is set more than once"));
        }
        if header.secret.trim().len() < MIN_SECRET_LEN {
            return Err(format!(
                "the secret for header `{name}` is shorter than {MIN_SECRET_LEN} characters"
            ));
        }
        let (text, plain) = match &header.format {
            SecretFormat::Prefixed(prefix) => {
                if prefix.len() > MAX_PREFIX_LEN {
                    return Err(format!(
                        "the prefix of secret header `{name}` is longer than {MAX_PREFIX_LEN} bytes"
                    ));
                }
                let secret = SecretString::from(header.secret.trim());
                (SecretString::from(format!("{prefix}{}", &*secret)), secret)
            }
            SecretFormat::Basic(username) => {
                if username.contains(':') || username.len() > MAX_USERNAME_LEN {
                    return Err(format!(
                        "the user name of secret header `{name}` must not contain `:` or be longer than {MAX_USERNAME_LEN} bytes"
                    ));
                }
                let pair = SecretString::from(format!("{username}:{}", &*header.secret));
                let encoded = SecretString::from(base64_encode(pair.as_bytes()));
                let text = SecretString::from(format!("Basic {}", &*encoded));
                forms.push(encoded);
                (text, header.secret.clone())
            }
        };
        let mut value = HeaderValue::from_str(&text).map_err(|_| {
            format!("the value of secret header `{name}` contains characters that are not allowed")
        })?;
        value.set_sensitive(true);
        headers.insert(name, value);
        // In a JSON body, quotes and backslashes of the secret are escaped.
        if let Ok(json) = serde_json::to_string(&*plain).map(SecretString::from)
            && let Some(escaped) = json.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
            && escaped != &*plain
        {
            forms.push(SecretString::from(escaped));
        }
        forms.push(plain);
    }
    // Longest first, so that a shorter secret cannot leave parts of a longer one behind.
    forms.sort_by_key(|form| std::cmp::Reverse(form.len()));
    Ok(forms)
}

/// Header names arrive in lower case, so the comparison ignores case.
fn contains_secret(name: &str, secrets: &[SecretString]) -> bool {
    secrets
        .iter()
        .any(|secret| name.contains(&*SecretString::from(secret.to_ascii_lowercase())))
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Replaces only the inserted secrets. Other texts that look like credentials stay, because the
/// response belongs to the component.
fn remove_secrets(text: &str, secrets: &[SecretString]) -> String {
    secrets.iter().fold(text.to_owned(), |text, secret| {
        if text.contains(&**secret) {
            text.replace(&**secret, "[REDACTED]")
        } else {
            text
        }
    })
}

/// Standard Base64 with padding (RFC 4648), needed only for HTTP Basic.
fn base64_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let byte = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let bits = (byte(0) << 16) | (byte(1) << 8) | byte(2);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(bits >> (18 - 6 * i)) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }
    out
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
