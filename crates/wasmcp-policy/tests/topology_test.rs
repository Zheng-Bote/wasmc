use std::collections::BTreeMap;

use wasmcp_policy::{TopologyManifest, TopologyPattern};
use wasmcp_runtime::{AccessLevel, ToolMetadata};

fn sample_catalog() -> Vec<ToolMetadata> {
    vec![
        ToolMetadata {
            name: "read_file".to_owned(),
            description: "Read a file".to_owned(),
            input_schema: r#"{"type":"object"}"#.to_owned(),
            output_schema: None,
            access_level: AccessLevel::ReadOnly,
            idempotent: true,
            open_world: false,
            supports_dry_run: false,
            requires_approval: false,
        },
        ToolMetadata {
            name: "write_file".to_owned(),
            description: "Write a file".to_owned(),
            input_schema: r#"{"type":"object"}"#.to_owned(),
            output_schema: None,
            access_level: AccessLevel::Mutating,
            idempotent: false,
            open_world: false,
            supports_dry_run: true,
            requires_approval: false,
        },
        ToolMetadata {
            name: "execute".to_owned(),
            description: "Execute SQL mutation".to_owned(),
            input_schema: r#"{"type":"object"}"#.to_owned(),
            output_schema: None,
            access_level: AccessLevel::Destructive,
            idempotent: false,
            open_world: false,
            supports_dry_run: true,
            requires_approval: true,
        },
    ]
}

// v03-agent-tool-and-topologies AC-4: TopologyManifest validates valid DAGs (returning deterministic topological order) and rejects dangling refs, self/cyclic delegations, depth limit violations, and missing collaborative max_turns
#[test]
fn test_topology_dag_validation_cycles_depth_and_collaborative_turns() {
    let valid_toml = r#"
[topology]
name = "devops-team"
pattern = "hierarchical"
max_delegation_depth = 3

[profile.coordinator]
description = "Orchestrator"
max_access_level = "read_only"
enabled_tools = ["read_file"]

[profile.analyzer]
description = "Read-only diagnostics"
max_access_level = "read_only"
enabled_tools = ["read_file"]

[profile.fixer]
description = "Controlled remediation"
max_access_level = "mutating"
enabled_tools = ["read_file", "write_file"]

[agents.coordinator]
profile = "coordinator"
role = "orchestrator"
delegates_to = ["analyzer", "fixer"]

[agents.analyzer]
profile = "analyzer"
role = "diagnostic"
delegates_to = []

[agents.fixer]
profile = "fixer"
role = "remediation"
delegates_to = []
write_resources = ["$WORKSPACE/src"]
"#;

    let manifest = TopologyManifest::parse_toml(valid_toml).expect("parse valid");
    let report = manifest
        .validate(&BTreeMap::new(), Some(&sample_catalog()))
        .expect("valid hierarchical topology");
    assert_eq!(report.name, "devops-team");
    assert_eq!(report.pattern, TopologyPattern::Hierarchical);
    assert_eq!(report.agent_count, 3);
    assert_eq!(report.max_depth, 1);
    assert_eq!(report.topological_order[0], "coordinator");

    // 1. 3-node delegation cycle rejected with exact cycle path
    let cyclic_toml = r#"
[topology]
name = "cyclic-ops"
pattern = "sequential"

[profile.ro]
max_access_level = "read_only"

[agents.alpha]
profile = "ro"
delegates_to = ["beta"]

[agents.beta]
profile = "ro"
delegates_to = ["gamma"]

[agents.gamma]
profile = "ro"
delegates_to = ["alpha"]
"#;
    let cyclic_err = TopologyManifest::parse_toml(cyclic_toml)
        .expect("parse cyclic")
        .validate(&BTreeMap::new(), None)
        .expect_err("cycle must be rejected");
    let msg = cyclic_err.to_string();
    assert!(msg.contains("delegation cycle detected"), "got: {msg}");
    assert!(
        msg.contains("alpha -> beta -> gamma -> alpha"),
        "got: {msg}"
    );

    // 2. Self-delegation rejected
    let self_toml = r#"
[topology]
name = "self-loop"
pattern = "sequential"

[profile.ro]
max_access_level = "read_only"

[agents.solo]
profile = "ro"
delegates_to = ["solo"]
"#;
    assert!(
        TopologyManifest::parse_toml(self_toml)
            .expect("parse")
            .validate(&BTreeMap::new(), None)
            .expect_err("self delegation must fail")
            .to_string()
            .contains("self-delegation")
    );

    // 3. Dangling agent target & unknown profile rejected
    let dangling_toml = r#"
[topology]
name = "dangling"
pattern = "sequential"

[profile.ro]
max_access_level = "read_only"

[agents.a]
profile = "ro"
delegates_to = ["ghost"]
"#;
    assert!(
        TopologyManifest::parse_toml(dangling_toml)
            .expect("parse")
            .validate(&BTreeMap::new(), None)
            .expect_err("dangling agent must fail")
            .to_string()
            .contains("unknown agent `ghost`")
    );

    // 4. Exceeding max_delegation_depth rejected
    let deep_toml = r#"
[topology]
name = "too-deep"
pattern = "sequential"
max_delegation_depth = 1

[profile.ro]
max_access_level = "read_only"

[agents.a]
profile = "ro"
delegates_to = ["b"]

[agents.b]
profile = "ro"
delegates_to = ["c"]

[agents.c]
profile = "ro"
delegates_to = []
"#;
    assert!(
        TopologyManifest::parse_toml(deep_toml)
            .expect("parse")
            .validate(&BTreeMap::new(), None)
            .expect_err("depth > 1 must fail")
            .to_string()
            .contains("exceeds `max_delegation_depth`")
    );

    // 5. Collaborative topology without `max_turns > 0` rejected, succeeds when set
    let collab_missing = r#"
[topology]
name = "collab-no-cap"
pattern = "collaborative"

[profile.ro]
max_access_level = "read_only"

[agents.peer1]
profile = "ro"
"#;
    assert!(
        TopologyManifest::parse_toml(collab_missing)
            .expect("parse")
            .validate(&BTreeMap::new(), None)
            .expect_err("missing max_turns must fail")
            .to_string()
            .contains("max_turns > 0")
    );

    let collab_ok = r#"
[topology]
name = "collab-capped"
pattern = "collaborative"

[profile.ro]
max_access_level = "read_only"

[agents.peer1]
profile = "ro"
max_turns = 5
"#;
    assert!(
        TopologyManifest::parse_toml(collab_ok)
            .expect("parse")
            .validate(&BTreeMap::new(), None)
            .is_ok()
    );
}

