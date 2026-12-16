---
feature: connector-loopback-ports
status: archived
archive-after:
touches:
  - components/*-connect/**
  - components/README.md
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-mcp/tests/**
  - crates/wasmcp-dispatcher/tests/**
  - .github/workflows/ci.yml
  - docs/requirements.md
  - docs/arc42.md
  - docs/docs.json
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# Tech Spec — Concrete Loopback Ports in Built-in Connector Manifests

Implements `docs/prd/connector-loopback-ports.md` under constitution Security §1 and requirements §10.2 layer 6. No WIT change, no new dependency.

## 1. Connector manifests — AC-1

| Connector | `permissions.network.outbound` |
| :--- | :--- |
| `ollama-connect` | `["127.0.0.1:11434", "localhost:11434", "ollama.com:443"]` |
| `claude-connect` | `["api.anthropic.com:443", "127.0.0.1:11434", "localhost:11434"]` |
| `openrouter-connect` | `["openrouter.ai:443", "127.0.0.1:11434", "localhost:11434"]` |
| `opencode-connect` | `["127.0.0.1:49374", "localhost:49374"]` |
| `agy-connect` | `[]` |

The ports are the `DEFAULT_LOCAL_*` constants of the connectors. `agy_address` is mandatory and its port changes, so there is no port to ship: the operator grants it with `--allow-outbound 127.0.0.1:<port>`, or knowingly `127.0.0.1:*`. A test compares the manifests with the table and rejects any wildcard.

## 2. Allowlist validation — AC-3

New `pub fn validate_outbound(&self) -> Result<(), RuntimeError>` on `ComponentManifest`, which calls `parse_outbound_allowlist`. Callers: `Registry::install_with_options` (always, on the publisher's manifest before overrides; the check of the merged list stays), `wasmcp validate` and `wasmcp sign`.

It is deliberately not part of `ComponentManifest::validate`: `parse_toml` also loads installed manifests, and the dispatcher stops at the first one that fails. `RuntimeEngine::execute_invocation` keeps refusing an invalid allowlist at call time.

## 3. Egress refusal — AC-2

The error of `HostHttpClient` for an address outside the allowlist names `host:port` and the remedy `wasmcp install --allow-outbound <host:port>`. It contains no path, query or credentials.

## 4. Tests — AC-1 to AC-4

E2E tests that install a production manifest and use a mock on an ephemeral port grant exactly that port through `InstallOptions::extra_outbound`. Production manifests are not loosened for tests.

`test_legacy_stdio_stderr_redacted_telemetry` polls for the `legacy_stdio_stderr` event with a 5 s deadline, as in #81.

## 5. CI — AC-4

`ubuntu-24.04-arm` joins the matrix of the `rust` job in `.github/workflows/ci.yml` (GitHub-hosted, available for public repositories). Steps and permissions are unchanged.

## 6. Migration and documentation — AC-5

Installed components are unaffected until they are reinstalled. After that, a connector on a non-default local port needs `--allow-outbound`. The CHANGELOG marks this as a behaviour change.
