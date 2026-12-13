use std::fs;
use std::thread;
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use wasmcp_policy::{
    ApprovalStore, PolicyError, ProfileBundle, WorkspaceConfig, canonicalize_json, merge_limits,
    truncate_output, validate_tool_input,
};
use wasmcp_runtime::{AccessLevel, Limits, ToolMetadata};

fn sample_catalog() -> Vec<ToolMetadata> {
    vec![
        ToolMetadata {
            name: "read_file".to_owned(),
            description: "Read file".to_owned(),
            input_schema:
                r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}"#
                    .to_owned(),
            output_schema: None,
            access_level: AccessLevel::ReadOnly,
            idempotent: true,
            open_world: false,
            supports_dry_run: false,
            requires_approval: false,
        },
        ToolMetadata {
            name: "write_file".to_owned(),
            description: "Write file".to_owned(),
            input_schema:
                r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}"#
                    .to_owned(),
            output_schema: None,
            access_level: AccessLevel::Mutating,
            idempotent: true,
            open_world: false,
            supports_dry_run: true,
            requires_approval: false,
        },
        ToolMetadata {
            name: "execute".to_owned(),
            description: "Execute destructive SQL".to_owned(),
            input_schema:
                r#"{"type":"object","properties":{"sql":{"type":"string"}},"required":["sql"]}"#
                    .to_owned(),
            output_schema: None,
            access_level: AccessLevel::Destructive,
            idempotent: false,
            open_world: false,
            supports_dry_run: true,
            requires_approval: true,
        },
    ]
}

// mvp-policy-and-mcp-server AC-1: Agent Profile rejects mutually exclusive filters, dangling tools, and excess access_level
#[test]
fn test_profile_validation_and_filtering() {
    let catalog = sample_catalog();

    // Mutually exclusive enabled_tools + disabled_tools rejected at parse time.
    let both_err = ProfileBundle::parse_toml(
        r#"
[profile.invalid]
max_access_level = "read_only"
enabled_tools = ["read_file"]
disabled_tools = ["write_file"]
"#,
    )
    .expect_err("enabled_tools + disabled_tools must fail");
    assert!(matches!(both_err, PolicyError::Manifest(_)));

    // Dangling tool reference rejected against catalog.
    let dangling = ProfileBundle::parse_toml(
        r#"
[profile.dangling]
max_access_level = "read_only"
enabled_tools = ["nonexistent_tool"]
"#,
    )
    .expect("syntax valid")
    .get("dangling")
    .expect("profile present");
    assert!(matches!(
        dangling.validate_against_catalog(&catalog),
        Err(PolicyError::Manifest(_))
    ));

    // Enabled tool exceeding max_access_level rejected against catalog.
    let escalation = ProfileBundle::parse_toml(
        r#"
[profile.escalated]
max_access_level = "read_only"
enabled_tools = ["write_file"]
"#,
    )
    .expect("syntax valid")
    .get("escalated")
    .expect("profile present");
    assert!(matches!(
        escalation.validate_against_catalog(&catalog),
        Err(PolicyError::Manifest(_))
    ));

    // Valid read-only analyzer profile allows read_file and blocks write_file & execute.
    let analyzer = ProfileBundle::parse_toml(
        r#"
[profile.analyzer]
description = "Read-only diagnostic profile"
max_access_level = "read_only"
enabled_tools = ["read_file"]
"#,
    )
    .expect("parse valid bundle")
    .get("analyzer")
    .expect("analyzer profile");
    analyzer
        .validate_against_catalog(&catalog)
        .expect("valid analyzer");
    assert!(analyzer.allows_tool(&catalog[0]));
    assert!(!analyzer.allows_tool(&catalog[1]));
    assert!(!analyzer.allows_tool(&catalog[2]));
}

// mvp-policy-and-mcp-server AC-2: project-local .wasmcp.toml merges via least-privilege intersection without escalating limits
#[test]
fn test_workspace_config_least_privilege_merge() {
    let ws = TempDir::new().expect("tempdir");
    fs::write(
        ws.path().join(".wasmcp.toml"),
        r#"
default_profile = "analyzer"

[limits]
timeout_ms = 5000
max_memory_mb = 256
max_fuel = 1000000
max_output_bytes = 32768

[components.git.config]
default_branch = "main"
"#,
    )
    .expect("write .wasmcp.toml");

    let cfg = WorkspaceConfig::discover(ws.path())
        .expect("discover .wasmcp.toml")
        .expect("config found");
    assert_eq!(cfg.default_profile.as_deref(), Some("analyzer"));
    assert_eq!(
        cfg.components["git"]
            .config
            .get("default_branch")
            .map(String::as_str),
        Some("main")
    );

    let global = Limits {
        timeout_ms: 15_000,
        max_memory_mb: 64,
        max_fuel: 10_000_000,
        max_output_bytes: 65_536,
    };
    let merged = merge_limits(&global, cfg.limits.as_ref());
    // Tightened fields take the smaller project value.
    assert_eq!(merged.timeout_ms, 5_000);
    assert_eq!(merged.max_fuel, 1_000_000);
    assert_eq!(merged.max_output_bytes, 32_768);
    // Escalation attempt (256 MB > 64 MB) is clamped at global 64 MB.
    assert_eq!(merged.max_memory_mb, 64);
}

