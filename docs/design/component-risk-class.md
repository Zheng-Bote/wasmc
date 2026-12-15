---
feature: component-risk-class
status: active
archive-after:
touches:
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - docs/notes/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
---

# Tech Spec — Component Risk Class

Implements `docs/prd/component-risk-class.md`. No new dependency, no change to the manifest, the lock file or the WIT interfaces.

## 1. Computation — AC-1

`crates/wasmcp-runtime/src/risk.rs`:

- `RiskClass` (`L0` to `L4`, ordered) with `as_str()` and `meaning()`.
- `RiskAssessment { class, reasons }` and `RiskAssessment::of(&Permissions)`.

Every declared permission yields one reason and a minimum class; the class is the maximum. Outbound network together with a filesystem or database permission adds the reason for `L3`. Private state does not count for that rule: it holds only what the component stored itself.

Decisions:

- The class is computed on demand and never stored, so that it cannot contradict the manifest.
- It uses the installed manifest, which already contains the overrides from the install. `.wasmcp.toml` can only narrow permissions, so the class is an upper bound.
- The access level that a tool reports about itself does not count, because the component can choose it freely.
- Loopback targets count as network: a local service can have more rights than the component.
- The runtime refuses `process.execute = true`. The rule exists so that such a manifest is never shown as harmless.

## 2. Output — AC-2, AC-3

- `install`: an additional line `risk: L2 (changes data or uses the network): outbound network: example.com:443`.
- `info`: the same content in the line `risk:`.
- `list`: a new column before the description: `<tool>\t<component>\t[<access level>]\t<class>\t<description>`. Scripts that read the description as the fourth column must be adapted.
- `list` decides by `ToolSource`: local components use their installed manifest, `LegacyStdio` is `L4`, every other source is `-`.

Reasons contain paths, database aliases and `host:port` entries of the manifest, and no configuration values. Control characters are escaped, because a manifest can come from a third party.

## 3. Documentation — AC-4

The README contains a table with every class and its meaning. A test compares it with `RiskClass::meaning()`.
