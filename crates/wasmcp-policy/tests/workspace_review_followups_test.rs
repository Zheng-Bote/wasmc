//! Registry-free checks, strict schema and defense-in-depth filtering of `.wasmcp.toml`
//! (`docs/archive/prd/workspace-config-review-followups.md`).

use std::collections::{BTreeMap, HashMap};

use wasmcp_policy::{WorkspaceComponentConfig, WorkspaceConfig};
use wasmcp_runtime::ConfigSpec;

fn parse_err(toml: &str) -> String {
    WorkspaceConfig::parse_toml(toml)
        .expect_err("must be rejected")
        .to_string()
}

// workspace-config-review-followups AC-2: host-only keys are rejected at parse time without a registry
#[test]
fn test_parse_rejects_host_only_keys() {
    for key in [
        "llm_base_url",
        "llm_api_key",
        "opencode_password",
        "password",
        "api-key",
        "llm_mode",
    ] {
        let err = parse_err(&format!(
            "[components.llm-connect.config]\n\"{key}\" = \"x\"\n"
        ));
        assert!(
            err.contains(".wasmcp.toml")
                && err.contains("llm-connect")
                && err.contains(key)
                && err.contains("host-only"),
            "{key}: {err}"
        );
    }
    WorkspaceConfig::parse_toml("[components.llm-connect.config]\nllm_default_model = \"small\"\n")
        .expect("harmless key passes the static checks");
}

// workspace-config-review-followups AC-2: secret references are rejected at parse time without a registry
#[test]
fn test_parse_rejects_secret_references() {
    for value in ["secret:anthropic", "ENV:HOME", " keychain:item"] {
        let err = parse_err(&format!(
            "[components.llm-connect.config]\nllm_default_model = \"{value}\"\n"
        ));
        assert!(err.contains("host secret"), "{value}: {err}");
    }
}

// workspace-config-review-followups AC-2: database paths outside `$WORKSPACE/` are rejected at parse time without a registry
#[test]
fn test_parse_rejects_invalid_database_paths() {
    for bad in [
        "/etc/x.db",
        "data.db",
        "$WORKSPACE/",
        "$WORKSPACE/.",
        "$WORKSPACE/../outside.db",
        "$WORKSPACE//etc/x.db",
        "$WORKSPACE/a/../../x.db",
    ] {
        let err = parse_err(&format!(
            "[components.sqlite]\ndatabases = [{{ alias = \"main\", path = \"{bad}\", mode = \"read_only\" }}]\n"
        ));
        assert!(
            err.contains("sqlite") && err.contains("main") && err.contains("$WORKSPACE/"),
            "{bad}: {err}"
        );
    }
}

// workspace-config-review-followups AC-4: unknown tables, keys and database fields are rejected and named
#[test]
fn test_unknown_fields_rejected() {
    for (toml, field) in [
        (
            "[legacy_stdio.evil]\ncommand = \"/bin/sh\"\n",
            "legacy_stdio",
        ),
        ("[remote_mcp.x]\nurl = \"http://x\"\n", "remote_mcp"),
        ("default_profil = \"analyzer\"\n", "default_profil"),
        ("[limits]\ntimeout = 5\n", "timeout"),
        (
            "[components.postgres]\npostgres = [{ alias = \"a\" }]\n",
            "postgres",
        ),
        (
            "[components.sqlite]\ndatabases = [{ alias = \"main\", path = \"$WORKSPACE/a.db\", mode = \"read_only\", config_key = \"dsn\" }]\n",
            "config_key",
        ),
    ] {
        let err = parse_err(toml);
        assert!(err.contains(field), "{field}: {err}");
    }
}

// workspace-config-review-followups AC-5: overridable_config drops host-only keys and secret values even without validation
#[test]
fn test_overridable_config_defense_in_depth() {
    // Built directly, bypassing `parse_toml` and `validate_against_manifests`.
    let cfg = WorkspaceConfig {
        components: BTreeMap::from([(
            "llm-connect".to_owned(),
            WorkspaceComponentConfig {
                databases: Vec::new(),
                config: HashMap::from([
                    ("llm_default_model".to_owned(), "small".to_owned()),
                    (
                        "llm_base_url".to_owned(),
                        "http://127.0.0.1:8080".to_owned(),
                    ),
                    ("llm_style".to_owned(), "secret:anthropic".to_owned()),
                ]),
            },
        )]),
        ..WorkspaceConfig::default()
    };
    // A (mis-)configured spec that lists every key as overridable.
    let spec = ConfigSpec {
        optional_keys: vec![
            "llm_default_model".to_owned(),
            "llm_base_url".to_owned(),
            "llm_style".to_owned(),
        ],
        workspace_overridable_keys: vec![
            "llm_default_model".to_owned(),
            "llm_base_url".to_owned(),
            "llm_style".to_owned(),
        ],
        ..ConfigSpec::default()
    };
    let got = cfg.overridable_config("llm-connect", &spec);
    assert_eq!(
        got,
        vec![("llm_default_model".to_owned(), "small".to_owned())]
    );
}

// workspace-config-review-followups AC-7: the `.wasmcp.toml` example in requirements §9.3 parses under the strict schema
#[test]
fn test_requirements_example_parses() {
    let doc = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/requirements.md"),
    )
    .expect("requirements.md");
    let section = doc
        .split("## 9.3 Project-Local Configuration")
        .nth(1)
        .expect("§9.3 present");
    let example = section
        .split("```toml")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .expect("toml example in §9.3");
    let cfg = WorkspaceConfig::parse_toml(example).expect("example parses");
    assert_eq!(cfg.default_profile.as_deref(), Some("analyzer"));
    assert_eq!(cfg.sqlite_overrides("sqlite").len(), 1);
}
