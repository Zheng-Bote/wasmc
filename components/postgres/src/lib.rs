use std::collections::BTreeMap;

use wasmcp_sdk::serde_json::{self, Value};
use wasmcp_sdk::{
    AccessLevel as SdkAccessLevel, Deserialize, InvocationContext as SdkInvocationContext,
    JsonSchema, Serialize, ToolError as SdkToolError, ToolRegistry, wasmcp_tool,
};

wit_bindgen::generate!({
    path: "../../wit/wasmcp-tool.wit",
    world: "wasmcp-postgres-tool",
});

use exports::wasmcp::tool::tool::{Guest, InvocationContext, ToolError, ToolInfo};
use wasmcp::tool::postgres as host_pg;
use wasmcp::tool::types::AccessLevel;

fn default_alias() -> String {
    "main".to_owned()
}

fn default_schema() -> String {
    "public".to_owned()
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

fn classify_pg_error(code: &'static str, msg: String) -> SdkToolError {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("timed out")
        || lower.contains("failed to connect")
        || lower.contains("connection closed")
    {
        SdkToolError::retryable(code, msg)
    } else {
        SdkToolError::permanent(code, msg)
    }
}

#[derive(Deserialize, JsonSchema)]
struct PgTablesInput {
    /// Configured PostgreSQL database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// PostgreSQL schema name (defaults to `"public"`).
    #[serde(default = "default_schema")]
    schema: String,
}

#[derive(Serialize, JsonSchema)]
struct PgTableInfo {
    schema: String,
    name: String,
    table_type: String,
}

#[derive(Serialize, JsonSchema)]
struct PgTablesOutput {
    db_alias: String,
    schema: String,
    tables: Vec<PgTableInfo>,
}

#[wasmcp_tool(
    description = "List tables in a PostgreSQL schema via host wasmcp:postgres",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn pg_tables(input: PgTablesInput) -> Result<PgTablesOutput, SdkToolError> {
    let schema = validate_identifier(&input.schema, "schema")?;
    let params_json = serde_json::to_string(&vec![Value::String(schema.clone())])
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;

    let raw = host_pg::query(
        &input.db_alias,
        "SELECT table_schema, table_name, table_type FROM information_schema.tables WHERE table_schema = $1 ORDER BY table_name",
        &params_json,
    )
    .map_err(|msg| classify_pg_error("POSTGRES_QUERY_ERROR", msg))?;

    let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
        SdkToolError::permanent("SERIALIZATION_ERROR", format!("invalid host response: {e}"))
    })?;

    let mut tables = Vec::new();
    if let Some(rows) = parsed.get("rows").and_then(Value::as_array) {
        for row in rows {
            if let Some(name) = row.get("table_name").and_then(Value::as_str) {
                let row_schema = row
                    .get("table_schema")
                    .and_then(Value::as_str)
                    .unwrap_or(&schema)
                    .to_owned();
                let table_type = row
                    .get("table_type")
                    .and_then(Value::as_str)
                    .unwrap_or("BASE TABLE")
                    .to_owned();
                tables.push(PgTableInfo {
                    schema: row_schema,
                    name: name.to_owned(),
                    table_type,
                });
            }
        }
    }

    Ok(PgTablesOutput {
        db_alias: input.db_alias,
        schema,
        tables,
    })
}

#[derive(Deserialize, JsonSchema)]
struct PgDescribeTableInput {
    /// Configured PostgreSQL database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// PostgreSQL schema name (defaults to `"public"`).
    #[serde(default = "default_schema")]
    schema: String,
    /// Table name to inspect.
    table: String,
}

