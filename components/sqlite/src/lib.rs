use std::collections::BTreeMap;

use wasmcp_sdk::serde_json::{self, Value};
use wasmcp_sdk::{
    AccessLevel as SdkAccessLevel, Deserialize, InvocationContext as SdkInvocationContext,
    JsonSchema, Serialize, ToolError as SdkToolError, ToolRegistry, wasmcp_tool,
};

wit_bindgen::generate!({
    path: "../../wit/wasmcp-tool.wit",
    world: "wasmcp-sqlite-tool",
});

use exports::wasmcp::tool::tool::{Guest, InvocationContext, ToolError, ToolInfo};
use wasmcp::tool::sqlite as host_sqlite;
use wasmcp::tool::types::AccessLevel;

fn default_alias() -> String {
    "main".to_owned()
}

fn validate_identifier(raw: &str, kind: &str) -> Result<String, SdkToolError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 63 {
        return Err(SdkToolError::permanent(
            "INVALID_IDENTIFIER",
            format!("{kind} identifier must be between 1 and 63 characters"),
        ));
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return Err(SdkToolError::permanent(
            "INVALID_IDENTIFIER",
            format!("{kind} identifier must not be empty"),
        ));
    };
    if !(first.is_ascii_alphabetic() || first == '_')
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(SdkToolError::permanent(
            "INVALID_IDENTIFIER",
            format!("invalid {kind} identifier `{trimmed}`: must match ^[A-Za-z_][A-Za-z0-9_]*$"),
        ));
    }
    Ok(trimmed.to_owned())
}

fn quote_ident(ident: &str) -> String {
    format!("\"{ident}\"")
}

#[derive(Deserialize, JsonSchema)]
struct TablesInput {
    /// Configured SQLite database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
}

#[derive(Serialize, JsonSchema)]
struct TableInfo {
    name: String,
    sql: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct TablesOutput {
    db_alias: String,
    tables: Vec<TableInfo>,
}

#[wasmcp_tool(
    description = "List tables in a scoped SQLite database via host wasmcp:sqlite",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn tables(input: TablesInput) -> Result<TablesOutput, SdkToolError> {
    let raw = host_sqlite::query(
        &input.db_alias,
        "SELECT name, sql FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        "[]",
    )
    .map_err(|msg| SdkToolError::permanent("SQLITE_QUERY_ERROR", msg))?;

    let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
        SdkToolError::permanent("SERIALIZATION_ERROR", format!("invalid host response: {e}"))
    })?;

    let mut tables = Vec::new();
    if let Some(rows) = parsed.get("rows").and_then(Value::as_array) {
        for row in rows {
            if let Some(name) = row.get("name").and_then(Value::as_str) {
                let sql = row
                    .get("sql")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                tables.push(TableInfo {
                    name: name.to_owned(),
                    sql,
                });
            }
        }
    }

    Ok(TablesOutput {
        db_alias: input.db_alias,
        tables,
    })
}

#[derive(Deserialize, JsonSchema)]
struct DescribeTableInput {
    /// Configured SQLite database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// Table name to inspect.
    table: String,
}

#[derive(Serialize, JsonSchema)]
struct ColumnInfo {
    name: String,
    data_type: String,
    nullable: bool,
    default_value: Option<String>,
    primary_key: bool,
}

#[derive(Serialize, JsonSchema)]
struct DescribeTableOutput {
    db_alias: String,
    table: String,
    columns: Vec<ColumnInfo>,
}

#[wasmcp_tool(
    description = "Inspect column definitions of a SQLite table via host wasmcp:sqlite",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn describe_table(input: DescribeTableInput) -> Result<DescribeTableOutput, SdkToolError> {
    let table = validate_identifier(&input.table, "table")?;
    let params_json = serde_json::to_string(&vec![Value::String(table.clone())])
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;
    let raw = host_sqlite::query(
        &input.db_alias,
        "SELECT name, type, \"notnull\", dflt_value, pk FROM pragma_table_info(?1) ORDER BY cid",
        &params_json,
    )
    .map_err(|msg| SdkToolError::permanent("SQLITE_QUERY_ERROR", msg))?;

    let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
        SdkToolError::permanent("SERIALIZATION_ERROR", format!("invalid host response: {e}"))
    })?;

    let mut columns = Vec::new();
    if let Some(rows) = parsed.get("rows").and_then(Value::as_array) {
        for row in rows {
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let data_type = row
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let not_null = row.get("notnull").and_then(Value::as_i64).unwrap_or(0) != 0;
            let default_value = row.get("dflt_value").and_then(|v| match v {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                other => Some(other.to_string()),
            });
            let primary_key = row.get("pk").and_then(Value::as_i64).unwrap_or(0) != 0;
            columns.push(ColumnInfo {
                name,
                data_type,
                nullable: !not_null,
                default_value,
                primary_key,
            });
        }
    }

    Ok(DescribeTableOutput {
        db_alias: input.db_alias,
        table,
        columns,
    })
}

