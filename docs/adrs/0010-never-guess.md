# 10. Say what is unknown instead of guessing

**Status:** Accepted, 2026-12-24

## Context

An assistant repeats a tool's answer as fact and acts on it. Early versions of the tools failed quietly: availability they couldn't read became "not requested", an unreadable list looked empty, and entries they couldn't read disappeared. Each could lead to a wrong answer or an unneeded request.

Failing the whole call over one odd field would be too strict, because the rest of the answer is still useful.

## Decision

- A value that can't be read is null or `unknown`, never a plausible default.
- Entries that can't be read are left out and counted in `unreadable`.
- If the main part of an answer can't be read, return an error, not an empty result.
- Trust a "not found" only when it comes from Seerr. A proxy in front of it can send one too.
- When several titles match, return the candidates so the user can choose.

## Consequences

- Answers have more nulls and extra fields, and tool descriptions must explain the important ones.
- Tests must include missing, null and malformed values, and check that the answer admits what it lost.
