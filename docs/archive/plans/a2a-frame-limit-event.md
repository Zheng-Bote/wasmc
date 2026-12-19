---
feature: a2a-frame-limit-event
status: archived
archive-after:
release: v0.7.0
---

# Plan — A2A Frame Limits From the Structured Error

- [x] Record the frame limit in `A2aClient::discover` (AC-1)
- [x] Emit the event from `limit_hit()` and remove `report_discovery_frame_limit` (AC-2, AC-3)
- [x] Tests for the oversized card, the error text and the client (AC-1, AC-2, AC-3)
- [x] Requirements, arc42, README and CHANGELOG describe the behaviour (AC-1, AC-2)