#[derive(Serialize, JsonSchema)]
struct PgColumnInfo {
    name: String,
    data_type: String,
    nullable: bool,
    default_value: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct PgDescribeTableOutput {
    db_alias: String,
    schema: String,
    table: String,
    columns: Vec<PgColumnInfo>,
}

#[wasmcp_tool(
    description = "Inspect column definitions of a PostgreSQL table via host wasmcp:postgres",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn pg_describe_table(input: PgDescribeTableInput) -> Result<PgDescribeTableOutput, SdkToolError> {
    let schema = validate_identifier(&input.schema, "schema")?;
    let table = validate_identifier(&input.table, "table")?;
    let params_json = serde_json::to_string(&vec![
        Value::String(schema.clone()),
        Value::String(table.clone()),
    ])
    .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;

    let raw = host_pg::query(
        &input.db_alias,
        "SELECT column_name, data_type, is_nullable, column_default FROM information_schema.columns WHERE table_schema = $1 AND table_name = $2 ORDER BY ordinal_position",
        &params_json,
    )
    .map_err(|msg| classify_pg_error("POSTGRES_QUERY_ERROR", msg))?;

    let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
        SdkToolError::permanent("SERIALIZATION_ERROR", format!("invalid host response: {e}"))
    })?;

    let mut columns = Vec::new();
    if let Some(rows) = parsed.get("rows").and_then(Value::as_array) {
        for row in rows {
            let name = row
                .get("column_name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let data_type = row
                .get("data_type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let nullable = row
                .get("is_nullable")
                .and_then(Value::as_str)
                .is_none_or(|v| !v.eq_ignore_ascii_case("NO"));
            let default_value = row
                .get("column_default")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            columns.push(PgColumnInfo {
                name,
                data_type,
                nullable,
                default_value,
            });
        }
    }

    Ok(PgDescribeTableOutput {
        db_alias: input.db_alias,
        schema,
        table,
        columns,
    })
}

#[derive(Deserialize, JsonSchema)]
struct PgQueryInput {
    /// Configured PostgreSQL database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// Read-only PostgreSQL SELECT statement using `$1, $2, ...` placeholders.
    sql: String,
    /// Optional positional query parameters.
    #[serde(default)]
    params: Vec<Value>,
}

#[derive(Serialize, JsonSchema)]
struct PgQueryOutput {
    db_alias: String,
    columns: Vec<String>,
    rows: Vec<Value>,
}

#[wasmcp_tool(
    description = "Run a host-enforced read-only parameterized PostgreSQL query (BEGIN TRANSACTION READ ONLY)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn pg_query(input: PgQueryInput) -> Result<PgQueryOutput, SdkToolError> {
    let params_json = serde_json::to_string(&input.params)
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;
    let raw = host_pg::query(&input.db_alias, &input.sql, &params_json)
        .map_err(|msg| classify_pg_error("POSTGRES_QUERY_ERROR", msg))?;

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

    Ok(PgQueryOutput {
        db_alias: input.db_alias,
        columns,
        rows,
    })
}

#[derive(Deserialize, JsonSchema)]
struct PgInsertInput {
    /// Configured PostgreSQL database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// PostgreSQL schema name (defaults to `"public"`).
    #[serde(default = "default_schema")]
    schema: String,
    /// Target table name.
    table: String,
    /// Column-to-value map to insert (must be non-empty).
    values: BTreeMap<String, Value>,
}

#[derive(Serialize, JsonSchema)]
struct PgWriteOutput {
    db_alias: String,
    dry_run: bool,
    rows_affected: u64,
    sql: String,
    param_count: usize,
}