// mvp-policy-and-mcp-server AC-3: input validation enforces JSON Schema and rejects zombie parameters by default
#[test]
fn test_input_validation_rejects_zombie_parameters() {
    // Notice schema does not explicitly specify additionalProperties.
    let schema = r#"{
        "type": "object",
        "properties": {
            "path": { "type": "string" }
        },
        "required": ["path"]
    }"#;

    validate_tool_input(schema, &json!({ "path": "Cargo.toml" })).expect("valid input should pass");

    let zombie_err = validate_tool_input(
        schema,
        &json!({ "path": "Cargo.toml", "zombie_flag": true }),
    )
    .expect_err("unknown zombie parameter must be rejected");
    assert!(matches!(zombie_err, PolicyError::Validation(_)));
    assert_eq!(zombie_err.category(), "ValidationError");

    let missing_req =
        validate_tool_input(schema, &json!({})).expect_err("missing required field must fail");
    assert!(matches!(missing_req, PolicyError::Validation(_)));
}

// mvp-policy-and-mcp-server AC-4: post-execution output truncation preserves UTF-8 boundaries and includes byte-count metadata
#[test]
fn test_output_truncation_utf8_safe_with_metadata() {
    let short = truncate_output("hello", 64);
    assert!(!short.truncated);
    assert_eq!(short.text, "hello");
    assert_eq!(short.original_bytes, 5);
    assert_eq!(short.returned_bytes, 5);

    // Multi-byte UTF-8 characters ("ä" = 2 bytes, "🚀" = 4 bytes) must not split mid-codepoint.
    let raw = "ä🚀ä🚀ä🚀ä🚀";
    let truncated = truncate_output(raw, 7);
    assert!(truncated.truncated);
    assert_eq!(truncated.original_bytes, raw.len());
    assert!(truncated.returned_bytes <= 7);

    let parsed: serde_json::Value =
        serde_json::from_str(&truncated.text).expect("truncation envelope is valid JSON");
    assert_eq!(parsed["truncated"], true);
    assert_eq!(parsed["original_bytes"], raw.len());
    assert_eq!(parsed["max_output_bytes"], 7);
    assert_eq!(parsed["preview"], "ä🚀");
}

// mvp-policy-and-mcp-server AC-5: HITL cryptographic approval_id resists tampering, unconfirmed bypass, replay, and expiry
#[test]
fn test_hitl_approval_lifecycle_and_tamper_resistance() {
    // Canonical JSON normalizes key ordering.
    assert_eq!(
        canonicalize_json(&json!({"b": 2, "a": 1})),
        canonicalize_json(&json!({"a": 1, "b": 2}))
    );

    let store = ApprovalStore::new();
    let input = json!({"sql": "DELETE FROM users WHERE id = 1", "dry_run": false});

    let challenge = store
        .issue(
            "execute",
            &input,
            Some("fixer"),
            Duration::from_secs(60),
            "destructive SQL requires approval",
        )
        .expect("issue challenge");
    assert_eq!(challenge.approval_id.len(), 64);

    // Unconfirmed token must be rejected.
    assert!(matches!(
        store.verify_and_consume(&challenge.approval_id, "execute", &input, Some("fixer")),
        Err(PolicyError::Permission(_))
    ));

    // Confirm out-of-band.
    store
        .confirm(&challenge.approval_id)
        .expect("out-of-band confirm succeeds");

    // Parameter tampering (TOCTOU) must be rejected.
    let tampered = json!({"sql": "DROP TABLE users", "dry_run": false});
    assert!(matches!(
        store.verify_and_consume(&challenge.approval_id, "execute", &tampered, Some("fixer")),
        Err(PolicyError::Permission(_))
    ));

    // Wrong profile must be rejected.
    assert!(matches!(
        store.verify_and_consume(&challenge.approval_id, "execute", &input, Some("analyzer")),
        Err(PolicyError::Permission(_))
    ));

    // Exact match (even with reordered JSON keys) succeeds once.
    let reordered = json!({"dry_run": false, "sql": "DELETE FROM users WHERE id = 1"});
    store
        .verify_and_consume(&challenge.approval_id, "execute", &reordered, Some("fixer"))
        .expect("confirmed matching challenge succeeds");

    // Replay of consumed token must fail.
    assert!(matches!(
        store.verify_and_consume(&challenge.approval_id, "execute", &input, Some("fixer")),
        Err(PolicyError::Permission(_))
    ));

    // Expired token must fail.
    let short = store
        .issue(
            "execute",
            &input,
            Some("fixer"),
            Duration::from_millis(20),
            "short ttl",
        )
        .expect("issue challenge");
    store
        .confirm(&short.approval_id)
        .expect("confirm before expiry");
    thread::sleep(Duration::from_millis(35));
    assert!(matches!(
        store.verify_and_consume(&short.approval_id, "execute", &input, Some("fixer")),
        Err(PolicyError::Permission(_))
    ));
}
