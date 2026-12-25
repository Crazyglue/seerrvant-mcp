# 2. Use Rust and `rmcp`

**Status:** Accepted, 2026-12-24

## Context

The server is a small HTTP service that should ship as one small Docker container. TypeScript was the first choice, but the owner wanted to try a new language.

## Decision

Use Rust with `rmcp` (the official MCP SDK), Axum for HTTP and `reqwest` for calls to Plex and Seerr.

## Alternatives

- **TypeScript.** Its SDK had deprecated its server-side OAuth helpers, so it wouldn't have saved us from [writing that part](0003-built-in-oauth-server.md).

## Consequences

- The server compiles to one program, which keeps the Docker image minimal.
- `rmcp` has no server-side OAuth. Its example code skips PKCE checks and logs token requests, so don't copy it.