#[derive(Deserialize, JsonSchema)]
struct QueryInput {
    /// Configured SQLite database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// Read-only SQL SELECT statement.
    sql: String,
    /// Optional positional query parameters.
    #[serde(default)]
    params: Vec<Value>,
}

#[derive(Serialize, JsonSchema)]
struct QueryOutput {
    db_alias: String,
    columns: Vec<String>,
    rows: Vec<Value>,
}

#[wasmcp_tool(
    description = "Run a host-enforced read-only parameterized SQL query",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn query(input: QueryInput) -> Result<QueryOutput, SdkToolError> {
    let params_json = serde_json::to_string(&input.params)
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;
    let raw = host_sqlite::query(&input.db_alias, &input.sql, &params_json)
        .map_err(|msg| SdkToolError::permanent("SQLITE_QUERY_ERROR", msg))?;

    let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
        SdkToolError::permanent("SERIALIZATION_ERROR", format!("invalid host response: {e}"))
    })?;

    let columns = parsed
        .get("columns")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let rows = parsed
        .get("rows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    Ok(QueryOutput {
        db_alias: input.db_alias,
        columns,
        rows,
    })
}

#[derive(Deserialize, JsonSchema)]
struct InsertInput {
    /// Configured SQLite database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// Target table name.
    table: String,
    /// Column-to-value map to insert (must be non-empty).
    values: BTreeMap<String, Value>,
}

#[derive(Serialize, JsonSchema)]
struct WriteOutput {
    db_alias: String,
    dry_run: bool,
    rows_affected: u64,
    sql: String,
    param_count: usize,
}

#[wasmcp_tool(
    description = "Insert a row into a SQLite table using parameterized SQL (requires read_write mode, supports dry-run)",
    access = "mutating",
    idempotent = false,
    open_world = false,
    supports_dry_run = true
)]
fn insert(ctx: &SdkInvocationContext, input: InsertInput) -> Result<WriteOutput, SdkToolError> {
    let table = validate_identifier(&input.table, "table")?;
    if input.values.is_empty() {
        return Err(SdkToolError::permanent(
            "EMPTY_VALUES",
            "input `values` must contain at least one column/value pair",
        ));
    }

    let mut cols = Vec::with_capacity(input.values.len());
    let mut placeholders = Vec::with_capacity(input.values.len());
    let mut params = Vec::with_capacity(input.values.len());
    for (idx, (col, val)) in input.values.into_iter().enumerate() {
        let valid_col = validate_identifier(&col, "column")?;
        cols.push(quote_ident(&valid_col));
        placeholders.push(format!("?{}", idx + 1));
        params.push(val);
    }

    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        quote_ident(&table),
        cols.join(", "),
        placeholders.join(", ")
    );
    let param_count = params.len();

    if ctx.dry_run {
        return Ok(WriteOutput {
            db_alias: input.db_alias,
            dry_run: true,
            rows_affected: 0,
            sql,
            param_count,
        });
    }

    let params_json = serde_json::to_string(&params)
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;
    let rows_affected = host_sqlite::execute(&input.db_alias, &sql, &params_json)
        .map_err(|msg| SdkToolError::permanent("SQLITE_EXECUTE_ERROR", msg))?;

    Ok(WriteOutput {
        db_alias: input.db_alias,
        dry_run: false,
        rows_affected,
        sql,
        param_count,
    })
}

