# Tool catalog

What each `seerrvant-mcp` tool does. Every call is made as the signed-in user, so Seerr applies that user's permissions, quotas and auto-approval.

Seerr behavior was read from the v3.5.2 source. The README's [Status](../README.md#status) section lists what has been tested against a live server.

## Summary

| Tool | Purpose | Changes data | Seerr permission needed |
|---|---|---|---|
| [`search_media`](#search_media) | Search titles and check whether they can be requested | No | Signed in |
| [`request_media`](#request_media) | Request movies or TV seasons | Yes | Request permission for the media type and quality |
| [`get_media_requests`](#get_media_requests) | Get or list requests | No | Signed in; regular users see only their own |
| [`manage_media_requests`](#manage_media_requests) | Approve, decline or delete requests | Yes | Depends on the action |
| [`get_media_details`](#get_media_details) | Get details for a movie or show | No | Signed in |
| [`get_services`](#get_services) | List Radarr and Sonarr servers | No | Signed in |
| [`get_service_details`](#get_service_details) | Get a server's profiles, folders and tags | No | Signed in |

All Seerr paths below are relative to `/api/v1`.

## Rules for every tool

- Never send a `userId` override. Tools never handle credentials; the [`/mcp` middleware](architecture.md#handling-a-call) does.
- Return Seerr's permission and quota errors in plain language.
- Don't cache responses. See [architecture.md](architecture.md#state).
- Keep reading and changing in separate tools. See [ADR 8](adrs/0008-separate-reading-from-changing.md).
- Mark read-only tools with MCP's `readOnlyHint`, and `manage_media_requests` with `destructiveHint`.
- Show requesters by display name only, never by email address. Seerr's display name can itself be an email address; show "Unknown user" then.
- Never guess. A value that can't be read is null or `unknown`, and dropped entries are counted in `unreadable`. See [ADR 10](adrs/0010-never-guess.md).
- A call that makes many Seerr calls needs a time limit, and must say what it didn't get to. See [ADR 9](adrs/0009-stop-slow-batches.md).
- **Batches:** one failed item does not fail the rest. Results include a summary and per-item errors.
- **Retries:** up to three attempts for reads that hit network errors or 5xx responses. Never retry a call that changes something.

## Tools

### `search_media`

Use this first when the user asks to add, get, download or watch a title, or asks whether something is on the Plex library.

Has three modes, chosen by the input:

| Mode | Input | Result |
|---|---|---|
| Single | `query` | Matching titles |
| Batch | `queries[]`, at most 20 | Matches for each query, plus any errors |
| Dedupe | `dedupeMode: true` and `titles[]`, at most 20 | Whether each title can be requested |

`language` (default `en`) works in every mode. `page` (default `1`) and `limit` (no default) only work in single and batch mode.

Batch and dedupe run five searches at a time and stop after 30 seconds in total. Movies and shows that can't be read are counted in `unreadable`; people and collections are left out on purpose.

In dedupe mode, each title is `{ title, mediaType?, year?, season?, is4k? }`. It matches a search result only if the title is the same, ignoring case, punctuation and extra spaces. Only the first page of results is checked. `canRequest` is `true`, `false`, or null when that isn't known:

| `canRequest` | Reasons |
|---|---|
| `true` | `AVAILABLE_FOR_REQUEST`. For a show without a `season`, `requestableSeasons` lists what is left. |
| `false` | `ALREADY_AVAILABLE`, `ALREADY_REQUESTED`, `SEASON_AVAILABLE`, `SEASON_REQUESTED`, `SEASON_NOT_FOUND`, `BLOCKLISTED`, `NOTHING_TO_REQUEST` (no seasons with episodes) |
| null | `AMBIGUOUS` (several matches), `NOT_FOUND` (no exact match) or `UNKNOWN` (part of the answer couldn't be read). `candidates` lists up to five titles to ask the user about. A failed check has an `error` and no reason. |

Searching never makes a request. For more about a title, use `get_media_details`.

**Seerr calls:** `GET /search`. Dedupe mode also calls `GET /movie/{id}` or `GET /tv/{id}`.

### `request_media`

Use this when the user asks to add, get, download or grab a title, after `search_media` has found it.

Accepts one title (`mediaType` and `mediaId`) or a batch (`items[]`, at most 20). `mediaId` is the TMDB ID.

| Parameter | Default | Notes |
|---|---|---|
| `seasons` | none | Required for TV: an array, or `"all"` for everything except specials. Set per item in a batch. |
| `is4k` | `false` | Set per item in a batch |
| `dryRun` | `false` | Previews without requesting |
| `confirmed` | `false` | Required when the whole call covers more than 24 TV episodes, or when an episode count can't be read |

- Availability and existing requests are always checked first, and covered seasons are skipped.
- If a call needs confirmation, nothing in it is requested, movies included.
- A batch checks five titles at a time, then requests them one at a time, and never retries a request.
- A batch stops when Seerr doesn't answer, or when 30 seconds have passed since it started. Titles it didn't get to have `notAttempted: true`, and a `note` says why.
- `requested` is null when the answer was unclear. The request may still have gone through.

Not built: choosing `serverId`, `profileId` and `rootFolder`, which need the advanced request permission.

**Seerr calls:** `GET /movie/{id}` or `GET /tv/{id}`, then `POST /request`.

### `get_media_requests`

Use this when the user asks what they have requested, what's pending or what's waiting for approval, or needs a request id before approving, declining or deleting one.

| Action | Input | Seerr call | Who can use it |
|---|---|---|---|
| `get` | `requestId` | `GET /request/{id}` | Requester, or users who can view or manage requests |
| `list` | See below | `GET /request` | Everyone; regular users see only their own |

`list` options:

- `filter`: `all` (default), `pending`, `approved`, `available`, `processing`, `unavailable`, `failed`. Seerr leaves out requests for blocklisted titles whatever the filter, and shows declined requests only under `all`.
- `sort`: `added` (default) or `modified`
- `take` (default `20`, at most `100`) and `skip` (default `0`)
- `summary: true`: returns counts by status, from at most 1,000 requests

Both actions also accept `format`: `compact` (default), `standard` (adds dates and who last changed it) or `full` (adds server, profile and folder). Seerr sends the profile's name only in lists.

Seerr's requests carry no titles, so each distinct title is looked up with `GET /movie/{id}` or `GET /tv/{id}`, five at a time and for at most 20 seconds in total. Titles not found by then are null, and a `note` says so.

### `manage_media_requests`

Use this when the user wants to approve or OK a request, decline or reject one, or cancel or remove one.

Every action takes `requestId` or `requestIds[]` (at most 50).

| Action | Seerr call | Who can use it |
|---|---|---|
| `approve` | `POST /request/{id}/approve` | Users who can manage requests |
| `decline` | `POST /request/{id}/decline` | Users who can manage requests |
| `delete` | `DELETE /request/{id}` | Request managers, or the requester while it is pending |

- Requests are handled one at a time, and never retried. After an unclear answer, the result says the action may still have worked.
- A batch stops when Seerr doesn't answer, or when 30 seconds have passed. `notAttempted` lists the requests it didn't touch.

### `get_media_details`

Use this when the user asks what a title is about, when it comes out, how many seasons it has, or whether it's in the Plex library yet.

Accepts one title (`mediaType` and `mediaId`) or a batch (`items[]`, at most 20). A batch fetches five titles at a time and stops after 30 seconds.

| Parameter | Default | Notes |
|---|---|---|
| `level` | `standard` | `basic`, `standard` or `full` |
| `fields[]` | none | Returns only these fields and overrides `level` |
| `language` | `en` | |

`status` is availability on Seerr. `releaseStatus` is whether the title is released.

**Seerr calls:** `GET /movie/{id}`, `GET /tv/{id}`.

### `get_services`

Use this when the user asks which download servers exist, which one handles 4K, or where new movies and shows are saved.

Takes an optional `serviceType` (`radarr` or `sonarr`) and returns both types if omitted. Each server includes its ID, name, 4K and default flags, and active folder and profile. Radarr servers also include their active tags; Seerr's list never sends Sonarr's, so use `get_service_details` for those.

**Seerr calls:** `GET /service/radarr`, `GET /service/sonarr`.

### `get_service_details`

Use this when the user asks what quality or resolution options exist, which folders media can go to, or what tags a server has.

Takes `serviceType` (required) and `serverId` (default `0`). Returns quality profiles, root folders, tags and, for older Sonarr versions, language profiles. A tag label containing an email address is hidden.

**Seerr call:** `GET /service/{serviceType}/{serverId}`.

## Seerr behavior to handle

- **A `403` inside a tool means Seerr refused the action.** The cause can be a missing permission, an exceeded quota or a blocklisted title, so pass on Seerr's message. The [`/mcp` middleware](architecture.md#handling-a-call) has already checked that the session is valid.
- **`401` does not always mean signed out.** Seerr also returns it when a user may not delete a request.
- **Advanced options can be silently ignored.** Without the advanced request permission, Seerr drops `serverId`, `profileId` and `rootFolder` but still creates the request. Warn the user or reject the options first.
- **Requester tags depend on a setting.** Seerr tags by requester only when tagging is enabled on that Radarr or Sonarr server.
- **`202` means nothing was requested.** Seerr returns it when no seasons are left to request. Don't report it as success.
- **Status numbers are easy to mislabel.** Request statuses 4 and 5 are `FAILED` and `COMPLETED`. Media status 6 is `BLOCKLISTED`.
- **Pending or processing is not available.** Report the actual status, not `ALREADY_AVAILABLE`.
