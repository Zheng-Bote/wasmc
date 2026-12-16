---
feature: git-real-repositories
status: archived
archive-after:
touches:
  - components/git/**
  - crates/wasmcp-mcp/tests/**
  - components/README.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — Git Tools for Real Repositories

## Problem

`git_status`, `git_log` and `git_diff` work only in very small, new repositories. There are three causes:

1. The component reads only loose Git objects. After `git clone` or `git gc` the objects are in pack files, and every tool fails with `GIT_OBJECT_NOT_FOUND`.
2. `git_status` and `git_diff` load every file of the last commit and of the working tree into memory. A file of 100 MB in an ignored `target/` ends in "out of memory", and a commit with about 4 MB of text uses up the fuel budget of 30 million.
3. Ignored files are listed as `untracked`, because `.gitignore` is not read.

## Goal

The three tools work in normal repositories: cloned, packed, with a build directory and with several thousand files. They stay read-only and inside the sandbox.

## Non-Goals

- New tools, new parameters or write access.
- SHA-256 and reftable repositories, linked worktrees (`.git` is a file), split or sparse indexes, object alternates, and the contents of submodules.
- Content filters such as `core.autocrlf` and Git LFS.
- A better diff algorithm.

## Acceptance Criteria

- `AC-1`: All three tools work in a fresh clone and after `git gc`, including objects stored as deltas.
- `AC-2`: A pack file larger than the memory limit of the component can be read.
- `AC-3`: `git_status` and `git_diff` do not read unchanged tracked files when the index shows them as unchanged, and never read ignored files.
- `AC-4`: Files ignored by `.gitignore` or `.git/info/exclude` are not reported, unless they are tracked.
- `AC-5`: Damaged or hostile pack and index files lead to a structured error, never to a trap, an endless loop or unbounded memory use.
- `AC-6`: Unsupported repository formats lead to an error that names the reason.
- `AC-7`: The documentation describes the supported repositories and the remaining limits; all quality and SDD gates pass.
