# Upgrade `wasmcp`

Upgrade the `wasmcp` CLI and installed components to a newer release, check whether a component reinstall is needed, and apply release-specific migration steps.

All commands below use `~/.wasmcp` by default; pass `--registry <dir>` or set `WASMCP_HOME` to upgrade another registry.

## Prerequisites

- Existing `wasmc` checkout at `/path/to/wasmc` and an initialized `~/.wasmcp` registry.
- Rust via `rustup` matching the new release's [`rust-toolchain.toml`](../../rust-toolchain.toml).

## 1. Check release notes that need action

Before replacing the binary, review [Release notes that need action](#release-notes-that-need-action) below for every version between your current `wasmcp --version` and the target release.

## 2. Stop running servers and update the CLI

1. Stop any standalone `wasmcp serve` processes (and pause or prepare to restart MCP clients that spawn `wasmcp serve`).

2. Pull the target release and rebuild/reinstall the CLI:

   ```bash
   cd /path/to/wasmc
   git fetch --tags
   git checkout <tag>   # for example v0.7.0
   cargo install --path crates/wasmcp-cli --locked
   ```

   If you run directly from `target/release/wasmcp`, run `cargo build --release -p wasmcp-cli` instead of `cargo install`.

## 3. Reinstall components only when needed

You do **not** need to reinstall components after every host upgrade:

- **Host-only or Wasmtime upgrades (same WIT ABI):** `registry.lock` pins each component's `engine_fingerprint` (derived from Wasmtime's precompile compatibility hash). When you upgrade `wasmcp` to a newer Wasmtime version, existing components keep working: on the first tool call, `RuntimeEngine` detects the changed `engine_fingerprint`, silently recompiles the AOT `.cwasm` from the SHA-256-verified `.wasm`, and updates `cwasm_sha256` and `engine_fingerprint` in `registry.lock`. Legacy `v0.3` lock entries that lacked `cwasm_sha256` or `manifest_sha256` are pinned on first load (emitting a `WARN` `security.artifact_repinned` event).
- **When to reinstall components:** reinstall whenever a release updates built-in component code, manifests, or ABI requirements (see the release notes below). Rebuilding and reinstalling replaces the stored manifest, so pass any `--allow-outbound` or `--db-mode` flags you previously used:

  ```bash
  for comp in filesystem git sqlite memory; do
    cargo build --release --manifest-path "components/$comp/Cargo.toml" \
      --target wasm32-wasip2 --target-dir target/wasm-components
  done

  wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_filesystem.wasm \
    --manifest components/filesystem/manifest.toml
  wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_git.wasm \
    --manifest components/git/manifest.toml
  wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_sqlite.wasm \
    --manifest components/sqlite/manifest.toml
  wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_memory.wasm \
    --manifest components/memory/manifest.toml
  ```

  If an installed component carries a `wasmcp-v2` signature, replacing it with an unsigned or `wasmcp-v1` build is refused until you run `wasmcp remove <component-id>` first.

## 4. Apply config migrations and restart

1. Apply any `~/.wasmcp/config.toml`, `.wasmcp.toml`, or profile changes required by the release notes below.
2. Restart standalone `wasmcp serve` processes and reconnect your MCP clients.

## Verify

Run `wasmcp doctor` (add `--workspace /path/to/workspace` if you use `.wasmcp.toml`) and check the CLI version and tool list:

```bash
wasmcp --version
wasmcp doctor --workspace /path/to/workspace
wasmcp list
```

`wasmcp doctor` must exit `0`.

## Release notes that need action

Only entries from [`CHANGELOG.md`](../../CHANGELOG.md) (`Unreleased` and `v0.4.0` through `v0.7.0`) that require operator action are listed here.

### Unreleased

