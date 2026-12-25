# 5. Give every client the same ID and allowlist redirects

**Status:** Accepted, 2026-12-24. [ADR 13](0013-allow-well-known-apps.md) replaces the list of redirect addresses.

## Context

Claude registers itself before signing someone in. Registration normally creates a stored record per client, but [this server stores nothing](0004-seerr-session-as-token.md). Anyone can call the registration endpoint, so accepting any redirect address would let an attacker collect sign-in codes.

## Decision

Registration returns the same public client ID, `seerrvant-mcp`, to every client, with no secret. Only these redirect addresses are accepted, both at registration and again at sign-in:

- `https://claude.ai/api/mcp/auth_callback`
- `http://localhost/callback` and `http://127.0.0.1/callback`, on any port, for Claude Code

## Alternatives

- **Client ID Metadata Documents.** The server would have to fetch URLs supplied by clients. We don't advertise support, so Claude falls back to registration.

## Consequences

- There are no client records to store or clean up.
- Other MCP clients work only if they use one of these redirect addresses. Supporting more means changing the code.
- Changing the client ID, as the rename to `seerrvant-mcp` did, means people have to reconnect.
