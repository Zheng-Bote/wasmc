use std::collections::HashMap;
use std::path::{Component as PathComponent, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{Connection, OpenFlags, params_from_iter};
use serde_json::{Map, Value as JsonValue, json};

use crate::error::RuntimeError;
use crate::manifest::{SqliteMode, SqlitePermissions};

/// Verified, workspace-scoped SQLite database handle metadata.
#[derive(Debug, Clone)]
pub struct ScopedSqliteDb {
    pub path: PathBuf,
    pub mode: SqliteMode,
}

/// Resolves all declared `[permissions.sqlite]` database aliases strictly within `$WORKSPACE`.
pub fn resolve_sqlite_databases(
    permissions: &SqlitePermissions,
    workspace_dir: Option<&Path>,
) -> Result<HashMap<String, ScopedSqliteDb>, RuntimeError> {
    let mut resolved = HashMap::with_capacity(permissions.databases.len());

    for entry in &permissions.databases {
        if entry.alias.trim().is_empty() {
            return Err(RuntimeError::Manifest(
                "sqlite database alias must not be empty".to_owned(),
            ));
        }
        let host_path = resolve_db_path(&entry.path, workspace_dir, entry.mode)?;
        resolved.insert(
            entry.alias.clone(),
            ScopedSqliteDb {
                path: host_path,
                mode: entry.mode,
            },
        );
    }

    Ok(resolved)
}

fn resolve_db_path(
    raw: &str,
    workspace_dir: Option<&Path>,
    mode: SqliteMode,
) -> Result<PathBuf, RuntimeError> {
    let trimmed = raw.trim();
    let suffix = trimmed
        .strip_prefix("$WORKSPACE/")
        .or_else(|| trimmed.strip_prefix("./"))
        .ok_or_else(|| {
            RuntimeError::Permission(format!(
                "sqlite database path `{trimmed}` must be scoped under `$WORKSPACE/`"
            ))
        })?;

    let Some(workspace_root) = workspace_dir else {
        return Err(RuntimeError::Permission(format!(
            "sqlite database `{trimmed}` requires `--workspace` to be configured"
        )));
    };

    let canonical_root = std::fs::canonicalize(workspace_root).map_err(|e| {
        RuntimeError::Permission(format!(
            "workspace root `{}` is invalid: {e}",
            workspace_root.display()
        ))
    })?;

    let rel_path = Path::new(suffix);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| matches!(c, PathComponent::ParentDir | PathComponent::RootDir))
    {
        return Err(RuntimeError::Permission(format!(
            "sqlite database path `{trimmed}` must not contain `..` or root components"
        )));
    }

    let candidate = canonical_root.join(rel_path);
    // `symlink_metadata` does not follow links: a dangling symlink inside the workspace counts
    // as existing and is then rejected by `canonicalize`, instead of letting SQLite create its
    // target outside `$WORKSPACE`.
    let entry_exists = match std::fs::symlink_metadata(&candidate) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            return Err(RuntimeError::Permission(format!(
                "failed to inspect sqlite db path `{trimmed}`: {e}"
            )));
        }
    };
    if entry_exists {
        let canonical_file = std::fs::canonicalize(&candidate).map_err(|e| {
            RuntimeError::Permission(format!("failed to canonicalize sqlite db path: {e}"))
        })?;
        if !canonical_file.starts_with(&canonical_root) {
            return Err(RuntimeError::Permission(format!(
                "sqlite database path `{trimmed}` escapes workspace root via symlink"
            )));
        }
        return Ok(canonical_file);
    }

    if mode == SqliteMode::ReadOnly {
        return Err(RuntimeError::Permission(format!(
            "read-only sqlite database `{trimmed}` does not exist inside workspace"
        )));
    }

    let parent = candidate.parent().ok_or_else(|| {
        RuntimeError::Permission(format!(
            "sqlite database path `{trimmed}` has no parent dir"
        ))
    })?;
    let canonical_parent = std::fs::canonicalize(parent).map_err(|e| {
        RuntimeError::Permission(format!(
            "sqlite database parent directory `{}` does not exist: {e}",
            parent.display()
        ))
    })?;
    if !canonical_parent.starts_with(&canonical_root) {
        return Err(RuntimeError::Permission(format!(
            "sqlite database parent `{trimmed}` escapes workspace root"
        )));
    }
    let file_name = candidate.file_name().ok_or_else(|| {
        RuntimeError::Permission(format!("sqlite database path `{trimmed}` missing filename"))
    })?;
    Ok(canonical_parent.join(file_name))
}

