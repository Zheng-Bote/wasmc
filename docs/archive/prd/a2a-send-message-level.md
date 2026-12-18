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

# PRD — Access Level of Messages to A2A Agents

Issue #123. Builds on ADR 0017.

## Problem

Each skill of an A2A agent is a tool with an access level. `a2a_send_message` can address the same skill, or send free text that causes anything at the agent, but always counts as `mutating`. So a destructive skill runs without the approval that its own tool demands. A `task_id` has the same effect: it continues a task that another skill may have started.

## Goal

No way to an A2A agent is weaker than the tool of the skill. The owner decided on 2026-12-17: a message that names no skill needs the highest level among the skills of the agent.

## Non-Goals

- Judging the content of a message.
- The levels of `a2a_list_tasks`, `a2a_task_status` and `a2a_cancel_task`.

## Acceptance Criteria

- `AC-1`: With `skill`, `a2a_send_message` needs at least the level of this skill for read-only mode, profile and approval.
- `AC-2`: A skill that `max_access_level` of the connection or the profile hides, or that the agent does not offer, is refused before anything is sent.
- `AC-3`: Without `skill`, `a2a_send_message` needs the highest level among all skills of the agent, hidden ones included. If the skills are unknown because discovery failed, it is `destructive`.
- `AC-4`: A call with `task_id` needs the highest level too, for `a2a_send_message` and for the tools of the skills.
- `AC-5`: The level is never lower than that of the called tool. Dry runs stay local previews without approval.
- `AC-6`: Requirements, arc42, README and changelog describe the rule; all quality and SDD gates pass.
