# Architectural Decision Records (ADRs)

Binding architectural and security decisions for `wasmcp` (`wasmc`), subordinate only to [`constitution.md`](../../constitution.md). See [`AGENTS.md`](../../AGENTS.md) for ADR governance and acceptance rules.

| Number | Title | Status | Date |
| :--- | :--- | :--- | :--- |
| 0001 | [Tech Stack and Workspace Layout](0001-tech-stack-and-workspace-layout.md) | `accepted` | 2026-12-10 |
| 0002 | [Sandbox, Execution Isolation, and Capability Model](0002-sandbox-and-capability-isolation.md) | `accepted` | 2026-12-10 |
| 0003 | [Network Transports and Authentication](0003-network-transports-and-authentication.md) | `accepted` | 2026-12-12 |
| 0004 | [Legacy STDIO Bridge as Host-Level Process Execution](0004-legacy-stdio-bridge-host-process-execution.md) | `accepted` | 2026-12-12 |
| 0005 | [Artifact Integrity: AOT Cache, Manifest Signing, and Audit Anchors](0005-artifact-integrity-and-signing.md) | `accepted` | 2026-12-12 |
| 0006 | [Policy Behavior Without an Active Agent Profile](0006-policy-without-active-profile.md) | `accepted` | 2026-12-12 |
| 0007 | [Encrypted Host Secret Store and Secret Handles](0007-encrypted-host-secret-store-and-secret-handles.md) | `accepted` | 2026-12-12 |
| 0008 | [Local Out-of-Band Approval Channel (Unix Domain Socket)](0008-local-approval-channel.md) | `accepted` | 2026-12-13 |
| 0009 | [Approval Socket Permissions Without a umask](0009-approval-socket-permissions-without-umask.md) | `accepted` | 2026-12-14 |
| 0010 | [Host-Enforced Dry Runs and Mode-Bound Approvals](0010-host-enforced-dry-runs.md) | `accepted` | 2026-12-14 |
| 0011 | [Host Resource Bounds for Stores and Bridged Frames](0011-host-resource-bounds.md) | `accepted` | 2026-12-14 |
| 0012 | [Hidden Terminal Input for Passphrases and Secret Values](0012-hidden-terminal-input.md) | `accepted` | 2026-12-15 |
| 0013 | [Tool ABI 0.4.0 Next to 0.3.0 and Strict Secret Handles](0013-tool-abi-0-4-and-strict-secret-handles.md) | `accepted` | 2026-12-15 |
| 0014 | [Operator-Configured Programs as a Host Capability](0014-operator-configured-programs.md) | `accepted` | 2026-12-16 |
| 0015 | [`rustix` for Ending Process Groups](0015-process-group-termination.md) | `accepted` | 2026-12-16 |
| 0016 | [MCP 2026-07-28 Next to 2025-11-25](0016-mcp-2026-07-28-dual-era.md) | `accepted` | 2026-12-17 |
| 0017 | [The Operator Decides the Access Level of Tools of Other Servers](0017-access-levels-of-other-servers.md) | `accepted` | 2026-12-17 |
| 0018 | [Reading All Pages of the Tool List of Other Servers](0018-tool-list-pages-of-other-servers.md) | `accepted` | 2026-12-18 |
| 0019 | [Component Manifests Refuse Unknown Keys, Also When Loaded](0019-strict-component-manifests.md) | `accepted` | 2026-12-20 |
