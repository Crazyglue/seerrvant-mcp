# 3. Build the OAuth server in

**Status:** Accepted, 2026-12-24. Extended by [ADR 11](0011-local-seerr-sign-in.md), which adds password sign-in.

## Context

Claude signs people in to remote MCP servers with OAuth. Plex uses its own PIN flow instead, and Seerr needs a Plex token. Something has to connect the three.

## Decision

`seerrvant-mcp` is its own small OAuth server. It supports authorization codes with S256 PKCE and refresh tokens, and runs the Plex PIN flow between Claude's request and the code it returns.

## Alternatives

- **authentik, mcp-auth-proxy or Ory Hydra.** None of them can produce a Seerr session.

## Consequences

- Deployers run one container and have no identity provider to set up.
- We own security-sensitive code. It needs tests for the failure cases listed in [architecture.md](../architecture.md#tests), and careful review when it changes.
- Plex's PIN flow can be used for phishing: someone can start a sign-in and trick another person into approving it. A browser cookie and a consent page reduce the risk but can't remove it.
