# seerrvant-mcp

An MCP server for Seerr where each person signs in with Plex or their Seerr password and acts as themselves.

## Start here

1. Read [docs/architecture.md](docs/architecture.md): how the server works.
2. Read [docs/tools.md](docs/tools.md): what each tool does.
3. See [docs/adrs/](docs/adrs/README.md) for why the main decisions were made. Add an ADR when making or reversing one.
4. See [docs/roadmap.md](docs/roadmap.md) for what may come next. Items under "Ideas" aren't agreed yet, so ask before building one.

## Don't change without asking

- No database, volume, required secret or Seerr API key.
- Rust with `rmcp`.
- The container runs as a non-root user, with no capabilities and a read-only filesystem.
- The Plex token or Seerr password is used once, then discarded.
- Reading and changing requests are separate tools, and searching never makes a request.

## Building and testing

Run these before every commit. Clippy warnings count as errors.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Without Rust installed, run them in Docker with the `rust:1.100-slim-bookworm` image, after `rustup component add rustfmt clippy`.

- Tests run against fake Plex and Seerr servers in `tests/common/mod.rs`. They need no network or accounts.
- For anything that changes data, assert the exact number and content of the calls Seerr received, not only the tool's answer.
- Say what is untested. The README's [Status](README.md#status) section lists what has been tried on a real Seerr.
- On a real Seerr, only read. Don't request, approve, decline or delete anything without its owner's agreement.
- Never write real server addresses, names, email addresses or tokens in this repo. Use `example.com` and "Sam".

## Calling Seerr

Check every Seerr call against its API spec, [`seerr-api.yml`](https://github.com/seerr-team/seerr/blob/develop/seerr-api.yml): the path, parameters, body and answers. All current calls were checked on 2026-12-25.

The spec leaves things out and has mistakes, so confirm status numbers and settings in Seerr's code:

- Media status 6 is `BLOCKLISTED` and 7 is `DELETED`. The spec says 6 is `DELETED`.
- Request statuses 4 (`FAILED`) and 5 (`COMPLETED`) aren't in the spec.
- `PublicSettings` doesn't list `localLogin`, `mediaServerLogin` or `mediaServerType`, which Seerr does send.
