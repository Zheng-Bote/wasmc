# Contributing to `wasmcp` (`wasmc`)

Thank you for contributing to `wasmcp`. Every change follows the permanent rules in [`constitution.md`](constitution.md) and the Spec-Driven Development workflow in [`AGENTS.md`](AGENTS.md).

## Target Platforms

- **macOS:** Apple Silicon (`aarch64-apple-darwin`, macOS 15+)
- **Linux:** `x86_64` and `ARM64` (`aarch64`)

## CI

- **CI ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)):** pull requests run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` on `ubuntu-latest` only, after building the TypeScript reference component (`components/ref-ts`). Pushes to `main` and manual runs run the same job on `ubuntu-latest`, `ubuntu-24.04-arm`, and `macos-15`. A new push to a pull request cancels the outdated PR run; runs on `main` are not cancelled.
- **SDD ([`.github/workflows/sdd.yml`](.github/workflows/sdd.yml)):** `sdd gate pre-merge` on pull requests; `sdd gate pre-release` on `release/**` pushes and manual runs.
- **Security ([`.github/workflows/security.yml`](.github/workflows/security.yml)):** Trivy filesystem scan, OSV-Scanner, `cargo audit`, `cargo deny`, and `govulncheck` (when `go.mod` exists) on pull requests, pushes to `main`, a weekly schedule, and manual runs.
- **Release SBOM ([`.github/workflows/release-sbom.yml`](.github/workflows/release-sbom.yml)):** generates CycloneDX and SPDX SBOMs on published releases or manual runs.

## Workspace Layout

```text
.
├── .github/
│   ├── ISSUE_TEMPLATE/       # Feature spec issue template (AC-<n>)
│   ├── workflows/            # CI, SDD, security, and release-sbom workflows
│   └── copilot-instructions.md
├── AGENTS.md                 # SDD workflow, branching, PR rules, and quality gates
├── CLAUDE.md                 # Entry point pointing to AGENTS.md
├── GEMINI.md                 # Entry point pointing to AGENTS.md
├── CONTRIBUTING.md           # Contributor guide (this file)
├── constitution.md           # Highest-ranking permanent system rules
├── sdd.config.yaml           # SDD profiles, layers, thresholds, and test globs
├── rust-toolchain.toml       # Pinned Rust stable toolchain + wasm32-wasip2 target
├── Cargo.toml                # Cargo workspace root (Rust 2024, MSRV 1.97, workspace lints)
├── Cargo.lock                # Locked workspace dependencies
├── clippy.toml               # Clippy configuration
├── deny.toml                 # cargo-deny license and advisory policy
├── CHANGELOG.md              # Release history
├── LICENSE                   # Apache License 2.0
├── README.md                 # Project landing page
├── wit/
│   ├── wasmcp-tool.wit       # Canonical wasmcp:tool@0.4.0 WIT contracts
│   ├── wasmcp-tool-0.3.wit   # Frozen wasmcp:tool@0.3.0 compatibility WIT contract
│   ├── wasmcp-agent.wit      # Canonical wasmcp:agent@0.2.0 local AgentTool WIT contract
│   └── wasmcp-program.wit    # wasmcp:program@0.1.0 operator-configured programs host interface
├── crates/
│   ├── wasmcp-cli/           # `wasmcp` CLI (serve, call, install, remove, list, info, validate, doctor, approvals, secrets, keygen, sign)
│   ├── wasmcp-mcp/           # MCP STDIO & Streamable HTTP, A2A Gateway, Admin & Session API, local approval IPC
│   ├── wasmcp-policy/        # Profiles, topologies, sessions, circuit breakers, rate limits, shadowing, schema, HITL approvals, host resource limits
│   ├── wasmcp-dispatcher/    # Unified catalog (local WASM tool/agent, remote MCP, legacy STDIO, remote A2A) and routing
│   ├── wasmcp-runtime/       # Wasmtime 51 (on-demand & pooling), tool ABI 0.3.0/0.4.0, SHA-256 + Ed25519, WASI Preview 2, SQLite/PostgreSQL/HTTP, programs, risk classes
│   ├── wasmcp-secrets/       # Host-only encrypted secret store (WCFG, AES-256-GCM, Argon2id, zeroize)
│   ├── wasmcp-telemetry/     # Structured JSON stderr telemetry, SecretString, redaction
│   ├── wasmcp-sdk/           # Guest Rust SDK
│   └── wasmcp-sdk/macros/    # #[wasmcp_tool] proc-macro crate
├── components/
│   ├── README.md             # Tabular component catalog & custom component authoring guide
│   ├── filesystem/           # Built-in filesystem.wasm + manifest.toml
│   ├── git/                  # Built-in git.wasm + manifest.toml
│   ├── sqlite/               # Built-in sqlite.wasm + manifest.toml (default read_only, 7 tools)
│   ├── postgres/             # Built-in postgres.wasm + manifest.toml (Local TCP & Cloud TLS, default read_only, 7 tools)
│   ├── memory/               # Built-in memory.wasm + manifest.toml (state-only)
│   ├── agy-connect/          # Antigravity CLI connector via operator-configured program [programs.agy]
│   ├── opencode-connect/     # Built-in OpenCode V2 HTTP connector (Local & Cloud)
│   ├── claude-connect/       # Built-in Anthropic Claude API connector (Cloud & Local)
│   ├── ollama-connect/       # Built-in Ollama REST API connector (Local & Cloud)
│   ├── omlx-connect/         # Built-in oMLX local model server connector (port 8000)
│   ├── openrouter-connect/   # Built-in OpenRouter gateway connector (Cloud & Local)
│   ├── ref-agent/            # Built-in local AgentTool reference component (wasmcp-agent)
│   └── ref-ts/               # TypeScript reference component (@bytecodealliance/componentize-js)
└── docs/
    ├── README.md             # Documentation index (Diátaxis quadrants + governance)
    ├── tutorial/             # End-to-end onboarding tutorial
    ├── how-to/               # Task-focused operator and integration guides
    ├── reference/            # Code-verified CLI, config, registry, env, and telemetry specs
    ├── explanation/          # Security model and component/trust-boundary explanations
    ├── arc42.md              # Architecture documentation (arc42)
    ├── requirements.md       # Full product vision & requirements specification
    ├── roadmap.md            # Release roadmap (Done, Next, Later)
    ├── docs.json             # Context7 / docs7 navigation index
    ├── todo_review.md        # 3-stage review pipeline & security-gates process note
    ├── adr/                  # Architectural Decision Records (index in docs/adr/README.md)
    ├── design/               # Active feature technical specifications
    ├── prd/                  # Active feature PRDs and acceptance criteria
    ├── plans/                # Active implementation plans
    ├── notes/                # Non-normative planning notes (strategic roadmap, v1.0 checklist)
    ├── img/                  # Documentation images (e.g. business_context.png)
    └── archive/              # Archived PRDs, Tech Specs, and Plans of released versions
```

## Development and Verification

### Prerequisites

- Rust via [`rustup`](https://rustup.rs/) (MSRV `1.97` per [`Cargo.toml`](Cargo.toml)) — use rustup's `cargo` (`$HOME/.cargo/bin/cargo`); [`rust-toolchain.toml`](rust-toolchain.toml) selects `stable`, `rustfmt`, `clippy`, and the `wasm32-wasip2` target needed for components. A system Cargo without that target cannot build components.
- Node.js and `npm` (for building the TypeScript reference component in `components/ref-ts`).
- Python 3 (for running the Legacy STDIO MCP bridge integration tests).
- [`sdd`](https://github.com/Zheng-Bote/sdd_studio) CLI for local specification and gate checks.

### Local Quality Gates

Run these checks before opening or updating a pull request. These gate commands are the exact commands of CI ([`.github/workflows/ci.yml`](.github/workflows/ci.yml), plus the `sdd` checks) and a superset of the short list in [`AGENTS.md`](AGENTS.md):

```bash
npm --prefix components/ref-ts ci --no-audit --no-fund && npm --prefix components/ref-ts run build
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
sdd lint
sdd gate pre-merge
```

Keep STDIO `stdout` strictly for compact newline-delimited JSON-RPC 2.0 frames (emit all logs to `stderr`), and never place secrets in LLM inputs, tests, logs, docs, or committed config files.

## Spec-Driven Development (SDD) Governance

This project enforces Spec-Driven Development with automated CI gates ([`.github/workflows/sdd.yml`](.github/workflows/sdd.yml)). Precedence in case of conflict:

1. **[`constitution.md`](constitution.md)** — Permanent system-wide architecture, security, and strict rules
2. **[`docs/adr/README.md`](docs/adr/README.md)** — Architectural Decision Records
3. **[`docs/design/`](docs/design/)** — Feature Technical Specifications
4. **[`docs/prd/`](docs/prd/)** — Feature PRDs and Acceptance Criteria (`AC-<n>`)
5. **[`docs/plans/`](docs/plans/)** — Implementation Plans

Finished PRDs, Tech Specs, and Plans of released versions live in [`docs/archive/`](docs/archive/).

### Issue → Branch → Pull Request Workflow

Never commit directly to `main`:

1. **Open an Issue** using [`.github/ISSUE_TEMPLATE/feature_spec.md`](.github/ISSUE_TEMPLATE/feature_spec.md) with problem, goal, scope, non-goals, and acceptance criteria (`AC-<n>`).
2. **Create a branch** off `main` named `feature/<slug>` (or `chore/<slug>` for non-feature maintenance).
3. **Link tests to ACs** directly above each `#[test]` attribute (`// <slug> AC-<n>: ...`) and run the local quality gates.
4. **Open a Pull Request** referencing the issue with `Closes #<n>`. Humans decide ADR acceptance (`status: accepted`), baselines, and PR merges.

See [`AGENTS.md`](AGENTS.md) and [`constitution.md`](constitution.md) for the full governance rules.
