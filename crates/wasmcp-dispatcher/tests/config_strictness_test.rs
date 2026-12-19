use wasmcp_dispatcher::HostConfigFile;

// config-strictness AC-1: config.toml refuses an unknown top-level key naming it without echoing the value, while [components.<id>] stays open
#[test]
fn test_host_config_refuses_unknown_top_level_keys() {
    let valid = r#"
default_profile = "analyzer"
[components.demo]
arbitrary_key = "a-value"
"#;
    HostConfigFile::parse_toml(valid).expect("known top-level key and open component map parse");

    let raw = "defualt_profile = \"typo-value-secret\"\n";
    let err = HostConfigFile::parse_toml(raw)
        .expect_err("unknown top-level key refused")
        .to_string();
    assert!(
        err.contains("invalid host config.toml (line 1): unknown field"),
        "{err}"
    );
    assert!(err.contains("defualt_profile"), "{err}");
    assert!(!err.contains("typo-value-secret"), "{err}");
}
