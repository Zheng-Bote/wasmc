---
feature: docs-slim-readme
status: archived
archive-after:
touches:
  - README.md
  - CONTRIBUTING.md
  - docs/README.md
  - docs/docs.json
  - docs/adr/README.md
  - docs/explanation/**
  - docs/roadmap.md
  - docs/reference/config-workspace.md
  - crates/wasmcp-cli/tests/**
  - crates/wasmcp-mcp/tests/**
  - crates/wasmcp-dispatcher/tests/**
  - crates/wasmcp-runtime/tests/**
release: v0.7.0
---

# PRD — Slim README and Move Its Content

## Problem

README.md has about 640 lines and mixes landing page, explanation, reference, how-to and contributor material. Parts 1–3 of the documentation refresh after v0.6.0 (issues #138, #140, #143) added the reference, the tutorial and the how-to guides, so most README sections now duplicate them, and some are out of date. Twelve documentation tests assert that README.md describes a behaviour; they fail as soon as the text moves. Issue #145.

## Goal

README.md is a short landing page; every other fact lives in the documentation page where a reader looks for it, and the documentation tests check that page.

## Non-goals

- No change to production code, WIT, ADR decisions, specs of other features, docs/requirements.md or docs/arc42.md beyond links.
- No new facts; content is moved and shortened.
- The asserted strings of the documentation tests do not change.

## Acceptance criteria

- **AC-1:** README.md has at most about 150 lines and contains only title, badges, description, release status, a short "Why", the architecture diagram, a minimal quick start, a documentation table and the license.
- **AC-2:** Every fact removed from README.md is present in docs/explanation/security-model.md, docs/explanation/component-model.md, CONTRIBUTING.md, docs/adr/README.md, docs/roadmap.md or the existing reference, tutorial and how-to pages, or is outdated and named in the PR.
- **AC-3:** No link in the repository points to a removed README anchor; the new pages are listed in docs/README.md, and those under docs/ also in docs/docs.json (which lists only pages under docs/); `doc-gate --all` reports no failures in tracked files.
- **AC-4:** Each documentation test that read README.md for content that moved reads the page that now holds the content, with the same asserted strings, and passes. Tests for content that stays in README.md keep reading it.