#[wasmcp_tool(
    description = "Insert a row into a PostgreSQL table using parameterized SQL (requires read_write mode, supports dry-run)",
    access = "mutating",
    idempotent = false,
    open_world = true,
    supports_dry_run = true
)]
fn pg_insert(
    ctx: &SdkInvocationContext,
    input: PgInsertInput,
) -> Result<PgWriteOutput, SdkToolError> {
    let schema = validate_identifier(&input.schema, "schema")?;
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
        placeholders.push(format!("${}", idx + 1));
        params.push(val);
    }

    let sql = format!(
        "INSERT INTO {}.{} ({}) VALUES ({})",
        quote_ident(&schema),
        quote_ident(&table),
        cols.join(", "),
        placeholders.join(", ")
    );
    let param_count = params.len();

    if ctx.dry_run {
        return Ok(PgWriteOutput {
            db_alias: input.db_alias,
            dry_run: true,
            rows_affected: 0,
            sql,
            param_count,
        });
    }

    let params_json = serde_json::to_string(&params)
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;
    let rows_affected = host_pg::execute(&input.db_alias, &sql, &params_json)
        .map_err(|msg| classify_pg_error("POSTGRES_EXECUTE_ERROR", msg))?;

    Ok(PgWriteOutput {
        db_alias: input.db_alias,
        dry_run: false,
        rows_affected,
        sql,
        param_count,
    })
}

#[derive(Deserialize, JsonSchema)]
struct PgUpdateInput {
    /// Configured PostgreSQL database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// PostgreSQL schema name (defaults to `"public"`).
    #[serde(default = "default_schema")]
    schema: String,
    /// Target table name.
    table: String,
    /// Column-to-value assignments (must be non-empty).
    set: BTreeMap<String, Value>,
    /// Mandatory equality filter (`WHERE col = val` / `IS NULL`; must be non-empty).
    where_equals: BTreeMap<String, Value>,
}

#[wasmcp_tool(
    description = "Update matching rows in a PostgreSQL table using parameterized SQL with mandatory where_equals filter (requires read_write mode, supports dry-run)",
    access = "mutating",
    idempotent = true,
    open_world = true,
    supports_dry_run = true
)]
fn pg_update(
    ctx: &SdkInvocationContext,
    input: PgUpdateInput,
) -> Result<PgWriteOutput, SdkToolError> {
    let schema = validate_identifier(&input.schema, "schema")?;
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
        set_parts.push(format!("{} = ${}", quote_ident(&valid_col), params.len()));
    }

    let mut where_parts = Vec::with_capacity(input.where_equals.len());
    for (col, val) in input.where_equals {
        let valid_col = validate_identifier(&col, "column")?;
        if val.is_null() {
            where_parts.push(format!("{} IS NULL", quote_ident(&valid_col)));
        } else {
            params.push(val);
            where_parts.push(format!("{} = ${}", quote_ident(&valid_col), params.len()));
        }
    }

    let sql = format!(
        "UPDATE {}.{} SET {} WHERE {}",
        quote_ident(&schema),
        quote_ident(&table),
        set_parts.join(", "),
        where_parts.join(" AND ")
    );
    let param_count = params.len();

    if ctx.dry_run {
        return Ok(PgWriteOutput {
            db_alias: input.db_alias,
            dry_run: true,
            rows_affected: 0,
            sql,
            param_count,
        });
    }

    let params_json = serde_json::to_string(&params)
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;
    let rows_affected = host_pg::execute(&input.db_alias, &sql, &params_json)
        .map_err(|msg| classify_pg_error("POSTGRES_EXECUTE_ERROR", msg))?;

    Ok(PgWriteOutput {
        db_alias: input.db_alias,
        dry_run: false,
        rows_affected,
        sql,
        param_count,
    })
}

#[derive(Deserialize, JsonSchema)]
struct PgDeleteInput {
    /// Configured PostgreSQL database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// PostgreSQL schema name (defaults to `"public"`).
    #[serde(default = "default_schema")]
    schema: String,
    /// Target table name.
    table: String,
    /// Mandatory equality filter (`WHERE col = val` / `IS NULL`; must be non-empty).
    where_equals: BTreeMap<String, Value>,
}

