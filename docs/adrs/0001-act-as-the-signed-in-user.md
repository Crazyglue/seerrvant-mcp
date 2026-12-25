# 1. Act as the signed-in user, with no Seerr API key

**Status:** Accepted, 2026-12-24. Extended by [ADR 11](0011-local-seerr-sign-in.md), which adds local Seerr accounts.

## Context

Other projects connect to Seerr with one admin API key. Requests then aren't tied to the person who asked, and that person's permissions and quotas don't apply.

Seerr can already start a session for a Plex user through `POST /api/v1/auth/plex`.

## Decision

Each person signs in with Plex. We exchange their Plex token for their own Seerr session, discard the Plex token, and make every call with that session. There is no Seerr API key, and we never send Seerr a `userId`.

## Alternatives

- **An external sign-in service such as Authentik.** Deferred until someone needs it. Seerr can't accept another service's token, so it would need a Seerr API key or the user's Plex token.

## Consequences

- Seerr applies each person's permissions, quotas and auto-approval, and records who made each request.
- Seerr must have Plex sign-in enabled, or password sign-in since ADR 11. Everyone needs their own account.
- Seerr keeps the latest Plex token for each user. If the server owner removes this app from their Plex account, Seerr's own Plex access could break.
- Confirmed live with an admin and a non-admin. The non-admin's request waited for approval, and Seerr refused to let them approve it.
