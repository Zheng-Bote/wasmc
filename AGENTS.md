<!-- sdd:agents -->
# Agent Guidelines — wasmcp (`wasmc`)

This project follows Spec-Driven Development and is validated with `sdd`. This file applies to every agent; `CLAUDE.md`, `GEMINI.md`, and `.github/copilot-instructions.md` point here.

## Constitution First

[`constitution.md`](constitution.md) is the highest-ranking artifact. Its rules apply to every change without exception. Read it before starting any work.

Precedence in case of conflict:
**Constitution (`constitution.md`) → ADR (`docs/adr/`) → Tech Spec (`docs/design/`) → PRD (`docs/prd/`) → Plan (`docs/plans/`)**.
Do not unilaterally resolve conflicts between equally binding rules—ask the human owner.

The product vision and full requirements specification live in [`docs/requirements.md`](docs/requirements.md).

## Workflow

Idea → PRD → Tech Spec (when required) → Plan → Tests per AC → Implementation → `sdd gate pre-merge` → Merge → Release → Archive.

- Before starting work: run `sdd next` to see current state and the next required step.
- After changes: run `sdd lint`; before opening or updating a PR, run `sdd gate pre-merge`.
- Link every test to its acceptance criterion directly above the `#[test]` attribute (no blank line between comment and attribute):
  ```rust
  // <slug> AC-<n>: <short description>
  #[test]
  fn test_something() { ... }
  ```
- Any change to `constitution.md` requires an ADR referencing it (`SDD-010`).
- Any weakening change to `sdd.config.yaml` (lower profile, new `exclude`, removed layer/path threshold, higher `min_layers_touched`, changed gate override) requires an ADR referencing `sdd.config.yaml` (`SDD-012`).
- Humans decide: baselines (`sdd baseline`), ADR lockfiles (`.sdd/adr-lock.json`), `sdd adopt --apply`, ADR acceptance (`status: accepted`), and PR merges.

## Branch & Pull Request Rules

**Issue first, feature branch, Pull Request — never commit directly to `main`.**

1. **Create an Issue** using `.github/ISSUE_TEMPLATE/feature_spec.md` with problem, goal, scope, non-goals, and acceptance criteria as `AC-<n>`. The PRD feature slug must match the issue and branch slug.
2. **Feature Branch** off `main`, named `feature/<slug>` (or `chore/<slug>` for non-feature setup/maintenance). Never commit directly on `main` — the `pre-merge` CI gate runs only on Pull Requests.
3. **Pull Request** referencing the issue with `Closes #<n>` so GitHub closes it automatically on merge.
4. **Human Merge:** The agent opens the branch and PR, verifies all quality and SDD gates, and reports real command output; it never merges on its own.

## Tech Stack & Quality Gates

- **Language & Runtime:** Rust (`stable`, targets `aarch64-apple-darwin` / Linux host + `wasm32-wasip2` components), Wasmtime (Component Model + WASI Preview 2), WIT (`wit/`).
- **Local Verification Commands:**
  ```bash
  cargo fmt --check
  cargo clippy --all-targets -- -D warnings
  cargo test
  sdd lint
  sdd gate pre-merge
  ```
- Keep STDIO `stdout` strictly for compact newline-delimited JSON-RPC 2.0 frames; emit all structured JSON logs to `stderr`.
- Never place secrets in LLM inputs, tests, logs, or committed config files.

## SDD Tools

`sdd mcp` exposes SDD checks as MCP tools (`sdd_next`, `sdd_lint`, `sdd_check_intent`, `sdd_context`, `sdd_validate_draft`, etc.):

```json
{ "mcpServers": { "sdd": { "command": "sdd", "args": ["mcp"] } } }
```
