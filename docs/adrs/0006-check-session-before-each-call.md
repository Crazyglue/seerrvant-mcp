# 6. Check the session before every call

**Status:** Accepted, 2026-12-24

## Context

Seerr returns `403` both when a session has ended and when a user lacks permission. Claude needs an HTTP `401` to know it should sign in again, and a tool can't change the HTTP status.

## Decision

Before passing a call to a tool, call Seerr's `GET /api/v1/auth/me` with the session:

| Result | Response to Claude |
|---|---|
| `200` | Continue |
| `403` from Seerr | `401`, so Claude refreshes or asks the person to sign in |
| Anything else, including a `403` that didn't come from Seerr | `502` |

## Consequences

- After this check, a `403` inside a tool means Seerr refused the action, so we can pass its reason on.
- An outage, or a block by a proxy in front of Seerr, shouldn't sign people out. This is tested against a fake Seerr, not a live one.
- Every call costs one extra small request to Seerr.
