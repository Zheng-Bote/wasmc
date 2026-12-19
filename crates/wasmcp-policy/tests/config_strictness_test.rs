use wasmcp_policy::{PolicyError, ProfileBundle, TopologyManifest};

// config-strictness AC-1: profile files refuse unknown keys at the top level and in [profile.<name>], naming the key
#[test]
fn test_profile_refuses_unknown_keys() {
    let valid = r#"
[profile.analyzer]
description = "Read-only"
max_access_level = "read_only"
enabled_tools = ["read_file"]
"#;
    ProfileBundle::parse_toml(valid).expect("valid profile parses");

    let top = "profle = { analyzer = { max_access_level = \"read_only\" } }\n";
    let err = ProfileBundle::parse_toml(top).expect_err("unknown top-level key refused");
    assert!(
        matches!(&err, PolicyError::Manifest(_)),
        "wrong error type: {err:?}"
    );
    let msg = err.to_string();
    assert!(msg.contains("profle"), "{msg}");

    let spec = r#"
[profile.analyzer]
max_access_level = "read_only"
max_acess_level = "mutating"
"#;
    let err = ProfileBundle::parse_toml(spec).expect_err("unknown profile key refused");
    assert!(
        matches!(&err, PolicyError::Manifest(_)),
        "wrong error type: {err:?}"
    );
    let msg = err.to_string();
    assert!(msg.contains("max_acess_level"), "{msg}");
}

// config-strictness AC-1: topology manifests refuse unknown keys at every level (top level, [topology], [agents.<name>], [profile.<name>]), naming the key
#[test]
fn test_topology_refuses_unknown_keys() {
    let valid = r#"
[topology]
name = "devops"
pattern = "sequential"

[agents.coordinator]
profile = "ro"

[profile.ro]
max_access_level = "read_only"
"#;
    TopologyManifest::parse_toml(valid).expect("valid topology parses");

    let cases = [
        (
            "extra_root = \"x\"\n[topology]\nname = \"t\"\npattern = \"sequential\"\n",
            "extra_root",
        ),
        (
            "[topology]\nname = \"t\"\npattern = \"sequential\"\nextra_header = 1\n",
            "extra_header",
        ),
        (
            "[topology]\nname = \"t\"\npattern = \"sequential\"\n[agents.a]\nprofile = \"ro\"\nextra_agent = true\n",
            "extra_agent",
        ),
        (
            "[topology]\nname = \"t\"\npattern = \"sequential\"\n[profile.ro]\nmax_access_level = \"read_only\"\nextra_profile = \"x\"\n",
            "extra_profile",
        ),
    ];
    for (raw, key) in cases {
        let err = TopologyManifest::parse_toml(raw).expect_err(key);
        assert!(
            matches!(&err, PolicyError::Manifest(_)),
            "wrong error type for {key}: {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("invalid topology manifest"), "{msg}");
        assert!(msg.contains(key), "{msg}");
    }
}
