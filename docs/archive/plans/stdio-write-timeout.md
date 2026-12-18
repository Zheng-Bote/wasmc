---
feature: stdio-write-timeout
status: archived
archive-after:
release: v0.6.0
---

# Plan — Time Limit for Writes to STDIO Servers

- [x] Tests that hang or fail without the fix (AC-1, AC-2, AC-3, AC-4)
- [x] One deadline per call, interruptible writes with a guard, bounded notification (AC-1 to AC-4)
- [x] arc42, CHANGELOG, quality and SDD gates (AC-5)
