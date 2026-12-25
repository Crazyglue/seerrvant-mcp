# 11. Accept Seerr passwords on our own page

**Status:** Accepted, 2026-12-25

## Context

Not everyone who uses Seerr has a Plex account. Seerr also has local accounts, with an email address and password. Its `POST /auth/local` starts the same kind of session as Plex sign-in, but unlike Plex, it has no page of its own that we can send people to and get them back from. Seerr doesn't limit how often someone can try a password.

## Decision

The consent page has an email and password form next to the Plex button. It only shows the methods that are turned on in Seerr. If that can't be read, it shows both, and Seerr decides.

The password is sent to Seerr once, then dropped. It is never stored, logged or shown again.

Wrong passwords are limited to 5 per email address and 50 in total in any 15 minutes. A try is counted before Seerr is called, so many guesses at once can't get past the limit.

## Alternatives

- **Limit by IP address.** Behind a reverse proxy, every request comes from the proxy. The real address is in a header that anyone can fake unless the server is told which proxy to trust, which means another setting.
- **Leave limits to the reverse proxy.** Most people wouldn't set them up.

## Consequences

- The password passes through this server, so whoever runs it could read it. Plex passwords never do.
- Someone can block local sign-in for 15 minutes by guessing wrong on purpose, for one address or for everyone. People who are already signed in aren't affected, and Plex sign-in keeps working.
- A wrong password and an unknown email address get the same message, but Seerr answers faster when the account doesn't exist, so timing can still show which addresses have one.
- The limits are kept in memory, so restarting the container resets them.
- If Seerr itself can be reached from the internet, its own sign-in page still has no limit.
- Accounts that sign in with Jellyfin or Emby still aren't supported, but local accounts on those servers are.