See [`CHANGELOG.md` — Unreleased](../../CHANGELOG.md#unreleased). Component manifests refuse unknown keys, also when an installed manifest is loaded. After the upgrade, run `wasmcp doctor`; it stops at the first broken component and names it in an `invalid stored manifest of component ...` error. Fix the unknown key in the manifest and reinstall the component (if it is signed, sign it again with `wasmcp sign`), or remove it with `wasmcp remove <component-id>` (`wasmcp remove` does not read the manifest and keeps working). Run `wasmcp doctor` again after each fix until it passes. Built-in component manifests are unchanged.

### v0.7.0

See [`CHANGELOG.md` — 0.7.0](../../CHANGELOG.md#070---2026-12-19). Component reinstall is **not** required.

- **Breaking — Unknown keys are refused in `config.toml`, profiles, topologies, and `trusted_keys.toml`:** Stray or misspelled keys at the top level of `~/.wasmcp/config.toml` (`[components.<id>]` remains an open map), in `~/.wasmcp/profiles/*.toml` (top level and `[profile.<name>]`), in multi-agent topology manifests (top level, `[topology]`, `[agents.<name>]`, and inline `[profile.<name>]`), or in `~/.wasmcp/trusted_keys.toml` (top level and `[keys.<alias>]`) are now refused instead of being ignored: `config.toml` fails startup (`wasmcp serve`, `wasmcp call`, `wasmcp list`), `wasmcp doctor`, and every `wasmcp secrets` subcommand; profiles fail `wasmcp doctor`, `wasmcp validate`, and startup when active; topologies fail `wasmcp validate`; and `trusted_keys.toml` is checked by `wasmcp doctor` (also without installed components) and at the start of `wasmcp serve`, besides `wasmcp install`, `wasmcp info`, and component load. Remove or fix any unknown key named in the error message (for `config.toml`, the error reports only the line number and key names without echoing values, and `config.toml` must be fixed before `wasmcp secrets` can run), then verify with `wasmcp doctor` and `wasmcp validate`.

### v0.6.0

See [`CHANGELOG.md` — 0.6.0](../../CHANGELOG.md#060---2026-12-18). Component reinstall is **not** required (`wasmcp:tool@0.4.0` is unchanged; Wasmtime `51.0.2` recompiles `.cwasm` caches automatically on first load).

- **Remote server tool access levels default to `mutating`:** Tools from `[remote_mcp.*]`, `[legacy_stdio.*]`, and `[remote_a2a.*]` are no longer treated as `read_only` solely because the remote server claims so. `--read-only-mode`, `max_access_level = "read_only"`, and read-only profiles now hide them, and profiles naming them in `enabled_tools` fail to load. A tool hidden by a connection's `max_access_level` is also unknown to every profile naming it in `disabled_tools`, so such a profile fails to load. For servers you trust, set `trust_annotations = true` or configure `[<server>.access_levels]` in `~/.wasmcp/config.toml`. See [`CHANGELOG.md` — 0.6.0](../../CHANGELOG.md#060---2026-12-18).
- **Unknown keys in server tables fail startup:** Any unrecognized or misspelled key under `[remote_mcp.<name>]`, `[legacy_stdio.<name>]`, or `[remote_a2a.<name>]` now stops startup instead of being ignored. Remove unknown keys from `~/.wasmcp/config.toml`.
- **`a2a_send_message` skill-level enforcement:** `a2a_send_message` requires the level of the named `skill` (and refuses hidden or unknown skills, even in dry runs). Omitting `skill` or passing `task_id` (on `a2a_send_message` or a direct A2A skill tool) requires the highest skill level of that A2A agent (or `destructive` if discovery failed). Profiles using `enabled_tools` with `a2a_send_message` must also list the skill tools. `wasmcp call` can no longer invoke approval-requiring A2A calls except with `--dry-run`.
- **MCP `2026-07-28` over HTTP is stateless:** `Mcp-Session-Id` is ignored for `2026-07-28` HTTP requests, so `memory` calls without an explicit `session_id` share the `default` namespace. For `2025-11-25` HTTP clients, `notifications/cancelled` without `Mcp-Session-Id` has no effect.
- **Tool-list pagination limits (ADR 0018):** `wasmcp` now reads all pages of `tools/list` from remote MCP and legacy STDIO servers. A server exceeding `max_tool_list_pages` (`100`), `max_tools_per_server` (`1000`), or cumulative `max_frame_bytes` (`4 MiB`) is skipped completely unless you raise `[limits]` in `~/.wasmcp/config.toml`. See [`CHANGELOG.md` — 0.6.0](../../CHANGELOG.md#060---2026-12-18).

### v0.5.1

See [`CHANGELOG.md` — 0.5.1](../../CHANGELOG.md#051---2026-12-17). Component reinstall is **not** required for built-in components.

- **External `$ref` blocked in tool schemas:** Tool schemas referencing `http(s)://` or `file://` via `$ref` now fail `wasmcp install` (`ManifestError`) and `tools/call` (`ValidationError`). Replace external `$ref` entries in custom components or remote tool schemas with local `#/$defs/...` references.

### v0.5.0

See [`CHANGELOG.md` — 0.5.0](../../CHANGELOG.md#050---2026-12-17). Other built-in components keep running without a reinstall.

- **Breaking — `agy-connect` replaced by CLI connector:** The HTTP connector (`agy_list_conversations`, `agy_get_conversation`, `agy_create_conversation`, `agy_update_conversation`, `agy_delete_conversation`) and its six config keys (`agy_mode`, `agy_address`, `agy_csrf_token`, `agy_api_key`, `agy_default_model`, `agy_project_id`) were removed. Remove `[components.agy-connect]` keys and `--allow-outbound` grants for `agy-connect`, rebuild and reinstall `components/agy-connect`, and add `[programs.agy]` (`path`, `components = ["agy-connect"]`) to `~/.wasmcp/config.toml`.
- **`wasmcp doctor` fails on missing `default_profile`:** If `default_profile` in `config.toml` or `.wasmcp.toml` points to a profile not present in `~/.wasmcp/profiles/*.toml`, `wasmcp doctor` now exits non-zero (matching `wasmcp serve`). Create the profile or fix `default_profile`.

### v0.4.0

See [`CHANGELOG.md` — 0.4.0](../../CHANGELOG.md#040---2026-12-16). Rebuild and reinstall built-in components (`git`, HTTP connectors, and components using `.wasmcp.toml` overrides).

- **Strict registry permissions:** `wasmcp doctor` now fails if `~/.wasmcp` is accessible to group/others or if `config.toml`, `secrets.wcfg`, or `secrets.key` is looser than `0600`. Fix with `chmod 700 ~/.wasmcp` and `chmod 600 ~/.wasmcp/config.toml`.
- **Fail-closed non-loopback network binds:** `wasmcp serve --transport http` on a non-loopback `--host` now refuses to start unless `--mcp-bearer-token` or `--require-session-token` is set (`--a2a-port` on non-loopback requires `--a2a-bearer-token`), or `--insecure-bind` is passed on isolated test networks.
- **Host-enforced dry runs & mode-bound approvals (ADR 0010):** Dry runs no longer waive HITL approval on a tool's self-declared `supports_dry_run` claim alone; remote MCP and legacy STDIO dry runs are not host-enforced, so a dry run of an approval-bound tool still requires approval. Approval challenges record the execution mode and bind `dry_run` vs. `real` in the `approval_id` preimage (a mismatched mode is refused and left unconsumed), and `wasmcp approvals list` gained a `MODE` column. See [`CHANGELOG.md` — 0.4.0](../../CHANGELOG.md#040---2026-12-16).
- **Least-privilege `.wasmcp.toml` and strict schema:** Unknown tables/fields, non-overridable config keys, host-only key suffixes, `secret:`/`env:`/`keychain:` values, and sections for uninstalled components in `.wasmcp.toml` now fail startup with `ManifestError`. Reinstall built-in components so their installed manifests declare `workspace_overridable_keys`, and validate existing `.wasmcp.toml` files with `wasmcp validate`.
- **Tool ABI `0.4.0` and secret handles:** Already-installed `0.3.0` components keep running (emitting `WARN` `security.secret_read_deprecated` when reading `secret_keys`), but reinstall built-in HTTP connectors to activate `0.4.0` `secret-headers`. Custom manifests paired with `0.4.0` connectors must list credential keys in `[config] secret_keys`.
- **Concrete loopback ports & strict base URLs in connectors:** Built-in HTTP connectors use concrete loopback ports (`11434`, `8000`, `49374`; existing connectors were narrowed from wildcards) and reject base URLs with embedded credentials (`http://user:pass@host`). Reinstall connectors with `--allow-outbound 127.0.0.1:<port>` if you run a local service on a non-default port, and move embedded credentials to connector secret keys. `opencode-connect`'s default local URL also changed from `127.0.0.1:4096` to `127.0.0.1:49374`.
- **`wasmcp-v2` signatures:** When `trusted_keys.toml` sets `require_signed = true`, `wasmcp-v1` signatures are rejected at install and load. Re-sign components with `wasmcp sign`.
- **`secret:` prefix reserved in `config.toml`:** Any string value in `~/.wasmcp/config.toml` starting with `secret:` (case-insensitive) is now resolved through the secret store and fails startup if malformed, missing, or placed in a disallowed field.
- **Host resource limits (`[limits]`):** MCP HTTP sessions expire after `3600` s idle without an SSE stream, A2A tasks expire after retention windows, and peer frames default to a `4 MiB` cap (`max_frame_bytes`). Raise `[limits]` in `~/.wasmcp/config.toml` if your workload exceeds the defaults.
- **`wasmcp list` column change:** Risk class was added as tab-separated column 4, shifting description to column 5. Update any scripts parsing `wasmcp list`.
- **Reinstall `git` component:** Reinstall `components/git` to pick up packed-object support, `.gitignore` rules, and the higher `max_fuel` budget.

## Related

- [Install and Remove `wasmcp`](install-and-remove.md)
- [Registry Directory Reference](../reference/wasmcp-home.md)
- [CLI Reference](../reference/cli.md)
- [Host Configuration Reference](../reference/config-host.md)
- [Changelog](../../CHANGELOG.md)
