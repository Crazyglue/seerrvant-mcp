# Roadmap

What could come next. Nothing here is built yet, and nothing has a date.

Every item must keep to the [design goals](architecture.md#goals): people act as themselves, there is no Seerr API key, and there is no database, volume or secret to manage.

## Planned

### Metrics

Add a `/metrics` endpoint in Prometheus format.

- Serve it on a separate port, so a reverse proxy that forwards the main port doesn't publish it.
- Cover tool calls by tool and result, how long they take, Seerr and Plex errors, sign-ins by method and result, and sign-ins in progress.
- Never put users, titles, search text, request IDs or tokens in metrics or their labels.

## Ideas

Suggestions that haven't been decided on.

### Signing in

- **Jellyfin and Emby accounts.** Seerr has `POST /auth/jellyfin` for these. It could share the form for local accounts.
- **Sign out.** End the Seerr session when someone disconnects, through an OAuth revocation endpoint and Seerr's `POST /auth/logout`.
- **Other MCP clients.** Let the server owner add redirect addresses to the allowlist. Only Claude's are allowed today.
- **Seerr's CSRF protection.** Support it, so it no longer has to be turned off.
- **External sign-in,** such as Authentik. Seerr can't log people in with another service's token, so this would need a Seerr API key, which goes against the design goals, or a way to get the user's Plex token.

### Tools

- **Quota.** Show how many requests the user has left, and warn before a batch goes over.
- **Discover.** List trending, popular and upcoming titles.
- **Watchlist.** View it, add to it and remove from it.
- **Issues.** Report a problem such as bad audio or missing subtitles, and follow it up.
- **Retry a failed request.** For people who can manage requests.
- **Choose the server, profile and folder** in `request_media`. This needs Seerr's advanced request permission.
- **Read-only mode.** A setting that turns off every tool that changes something.

### Running it

- **Rate limits** on all the public sign-in endpoints.
- **Structured logs.** Optional JSON output, following the same rules about secrets.
- **Readiness check.** Report whether Seerr can be reached, separately from `/health`.
- **Images for ARM** as well as x86.
- **Signed images** with a software bill of materials.
- **Tests against a real Seerr** in CI, to catch changes in new Seerr versions.
- **Setup guides** for common reverse proxies.
