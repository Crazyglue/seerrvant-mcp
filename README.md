# seerrvant-mcp

An MCP server for [Seerr](https://github.com/seerr-team/seerr). Each person signs in with Plex or their Seerr password and acts as themselves in Claude or another AI app: Seerr applies that person's own permissions, quotas and requester tags to every request.

No Seerr API key, no database, no volume, no secrets to manage. One small Docker container.

## Why use this one?

**It's made for a Seerr that several people share.** Most other projects connect with Seerr's API key, which acts as the admin. That's fine if you're the only one using it. When you share it with family or friends, everyone becomes the admin:

| | With one shared admin key | With seerrvant-mcp |
|---|---|---|
| Who a request belongs to | The admin | The person who asked |
| Approval | Skipped, because the admin doesn't need it | Follows that person's permissions |
| Request limits | The admin's | That person's own |
| Other people's requests | Anyone can see them, and delete them if there's a tool for it | Only people Seerr allows |
| Requester tags in Radarr and Sonarr | Always the admin | The person who asked |
| Adding someone | Share access to your admin key | They sign in with the Seerr account they already have |
| If the server is compromised | The admin key is there to steal | No admin key to steal |

Some other projects do tell people apart, but usually by keeping the admin key and having you set up each person or token yourself. Here you run one container, share one address, and manage people in Seerr as you already do.

**Being considered next:** showing how many requests you have left, and sign-in with Jellyfin and Emby accounts. See the [roadmap](docs/roadmap.md).

**When another project may suit you better:** you're the only user, you want to manage Radarr, Sonarr or Seerr's settings too, or you need trending lists or issue reports, which this server doesn't have yet.

## Tools

- `search_media`: search for movies and TV shows.
- `request_media`: request a movie or TV seasons.
- `get_media_requests`: look up or list requests. Regular users see only their own.
- `manage_media_requests`: approve, decline or delete requests, if Seerr allows you to.
- `get_media_details`: read more about a movie or show.
- `get_services` and `get_service_details`: see the Radarr and Sonarr servers and their quality profiles, folders and tags.

`search_media` and `request_media` both take up to 20 titles in one call. `search_media` can also check whether each title can be requested.

See the [roadmap](docs/roadmap.md) for what may come next.

## Requirements

- A Seerr server with **Plex sign-in or password sign-in** turned on. Signing in with a Jellyfin or Emby account isn't supported yet.
- Seerr's **CSRF protection off**. This server doesn't support it yet.
- A **public HTTPS address on port 443** for this server. Claude connects from Anthropic's cloud, even for the desktop app, so it can't reach an address that is only on your local network.
- Docker with the Compose plugin.

## Run it

Copy [`compose.yaml`](compose.yaml) to your server and edit it: set `SEERR_URL` to your Seerr's address and `PUBLIC_URL` to your public HTTPS address, then:

```sh
docker compose up -d
```

The image works on x86 and ARM. To build it yourself instead, run `docker build -t ghcr.io/crazyglue/seerrvant-mcp .` in this repo first.

If Seerr runs in the same Compose file, add this service next to it and use Seerr's service name and container port, such as `http://seerr:5055`. You don't need a `healthcheck`, because the image has its own.

Put it behind an HTTPS reverse proxy that forwards to port 8080. Seerr only needs to be reachable from this container, not from the internet.

### Environment variables

| Variable | Required | Default | Example |
|---|---|---|---|
| `SEERR_URL` | yes | | `http://seerr:5055` |
| `PUBLIC_URL` | yes | | `https://seerrvant-mcp.example.com` |
| `ALLOWED_REDIRECT_URIS` | no | | `https://chat.example.com/oauth/callback` |
| `PORT` | no | `8080` | `8080` |
| `RUST_LOG` | no | `info` | `debug` |

The MCP library only logs warnings. To see more from it, use `RUST_LOG=info,rmcp=info`.

### Update

```sh
docker compose pull && docker compose up -d
```

Everyone stays signed in. The [changelog](CHANGELOG.md) lists what changed in each version. To choose when to move to a new version, replace `latest` in `compose.yaml` with a version such as `0.2`.

The `nightly` tag has changes that aren't released yet. It passes the same tests, but may have breaking changes that aren't in the changelog. For one exact build, use its own tag, such as `nightly-1a2b3c4`.

## Add it to Claude

In Claude (web, desktop or mobile), add a custom connector (MCP server) pointing at:

```
https://<your address>/mcp
```

Claude will discover the sign-in flow and open a browser window.

### Other AI apps

Use the same address in any app that supports remote MCP servers with sign-in (OAuth). **Only Claude has been tested so far.**

- **Allowed without setup:** ChatGPT, the Gemini app, Cursor, VS Code, and apps that finish sign-in on your own computer (`localhost`), as many desktop and command-line apps do.
- **Anything else,** such as a chat app you host yourself: add its redirect address to `ALLOWED_REDIRECT_URIS`. The app's docs or settings should show it. Separate several with commas. They must match exactly, with no wildcards.

Only add addresses you trust, because an app that receives a sign-in can use Seerr as that person.

## How sign-in works

Claude asks you to connect, and a consent page shows where you'll return to. You then sign in with Plex, or with the email address and password of your Seerr account. The page only offers what your Seerr has turned on. seerrvant-mcp uses your sign-in once to start a Seerr session as you, then gives Claude a token for that session. Every Claude request afterwards acts as you in Seerr, so its permissions apply.

## Security notes

- **Claude's token is your Seerr session, stored unencrypted.** A leaked token gives the attacker your full access to Seerr, from anywhere that can reach it. Treat it like a password.
- There is no API key, database or volume to steal, and the Plex token or password is discarded after sign-in.
- **Seerr passwords pass through this server**, so only enter yours on a server you trust. After 5 wrong tries for one email address, or 50 in total, password sign-in is blocked until 15 minutes after the earlier tries.
- **Don't log request bodies in your reverse proxy.** They can contain passwords.
- **Don't log `Authorization` headers in your reverse proxy.** They contain the session token.
- **The container doesn't run as root.** It runs as user `65532`, needs no Linux capabilities and works with a read-only filesystem. It writes no files, so you can use another user by adding `user: "1000:1000"` to `compose.yaml`.
- **Run only one copy.** Sign-ins in progress are kept in memory and aren't shared between containers. Restarting or updating the container is fine; everyone stays signed in.
- Seerr saves the latest Plex token for each user. If the server owner removes this app from their Plex account, **Seerr's own Plex access could break**.

## Status

Tested live with Seerr 3.5.0:

- signing in with Plex and with a local Seerr account
- searching, title details, and checking what can be requested
- listing requests, and requesting one title
- listing Radarr and Sonarr servers
- Seerr refusing a non-admin who tries to approve a request
- Radarr and Sonarr tagging a title with the person who requested it

Everything else is only tested against fake Plex and Seerr servers. That includes batch requests, approving, declining and deleting through Claude, and what happens when a session ends or Seerr is down.

## Contributing

See [AGENTS.md](AGENTS.md) for how to build and test. It's written for AI coding agents, but applies to everyone. [docs/architecture.md](docs/architecture.md) explains how the server works.

## License

[MIT](LICENSE)
