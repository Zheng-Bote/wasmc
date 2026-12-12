---
status: proposed
date: 2026-12-12
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/notes/v10-concept-checklist.md
---

# ADR 0006 — Policy Behavior Without an Active Agent Profile

## Context

Constitution Security §1 and requirements §10.1 state "deny by default". The rule is implemented at the capability level: no component gets filesystem, network, database, state, or secrets unless its manifest, the host config, and the active profile allow it.

At the tool level, however, `wasmcp serve` without `--profile` (and without a workspace `default_profile`) exposes **every installed tool** to the client. The dispatcher still requires HITL for tools with `access_level = destructive` or `requires_approval = true`, but `mutating` tools run without approval. This behavior is deliberate for single-user local use, but it is not recorded anywhere, and the v1.0 checklist (§1) plans a policy engine with a "deny-by-default fallback" that would contradict it.

## Decision

1. **Current default stays, and is now explicit:** without an active profile, all installed tools are listed and callable; `destructive` and `requires_approval` tools always require out-of-band HITL approval. Capability-level deny-by-default is unaffected.
2. **Visibility:** at startup without a profile, the server emits an `INFO` telemetry event `policy.no_profile` listing the highest access level that is reachable, and `wasmcp doctor` reports "no profile active".
3. **Host-wide default profile:** the host config may define `default_profile`, which applies before a workspace `default_profile`. Precedence: `--profile` → host `default_profile` → workspace `default_profile` (restricted to host-defined profiles, requirements §7.5) → no profile.
4. **v1.0 policy engine:** the declarative rule engine ships with an opt-in host setting `policy.fallback = "deny"`. Whether `deny` becomes the default is decided in the v1.0 policy-engine PRD, with this ADR superseded at that point.

## Consequences

- **Positive:** The gap between "deny by default" and the actual tool-level behavior is documented and visible at runtime. Operators can enforce a baseline profile host-wide.
- **Negative / Trade-offs:** Out of the box, `mutating` tools still run without approval when no profile is set; this remains a conscious usability trade-off for local single-user operation.
- **Constitutional Impact:** None. Clarifies that Security §1 governs capabilities, and that tool-level restriction is provided by Agent Profiles (Security §4).
