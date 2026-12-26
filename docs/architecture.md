# Architecture

`seerrvant-mcp` is an MCP server that lets people use Seerr from Claude and other AI apps as themselves. This page says "Claude" for whichever app is connected. They sign in with Plex or a local Seerr account, and Seerr applies their own permissions, quotas and requester tags.

This page describes how the server works. For more detail, see:

- [tools.md](tools.md): what each tool does
- [adrs/](adrs/README.md): why the main decisions were made
- [roadmap.md](roadmap.md): what may come next

## Goals

- Requests belong to the person who made them.
- No Seerr API key.
- Nothing for a deployer to manage: no database, volume or secret.
- One small Docker container.

## Overview

The server is a single Rust program with two jobs: it signs people in, and it turns MCP tool calls into Seerr API calls.

```
             ┌────────────── seerrvant-mcp ──────────────┐
             │                                           │
Browser ───▶ │  OAuth server ──────────────────────────▶ │ ───▶ Plex   (sign-in only)
             │        │                                  │
             │        └───────────────┐                  │
             │                        ▼                  │
Claude ────▶ │  Session check ──▶ Seerr client ────────▶ │ ───▶ Seerr
             │        │                ▲                 │
             │        └──▶ MCP tools ──┘                 │
             └───────────────────────────────────────────┘
```

| Part | Code | Job |
|---|---|---|
| Startup | `src/main.rs`, `src/lib.rs` | Start the server, set up logging and connect the routes |
| Settings | `src/config.rs` | Read and check the environment variables |
| OAuth server | `src/oauth/` | Sign people in and give Claude a token |
| Plex client | `src/plex.rs` | Create a Plex sign-in and wait for its approval |
| Session check | `src/auth.rs` | Check the token on every `/mcp` request |
| Seerr client | `src/seerr.rs` | Call Seerr as one signed-in user |
| Tools | `src/tools/` | One file per tool, plus shared types in `media.rs` |

It uses Axum for HTTP, `rmcp` for MCP and `reqwest` for calls to Plex and Seerr.

## Endpoints

| Endpoint | Purpose |
|---|---|
| `/mcp` | MCP requests. Requires a token |
| `GET /.well-known/oauth-protected-resource`, also with `/mcp` at the end | Tells the client where to sign in |
| `GET /.well-known/oauth-authorization-server` | Describes the OAuth endpoints |
| `POST /oauth/register` | Client registration |
| `GET /oauth/authorize` | Checks the request and shows the consent page |
| `POST /oauth/authorize` | Handles Continue, a password or Cancel |
| `GET /oauth/plex/callback` | Where Plex returns the user |
| `POST /oauth/token` | Exchanges a code, or refreshes |
| `GET /health` | Shows that the server is running. Doesn't check Seerr |

## Signing in

The consent page offers the methods that are turned on in Seerr: Plex, a local Seerr account, or both. If Seerr's settings can't be read, it offers both.

With Plex:

```mermaid
sequenceDiagram
    participant C as Claude
    participant B as Browser
    participant M as seerrvant-mcp
    participant P as Plex
    participant S as Seerr
    C->>M: Call /mcp without a token
    M-->>C: 401, with where to sign in
    C->>M: Read metadata and register
    C->>B: Open /oauth/authorize
    B->>M: Consent page, then Continue
    M->>P: Create a PIN
    M-->>B: Redirect to Plex
    B->>P: Approve the sign-in
    P-->>B: Redirect to /oauth/plex/callback
    B->>M: Callback
    M->>P: Get the Plex token
    M->>S: Sign in with the Plex token
    S-->>M: Session cookie
    M-->>B: Redirect to Claude with a code
    B->>C: Code
    C->>M: Exchange the code at /oauth/token
    M-->>C: Token
```

With a local account, everything between Continue and the code is one step: the browser sends the email address and password, and the server passes them to Seerr's `POST /auth/local`. A wrong password shows the page again. See [ADR 11](adrs/0011-local-seerr-sign-in.md).

