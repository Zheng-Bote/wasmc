use std::path::PathBuf;

use wasmcp_runtime::{ComponentManifest, RiskAssessment, RiskClass};

fn assess(permissions: &str) -> RiskAssessment {
    let raw = format!("id = \"x\"\nversion = \"1\"\ncomponent = \"x.wasm\"\n{permissions}");
    RiskAssessment::of(
        &ComponentManifest::parse_toml(&raw)
            .expect("manifest")
            .permissions,
    )
}

const READ: &str = "[permissions.filesystem]\nread = [\"$WORKSPACE\"]\n";
const WRITE: &str = "[permissions.filesystem]\nwrite = [\"$WORKSPACE/out\"]\n";
const NET: &str = "[permissions.network]\noutbound = [\"example.com:443\"]\n";
const STATE: &str = "[permissions.state]\nenabled = true\n";

fn sqlite(mode: &str) -> String {
    format!(
        "[permissions.sqlite]\ndatabases = [{{ alias = \"main\", path = \"$WORKSPACE/d.db\", mode = \"{mode}\" }}]\n"
    )
}

fn postgres(mode: &str) -> String {
    format!(
        "[permissions.postgres]\ndatabases = [{{ alias = \"pg\", config_key = \"url\", mode = \"{mode}\" }}]\n"
    )
}

// component-risk-class AC-1: each permission and each combination leads to its class
#[test]
fn test_risk_class_follows_permissions() {
    use RiskClass::{L0, L1, L2, L3, L4};
    let cases = [
        (String::new(), L0),
        (READ.to_owned(), L1),
        (STATE.to_owned(), L1),
        (sqlite("read_only"), L1),
        (postgres("read_only"), L2),
        (WRITE.to_owned(), L2),
        (sqlite("read_write"), L2),
        (postgres("read_write"), L2),
        (NET.to_owned(), L2),
        (format!("{STATE}{NET}"), L3),
        (format!("{READ}{}", postgres("read_only")), L3),
        (
            format!("{}{}", sqlite("read_only"), postgres("read_write")),
            L3,
        ),
        (format!("{READ}{NET}"), L3),
        (format!("{WRITE}{NET}"), L3),
        (format!("{}{NET}", sqlite("read_only")), L3),
        (format!("{}{NET}", postgres("read_only")), L3),
        (
            "[permissions.postgres]\ndatabases = [{ alias = \"a\", config_key = \"a\" }, { alias = \"b\", config_key = \"b\" }]\n".to_owned(),
            L3,
        ),
        ("[permissions.process]\nexecute = true\n".to_owned(), L4),
    ];
    for (permissions, class) in cases {
        assert_eq!(assess(&permissions).class, class, "{permissions}");
    }
    assert!(L0 < L1 && L1 < L2 && L2 < L3 && L3 < L4);
}

// component-risk-class AC-1: the text names the class, its meaning and every reason
#[test]
fn test_risk_assessment_names_all_reasons() {
    assert_eq!(assess("").to_string(), "L0 (isolated)");
    assert_eq!(
        assess(&format!("{READ}{STATE}{NET}")).to_string(),
        "L3 (can pass data on): filesystem read: $WORKSPACE; private persistent state; \
         outbound network: example.com:443; data access together with another network target"
    );
    for (permissions, reason) in [
        (WRITE.to_owned(), "filesystem write: $WORKSPACE/out"),
        (sqlite("read_only"), "sqlite read: main"),
        (sqlite("read_write"), "sqlite write: main"),
        (postgres("read_only"), "postgres read over the network: pg"),
        (
            postgres("read_write"),
            "postgres write over the network: pg",
        ),
        (
            "[permissions.process]\nexecute = true\n".to_owned(),
            "process execution",
        ),
    ] {
        assert_eq!(assess(&permissions).reasons, [reason]);
    }
}

// component-risk-class AC-1: the classes of the built-in components
#[test]
fn test_risk_class_of_builtin_components() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../components");
    for (id, class) in [
        ("agy-connect", RiskClass::L4),
        ("ref-agent", RiskClass::L0),
        ("git", RiskClass::L1),
        ("memory", RiskClass::L1),
        ("sqlite", RiskClass::L1),
        ("postgres", RiskClass::L2),
        ("filesystem", RiskClass::L2),
        ("claude-connect", RiskClass::L2),
    ] {
        let raw = std::fs::read_to_string(root.join(id).join("manifest.toml")).expect("read");
        let manifest = ComponentManifest::parse_toml(&raw).expect("manifest");
        assert_eq!(
            RiskAssessment::of(&manifest.permissions).class,
            class,
            "{id}"
        );
    }
}

// component-risk-class AC-2: manifest texts cannot forge output lines or control the terminal
#[test]
fn test_risk_assessment_escapes_control_characters() {
    let text = assess(
        "[permissions.filesystem]\nread = [\"$WORKSPACE\\nrisk: L0 (isolated)\\u001b[2K\\u202e\"]\n",
    )
    .to_string();
    assert!(!text.contains(['\n', '\u{1b}', '\u{202e}']), "{text:?}");
}

// component-risk-class AC-3: a tool name or description cannot forge a column of `list`
#[test]
fn test_printable_escapes_only_unsafe_characters() {
    assert_eq!(
        wasmcp_runtime::printable("a\tL0\r\n\u{1b}[K"),
        "a\\tL0\\r\\n\\u{1b}[K"
    );
    let harmless = "Größe \"x\" C:\\dir 日本 👍";
    assert_eq!(wasmcp_runtime::printable(harmless), harmless);
}

// docs-slim-readme AC-4: reads docs/explanation/security-model.md since README.md is a landing page
// component-risk-class AC-4: the security model explanation explains every class with the meaning that the CLI prints
#[test]
fn test_docs_document_every_risk_class() {
    use RiskClass::{L0, L1, L2, L3, L4};
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/explanation/security-model.md");
    let doc = std::fs::read_to_string(path).expect("security model");
    for class in [L0, L1, L2, L3, L4] {
        let row = format!("| `{}` | {} |", class.as_str(), class.meaning());
        assert!(doc.contains(&row), "{row}");
    }
}