/// Executes a read-only parameterized SQL query with native `SQLITE_OPEN_READ_ONLY`,
/// `SQLITE_DBCONFIG_DEFENSIVE`, `PRAGMA query_only = ON`, and deadline/cancel progress handler.
pub fn execute_query(
    db: &ScopedSqliteDb,
    sql: &str,
    params_json: &str,
    deadline: Instant,
    cancel_flag: Arc<AtomicBool>,
) -> Result<String, String> {
    let params = parse_sql_params(params_json)?;

    let mut conn = Connection::open_with_flags(
        &db.path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("failed to open sqlite db read-only: {e}"))?;

    configure_connection(&mut conn, true, deadline, cancel_flag)?;

    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("sqlite query prepare error: {e}"))?;

    if !stmt.readonly() {
        return Err("query rejected: statement is not read-only".to_owned());
    }

    let columns: Vec<String> = stmt.column_names().map(ToOwned::to_owned).collect();
    let mut rows_iter = stmt
        .query(params_from_iter(params))
        .map_err(|e| format!("sqlite query execution error: {e}"))?;

    let mut rows = Vec::new();
    while let Some(row) = rows_iter
        .next()
        .map_err(|e| format!("sqlite row read error: {e}"))?
    {
        let mut obj = Map::with_capacity(columns.len());
        for (idx, col_name) in columns.iter().enumerate() {
            let val_ref = row
                .get_ref(idx)
                .map_err(|e| format!("sqlite column read error: {e}"))?;
            obj.insert(col_name.clone(), sql_value_ref_to_json(val_ref));
        }
        rows.push(JsonValue::Object(obj));
    }

    serde_json::to_string(&json!({
        "columns": columns,
        "rows": rows
    }))
    .map_err(|e| format!("failed to serialize query result: {e}"))
}

/// Executes a parameterized SQL mutation against a `read_write` database with defensive mode
/// and deadline/cancel progress interruption.
pub fn execute_mutation(
    db: &ScopedSqliteDb,
    sql: &str,
    params_json: &str,
    deadline: Instant,
    cancel_flag: Arc<AtomicBool>,
) -> Result<u64, String> {
    if db.mode == SqliteMode::ReadOnly {
        return Err("database is configured read_only; execute is denied".to_owned());
    }

    let params = parse_sql_params(params_json)?;

    let mut conn = Connection::open_with_flags(
        &db.path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("failed to open sqlite db read-write: {e}"))?;

    configure_connection(&mut conn, false, deadline, cancel_flag)?;

    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("sqlite execute prepare error: {e}"))?;
    let changed = stmt
        .execute(params_from_iter(params))
        .map_err(|e| format!("sqlite execute error: {e}"))?;

    Ok(changed as u64)
}

fn configure_connection(
    conn: &mut Connection,
    read_only: bool,
    deadline: Instant,
    cancel_flag: Arc<AtomicBool>,
) -> Result<(), String> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .map_err(|e| format!("failed to enable SQLITE_DBCONFIG_DEFENSIVE: {e}"))?;

    if read_only {
        conn.execute_batch("PRAGMA query_only = ON;")
            .map_err(|e| format!("failed to enable PRAGMA query_only: {e}"))?;
    }

    conn.authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
        // Always block ATTACH/DETACH so guest SQL cannot open files outside $WORKSPACE.
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
        // On read-only queries, only permit SELECT / Read / Function / Recursive CTEs
        // plus read-only schema introspection via `pragma_table_info`.
        AuthAction::Select
        | AuthAction::Read { .. }
        | AuthAction::Function { .. }
        | AuthAction::Recursive => Authorization::Allow,
        AuthAction::Pragma { pragma_name, .. }
            if pragma_name.eq_ignore_ascii_case("table_info") =>
        {
            Authorization::Allow
        }
        _ if read_only => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .map_err(|e| format!("failed to register sqlite authorizer: {e}"))?;

    conn.progress_handler(
        1000,
        Some(move || cancel_flag.load(Ordering::SeqCst) || Instant::now() >= deadline),
    )
    .map_err(|e| format!("failed to register sqlite progress handler: {e}"))?;
    Ok(())
}

fn parse_sql_params(params_json: &str) -> Result<Vec<SqlValue>, String> {
    let trimmed = params_json.trim();
    if trimmed.is_empty() || trimmed == "[]" || trimmed == "null" {
        return Ok(Vec::new());
    }
    let parsed: JsonValue = serde_json::from_str(trimmed)
        .map_err(|e| format!("invalid params-json for sqlite call: {e}"))?;
    let Some(arr) = parsed.as_array() else {
        return Err("sqlite params-json must be a JSON array".to_owned());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let val = match item {
            JsonValue::Null => SqlValue::Null,
            JsonValue::Bool(b) => SqlValue::Integer(i64::from(*b)),
            JsonValue::Number(n) => {
                if let Some(i) = n.as_i64() {
                    SqlValue::Integer(i)
                } else if let Some(f) = n.as_f64() {
                    SqlValue::Real(f)
                } else {
                    return Err(format!("unsupported numeric sqlite parameter `{n}`"));
                }
            }
            JsonValue::String(s) => SqlValue::Text(s.clone()),
            other => SqlValue::Text(other.to_string()),
        };
        out.push(val);
    }
    Ok(out)
}

fn sql_value_ref_to_json(value: ValueRef<'_>) -> JsonValue {
    match value {
        ValueRef::Null => JsonValue::Null,
        ValueRef::Integer(i) => JsonValue::from(i),
        ValueRef::Real(f) => JsonValue::from(f),
        ValueRef::Text(bytes) => JsonValue::String(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => JsonValue::String(hex::encode(bytes)),
    }
}
