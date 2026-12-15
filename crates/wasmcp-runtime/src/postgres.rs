use std::collections::HashMap;
use std::error::Error as StdError;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustls::{ClientConfig, RootCertStore};
use serde_json::{Map, Value as JsonValue, json};
use tokio_postgres::types::{IsNull, ToSql, Type, private::BytesMut};
use tokio_postgres::{Client, NoTls, Row};
use tokio_postgres_rustls::MakeRustlsConnect;
use wasmcp_telemetry::{Redactor, SecretString};

use crate::error::RuntimeError;
use crate::manifest::{PostgresMode, PostgresPermissions};

/// Verified, host-managed PostgreSQL database handle metadata.
#[derive(Clone)]
pub struct ScopedPostgresDb {
    pub alias: String,
    pub config_key: String,
    pub connection_uri: Option<SecretString>,
    pub mode: PostgresMode,
}

impl fmt::Debug for ScopedPostgresDb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScopedPostgresDb")
            .field("alias", &self.alias)
            .field("config_key", &self.config_key)
            .field(
                "connection_uri",
                &self.connection_uri.as_ref().map(|_| "[REDACTED]"),
            )
            .field("mode", &self.mode)
            .finish()
    }
}

/// Resolves declared `[permissions.postgres]` database aliases from host configuration
/// and registers every URI and embedded password in `redactor` before any query or log runs.
pub fn resolve_postgres_databases(
    permissions: &PostgresPermissions,
    host_config: &HashMap<String, SecretString>,
    redactor: &mut Redactor,
) -> Result<HashMap<String, ScopedPostgresDb>, RuntimeError> {
    let mut resolved = HashMap::with_capacity(permissions.databases.len());

    for entry in &permissions.databases {
        let alias = entry.alias.trim();
        let config_key = entry.config_key.trim();
        if alias.is_empty() {
            return Err(RuntimeError::Manifest(
                "postgres database alias must not be empty".to_owned(),
            ));
        }
        if config_key.is_empty() {
            return Err(RuntimeError::Manifest(format!(
                "postgres database `{alias}` config_key must not be empty"
            )));
        }

        let uri = host_config
            .get(config_key)
            .map(|s| SecretString::from(s.trim()))
            .filter(|s| !s.is_empty());

        if let Some(ref raw_uri) = uri {
            register_uri_secrets(raw_uri, redactor);
        }

        resolved.insert(
            alias.to_owned(),
            ScopedPostgresDb {
                alias: alias.to_owned(),
                config_key: config_key.to_owned(),
                connection_uri: uri,
                mode: entry.mode,
            },
        );
    }

    Ok(resolved)
}

