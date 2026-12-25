# 7. Never retry a media request

**Status:** Accepted, 2026-12-24. Extended by [ADR 9](0009-stop-slow-batches.md) to every call that changes something.

## Context

If the connection drops or Seerr returns a server error during `POST /request`, we can't tell whether the request was created. Trying again could request the same title twice.

## Decision

Send `POST /request` once. After a `5xx`, a dropped connection or an unreadable answer, tell the user that the request may still have gone through.

Always check for existing requests and availability before sending. `dryRun` never sends anything.

## Consequences

- The user sometimes has to check Seerr before trying again.
- Tests must count the calls made, not only read the tool's answer. An early version passed its tests while `dryRun` was still sending real movie requests.
