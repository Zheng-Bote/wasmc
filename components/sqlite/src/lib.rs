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
    description = "Execute a mutating/destructive SQL statement (supports dry-run and requires HITL approval)",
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
        .register(query_registration())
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
        registry()
            .call(&sdk_ctx, &tool, &input_json)
            .map_err(|e| ToolError {
                code: e.code,
                message: e.message,
                retryable: e.retryable,
            })
    }
}

export!(SqliteComponent);