- **Registration stores nothing.** Every client gets the same public ID and no secret. See [ADR 5](adrs/0005-fixed-public-client.md).
- **Only allowed apps can receive a code.** The redirect address must be a built-in one, on `localhost` or `127.0.0.1`, or listed in `ALLOWED_REDIRECT_URIS`. It's checked at registration and again at sign-in. See [ADR 13](adrs/0013-allow-well-known-apps.md) and [ADR 14](adrs/0014-allow-the-gemini-app.md).
- **A sign-in belongs to one browser.** A cookie ties the two together. If the user returns in a different browser, the sign-in is cancelled.
- **The Plex token is used once**, to start the Seerr session, and then dropped. So is a Seerr password.
- **Wrong passwords are limited** to 5 per email address and 50 in total in any 15 minutes. Tries are counted before Seerr is called.
- **Codes work once** and need the matching PKCE verifier.
- **Sign-ins expire** after 10 minutes and codes after 60 seconds. At most 10,000 of each are kept, and the oldest makes way for a new one.

## Tokens

Claude's token is the user's Seerr session cookie, encoded as base64url. It is not encrypted. See [ADR 4](adrs/0004-seerr-session-as-token.md).

The refresh token is the same value. On refresh, the server checks the session with Seerr and returns it again, or answers `invalid_grant` if the session has ended. Tokens say they last 30 days, the length of a Seerr session.

Before using a token, the server checks that it has the shape of a signed session cookie. This stops it from adding other cookies or headers to calls to Seerr.

## Handling a call

Every `/mcp` request goes through the session check before it reaches a tool:

1. Take the token out of the request, so nothing later can log it. If it's missing or malformed, answer `401`.
2. Ask Seerr who the session belongs to, with `GET /auth/me`.
   - **Seerr knows the user:** pass a Seerr client for that session to the tool.
   - **Seerr says the session has ended:** answer `401`, so Claude refreshes or signs in again.
   - **Anything else:** answer `502`. A Seerr outage, or an error from a proxy in front of it, must not sign people out.
3. The tool calls Seerr with that client and returns the result.

The check comes first because Seerr answers `403` both when a session has ended and when it refuses an action. After the check, a `403` inside a tool means Seerr refused. See [ADR 6](adrs/0006-check-session-before-each-call.md).

`rmcp` runs without MCP sessions, answers in JSON, and only accepts requests for the host in `PUBLIC_URL`.

## Calling Seerr

- **Reads are tried up to three times** after a network error or a `5xx` response. Changes are never retried, because the first attempt may have worked. See [ADR 7](adrs/0007-never-retry-requests.md).
- **Large calls have a time limit.** Reads run five at a time, and changes one at a time. See [ADR 9](adrs/0009-stop-slow-batches.md).
- **Unreadable answers are reported, not guessed at.** See [ADR 10](adrs/0010-never-guess.md).
- **Errors must come from Seerr itself.** A `403` or `404` from a proxy isn't treated as Seerr's answer.

## State

| Data | Where it lives |
|---|---|
| Seerr session | Claude, as its token |
| Plex token or Seerr password | Memory, only during sign-in |
| Wrong password tries, by hashed email address | Memory, for 15 minutes |
| Sign-ins in progress and unused codes | Memory, for minutes |
| Users, permissions and requests | Seerr |

Nothing is written to disk, and Seerr's answers aren't cached, so one user's data can't reach another. Restarting or updating the container keeps everyone signed in, but anyone partway through signing in starts again. Run only one copy, because sign-ins in progress aren't shared.

SQLite, encrypted tokens and a key on a volume were considered and rejected.

## Security

### Rules

