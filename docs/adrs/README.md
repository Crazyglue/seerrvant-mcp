# Architecture decision records

Why `seerrvant-mcp` is built the way it is. [architecture.md](../architecture.md) describes the design itself.

| ADR | Decision | Status |
|---|---|---|
| [0001](0001-act-as-the-signed-in-user.md) | Act as the signed-in user, with no Seerr API key | Accepted, extended by 0011 |
| [0002](0002-rust-and-rmcp.md) | Use Rust and `rmcp` | Accepted |
| [0003](0003-built-in-oauth-server.md) | Build the OAuth server in | Accepted, extended by 0011 |
| [0004](0004-seerr-session-as-token.md) | Use the Seerr session as Claude's token | Accepted |
| [0005](0005-fixed-public-client.md) | Give every client the same ID and allowlist redirects | Accepted |
| [0006](0006-check-session-before-each-call.md) | Check the session before every call | Accepted |
| [0007](0007-never-retry-requests.md) | Never retry a media request | Accepted, extended by 0009 |
| [0008](0008-separate-reading-from-changing.md) | Keep reading and changing in separate tools | Accepted |
| [0009](0009-stop-slow-batches.md) | Limit batches by time, and stop changes when Seerr stops answering | Accepted |
| [0010](0010-never-guess.md) | Say what is unknown instead of guessing | Accepted |
| [0011](0011-local-seerr-sign-in.md) | Accept Seerr passwords on our own page, with a limit on tries | Accepted |
| [0012](0012-release-from-the-version-number.md) | Release when the version in `Cargo.toml` changes | Accepted |
| [0013](0013-allow-well-known-apps.md) | Allow well-known apps, and let the owner add more | Accepted, extended by 0014 |
| [0014](0014-allow-the-gemini-app.md) | Allow the Gemini app by pattern | Accepted |

## Adding one

Use the next number and the same sections: status, context, decision, alternatives where there were any, and consequences. If a decision is reversed, write a new ADR and mark the old one "Superseded by" with a link, instead of rewriting it.
