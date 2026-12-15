//! `secret:<name>` references in the host `config.toml` (ADR 0007).

use std::sync::Arc;

use wasmcp_dispatcher::{
    Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile, SECRETS_KEY_ENV,
};
use wasmcp_policy::ApprovalStore;
use wasmcp_runtime::{Registry, RuntimeEngine};
use wasmcp_telemetry::{BufferSink, SecretString, TelemetrySink};

const ALL_FIELDS: &str = r#"
[components.demo]
api_key = "secret:demo.key"
model = "plain"
[remote_mcp.r]
url = "http://127.0.0.1:1/mcp"
bearer_token = "secret:mcp"
[remote_a2a.a]
url = "http://127.0.0.1:1"
bearer_token = "secret:a2a"
[legacy_stdio.l]
command = "/nonexistent"
[legacy_stdio.l.secrets]
TOKEN = "secret:legacy"
"#;

fn refused(toml: &str) -> String {
    HostConfigFile::parse_toml(toml)
        .expect_err("must be refused")
        .to_string()
}

// encrypted-secret-store AC-4: references resolve in every field that holds a secret
#[test]
fn test_references_resolve_in_secret_fields() {
    let mut config = HostConfigFile::parse_toml(ALL_FIELDS).expect("parse");
    assert_eq!(
        config.unresolved_secrets(),
        [
            "components.demo.api_key",
            "legacy_stdio.l.secrets.TOKEN",
            "remote_a2a.a.bearer_token",
            "remote_mcp.r.bearer_token",
        ]
    );
    let resolved = config
        .resolve_secrets(|name| Some(SecretString::from(format!("value-of-{name}"))))
        .expect("resolve");
    assert_eq!(resolved.len(), 4);
    assert!(config.unresolved_secrets().is_empty());
    let demo = &config.components["demo"];
    assert_eq!(&*demo["api_key"], "value-of-demo.key");
    assert_eq!(&*demo["model"], "plain");
    assert_eq!(
        config.remote_mcp["r"].bearer_token.as_deref(),
        Some("value-of-mcp")
    );
    assert_eq!(
        config.remote_a2a["a"].bearer_token.as_deref(),
        Some("value-of-a2a")
    );
    assert_eq!(
        &*config.legacy_stdio["l"].secrets["TOKEN"],
        "value-of-legacy"
    );
}

// encrypted-secret-store AC-4: unknown names are reported with their fields
#[test]
fn test_unknown_secret_names_field() {
    let mut config = HostConfigFile::parse_toml(ALL_FIELDS).expect("parse");
    let err = config
        .resolve_secrets(|name| (name != "mcp").then(|| SecretString::from("known-value")))
        .expect_err("unknown")
        .to_string();
    assert!(err.contains("remote_mcp.r.bearer_token"), "{err}");
    assert!(err.contains("secret:mcp"), "{err}");
    assert!(!err.contains("known-value"), "{err}");
}

// encrypted-secret-store AC-4: a reference anywhere else, or a malformed one, is refused
#[test]
fn test_misplaced_and_malformed_references_are_refused() {
    for (toml, field) in [
        ("default_profile = \"secret:x\"", "default_profile"),
        ("[remote_mcp.r]\nurl = \"secret:x\"", "remote_mcp.r.url"),
        (
            "[legacy_stdio.l]\ncommand = \"c\"\nargs = [\"secret:x\"]",
            "legacy_stdio.l.args",
        ),
        (
            "[legacy_stdio.l]\ncommand = \"c\"\n[legacy_stdio.l.env]\nA = \"secret:x\"",
            "legacy_stdio.l.env.A",
        ),
        ("[components.c]\nk = \"secret:\"", "components.c.k"),
        ("[components.c]\nk = \"secret:a b\"", "components.c.k"),
        ("[components.c]\nk = \" secret:a\"", "components.c.k"),
        ("[components.c]\nk = \"SECRET:a\"", "components.c.k"),
    ] {
        let err = refused(toml);
        assert!(err.contains(field), "{toml}: {err}");
    }
}

// encrypted-secret-store AC-5: the dispatcher refuses a config with an unresolved reference
#[tokio::test]
async fn test_dispatcher_refuses_unresolved_reference() {
    let dir = tempfile::tempdir().expect("dir");
    let config = || {
        let sink: Arc<dyn TelemetrySink> = Arc::new(BufferSink::new());
        DispatcherConfig {
            registry: Registry::open(dir.path()).expect("registry"),
            engine: Arc::new(RuntimeEngine::new(Arc::clone(&sink)).expect("engine")),
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile::parse_toml(ALL_FIELDS).expect("parse"),
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: sink,
        }
    };
    let sync = Dispatcher::new(config()).expect_err("sync").to_string();
    let asynchronous = Dispatcher::new_async(config())
        .await
        .expect_err("async")
        .to_string();
    for err in [sync, asynchronous] {
        assert!(err.contains("unresolved secret reference"), "{err}");
        assert!(err.contains("components.demo.api_key"), "{err}");
    }
}

// encrypted-secret-store AC-5: a legacy bridge cannot inherit the master key
#[test]
fn test_legacy_bridge_cannot_inherit_master_key() {
    let err = refused(&format!(
        "[legacy_stdio.l]\ncommand = \"c\"\ninherit_env = [\"HOME\", \"{SECRETS_KEY_ENV}\"]"
    ));
    assert!(err.contains(SECRETS_KEY_ENV), "{err}");
}

// encrypted-secret-store AC-6: neither `Debug` nor a parse error shows a value
#[test]
fn test_debug_and_parse_errors_show_no_value() {
    let mut config = HostConfigFile::parse_toml(ALL_FIELDS).expect("parse");
    config
        .resolve_secrets(|_| Some(SecretString::from("resolved-value")))
        .expect("resolve");
    let shown = format!("{config:?}");
    assert!(shown.contains("api_key"), "{shown}");
    assert!(!shown.contains("resolved-value"), "{shown}");

    let err = refused("[components.c]\nk = \"fine\"\napi_key = plaintext-key-value\n");
    assert!(err.contains("line 3"), "{err}");
    assert!(!err.contains("plaintext-key-value"), "{err}");
}

// encrypted-secret-store AC-2: the key file path must be absolute and `[secrets]` has no other key
#[test]
fn test_secrets_section_is_validated() {
    assert!(HostConfigFile::parse_toml("[secrets]\nkey_file = \"/a/b\"").is_ok());
    assert!(refused("[secrets]\nkey_file = \"b\"").contains("absolute"));
    refused("[secrets]\nkeyfile = \"/a/b\"");
}