- Never log passwords, email addresses, tokens, cookies, codes, PKCE verifiers, authorization headers or OAuth request bodies. `RUST_LOG` can't raise the HTTP libraries above `info`, because they can log these.
- Send Seerr sessions only to `SEERR_URL`. Calls to Seerr and Plex don't follow redirects or use a proxy from the environment.
- Never send Seerr a `userId`.
- Compare secrets in constant time and use a cryptographic random source.
- Escape everything shown on HTML pages. Block framing and keep the strict content security policy.
- Never redirect until the client ID and redirect address have been checked.
- Don't advertise Client ID Metadata Documents. The server would then have to fetch addresses chosen by clients.
- Don't copy the OAuth code in `rmcp`'s examples. It skips PKCE checks and logs token requests.
- No `unsafe` code. `Cargo.toml` forbids it.

### Accepted risks

- **A leaked token is a usable Seerr session**, with all of that user's permissions, at any Seerr address the attacker can reach. Keep Seerr private where possible.
- **This departs from the MCP spec**, which says not to pass a client's token to another service. The alternatives all give the deployer something to manage. See [ADR 4](adrs/0004-seerr-session-as-token.md).
- **Refresh tokens don't rotate**, although OAuth 2.1 asks for that. Rotation needs stored state.
- **Plex sign-in links can be used for phishing.** Someone could start a sign-in and trick another person into approving it at Plex. The cookie check cancels the sign-in when the victim returns, but an attacker can remove the return address from the link. This is a limit of Plex's PIN flow.
- **Guessing wrong on purpose can block local sign-in** for up to 15 minutes. Plex sign-in and people already signed in aren't affected.

## Deployment

The server runs as one container behind an HTTPS reverse proxy. Claude connects from Anthropic's cloud, so `PUBLIC_URL` must be reachable from the internet on port 443. Seerr only needs to be reachable from the container.

- The image holds one static program on a minimal base, with no shell or system libraries. Docker's health check runs `seerrvant-mcp healthcheck` instead of `curl`.
- The container runs as user `65532`, not root. It needs no Linux capabilities and works with a read-only filesystem.
- If a setting is missing or invalid, the server stops at startup and says which one.

The [README](../README.md#run-it) covers setup and the environment variables.

## Tests

The tests in `tests/` run the whole server against fake Plex and Seerr servers. Smaller unit tests sit next to the code. When changing sign-in or the session check, keep these cases covered:

- wrong or missing PKCE values, and `plain` PKCE
- reused, expired and unknown codes
- unapproved redirect addresses, including lookalikes such as `https://claude.ai.evil.com`
- a callback with a missing or different cookie
- a Seerr `403` and `500` during sign-in
- the limit on wrong passwords, including many tries at once
- malformed tokens, including cookie and header injection
- `/auth/me` returning `200`, `403` and `500`
- two users at once, each seeing only their own session
- no secrets in logs

## Seerr behavior to know about

Read from Seerr's v3.5.2 source. [tools.md](tools.md#seerr-behavior-to-handle) lists what affects the tools.

- Seerr's Plex sign-in answers `403` when the account has no access, or when it isn't imported and new Plex sign-ins are off. It answers `500` when Plex sign-in is turned off or the Plex check fails.
- Seerr's local sign-in answers `403` for a wrong email address or password, and `500` when it's turned off. It takes the email address, not a username, and has no limit on tries.
- Seerr saves the latest Plex token for each user. If the server owner removes this app from their Plex account, Seerr's own Plex access could break.
- Seerr's optional CSRF protection isn't supported and must be off.

## References

- [Claude connector authentication](https://claude.com/docs/connectors/building/authentication)
- [MCP specification](https://modelcontextprotocol.io/specification/2026-07-28)
- [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk)
- [Seerr v3.5.2](https://github.com/seerr-team/seerr/tree/v3.5.2): `server/routes/auth.ts`, `server/middleware/auth.ts`, `server/routes/request.ts`
- [Seerr's own Plex sign-in](https://github.com/seerr-team/seerr/blob/develop/src/utils/plex.ts)