#[wasmcp_tool(
    description = "Delete matching rows from a PostgreSQL table with mandatory where_equals filter (requires read_write mode, supports dry-run and HITL approval)",
    access = "destructive",
    idempotent = true,
    open_world = true,
    supports_dry_run = true,
    requires_approval = true
)]
fn pg_delete(
    ctx: &SdkInvocationContext,
    input: PgDeleteInput,
) -> Result<PgWriteOutput, SdkToolError> {
    let schema = validate_identifier(&input.schema, "schema")?;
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
            where_parts.push(format!("{} = ${}", quote_ident(&valid_col), params.len()));
        }
    }

    let sql = format!(
        "DELETE FROM {}.{} WHERE {}",
        quote_ident(&schema),
        quote_ident(&table),
        where_parts.join(" AND ")
    );
    let param_count = params.len();

    if ctx.dry_run {
        return Ok(PgWriteOutput {
            db_alias: input.db_alias,
            dry_run: true,
            rows_affected: 0,
            sql,
            param_count,
        });
    }

    let params_json = serde_json::to_string(&params)
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;
    let rows_affected = host_pg::execute(&input.db_alias, &sql, &params_json)
        .map_err(|msg| classify_pg_error("POSTGRES_EXECUTE_ERROR", msg))?;

    Ok(PgWriteOutput {
        db_alias: input.db_alias,
        dry_run: false,
        rows_affected,
        sql,
        param_count,
    })
}

#[derive(Deserialize, JsonSchema)]
struct PgExecuteInput {
    /// Configured PostgreSQL database alias (defaults to `"main"`).
    #[serde(default = "default_alias")]
    db_alias: String,
    /// SQL write/DDL statement to execute using `$1, $2, ...` placeholders.
    sql: String,
    /// Optional positional SQL parameters.
    #[serde(default)]
    params: Vec<Value>,
}

#[derive(Serialize, JsonSchema)]
struct PgExecuteOutput {
    db_alias: String,
    dry_run: bool,
    rows_affected: u64,
    sql: String,
}

#[wasmcp_tool(
    description = "Execute a mutating/destructive PostgreSQL statement or DDL (requires read_write mode, supports dry-run and requires HITL approval)",
    access = "destructive",
    idempotent = false,
    open_world = true,
    supports_dry_run = true,
    requires_approval = true
)]
fn pg_execute(
    ctx: &SdkInvocationContext,
    input: PgExecuteInput,
) -> Result<PgExecuteOutput, SdkToolError> {
    if ctx.dry_run {
        return Ok(PgExecuteOutput {
            db_alias: input.db_alias,
            dry_run: true,
            rows_affected: 0,
            sql: input.sql,
        });
    }

    let params_json = serde_json::to_string(&input.params)
        .map_err(|e| SdkToolError::permanent("SERIALIZATION_ERROR", e.to_string()))?;
    let rows_affected = host_pg::execute(&input.db_alias, &input.sql, &params_json)
        .map_err(|msg| classify_pg_error("POSTGRES_EXECUTE_ERROR", msg))?;

    Ok(PgExecuteOutput {
        db_alias: input.db_alias,
        dry_run: false,
        rows_affected,
        sql: input.sql,
    })
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(pg_tables_registration())
        .register(pg_describe_table_registration())
        .register(pg_query_registration())
        .register(pg_insert_registration())
        .register(pg_update_registration())
        .register(pg_delete_registration())
        .register(pg_execute_registration())
}

struct PostgresComponent;

impl Guest for PostgresComponent {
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
            "pg_tables" => ToolRegistry::new().register(pg_tables_registration()),
            "pg_describe_table" => ToolRegistry::new().register(pg_describe_table_registration()),
            "pg_query" => ToolRegistry::new().register(pg_query_registration()),
            "pg_insert" => ToolRegistry::new().register(pg_insert_registration()),
            "pg_update" => ToolRegistry::new().register(pg_update_registration()),
            "pg_delete" => ToolRegistry::new().register(pg_delete_registration()),
            "pg_execute" => ToolRegistry::new().register(pg_execute_registration()),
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

export!(PostgresComponent);
