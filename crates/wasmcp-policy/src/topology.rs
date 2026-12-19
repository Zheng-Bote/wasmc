use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use wasmcp_runtime::{AccessLevel, ToolMetadata};

use crate::error::PolicyError;
use crate::profile::{AgentProfile, AgentProfileSpec};

fn default_max_delegation_depth() -> usize {
    8
}

/// Multi-agent orchestration topology pattern (`docs/requirements.md` §14.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopologyPattern {
    Sequential,
    Parallel,
    Hierarchical,
    EventDriven,
    Collaborative,
    Hybrid,
}

impl TopologyPattern {
    /// Returns the canonical snake_case representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sequential => "sequential",
            Self::Parallel => "parallel",
            Self::Hierarchical => "hierarchical",
            Self::EventDriven => "event_driven",
            Self::Collaborative => "collaborative",
            Self::Hybrid => "hybrid",
        }
    }
}

/// Top-level `[topology]` metadata header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopologyHeader {
    pub name: String,
    pub pattern: TopologyPattern,
    #[serde(default = "default_max_delegation_depth")]
    pub max_delegation_depth: usize,
    /// Explicitly permits multiple distinct agents to share overlapping write resources
    /// or mutating/destructive tools when set to `true` (`false` by default).
    #[serde(default)]
    pub allow_shared_writes: bool,
}

/// Single agent node definition under `[agents.<name>]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentNodeSpec {
    /// Named `AgentProfile` resolved from inline `[profile.*]` or registry profiles.
    pub profile: String,
    #[serde(default)]
    pub role: String,
    /// Downstream agent names this agent may delegate tasks to (must form an acyclic DAG).
    #[serde(default)]
    pub delegates_to: Vec<String>,
    /// Declared mutable resource scopes owned by this agent (checked for cross-agent overlaps).
    #[serde(default)]
    pub write_resources: Vec<String>,
    /// Interaction turn ceiling (required `> 0` for `collaborative` topologies).
    #[serde(default)]
    pub max_turns: Option<u32>,
}

/// Declarative multi-agent topology manifest (`docs/requirements.md` §9.2 & §14.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopologyManifest {
    pub topology: TopologyHeader,
    #[serde(default)]
    pub agents: BTreeMap<String, AgentNodeSpec>,
    /// Optional inline agent profiles (`[profile.<name>]`) scoped to this topology manifest.
    #[serde(default)]
    pub profile: BTreeMap<String, AgentProfileSpec>,
}

/// Summary produced by successful static analysis of a `TopologyManifest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyReport {
    pub name: String,
    pub pattern: TopologyPattern,
    pub agent_count: usize,
    /// Deterministic topological order from orchestrators/roots to leaf specialists.
    pub topological_order: Vec<String>,
    /// Maximum delegation edge depth found across the DAG.
    pub max_depth: usize,
}

impl TopologyManifest {
    /// Parses a TOML topology manifest without running catalog cross-checks yet.
    pub fn parse_toml(raw: &str) -> Result<Self, PolicyError> {
        let parsed: Self = toml::from_str(raw)
            .map_err(|e| PolicyError::Manifest(format!("invalid topology manifest: {e}")))?;
        Ok(parsed)
    }

