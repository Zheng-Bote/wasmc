# `git` Component (`wasmcp_git.wasm`)

Pure-Rust, read-only Git inspection component targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-tool`. Built on `gitoxide` (`gix-object`, `gix-hash`, `gix-ignore`, `flate2`, `no-mmap`) so it inspects repositories directly inside the WASI sandbox without spawning a `git` subprocess.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.4.0` (`wasmcp-tool`)
- **Filesystem:** `read = ["$WORKSPACE"]`, `write = []` (strictly read-only)
- **Network / State / Process:** disabled (`outbound = []`, `process.execute = false`)
- **Limits:** `timeout_ms = 15000`, `max_memory_mb = 64`, `max_fuel = 2_000_000_000`, `max_output_bytes = 65536` (`git_diff` override: `131072`)
- **Optional Host Config (`wasmcp:config`):** `default_branch`

## Supported Repositories

- Loose objects and packed objects with offset and reference deltas (`.idx` version 2, including 64-bit offsets).
- Index versions 2 to 4 (`.git/index`).
- Shallow clones (`.git/shallow`).
- Ignore rules from `.gitignore` files in every directory and from `.git/info/exclude`, including negation rules and `core.ignorecase`. Tracked files are still reported.

## Changed File Statuses

`git_status` reports `added`, `modified`, `deleted`, and `untracked` in `changed_files[].status`:

- `added`: in the index but not in `HEAD`.
- `modified`: tracked file changed in the working tree.
- `deleted`: tracked file missing from the working tree or removed from the index.
- `untracked`: file not in the index and not ignored.

`git_diff` reports files not in `HEAD` (staged or untracked) as `added`.

## Error Codes

| Code | Meaning |
|---|---|
| `GIT_OBJECT_NOT_FOUND` | The object is neither loose nor in a pack. |
| `GIT_OBJECT_TOO_LARGE` | A needed commit, tree or delta base is above 8 MiB. |
| `GIT_CORRUPT` | Damaged object, pack or index. |
| `GIT_UNSUPPORTED` | A repository format excluded by the PRD, or file names that are not UTF-8; the message names the reason. |

All four are permanent (not retryable). Messages contain object ids and relative paths, never file contents.

## Limits and Non-Goals

- No new tools, no new parameters, no write access, and no output schema change.
- SHA-256 repositories and reftable repositories return `GIT_UNSUPPORTED`.
- Linked worktrees (`.git` is a file), split indexes, sparse indexes, object alternates, and the contents of submodules are not supported. Submodules are left out; another repository inside the working tree is named, but not searched.
- Content filters such as `core.autocrlf` and Git LFS are not applied; files are compared and diffed as stored bytes.
- A better diff algorithm is out of scope; `git_diff` uses a simple line diff.
- A global ignore file (`core.excludesFile`) is not visible in the sandbox; only `.gitignore` and `.git/info/exclude` are read.
- Changes of the executable bit are not visible in the sandbox.
- File names that are not UTF-8 return `GIT_UNSUPPORTED`.
- `git_diff` returns `binary or too large` instead of a diff for a file above 1 MiB or with a NUL byte in its first 8000 bytes. The text of all diffs together stops after about 1 MiB; the host cuts the output at 128 KiB anyway.
- One object may be at most 8 MiB after decompression, delta chains at most 4096 links, and `.git/index` at most 16 MiB. The checksum of the index is not compared, as in Git itself.
- All file lists of one call together (`HEAD`, index, untracked files) hold at most 150,000 names and 12 MiB of names. A `.gitignore` file may have at most 1 MiB; `HEAD`, `config`, `shallow`, `packed-refs` and branch files at most 16 MiB each. Above these limits the tools return `GIT_UNSUPPORTED`.
- `max_fuel` is 2 billion (about twice the highest measured value). Hashing costs about 110 fuel per byte, because the SHA-1 code also detects collision attacks. A repository in which far more than about 15 MB must be hashed at once still runs out of fuel. This happens when the times in the index do not match, for example after copying a repository; `git status` refreshes them.

## Exported Tools

| Tool | Access Level | Hints | Inputs |
|---|---|---|---|
| `git_status` | `read_only` | `idempotent` | `{ "path"?: "<repo-subpath>" }` |
| `git_log` | `read_only` | `idempotent` | `{ "path"?: "<repo-subpath>", "limit"?: 10 }` |
| `git_diff` | `read_only` | `idempotent` | `{ "path"?: "<repo-subpath>", "file"?: "<file-filter>" }` |

## Build & Install

```bash
cargo build --release --manifest-path components/git/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_git.wasm \
  --manifest components/git/manifest.toml
```

## Optional Configuration

Set an optional fallback branch name in `~/.wasmcp/config.toml` or project-local `.wasmcp.toml`:

```toml
# <workspace>/.wasmcp.toml
[components.git.config]
default_branch = "main"
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# Repository branch, HEAD, and dirty file status
wasmcp call git_status --input '{}' --workspace .

# Recent 5 commits
wasmcp call git_log --input '{"limit":5}' --workspace .

# Unified diff for a specific file
wasmcp call git_diff --input '{"file":"README.md"}' --workspace .
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "git_log",
    "arguments": { "limit": 5 }
  }
}
```
