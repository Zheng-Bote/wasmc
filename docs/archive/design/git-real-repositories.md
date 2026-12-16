---
feature: git-real-repositories
status: archived
archive-after:
release: v0.4.0
---

# Tech Spec — Git Tools for Real Repositories

## Decision

`components/git` gets its own small readers for pack files and the index. `gix-pack` and `gix-index` do not fit: they map whole files into memory, and `gix-index` also brings operating system crates. The component has 64 MB of memory and no `mmap`.

`.gitignore` rules are evaluated by `gix-ignore`, because the rules have many special cases. It is part of `gitoxide`, which ADR 0001 already chose for this component. If it does not build for `wasm32-wasip2`, work stops and the question goes back to the architect.

The permissions do not change: read access to `$WORKSPACE`, nothing else.

## Objects (AC-1, AC-2, AC-5)

- Lookup order: loose object, then every `objects/pack/*.idx`. Packs are opened once per call.
- `.idx` version 2, including the table for offsets above 2 GiB. The fan-out table and a binary search with `seek` find an object; neither `.idx` nor `.pack` is ever read as a whole.
- Entry types: commit, tree, blob, tag, offset delta and reference delta. Delta chains are resolved in a loop, not by recursion, with at most 4096 links; this limit also ends cycles.
- Every size from a file is checked before memory is allocated. One object may have at most 8 MiB after decompression, and decompression stops at the announced size.
- The hash of every object that is read is checked. A wrong hash is an error.
- Object ids from files must have exactly 40 hexadecimal characters before they become part of a path.

## Status and diff (AC-3, AC-4)

1. Read the tree of `HEAD` as a list of path, mode and object id, without file contents.
2. Read `.git/index`, versions 2 to 4, at most 16 MiB. The checksum at its end is not compared; Git itself does that only in `git fsck`.
3. A tracked file is unchanged if size and modification time match the index and the time is older than the index file itself. Otherwise its content is hashed in blocks and compared with the object id.
4. Directories that are ignored and contain no tracked file are not entered. Symbolic links are compared by their target and never followed, also not in the folders above a file: for Git such a file is deleted.
5. Ignore rules follow `core.ignorecase`. All file lists of one call together hold at most 150,000 names and 12 MiB of names; more is `GIT_UNSUPPORTED`.
6. `git_diff` loads file contents only for changed files. With the `file` filter only that file is checked. A file above 1 MiB or with a NUL byte in its first 8000 bytes gets the text "binary or too large" instead of a diff, and the text of all diffs together ends after about 1 MiB; the host cuts the output at 128 KiB anyway.

Submodules are left out; another repository inside the working tree is named, but not searched. Without an index file every tracked file is hashed. Changes of the executable bit are not visible in the sandbox. The output schema stays the same. One value is new in `git_status`: a file that is in the index but not in `HEAD` is `added`, no longer `untracked`. `git_diff` still reports untracked files as `added`.

## Errors (AC-5, AC-6)

| Code | Meaning |
|---|---|
| `GIT_OBJECT_NOT_FOUND` | neither loose nor in a pack |
| `GIT_OBJECT_TOO_LARGE` | a needed commit, tree or delta base is above 8 MiB |
| `GIT_CORRUPT` | damaged object, pack or index |
| `GIT_UNSUPPORTED` | a format the PRD excludes, or file names that are not UTF-8; the message names it |

None of them is retryable. Messages contain object ids and relative paths, never file contents.

## Limits (AC-7)

`max_memory_mb = 64` and `timeout_ms = 15000` stay. `max_fuel` grows from 30 million to 2 billion, about twice the highest measured value (`git_status`, release build, Apple Silicon):

| Repository | Fuel | Time |
|---|---|---|
| clone of this repository, 339 files | 30 million | 45 ms |
| the same, every file must be hashed | 259 million | 68 ms |
| generated, 5000 files | 262 million | 407 ms |
| the same, every file must be hashed (7 MB) | 1044 million | 641 ms |

The changes after the review cost about 10 percent more: 32 million for the clone and 293 million for 5000 files.

Hashing costs about 110 fuel per byte, because the SHA-1 code also detects collision attacks. A repository in which far more than about 15 MB must be hashed at once still runs out of fuel. This happens when the times in the index do not match, for example after copying a repository; `git status` refreshes them.

## Tests (AC-1 to AC-7)

The tests run the built component in the host, because the component is not part of the Cargo workspace and the limits of the sandbox matter.

- Damaged, truncated and hand-made pack, pack index and index files: delta cycles, huge sizes, names that leave the repository.
- Repositories made by the real `git` program: clone, `git gc` with offset and reference deltas, several packs, a shallow clone, a pack above 64 MB, index versions 2 to 4, `.gitignore` with negation and nested files, a large ignored file, symbolic links, staged, changed, deleted and untracked files. The expected results come from `git` itself.
