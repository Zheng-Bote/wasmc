use wasmcp_sdk::{
    AccessLevel, Deserialize, InvocationContext, JsonSchema, Serialize, ToolError, ToolRegistry,
    wasmcp_tool,
};

#[derive(Deserialize, JsonSchema)]
struct EchoInput {
    message: String,
    #[serde(default)]
    uppercase: bool,
}

#[derive(Serialize, JsonSchema)]
struct EchoOutput {
    reply: String,
    dry_run: bool,
}

#[wasmcp_tool(
    description = "Echo a message with optional uppercasing",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn echo_message(ctx: &InvocationContext, input: EchoInput) -> Result<EchoOutput, ToolError> {
    let reply = if input.uppercase {
        input.message.to_uppercase()
    } else {
        input.message
    };
    Ok(EchoOutput {
        reply,
        dry_run: ctx.dry_run,
    })
}

#[derive(Deserialize, JsonSchema)]
struct DeleteInput {
    target: String,
}

#[derive(Serialize, JsonSchema)]
struct DeleteOutput {
    deleted: bool,
}

#[wasmcp_tool(
    description = "Delete a target resource",
    access = "destructive",
    supports_dry_run = true,
    requires_approval = true
)]
fn delete_item(input: DeleteInput) -> Result<DeleteOutput, ToolError> {
    if input.target.is_empty() {
        return Err(ToolError::permanent(
            "EMPTY_TARGET",
            "target cannot be empty",
        ));
    }
    Ok(DeleteOutput { deleted: true })
}

// mvp-sdk-and-builtin-tools AC-1: #[wasmcp_tool] generates valid Draft 2020-12 schemas, maps safety hints, and dispatches typed JSON
#[test]
fn test_sdk_macro_generates_schemas_and_dispatches() {
    let registry = ToolRegistry::new()
        .register(echo_message_registration())
        .register(delete_item_registration());

    let specs = registry.specs();
    assert_eq!(specs.len(), 2);

    let echo = specs
        .iter()
        .find(|s| s.name == "echo_message")
        .expect("echo_message registered");
    assert_eq!(echo.access_level, AccessLevel::ReadOnly);
    assert!(echo.idempotent);
    assert!(!echo.open_world);
    assert!(!echo.requires_approval);

    let input_schema: serde_json::Value =
        serde_json::from_str(&echo.input_schema).expect("valid JSON input schema");
    let validator = jsonschema::validator_for(&input_schema).expect("valid Draft 2020-12 schema");
    assert!(validator.is_valid(&serde_json::json!({"message": "hi"})));
    assert!(!validator.is_valid(&serde_json::json!({"message": "hi", "zombie": 1})));

    let output_schema: serde_json::Value = serde_json::from_str(
        echo.output_schema
            .as_deref()
            .expect("output schema generated"),
    )
    .expect("valid JSON output schema");
    assert!(jsonschema::validator_for(&output_schema).is_ok());

    let delete = specs
        .iter()
        .find(|s| s.name == "delete_item")
        .expect("delete_item registered");
    assert_eq!(delete.access_level, AccessLevel::Destructive);
    assert!(delete.supports_dry_run);
    assert!(delete.requires_approval);

    let ctx = InvocationContext {
        dry_run: true,
        ..InvocationContext::default()
    };
    let out = registry
        .call(
            &ctx,
            "echo_message",
            r#"{"message":"hello","uppercase":true}"#,
        )
        .expect("dispatch succeeds");
    let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid JSON output");
    assert_eq!(parsed["reply"], "HELLO");
    assert_eq!(parsed["dry_run"], true);

    let err = registry
        .call(&ctx, "delete_item", r#"{"target":""}"#)
        .expect_err("empty target returns ToolError");
    assert_eq!(err.code, "EMPTY_TARGET");
    assert!(!err.retryable);
}
