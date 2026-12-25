# 9. Limit batches by time, and stop changes when Seerr stops answering

**Status:** Accepted, 2026-12-24. Extends [ADR 7](0007-never-retry-requests.md) to every call that changes something.

## Context

One call to Seerr can take 20 seconds, and a read is tried up to three times. A batch makes many calls and returns its results only at the end. In review, a stalled Seerr could hold a 50-request delete for over 15 minutes. If the client gave up first, the user would never learn what had been deleted.

## Decision

- Limit the total time of any tool call that makes many Seerr calls. The limits are 20 to 30 seconds, and a call already in progress may run past them when it changes something.
- Run reads five at a time. When time runs out, cancel the rest and keep what arrived.
- Make changes one at a time, in order, and never retry them. Stop at the first call that gets no answer, because it may have worked and the next would probably stall too.
- A clear refusal, such as a missing permission, doesn't stop the batch.
- Always say what wasn't reached.
- Any confirmation covers the whole batch, so splitting a large request into smaller items can't avoid it.

## Alternatives

- **Make changes in parallel.** Faster, but a stall would leave several outcomes unclear instead of one.
- **Only make batches smaller.** Even 10 items could take over three minutes.

## Consequences

- On a slow server, a large batch can need more than one call.
- Tests must cover the time limit and a connection lost partway through.
