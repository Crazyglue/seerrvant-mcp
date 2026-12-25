# 4. Use the Seerr session as Claude's token

**Status:** Accepted, 2026-12-24

## Context

After sign-in, each call from Claude has to lead back to that person's Seerr session, including after the container is replaced. Deployers shouldn't have to manage a database, volume or secret.

## Decision

Claude's access token is the Seerr session cookie, base64url-encoded because the cookie contains characters a Bearer token can't. This is encoding, not encryption. The refresh token is the same value.

The server stores nothing on disk. Only sign-ins in progress are kept, in memory, for a few minutes.

## Alternatives

Each of these was considered in turn and rejected because it gives the deployer something to manage:

- **Sessions in SQLite:** needs a volume.
- **Encrypted tokens with a key in the environment:** needs a secret.
- **Encrypted tokens with a generated key:** needs a volume to keep the key.

## Consequences

- Replacing the container keeps everyone signed in. Confirmed live.
- **A leaked token is a working Seerr session**, usable directly against any Seerr address the attacker can reach. Tokens must never be logged, including by the reverse proxy.
- This departs from the MCP specification, which says not to pass a client's token on to another service.
- Refresh tokens don't rotate, although OAuth 2.1 asks for it, because rotation needs stored state.
- Only one copy of the server can run, because sign-ins in progress aren't shared.
