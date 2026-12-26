# 14. Allow the Gemini app by pattern

**Status:** Accepted, 2026-12-26. Extends [ADR 13](0013-allow-well-known-apps.md).

## Context

The Gemini app doesn't have one redirect address. Each connected app gets its own, so an exact match can't cover it and the owner would have to list one per person.

[Google's OAuth guide](https://developers.google.com/connected-apps/mcp/oauth) says to allow `https://oauth-redirect.googleusercontent.com/r/*` and `/a/*`. Other Google services use the same host to link accounts, so `*` covers more than Gemini.

## Decision

These work without setup:

- `https://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-<id>`
- `https://oauth-redirect.googleusercontent.com/a/user_bound_custom-mcp-<id>`

The ID has only ASCII letters, digits, `-` and `_`. Some IDs end with the name of the server, such as `-mcp_example_com`. Everything else must match exactly. Google doesn't document the `user_bound_custom-mcp-` part. It comes from public reports by people connecting Gemini to other servers.

This is the only pattern for a web app. `ALLOWED_REDIRECT_URIS` still takes no wildcards.

## Alternatives

- **Everything Google lists.** It would also accept addresses that belong to other services linked with Google.
- **Google's sandbox and test hosts.** Google lists them too, but people using Gemini shouldn't need them. Registration drops them and keeps the rest.
- **Only the setting.** Every person would need their own entry.

## Consequences

- We trust Google to give a code only to the person who started the sign-in, as with the other built-in apps.
- If Google changes the form of the address, Gemini stops working until this server is updated or the owner lists the new one.
- Gemini reportedly asks for a client secret when it registers. We answer that there is none, as for every client. Whether Gemini accepts that hasn't been tested.