fn register_uri_secrets(uri: &str, redactor: &mut Redactor) {
    redactor.register_secret(uri.to_owned());
    // Extract password from `postgres[ql]://user:pass@host/...` and `password=...` libpq params.
    if let Some(after_scheme) = uri
        .strip_prefix("postgres://")
        .or_else(|| uri.strip_prefix("postgresql://"))
        && let Some(authority) = after_scheme.split(['/', '?', '#']).next()
        && let Some((userinfo, _)) = authority.rsplit_once('@')
        && let Some((_, password)) = userinfo.split_once(':')
        && !password.is_empty()
    {
        redactor.register_secret(password.to_owned());
        let decoded = percent_decode(password);
        if !decoded.is_empty() {
            redactor.register_secret(decoded);
        }
    }
    for token in uri.split_whitespace() {
        if let Some(pass) = token.strip_prefix("password=") {
            let clean = pass.trim_matches('\'').trim_matches('"');
            if !clean.is_empty() {
                redactor.register_secret(clean.to_owned());
            }
        }
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Executes a host-enforced read-only parameterized PostgreSQL query inside
/// `BEGIN TRANSACTION READ ONLY` with `SET LOCAL statement_timeout`.
pub async fn execute_query(
    db: &ScopedPostgresDb,
    sql: &str,
    params_json: &str,
    deadline: Instant,
    cancel_flag: Arc<AtomicBool>,
    redactor: &Redactor,
) -> Result<String, String> {
    let params = parse_pg_params(params_json)?;
    let remaining = remaining_timeout(deadline, &cancel_flag)?;
    let uri = require_connection_uri(db)?;

    let fut = async {
        let mut client = connect_postgres(&uri).await?;
        let tx = client
            .build_transaction()
            .read_only(true)
            .start()
            .await
            .map_err(|e| format!("failed to begin read-only postgres transaction: {e}"))?;

        let timeout_ms = remaining_timeout(deadline, &cancel_flag)?
            .as_millis()
            .clamp(1, i64::MAX as u128);
        tx.batch_execute(&format!("SET LOCAL statement_timeout = '{timeout_ms}ms'"))
            .await
            .map_err(|e| format!("failed to set postgres statement_timeout: {e}"))?;

        let param_refs: Vec<&(dyn ToSql + Sync)> =
            params.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
        let rows = tx
            .query(sql, &param_refs)
            .await
            .map_err(|e| format!("postgres query execution error: {e}"))?;

        let columns: Vec<String> = rows
            .first()
            .map(|r| {
                r.columns()
                    .iter()
                    .map(|c| c.name().to_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let mut json_rows = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut obj = Map::with_capacity(row.len());
            for (idx, col) in row.columns().iter().enumerate() {
                obj.insert(
                    col.name().to_owned(),
                    pg_row_value_to_json(row, idx, col.type_()),
                );
            }
            json_rows.push(JsonValue::Object(obj));
        }

        let _ = tx.rollback().await;

        serde_json::to_string(&json!({
            "columns": columns,
            "rows": json_rows
        }))
        .map_err(|e| format!("failed to serialize postgres query result: {e}"))
    };

    run_with_deadline(fut, remaining, &cancel_flag)
        .await
        .map_err(|e| redactor.redact_str(&e))
}

/// Executes a host-enforced parameterized PostgreSQL write statement (`INSERT`/`UPDATE`/`DELETE`/DDL)
/// strictly when `db.mode == PostgresMode::ReadWrite`.
pub async fn execute_mutation(
    db: &ScopedPostgresDb,
    sql: &str,
    params_json: &str,
    deadline: Instant,
    cancel_flag: Arc<AtomicBool>,
    redactor: &Redactor,
) -> Result<u64, String> {
    if db.mode == PostgresMode::ReadOnly {
        return Err(format!(
            "postgres database `{}` is configured read_only; write operations are denied",
            db.alias
        ));
    }

    let params = parse_pg_params(params_json)?;
    let remaining = remaining_timeout(deadline, &cancel_flag)?;
    let uri = require_connection_uri(db)?;

    let fut = async {
        let mut client = connect_postgres(&uri).await?;
        let tx = client
            .build_transaction()
            .read_only(false)
            .start()
            .await
            .map_err(|e| format!("failed to begin read-write postgres transaction: {e}"))?;

        let timeout_ms = remaining_timeout(deadline, &cancel_flag)?
            .as_millis()
            .clamp(1, i64::MAX as u128);
        tx.batch_execute(&format!("SET LOCAL statement_timeout = '{timeout_ms}ms'"))
            .await
            .map_err(|e| format!("failed to set postgres statement_timeout: {e}"))?;

        let param_refs: Vec<&(dyn ToSql + Sync)> =
            params.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
        let changed = tx
            .execute(sql, &param_refs)
            .await
            .map_err(|e| format!("postgres execute error: {e}"))?;

        tx.commit()
            .await
            .map_err(|e| format!("postgres commit error: {e}"))?;

        Ok(changed)
    };

    run_with_deadline(fut, remaining, &cancel_flag)
        .await
        .map_err(|e| redactor.redact_str(&e))
}

fn require_connection_uri(db: &ScopedPostgresDb) -> Result<SecretString, String> {
    db.connection_uri.clone().ok_or_else(|| {
        format!(
            "missing host config key `{}` for postgres alias `{}`",
            db.config_key, db.alias
        )
    })
}

fn remaining_timeout(deadline: Instant, cancel_flag: &AtomicBool) -> Result<Duration, String> {
    if cancel_flag.load(Ordering::SeqCst) {
        return Err("postgres operation cancelled".to_owned());
    }
    let now = Instant::now();
    if now >= deadline {
        return Err("postgres operation exceeded invocation deadline".to_owned());
    }
    Ok(deadline.saturating_duration_since(now))
}

async fn run_with_deadline<T, F>(
    fut: F,
    timeout: Duration,
    cancel_flag: &AtomicBool,
) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    let cancel_poll = async {
        loop {
            if cancel_flag.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    };

    tokio::select! {
        res = tokio::time::timeout(timeout, fut) => match res {
            Ok(inner) => inner,
            Err(_) => Err("postgres operation timed out".to_owned()),
        },
        () = cancel_poll => Err("postgres operation cancelled".to_owned()),
    }
}

fn should_use_tls(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    if lower.contains("sslmode=disable") {
        return false;
    }
    if lower.contains("sslmode=require")
        || lower.contains("sslmode=verify-ca")
        || lower.contains("sslmode=verify-full")
    {
        return true;
    }
    // Default: NoTls for loopback hosts unless explicitly requested; TLS for non-loopback cloud hosts.
    if let Some(after_scheme) = uri
        .strip_prefix("postgres://")
        .or_else(|| uri.strip_prefix("postgresql://"))
        && let Some(authority) = after_scheme.split(['/', '?', '#']).next()
    {
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
        let host = if let Some(rest) = host_port.strip_prefix('[') {
            rest.split(']').next().unwrap_or("")
        } else {
            host_port.split(':').next().unwrap_or("")
        };
        if matches!(
            host.to_ascii_lowercase().as_str(),
            "127.0.0.1" | "localhost" | "::1"
        ) {
            return false;
        }
        return !host.is_empty();
    }
    false
}

fn build_rustls_connector() -> Result<MakeRustlsConnect, String> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("failed to configure TLS protocol versions: {e}"))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(MakeRustlsConnect::new(config))
}

async fn connect_postgres(uri: &str) -> Result<Client, String> {
    if should_use_tls(uri) {
        let tls = build_rustls_connector()?;
        let (client, connection) = tokio_postgres::connect(uri, tls)
            .await
            .map_err(|e| format!("failed to connect to postgres (TLS): {e}"))?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        Ok(client)
    } else {
        let (client, connection) = tokio_postgres::connect(uri, NoTls)
            .await
            .map_err(|e| format!("failed to connect to postgres: {e}"))?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        Ok(client)
    }
}

#[derive(Debug, Clone)]
enum PgParam {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Json(JsonValue),
}

impl ToSql for PgParam {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn StdError + Sync + Send>> {
        match self {
            Self::Null => Ok(IsNull::Yes),
            Self::Bool(b) => match *ty {
                Type::BOOL => b.to_sql(ty, out),
                _ => b.to_string().to_sql(ty, out),
            },
            Self::Int(i) => match *ty {
                Type::INT2 => i16::try_from(*i)
                    .map_err(|e| Box::new(e) as Box<dyn StdError + Sync + Send>)?
                    .to_sql(ty, out),
                Type::INT4 => i32::try_from(*i)
                    .map_err(|e| Box::new(e) as Box<dyn StdError + Sync + Send>)?
                    .to_sql(ty, out),
                Type::INT8 => i.to_sql(ty, out),
                Type::FLOAT4 => (*i as f32).to_sql(ty, out),
                Type::FLOAT8 => (*i as f64).to_sql(ty, out),
                _ => i.to_string().to_sql(ty, out),
            },
            Self::Float(f) => match *ty {
                Type::FLOAT4 => (*f as f32).to_sql(ty, out),
                Type::FLOAT8 => f.to_sql(ty, out),
                _ => f.to_string().to_sql(ty, out),
            },
            Self::Text(s) => match *ty {
                Type::INT2 => s
                    .parse::<i16>()
                    .map_err(|e| Box::new(e) as Box<dyn StdError + Sync + Send>)?
                    .to_sql(ty, out),
                Type::INT4 => s
                    .parse::<i32>()
                    .map_err(|e| Box::new(e) as Box<dyn StdError + Sync + Send>)?
                    .to_sql(ty, out),
                Type::INT8 => s
                    .parse::<i64>()
                    .map_err(|e| Box::new(e) as Box<dyn StdError + Sync + Send>)?
                    .to_sql(ty, out),
                Type::BOOL => s
                    .parse::<bool>()
                    .map_err(|e| Box::new(e) as Box<dyn StdError + Sync + Send>)?
                    .to_sql(ty, out),
                Type::JSON | Type::JSONB => {
                    let v: JsonValue = serde_json::from_str(s)
                        .map_err(|e| Box::new(e) as Box<dyn StdError + Sync + Send>)?;
                    v.to_sql(ty, out)
                }
                _ => s.to_sql(ty, out),
            },
            Self::Json(v) => match *ty {
                Type::JSON | Type::JSONB => v.to_sql(ty, out),
                _ => v.to_string().to_sql(ty, out),
            },
        }
    }

    fn accepts(ty: &Type) -> bool {
        matches!(
            *ty,
            Type::BOOL
                | Type::INT2
                | Type::INT4
                | Type::INT8
                | Type::FLOAT4
                | Type::FLOAT8
                | Type::TEXT
                | Type::VARCHAR
                | Type::BPCHAR
                | Type::NAME
                | Type::JSON
                | Type::JSONB
                | Type::UNKNOWN
                | Type::OID
        )
    }

    tokio_postgres::types::to_sql_checked!();
}

fn parse_pg_params(params_json: &str) -> Result<Vec<PgParam>, String> {
    let trimmed = params_json.trim();
    if trimmed.is_empty() || trimmed == "[]" || trimmed == "null" {
        return Ok(Vec::new());
    }
    let parsed: JsonValue = serde_json::from_str(trimmed)
        .map_err(|e| format!("invalid params-json for postgres call: {e}"))?;
    let Some(arr) = parsed.as_array() else {
        return Err("postgres params-json must be a JSON array".to_owned());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let val = match item {
            JsonValue::Null => PgParam::Null,
            JsonValue::Bool(b) => PgParam::Bool(*b),
            JsonValue::Number(n) => {
                if let Some(i) = n.as_i64() {
                    PgParam::Int(i)
                } else if let Some(f) = n.as_f64() {
                    PgParam::Float(f)
                } else {
                    return Err(format!("unsupported numeric postgres parameter `{n}`"));
                }
            }
            JsonValue::String(s) => PgParam::Text(s.clone()),
            other => PgParam::Json(other.clone()),
        };
        out.push(val);
    }
    Ok(out)
}

fn pg_row_value_to_json(row: &Row, idx: usize, ty: &Type) -> JsonValue {
    match *ty {
        Type::BOOL => row
            .try_get::<_, Option<bool>>(idx)
            .ok()
            .flatten()
            .map_or(JsonValue::Null, JsonValue::from),
        Type::INT2 => row
            .try_get::<_, Option<i16>>(idx)
            .ok()
            .flatten()
            .map_or(JsonValue::Null, JsonValue::from),
        Type::INT4 => row
            .try_get::<_, Option<i32>>(idx)
            .ok()
            .flatten()
            .map_or(JsonValue::Null, JsonValue::from),
        Type::INT8 => row
            .try_get::<_, Option<i64>>(idx)
            .ok()
            .flatten()
            .map_or(JsonValue::Null, JsonValue::from),
        Type::FLOAT4 => row
            .try_get::<_, Option<f32>>(idx)
            .ok()
            .flatten()
            .map_or(JsonValue::Null, JsonValue::from),
        Type::FLOAT8 => row
            .try_get::<_, Option<f64>>(idx)
            .ok()
            .flatten()
            .map_or(JsonValue::Null, JsonValue::from),
        Type::JSON | Type::JSONB => row
            .try_get::<_, Option<JsonValue>>(idx)
            .ok()
            .flatten()
            .unwrap_or(JsonValue::Null),
        Type::BYTEA => row
            .try_get::<_, Option<Vec<u8>>>(idx)
            .ok()
            .flatten()
            .map_or(JsonValue::Null, |b| JsonValue::String(hex::encode(b))),
        _ => row
            .try_get::<_, Option<String>>(idx)
            .ok()
            .flatten()
            .map_or(JsonValue::Null, JsonValue::String),
    }
}
