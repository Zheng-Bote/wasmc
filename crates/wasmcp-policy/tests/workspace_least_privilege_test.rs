//! Least-privilege validation of project-local `.wasmcp.toml` (requirements §7.5 rules 1–4).

use std::collections::BTreeMap;

use wasmcp_policy::WorkspaceConfig;
use wasmcp_runtime::{ComponentManifest, SqliteMode};

fn manifests(sqlite_mode: &str) -> BTreeMap<String, ComponentManifest> {
    let llm = ComponentManifest::parse_toml(
        r#"
id = "llm-connect"
version = "0.1.0"
component = "llm.wasm"

[config]
optional_keys = ["llm_api_key", "llm_base_url", "llm_mode", "llm_default_model"]
workspace_overridable_keys = ["llm_default_model"]
"#,
    )
    .expect("llm manifest");
    let db = ComponentManifest::parse_toml(&format!(
        r#"
id = "sqlite"
version = "0.1.0"
component = "sqlite.wasm"

[permissions.sqlite]
databases = [{{ alias = "main", path = "$WORKSPACE/data.db", mode = "{sqlite_mode}" }}]
"#
    ))
    .expect("sqlite manifest");
    BTreeMap::from([("llm-connect".to_owned(), llm), ("sqlite".to_owned(), db)])
}

fn check(toml: &str, sqlite_mode: &str) -> Result<(), String> {
    WorkspaceConfig::parse_toml(toml)
        .expect("parse")
        .validate_against_manifests(&manifests(sqlite_mode))
        .map_err(|e| e.to_string())
}

// workspace-config-least-privilege AC-2: an overridable key is accepted
#[test]
fn test_overridable_key_accepted() {
    check(
        "[components.llm-connect.config]\nllm_default_model = \"small\"\n",
        "read_only",
    )
    .expect("overridable key");
}

// workspace-config-least-privilege AC-2: endpoint, credential and mode keys from a project fail at load time
#[test]
fn test_host_only_and_unlisted_keys_rejected() {
    for key in ["llm_base_url", "llm_api_key", "llm_mode", "unknown_key"] {
        let err = check(
            &format!("[components.llm-connect.config]\n{key} = \"x\"\n"),
            "read_only",
        )
        .expect_err(key);
        assert!(
            err.contains(".wasmcp.toml") && err.contains("llm-connect") && err.contains(key),
            "{key}: {err}"
        );
    }
}

// workspace-config-least-privilege AC-2: config for a component that is not installed fails
#[test]
fn test_unknown_component_rejected() {
    let err = check(
        "[components.ghost.config]\nllm_default_model = \"x\"\n",
        "read_only",
    )
    .expect_err("unknown component");
    assert!(
        err.contains("ghost") && err.contains("not installed"),
        "{err}"
    );
}

// workspace-config-least-privilege AC-3: secret references are rejected even for overridable keys
#[test]
fn test_secret_references_rejected() {
    for value in ["secret:anthropic", "ENV:HOME", " keychain:item"] {
        let err = check(
            &format!("[components.llm-connect.config]\nllm_default_model = \"{value}\"\n"),
            "read_only",
        )
        .expect_err(value);
        assert!(err.contains("host secret"), "{value}: {err}");
    }
}

// workspace-config-least-privilege AC-5: database entries may only narrow declared aliases
#[test]
fn test_database_narrowing_rules() {
    let entry = |alias: &str, path: &str, mode: &str| {
        format!(
            "[components.sqlite]\ndatabases = [{{ alias = \"{alias}\", path = \"{path}\", mode = \"{mode}\" }}]\n"
        )
    };
    // Narrowing read_write -> read_only and rebinding inside $WORKSPACE is allowed.
    check(
        &entry("main", "$WORKSPACE/other.db", "read_only"),
        "read_write",
    )
    .expect("narrow");
    check(
        &entry("main", "$WORKSPACE/other.db", "read_write"),
        "read_write",
    )
    .expect("same mode");

    let widen = check(
        &entry("main", "$WORKSPACE/data.db", "read_write"),
        "read_only",
    )
    .expect_err("widen");
    assert!(widen.contains("widen"), "{widen}");
    let alias = check(&entry("extra", "$WORKSPACE/x.db", "read_only"), "read_only")
        .expect_err("undeclared alias");
    assert!(alias.contains("not declared"), "{alias}");
    let path = check(&entry("main", "/etc/x.db", "read_only"), "read_only").expect_err("path");
    assert!(path.contains("$WORKSPACE/"), "{path}");
    for bad in [
        "$WORKSPACE/../outside.db",
        "$WORKSPACE/",
        "$WORKSPACE//etc/x.db",
        "$WORKSPACE/a/../../x.db",
    ] {
        let err = check(&entry("main", bad, "read_only"), "read_only").expect_err(bad);
        assert!(err.contains("inside `$WORKSPACE/`"), "{bad}: {err}");
    }
    let dup = check(
        "[components.sqlite]\ndatabases = [{ alias = \"main\", path = \"$WORKSPACE/a.db\", mode = \"read_only\" }, { alias = \"main\", path = \"$WORKSPACE/b.db\", mode = \"read_only\" }]\n",
        "read_only",
    )
    .expect_err("duplicate alias");
    assert!(dup.contains("twice"), "{dup}");

    let cfg =
        WorkspaceConfig::parse_toml(&entry("main", "$WORKSPACE/o.db", "read_only")).expect("parse");
    let ov = cfg.sqlite_overrides("sqlite");
    assert_eq!(ov.len(), 1);
    assert_eq!(ov[0].mode, SqliteMode::ReadOnly);
}