#[derive(Deserialize, JsonSchema)]
struct UpdateInput {
    /// Configured SQLite database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// Target table name.
    table: String,
    /// Column-to-value assignments (must be non-empty).
    set: BTreeMap<String, Value>,
    /// Mandatory equality filter (`WHERE col = val` / `IS NULL`; must be non-empty).
    where_equals: BTreeMap<String, Value>,
}

#[wasmcp_tool(
    description = "Update matching rows in a SQLite table using parameterized SQL with mandatory where_equals filter (requires read_write mode, supports dry-run)",
    access = "mutating",
    idempotent = true,
    open_world = false,
    supports_dry_run = true
)]
fn update(ctx: &SdkInvocationContext, input: UpdateInput) -> Result<WriteOutput, SdkToolError> {
    let table = validate_identifier(&input.table, "table")?;
    if input.set.is_empty() {
        return Err(SdkToolError::permanent(
            "EMPTY_VALUES",
            "input `set` must contain at least one column/value pair",
        ));
    }
    if input.where_equals.is_empty() {
        return Err(SdkToolError::permanent(
            "EMPTY_FILTER",
            "input `where_equals` must contain at least one filter condition to prevent full-table updates",
        ));
    }

    let mut params = Vec::new();
    let mut set_parts = Vec::with_capacity(input.set.len());
    for (col, val) in input.set {
        let valid_col = validate_identifier(&col, "column")?;
        params.push(val);
        set_parts.push(format!("{} = ?{}", quote_ident(&valid_col), params.len()));
    }

    let mut where_parts = Vec::with_capacity(input.where_equals.len());
    for (col, val) in input.where_equals {
        let valid_col = validate_identifier(&col, "column")?;
        if val.is_null() {
            where_parts.push(format!("{} IS NULL", quote_ident(&valid_col)));
        } else {
            params.push(val);
            where_parts.push(format!("{} = ?{}", quote_ident(&valid_col), params.len()));
        }
    }

    let sql = format!(
        "UPDATE {} SET {} WHERE {}",
        quote_ident(&table),
        set_parts.join(", "),
        where_parts.join(" AND ")
    );
    let param_count = params.len();

    if ctx.dry_run {
        return Ok(WriteOutput {
            db_alias: input.db_alias,
            dry_run: true,
            rows_affected: 0,
            sql,
            param_count,
        });
    }

    let params_json = serde_json::to_string(&params)
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;
    let rows_affected = host_sqlite::execute(&input.db_alias, &sql, &params_json)
        .map_err(|msg| SdkToolError::permanent("SQLITE_EXECUTE_ERROR", msg))?;

    Ok(WriteOutput {
        db_alias: input.db_alias,
        dry_run: false,
        rows_affected,
        sql,
        param_count,
    })
}

#[derive(Deserialize, JsonSchema)]
struct DeleteInput {
    /// Configured SQLite database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// Target table name.
    table: String,
    /// Mandatory equality filter (`WHERE col = val` / `IS NULL`; must be non-empty).
    where_equals: BTreeMap<String, Value>,
}

#[wasmcp_tool(
    description = "Delete matching rows from a SQLite table with mandatory where_equals filter (requires read_write mode, supports dry-run and HITL approval)",
    access = "destructive",
    idempotent = true,
    open_world = false,
    supports_dry_run = true,
    requires_approval = true
)]
fn delete(ctx: &SdkInvocationContext, input: DeleteInput) -> Result<WriteOutput, SdkToolError> {
    let table = validate_identifier(&input.table, "table")?;
    if input.where_equals.is_empty() {
        return Err(SdkToolError::permanent(
            "EMPTY_FILTER",
            "input `where_equals` must contain at least one filter condition to prevent full-table deletes",
        ));
    }

    let mut params = Vec::new();
    let mut where_parts = Vec::with_capacity(input.where_equals.len());
    for (col, val) in input.where_equals {
        let valid_col = validate_identifier(&col, "column")?;
        if val.is_null() {
            where_parts.push(format!("{} IS NULL", quote_ident(&valid_col)));
        } else {
            params.push(val);
            where_parts.push(format!("{} = ?{}", quote_ident(&valid_col), params.len()));
        }
    }

    let sql = format!(
        "DELETE FROM {} WHERE {}",
        quote_ident(&table),
        where_parts.join(" AND ")
    );
    let param_count = params.len();

    if ctx.dry_run {
        return Ok(WriteOutput {
            db_alias: input.db_alias,
            dry_run: true,
            rows_affected: 0,
            sql,
            param_count,
        });
    }

    let params_json = serde_json::to_string(&params)
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;
    let rows_affected = host_sqlite::execute(&input.db_alias, &sql, &params_json)
        .map_err(|msg| SdkToolError::permanent("SQLITE_EXECUTE_ERROR", msg))?;

    Ok(WriteOutput {
        db_alias: input.db_alias,
        dry_run: false,
        rows_affected,
        sql,
        param_count,
    })
}

