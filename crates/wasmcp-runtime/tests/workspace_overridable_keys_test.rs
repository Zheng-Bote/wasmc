//! Manifest validation for project-overridable config keys (requirements §7.5 rules 1–2).

use wasmcp_runtime::{ComponentManifest, is_host_only_config_key};

fn manifest_with(optional: &str, overridable: &str) -> String {
    format!(
        r#"
id = "demo"
version = "0.1.0"
component = "demo.wasm"

[config]
optional_keys = [{optional}]
workspace_overridable_keys = [{overridable}]
"#
    )
}

// workspace-config-least-privilege AC-1: a declared, non-sensitive key may be overridable
#[test]
fn test_declared_harmless_key_is_overridable() {
    let m = ComponentManifest::parse_toml(&manifest_with(
        r#""demo_default_model", "demo_api_key""#,
        r#""demo_default_model""#,
    ))
    .expect("valid manifest");
    assert!(m.config.is_workspace_overridable("demo_default_model"));
    assert!(!m.config.is_workspace_overridable("demo_api_key"));
}

// workspace-config-least-privilege AC-1: an overridable key must be declared
#[test]
fn test_undeclared_overridable_key_is_rejected() {
    let err =
        ComponentManifest::parse_toml(&manifest_with(r#""demo_default_model""#, r#""demo_other""#))
            .expect_err("undeclared key");
    assert!(err.to_string().contains("not declared"), "{err}");
}

// workspace-config-least-privilege AC-1: credentials, endpoints and modes can never be overridable
#[test]
fn test_host_only_overridable_key_is_rejected() {
    for key in [
        "demo_api_key",
        "demo_base_url",
        "demo_mode",
        "demo_password",
        "demo_address",
        "demo_csrf_token",
    ] {
        let err = ComponentManifest::parse_toml(&manifest_with(
            &format!("\"{key}\""),
            &format!("\"{key}\""),
        ))
        .expect_err("host-only key");
        assert!(err.to_string().contains("host-only"), "{key}: {err}");
    }
}

// workspace-config-least-privilege AC-1: host-only classification by suffix, case-insensitive
#[test]
fn test_host_only_classification() {
    for key in [
        "anthropic_api_key",
        "ollama_base_url",
        "claude_mode",
        "opencode_password",
        "opencode_username",
        "agy_csrf_token",
        "agy_address",
        "agent_secret",
        "PG_DSN",
        "db_host",
        "db_port",
        "db_user",
        "signing_key",
        "password",
        "url",
        "token",
        "mode",
        "api-key",
        "base-url",
        "Service.Token",
    ] {
        assert!(is_host_only_config_key(key), "{key} must be host-only");
    }
    for key in [
        "claude_default_model",
        "ollama_embed_model",
        "default_branch",
        "greeting_prefix",
        "agent_persona",
        "anthropic_version",
        "openrouter_app_name",
    ] {
        assert!(
            !is_host_only_config_key(key),
            "{key} must be overridable-capable"
        );
    }
}

// workspace-config-least-privilege AC-7: built-in manifests declare only non-sensitive overridable keys, as specified in the tech spec
#[test]
fn test_builtin_manifests_overridable_keys() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("components");
    let expected: &[(&str, &[&str])] = &[
        (
            "claude-connect",
            &["claude_default_model", "anthropic_version"],
        ),
        (
            "ollama-connect",
            &["ollama_default_model", "ollama_embed_model"],
        ),
        (
            "omlx-connect",
            &[
                "omlx_default_model",
                "omlx_embed_model",
                "omlx_rerank_model",
            ],
        ),
        (
            "openrouter-connect",
            &[
                "openrouter_default_model",
                "openrouter_embed_model",
                "openrouter_app_name",
            ],
        ),
        ("agy-connect", &["agy_default_model"]),
        ("git", &["default_branch"]),
        ("ref-ts", &["greeting_prefix"]),
        ("ref-agent", &["agent_persona"]),
        ("opencode-connect", &[]),
        ("filesystem", &[]),
        ("memory", &[]),
        ("sqlite", &[]),
        ("postgres", &[]),
    ];
    for (component, keys) in expected {
        let raw = std::fs::read_to_string(root.join(component).join("manifest.toml"))
            .unwrap_or_else(|e| panic!("{component}: {e}"));
        let manifest = ComponentManifest::parse_toml(&raw)
            .unwrap_or_else(|e| panic!("{component} manifest invalid: {e}"));
        assert_eq!(
            manifest.config.workspace_overridable_keys, *keys,
            "{component}"
        );
        for key in &manifest.config.workspace_overridable_keys {
            assert!(!is_host_only_config_key(key), "{component}: {key}");
        }
    }
}

// workspace-config-least-privilege AC-1: a PostgreSQL database config_key (DSN) can never be overridable
#[test]
fn test_postgres_config_key_not_overridable() {
    let err = ComponentManifest::parse_toml(
        r#"
id = "pgdemo"
version = "0.1.0"
component = "pg.wasm"

[config]
optional_keys = ["crm_conn"]
workspace_overridable_keys = ["crm_conn"]

[permissions.postgres]
databases = [{ alias = "crm", config_key = "crm_conn", mode = "read_only" }]
"#,
    )
    .expect_err("postgres config_key");
    assert!(err.to_string().contains("PostgreSQL"), "{err}");
}

// workspace-config-least-privilege AC-5: a dangling symlink inside $WORKSPACE cannot make a read_write database escape the workspace
#[cfg(unix)]
#[test]
fn test_dangling_symlink_cannot_escape_workspace() {
    let ws = tempfile::TempDir::new().expect("ws");
    let outside = tempfile::TempDir::new().expect("outside");
    let target = outside.path().join("stolen.db");
    std::os::unix::fs::symlink(&target, ws.path().join("evil.db")).expect("symlink");

    let manifest = ComponentManifest::parse_toml(
        r#"
id = "sqlite"
version = "0.1.0"
component = "sqlite.wasm"

[permissions.sqlite]
databases = [{ alias = "main", path = "$WORKSPACE/evil.db", mode = "read_write" }]
"#,
    )
    .expect("manifest");
    let err = wasmcp_runtime::sqlite::resolve_sqlite_databases(
        &manifest.permissions.sqlite,
        Some(ws.path()),
    )
    .expect_err("dangling symlink must be rejected");
    assert!(err.to_string().contains("canonicalize"), "{err}");
    assert!(
        !target.exists(),
        "no file may be created outside the workspace"
    );
}