    /// Runs full deploy-time static validation (`docs/requirements.md` §9.2 & §14.5):
    /// 1. Structural & reference checks (non-empty name/agents, valid profile references, no self/dangling delegation)
    /// 2. Pattern invariants (`collaborative` requires `max_turns > 0`)
    /// 3. Delegation DAG cycle detection (with exact cycle path) and `max_delegation_depth` check
    /// 4. Capability overlap detection across distinct agents (`write_resources` path/prefix overlaps
    ///    and shared `mutating`/`destructive` tools in resolved profiles unless `allow_shared_writes = true`)
    pub fn validate(
        &self,
        external_profiles: &BTreeMap<String, AgentProfile>,
        catalog: Option<&[ToolMetadata]>,
    ) -> Result<TopologyReport, PolicyError> {
        if self.topology.name.trim().is_empty() {
            return Err(PolicyError::Manifest(
                "topology `name` must not be empty".to_owned(),
            ));
        }
        if self.agents.is_empty() {
            return Err(PolicyError::Manifest(format!(
                "topology `{}` must declare at least one `[agents.<name>]` entry",
                self.topology.name
            )));
        }
        if self.topology.max_delegation_depth == 0 {
            return Err(PolicyError::Manifest(format!(
                "topology `{}` `max_delegation_depth` must be greater than zero",
                self.topology.name
            )));
        }

        // 1. Merge inline `[profile.*]` with external registry profiles and validate structure.
        let mut profiles = external_profiles.clone();
        for (name, spec) in &self.profile {
            let p = AgentProfile::from_spec(name.clone(), spec.clone());
            p.validate_structure()?;
            if let Some(tools) = catalog {
                p.validate_against_catalog(tools)?;
            }
            profiles.insert(name.clone(), p);
        }

        // 2. Validate per-agent references and pattern invariants.
        let mut resolved_profiles: BTreeMap<&str, &AgentProfile> = BTreeMap::new();
        for (agent_name, node) in &self.agents {
            if agent_name.trim().is_empty() {
                return Err(PolicyError::Manifest(
                    "agent name in `[agents.*]` must not be empty".to_owned(),
                ));
            }
            let Some(prof) = profiles.get(&node.profile) else {
                return Err(PolicyError::Manifest(format!(
                    "agent `{agent_name}` references unknown profile `{}`",
                    node.profile
                )));
            };
            resolved_profiles.insert(agent_name.as_str(), prof);

            if self.topology.pattern == TopologyPattern::Collaborative
                && !node.max_turns.is_some_and(|t| t > 0)
            {
                return Err(PolicyError::Manifest(format!(
                    "collaborative topology `{}` requires `max_turns > 0` on agent `{agent_name}`",
                    self.topology.name
                )));
            }

            for target in &node.delegates_to {
                if target == agent_name {
                    return Err(PolicyError::Manifest(format!(
                        "delegation cycle detected in topology `{}`: self-delegation `{agent_name} -> {agent_name}`",
                        self.topology.name
                    )));
                }
                if !self.agents.contains_key(target) {
                    return Err(PolicyError::Manifest(format!(
                        "agent `{agent_name}` delegates to unknown agent `{target}`"
                    )));
                }
            }
        }

        // 3. Detect delegation cycles (3-color DFS reporting exact cycle chain) & compute Kahn topological order.
        detect_delegation_cycles(&self.topology.name, &self.agents)?;
        let (topological_order, max_depth) = compute_topological_order_and_depth(&self.agents);
        if max_depth > self.topology.max_delegation_depth {
            return Err(PolicyError::Manifest(format!(
                "topology `{}` delegation depth {} exceeds `max_delegation_depth` ({})",
                self.topology.name, max_depth, self.topology.max_delegation_depth
            )));
        }

        // 4. Capability-overlap checks across distinct agents (unless explicitly opted in).
        if !self.topology.allow_shared_writes {
            check_write_resource_overlaps(&self.topology.name, &self.agents)?;
            if let Some(tools) = catalog {
                check_mutating_tool_overlaps(&self.topology.name, &resolved_profiles, tools)?;
            }
        }

        Ok(TopologyReport {
            name: self.topology.name.clone(),
            pattern: self.topology.pattern,
            agent_count: self.agents.len(),
            topological_order,
            max_depth,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitColor {
    Unvisited,
    Visiting,
    Visited,
}

fn detect_delegation_cycles(
    topology_name: &str,
    agents: &BTreeMap<String, AgentNodeSpec>,
) -> Result<(), PolicyError> {
    let mut colors: BTreeMap<&str, VisitColor> = agents
        .keys()
        .map(|k| (k.as_str(), VisitColor::Unvisited))
        .collect();
    let mut stack: Vec<&str> = Vec::new();

    for name in agents.keys() {
        if colors.get(name.as_str()) == Some(&VisitColor::Unvisited) {
            dfs_cycle(
                topology_name,
                name.as_str(),
                agents,
                &mut colors,
                &mut stack,
            )?;
        }
    }
    Ok(())
}

fn dfs_cycle<'a>(
    topology_name: &str,
    node: &'a str,
    agents: &'a BTreeMap<String, AgentNodeSpec>,
    colors: &mut BTreeMap<&'a str, VisitColor>,
    stack: &mut Vec<&'a str>,
) -> Result<(), PolicyError> {
    colors.insert(node, VisitColor::Visiting);
    stack.push(node);

    if let Some(spec) = agents.get(node) {
        for next in &spec.delegates_to {
            let next_str = next.as_str();
            match colors
                .get(next_str)
                .copied()
                .unwrap_or(VisitColor::Unvisited)
            {
                VisitColor::Visiting => {
                    let start_idx = stack.iter().position(|&n| n == next_str).unwrap_or(0);
                    let mut chain: Vec<&str> = stack[start_idx..].to_vec();
                    chain.push(next_str);
                    return Err(PolicyError::Manifest(format!(
                        "delegation cycle detected in topology `{topology_name}`: {}",
                        chain.join(" -> ")
                    )));
                }
                VisitColor::Unvisited => {
                    dfs_cycle(topology_name, next_str, agents, colors, stack)?;
                }
                VisitColor::Visited => {}
            }
        }
    }

    stack.pop();
    colors.insert(node, VisitColor::Visited);
    Ok(())
}

fn compute_topological_order_and_depth(
    agents: &BTreeMap<String, AgentNodeSpec>,
) -> (Vec<String>, usize) {
    let mut in_degree: BTreeMap<&str, usize> = agents.keys().map(|k| (k.as_str(), 0)).collect();
    for spec in agents.values() {
        let mut seen_targets: BTreeSet<&str> = BTreeSet::new();
        for target in &spec.delegates_to {
            if seen_targets.insert(target.as_str())
                && let Some(deg) = in_degree.get_mut(target.as_str())
            {
                *deg += 1;
            }
        }
    }

    let mut queue: VecDeque<&str> = in_degree
        .iter()
        .filter_map(|(&name, &deg)| (deg == 0).then_some(name))
        .collect();
    let mut depth: BTreeMap<&str, usize> = agents.keys().map(|k| (k.as_str(), 0)).collect();
    let mut order = Vec::with_capacity(agents.len());

    while let Some(curr) = queue.pop_front() {
        order.push(curr.to_owned());
        let curr_depth = depth.get(curr).copied().unwrap_or(0);
        if let Some(spec) = agents.get(curr) {
            let mut seen_targets: BTreeSet<&str> = BTreeSet::new();
            for target in &spec.delegates_to {
                if !seen_targets.insert(target.as_str()) {
                    continue;
                }
                if let Some(d) = depth.get_mut(target.as_str()) {
                    *d = (*d).max(curr_depth + 1);
                }
                if let Some(deg) = in_degree.get_mut(target.as_str()) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        queue.push_back(target.as_str());
                    }
                }
            }
        }
    }

    let max_depth = depth.values().copied().max().unwrap_or(0);
    (order, max_depth)
}

fn normalize_resource_scope(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn resources_overlap(a: &str, b: &str) -> bool {
    let na = normalize_resource_scope(a);
    let nb = normalize_resource_scope(b);
    if na == nb {
        return true;
    }
    let a_prefix = format!("{na}/");
    let b_prefix = format!("{nb}/");
    nb.starts_with(&a_prefix) || na.starts_with(&b_prefix)
}

fn check_write_resource_overlaps(
    topology_name: &str,
    agents: &BTreeMap<String, AgentNodeSpec>,
) -> Result<(), PolicyError> {
    let entries: Vec<(&String, &AgentNodeSpec)> = agents.iter().collect();
    for i in 0..entries.len() {
        let (agent_a, spec_a) = entries[i];
        for (agent_b, spec_b) in entries.iter().skip(i + 1) {
            for res_a in &spec_a.write_resources {
                for res_b in &spec_b.write_resources {
                    if resources_overlap(res_a, res_b) {
                        return Err(PolicyError::Manifest(format!(
                            "capability overlap in topology `{topology_name}`: agents `{agent_a}` (`{res_a}`) and `{agent_b}` (`{res_b}`) claim overlapping write resources (set `allow_shared_writes = true` to override)"
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}

fn check_mutating_tool_overlaps(
    topology_name: &str,
    resolved_profiles: &BTreeMap<&str, &AgentProfile>,
    catalog: &[ToolMetadata],
) -> Result<(), PolicyError> {
    let mut owners_by_tool: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (&agent_name, &profile) in resolved_profiles {
        for tool in catalog {
            if tool.access_level != AccessLevel::ReadOnly && profile.allows_tool(tool) {
                owners_by_tool
                    .entry(tool.name.as_str())
                    .or_default()
                    .push(agent_name);
            }
        }
    }

    for (tool_name, owners) in owners_by_tool {
        if owners.len() > 1 {
            return Err(PolicyError::Manifest(format!(
                "capability overlap in topology `{topology_name}`: mutating/destructive tool `{tool_name}` is permitted for multiple agents ({}) (set `allow_shared_writes = true` to override)",
                owners.join(", ")
            )));
        }
    }
    Ok(())
}