#[derive(Deserialize, JsonSchema)]
struct ExecuteInput {
    /// Configured SQLite database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// SQL write/DDL statement to execute.
    sql: String,
    /// Optional positional SQL parameters.
    #[serde(default)]
    params: Vec<Value>,
}

#[derive(Serialize, JsonSchema)]
struct ExecuteOutput {
    db_alias: String,
    dry_run: bool,
    rows_affected: u64,
    sql: String,
}

#[wasmcp_tool(
    description = "Execute a mutating/destructive SQL statement (requires read_write mode, supports dry-run and requires HITL approval)",
    access = "destructive",
    idempotent = false,
    open_world = false,
    supports_dry_run = true,
    requires_approval = true
)]
fn execute(ctx: &SdkInvocationContext, input: ExecuteInput) -> Result<ExecuteOutput, SdkToolError> {
    if ctx.dry_run {
        return Ok(ExecuteOutput {
            db_alias: input.db_alias,
            dry_run: true,
            rows_affected: 0,
            sql: input.sql,
        });
    }

    let params_json = serde_json::to_string(&input.params)
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;
    let rows_affected = host_sqlite::execute(&input.db_alias, &input.sql, &params_json)
        .map_err(|msg| SdkToolError::permanent("SQLITE_EXECUTE_ERROR", msg))?;

    Ok(ExecuteOutput {
        db_alias: input.db_alias,
        dry_run: false,
        rows_affected,
        sql: input.sql,
    })
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(tables_registration())
        .register(describe_table_registration())
        .register(query_registration())
        .register(insert_registration())
        .register(update_registration())
        .register(delete_registration())
        .register(execute_registration())
}

struct SqliteComponent;

impl Guest for SqliteComponent {
    fn get_tools() -> Vec<ToolInfo> {
        registry()
            .specs()
            .into_iter()
            .map(|spec| ToolInfo {
                name: spec.name,
                description: spec.description,
                input_schema: spec.input_schema,
                output_schema: spec.output_schema,
                access_level: match spec.access_level {
                    SdkAccessLevel::ReadOnly => AccessLevel::ReadOnly,
                    SdkAccessLevel::Mutating => AccessLevel::Mutating,
                    SdkAccessLevel::Destructive => AccessLevel::Destructive,
                },
                idempotent: spec.idempotent,
                open_world: spec.open_world,
                supports_dry_run: spec.supports_dry_run,
                requires_approval: spec.requires_approval,
            })
            .collect()
    }

    fn call_tool(
        ctx: InvocationContext,
        tool: String,
        input_json: String,
    ) -> Result<String, ToolError> {
        let sdk_ctx = SdkInvocationContext {
            trace_id: ctx.trace_id,
            span_id: ctx.span_id,
            session_id: ctx.session_id,
            agent_profile: ctx.agent_profile,
            dry_run: ctx.dry_run,
        };
        let reg = match tool.as_str() {
            "tables" => ToolRegistry::new().register(tables_registration()),
            "describe_table" => ToolRegistry::new().register(describe_table_registration()),
            "query" => ToolRegistry::new().register(query_registration()),
            "insert" => ToolRegistry::new().register(insert_registration()),
            "update" => ToolRegistry::new().register(update_registration()),
            "delete" => ToolRegistry::new().register(delete_registration()),
            "execute" => ToolRegistry::new().register(execute_registration()),
            _ => ToolRegistry::new(),
        };
        reg.call(&sdk_ctx, &tool, &input_json)
            .map_err(|e| ToolError {
                code: e.code,
                message: e.message,
                retryable: e.retryable,
            })
    }
}

export!(SqliteComponent);
