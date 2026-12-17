---
feature: no-profile-notice
status: archived
archive-after:
touches:
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-cli/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.5.0
---

# Tech Spec — No-Profile Notice

Implements `docs/prd/no-profile-notice.md` and ADR 0006 decision 2. No new dependency, no new ADR.

## 1. Startup event — AC-1, AC-2

`EventType::PolicyNoProfile` (`policy.no_profile`, level `INFO`). `wasmcp serve` emits it once after the dispatcher is built, through the redacting sink. The level is the maximum over `Dispatcher::list_tools()`, so bridged and remote tools count and `--read-only-mode` lowers it to `read_only`. Without tools the level is `none`. `wasmcp call` emits nothing: it runs one tool that the user names.

## 2. Doctor — AC-3, AC-4

`wasmcp doctor` prints a `profile:` line after `profiles:`. It resolves host `default_profile`, then workspace `default_profile`, with the same function as `serve`. It knows only installed components, because it does not connect to remote servers. A default profile that does not exist is an error. "No profile active" is not an error: ADR 0006 keeps it as the default.

## 3. Documentation — AC-5

Requirements §10.4 and §18.1, README, arc42 (§8, §9) and the changelog describe the event and the doctor line. The released 0.4.0 changelog section keeps its "Known gap".
