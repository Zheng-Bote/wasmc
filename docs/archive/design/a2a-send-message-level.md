---
feature: a2a-send-message-level
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - docs/design/remote-access-levels.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.6.0
---

# Tech Spec — Access Level of Messages to A2A Agents

Implements `docs/prd/a2a-send-message-level.md`. No new dependency, no new ADR: it applies decision 5 of ADR 0017 (one effective level) to the second way to a skill.

## 1. Level of a call — AC-1, AC-3, AC-4, AC-5

The level of most tools is fixed in the catalog. For A2A calls it also depends on the arguments, so the dispatcher determines it before the first check:

| Call | Level |
|---|---|
| `a2a_send_message` with `skill` | level of the skill |
| `a2a_send_message` without `skill` | highest level of the agent |
| any of them, or the tool of a skill, with `task_id` | highest level of the agent |

It is never lower than the level of the called tool in the catalog. Kill switch, profile, shadow mode, approval and telemetry then use a copy of the catalog entry with this level. A blank `skill` or `task_id` counts as absent, as it does when the message is sent.

The highest level is determined at discovery from the effective levels of all skills, before `max_access_level` of the connection removes any: free text reaches hidden skills as well. If discovery failed, nothing is known about the agent, and the level is `destructive`.

The task tracker knows which skill was named when a task was started, but is not used here: the agent chooses the task ids in its answers, so it could attach a task to a harmless skill.

A connection with `max_access_level = "mutating"` does not refuse free text to an agent with destructive skills; such a message needs an approval. A profile with this limit refuses it.

## 2. Hidden and unknown skills — AC-2

A named skill must be in the catalog for this agent, and the active profile must allow its tool. Otherwise the call ends with a permission error and a `denied` event, also in a dry run.

If the Agent Card lists an id several times, the highest level counts for all of them, so a harmless entry cannot stand for a hidden one.

An Agent Card with a blank or padded skill id counts as failed discovery: a blank id would be left out of the message and so send free text, and the agent may trim a padded one.

The arguments are read only if the caller may use the tool at its catalog level. Otherwise the refusal names the tool and tells nothing about agents and skills.

## 3. Tests and documentation — AC-6

`crates/wasmcp-dispatcher/tests/a2a_send_message_test.rs` counts what reaches the agent. The descriptions of `a2a_send_message` and of `task_id` tell clients about the rule, because `tools/list` can show only one level.
