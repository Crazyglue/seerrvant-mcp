# 8. Keep reading and changing in separate tools

**Status:** Accepted, 2026-12-24.

## Context

MCP clients can ask for approval per tool, and tools can be marked read-only or destructive. If a search tool can also request titles, or one tool both lists and deletes requests, approving it for a harmless read could also allow a change.

## Decision

- `search_media` never makes a request, and has no option to do so.
- Split request management in two: `get_media_requests` reads, and `manage_media_requests` approves, declines and deletes.
- Mark read-only tools with `readOnlyHint` and `manage_media_requests` with `destructiveHint`.

## Consequences

- Approval prompts are clearer, because a tool either reads or makes changes.
- Searching and then requesting takes at least two calls.