// v03-agent-tool-and-topologies AC-5: TopologyManifest detects overlapping write_resources (exact & prefix) and shared mutating/destructive tools across agents unless allow_shared_writes=true
#[test]
fn test_topology_capability_overlap_detection_and_opt_in() {
    // 1. Overlapping write_resources prefix (`$WORKSPACE` vs `$WORKSPACE/src`)
    let prefix_overlap = r#"
[topology]
name = "write-race"
pattern = "parallel"

[profile.ro]
max_access_level = "read_only"

[agents.writer_a]
profile = "ro"
write_resources = ["$WORKSPACE"]

[agents.writer_b]
profile = "ro"
write_resources = ["$WORKSPACE/src"]
"#;
    let err = TopologyManifest::parse_toml(prefix_overlap)
        .expect("parse")
        .validate(&BTreeMap::new(), None)
        .expect_err("overlapping write_resources must fail");
    assert!(err.to_string().contains("capability overlap"));

    // 2. Shared mutating tool (`write_file`) across two agents' resolved profiles
    let tool_overlap = r#"
[topology]
name = "tool-race"
pattern = "parallel"

[profile.fixer_a]
max_access_level = "mutating"
enabled_tools = ["read_file", "write_file"]

[profile.fixer_b]
max_access_level = "mutating"
enabled_tools = ["write_file"]

[agents.a]
profile = "fixer_a"
write_resources = ["$WORKSPACE/a"]

[agents.b]
profile = "fixer_b"
write_resources = ["$WORKSPACE/b"]
"#;
    let tool_err = TopologyManifest::parse_toml(tool_overlap)
        .expect("parse")
        .validate(&BTreeMap::new(), Some(&sample_catalog()))
        .expect_err("shared mutating tool must fail");
    assert!(tool_err.to_string().contains("write_file"));

    // 3. Explicit `allow_shared_writes = true` permits shared write resources and tools
    let opt_in = tool_overlap.replace(
        "pattern = \"parallel\"",
        "pattern = \"parallel\"\nallow_shared_writes = true",
    );
    let ok = TopologyManifest::parse_toml(&opt_in)
        .expect("parse opt-in")
        .validate(&BTreeMap::new(), Some(&sample_catalog()))
        .expect("opt-in succeeds");
    assert_eq!(ok.agent_count, 2);
}
