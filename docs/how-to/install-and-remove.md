# Install and Remove `wasmcp`

Install the `wasmcp` CLI onto your `PATH`, build and install additional WebAssembly components, uninstall a single component, or remove `wasmcp` and its local state completely.

All registry commands default to `~/.wasmcp`; pass `--registry <dir>` or set `WASMCP_HOME` to target another directory.

## Prerequisites

- Git checkout of `wasmc` at `/path/to/wasmc`.
- Rust via `rustup` with the toolchain from [`rust-toolchain.toml`](../../rust-toolchain.toml) (`stable`, `wasm32-wasip2`), using rustup's `cargo` (`$HOME/.cargo/bin/cargo`).
- Node.js and `npm` only if you build the optional TypeScript reference component (`components/ref-ts`).

## Install the CLI to `PATH`

1. Install the `wasmcp` executable into `$HOME/.cargo/bin/wasmcp` using Cargo (the package is `wasmcp-cli`; the installed binary name is `wasmcp`):

   ```bash
   cd /path/to/wasmc
   cargo install --path crates/wasmcp-cli --locked
   ```

   If you prefer not to use `cargo install`, build the release binary and copy it to a directory on your `PATH`:

   ```bash
   cargo build --release -p wasmcp-cli
   install -m 0755 target/release/wasmcp "$HOME/.local/bin/wasmcp"
   ```

2. Ensure `$HOME/.cargo/bin` (or `$HOME/.local/bin`) is on your `PATH`.

## Build and install other components

See [`components/README.md`](../../components/README.md) for the full catalog of built-in components and connectors, and each component's `README.md` for required config keys, `--allow-outbound` hosts, and `--db-mode` flags.

1. Build any Rust component under `components/<dir>` with `--target wasm32-wasip2` and `--target-dir target/wasm-components` (the separate target directory keeps guest artifacts out of the host Cargo target directory):

   ```bash
   cargo build --release \
     --manifest-path components/postgres/Cargo.toml \
     --target wasm32-wasip2 \
     --target-dir target/wasm-components
   ```

   The compiled binary is written to `target/wasm-components/wasm32-wasip2/release/wasmcp_<crate_name>.wasm` (hyphens in the Cargo package name become underscores, for example `wasmcp_openrouter_connect.wasm`).

2. Install the component with its manifest (and any `--allow-outbound` or `--db-mode` overrides documented in its `README.md`):

   ```bash
   wasmcp install \
     target/wasm-components/wasm32-wasip2/release/wasmcp_postgres.wasm \
     --manifest components/postgres/manifest.toml
   ```

3. Optional — build and install the TypeScript reference component (`ref-ts`). Its build script writes directly to `target/wasm-components/wasmcp_ref_ts.wasm`:

   ```bash
   npm --prefix components/ref-ts ci
   npm --prefix components/ref-ts run build
   wasmcp install \
     target/wasm-components/wasmcp_ref_ts.wasm \
     --manifest components/ref-ts/manifest.toml
   ```

## Remove a single component

1. Remove the component by its manifest ID:

   ```bash
   wasmcp remove <component-id>
   ```

   `wasmcp remove` deletes the component's entry in `registry.lock`, `tools/<id>.wasm`, `manifests/<id>.toml`, and the currently pinned `cache/<id>-<sha16>.cwasm`.

2. Clean up retained artifacts manually if you no longer need them:
   - Component state directory: `~/.wasmcp/state/<id>/`
   - Older AOT artifacts in `~/.wasmcp/cache/<id>-*.cwasm` from previous upgrades
   - Host config entries under `[components.<id>]` and references in `[programs.<name>].components` in `~/.wasmcp/config.toml`
   - Tool names referenced in `~/.wasmcp/profiles/*.toml` (otherwise `wasmcp doctor` fails, and `wasmcp serve` / `call` / `list` fail whenever that profile is active)
   - Secret entries in `~/.wasmcp/secrets.wcfg` (`wasmcp secrets rm <name>`)

   See [Registry Directory Reference](../reference/wasmcp-home.md#wasmcp-remove-behavior) for the full list of deleted vs. retained files.

## Remove `wasmcp` completely

1. Stop every running `wasmcp serve` process (and close MCP clients that launched it) so Unix approval sockets under `~/.wasmcp/run/approvals-<pid>.sock` are closed and unlinked cleanly.

2. Remove the CLI binary:

   ```bash
   cargo uninstall wasmcp-cli
   ```

   Or, if you copied the binary manually:

   ```bash
   rm -f "$HOME/.local/bin/wasmcp"
   ```

3. Remove the registry directory (this deletes installed components, `registry.lock`, AOT cache, `config.toml`, `profiles/`, `trusted_keys.toml`, `state/`, `run/`, `secrets.wcfg`, `secrets.lock`, and the default `secrets.key`):

   ```bash
   rm -rf "$HOME/.wasmcp"
   ```

4. Clean up external secret-store keys if you configured any. `wasmcp` does not store keys in an OS keychain; it uses a key file, `WASMCP_SECRETS_KEY`, or an interactive passphrase:
   - If `~/.wasmcp/config.toml` set `[secrets] key_file` to a path outside `~/.wasmcp`, delete or archive that key file separately.
   - If you exported `WASMCP_SECRETS_KEY` (or bearer token variables) in your shell profile or service unit, remove those exports.

5. Remove the `wasmcp` server entry from your MCP client configurations (Claude Code, OpenCode) and remove any project-local `.wasmcp.toml` files if desired.

## Verify

After installing:

```bash
which wasmcp
wasmcp --version
wasmcp doctor
```

After removing `wasmcp` completely:

```bash
command -v wasmcp || echo "wasmcp binary removed"
test ! -e "$HOME/.wasmcp" && echo "registry removed"
```

## Related

- [Registry Directory Reference](../reference/wasmcp-home.md)
- [CLI Reference](../reference/cli.md)
- [Host Configuration Reference](../reference/config-host.md)
- [Environment Variables Reference](../reference/environment-variables.md)
- [Built-in Components Catalog](../../components/README.md)
